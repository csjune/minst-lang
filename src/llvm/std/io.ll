; Both entry points consume one stream. Serialize access to the lml/cli read-ahead buffer.
%struct.LmlStdinReader = type { [1024 x i8], i32, i32, i32 }
@.stdin = internal global %struct.LmlStdinReader zeroinitializer, align 4
; 3-state futex mutex: 0=unlocked, 1=locked uncontended, 2=locked contended
@.stdin_lock = internal global i32 0, align 4
@.stdin_error = private constant [18 x i8] c"stdin read failed\00"
declare i32 @lml_cli_stdin_read_line(ptr, ptr) nounwind
declare i32 @lml_cli_stdin_read(ptr, i32) nounwind
declare void @lml_futex_wait(ptr, i32) nounwind
declare void @lml_futex_wake(ptr, i32) nounwind

define internal void @__minst_lock_stdin() nounwind {
entry:
  %res = cmpxchg ptr @.stdin_lock, i32 0, i32 1 acquire monotonic
  %locked = extractvalue { i32, i1 } %res, 1
  br i1 %locked, label %done, label %contended
contended:
  %old = atomicrmw xchg ptr @.stdin_lock, i32 2 acquire, align 4
  %free = icmp eq i32 %old, 0
  br i1 %free, label %done, label %sleep
sleep:
  call void @lml_futex_wait(ptr @.stdin_lock, i32 2)
  br label %contended
done:
  ret void
}

define internal void @__minst_unlock_stdin() nounwind {
entry:
  %old = atomicrmw xchg ptr @.stdin_lock, i32 0 release, align 4
  %contended = icmp eq i32 %old, 2
  br i1 %contended, label %wake, label %done
wake:
  call void @lml_futex_wake(ptr @.stdin_lock, i32 1)
  br label %done
done:
  ret void
}

define internal { i8, %MinstStr } @__minst_io_read_line() nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  call void @__minst_lock_stdin()
  %got = call i32 @lml_cli_stdin_read_line(ptr @.stdin, ptr %buf)
  call void @__minst_unlock_stdin()
  %ok = icmp ne i32 %got, 0
  br i1 %ok, label %trim_lf, label %none
none:
  call void @lml_buf_free(ptr %buf)
  ret { i8, %MinstStr } zeroinitializer
trim_lf:
  %lp = getelementptr %struct.LmlByteBuf, ptr %buf, i32 0, i32 1
  %n = load i32, ptr %lp, align 4
  %data = load ptr, ptr %buf, align 8
  %last = sub i32 %n, 1
  %p = getelementptr i8, ptr %data, i32 %last
  %b = load i8, ptr %p
  %lf = icmp eq i8 %b, 10
  ; A final unterminated line owns all its bytes, including a trailing CR.
  %more = icmp sgt i32 %last, 0
  %pair = and i1 %lf, %more
  %end = select i1 %lf, i32 %last, i32 %n
  br i1 %pair, label %trim_cr, label %finish
trim_cr:
  %prev = sub i32 %last, 1
  %q = getelementptr i8, ptr %data, i32 %prev
  %c = load i8, ptr %q
  %cr = icmp eq i8 %c, 13
  %trimmed = select i1 %cr, i32 %prev, i32 %last
  br label %finish
finish:
  %len = phi i32 [ %end, %trim_lf ], [ %trimmed, %trim_cr ]
  store i32 %len, ptr %lp, align 4
  %s = call %MinstStr @__minst_buf_to_str(ptr %buf)
  %some = insertvalue { i8, %MinstStr } zeroinitializer, i8 1, 0
  %out = insertvalue { i8, %MinstStr } %some, %MinstStr %s, 1
  ret { i8, %MinstStr } %out
}

define internal { i8, %MinstStr, %MinstStr } @__minst_io_read_all() nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  %chunk = alloca [4096 x i8], align 1
  call void @lml_buf_init(ptr %buf)
  call void @__minst_lock_stdin()
  %pp = getelementptr %struct.LmlStdinReader, ptr @.stdin, i32 0, i32 1
  %lp = getelementptr %struct.LmlStdinReader, ptr @.stdin, i32 0, i32 2
  %pos = load i32, ptr %pp, align 4
  %len = load i32, ptr %lp, align 4
  %remaining = sub i32 %len, %pos
  %any = icmp sgt i32 %remaining, 0
  br i1 %any, label %drain, label %read
drain:
  %start = getelementptr i8, ptr @.stdin, i32 %pos
  %copied = call i32 @lml_buf_push_bytes(ptr %buf, ptr %start, i32 %remaining)
  %ok = icmp ne i32 %copied, 0
  br i1 %ok, label %consumed, label %fail
consumed:
  store i32 %len, ptr %pp, align 4
  br label %read
read:
  %n = call i32 @lml_cli_stdin_read(ptr %chunk, i32 4096)
  %err = icmp slt i32 %n, 0
  br i1 %err, label %fail, label %check_eof
check_eof:
  %eof = icmp eq i32 %n, 0
  br i1 %eof, label %done, label %append
append:
  %rc = call i32 @lml_buf_push_bytes(ptr %buf, ptr %chunk, i32 %n)
  %added = icmp ne i32 %rc, 0
  br i1 %added, label %read, label %fail
done:
  call void @__minst_unlock_stdin()
  %s = call %MinstStr @__minst_buf_to_str(ptr %buf)
  %result = insertvalue { i8, %MinstStr, %MinstStr } zeroinitializer, %MinstStr %s, 1
  ret { i8, %MinstStr, %MinstStr } %result
fail:
  call void @__minst_unlock_stdin()
  call void @lml_buf_free(ptr %buf)
  ret { i8, %MinstStr, %MinstStr } { i8 1, %MinstStr zeroinitializer, %MinstStr { ptr @.stdin_error, i64 17, i64 0 } }
}
