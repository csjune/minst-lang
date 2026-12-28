%struct.LmlUtf8Step = type { i32, i32 }
declare %struct.LmlUtf8Step @lml_utf8_next(ptr, i32, i32) nounwind

; An immutable string and the private builder always own distinct storage.
; Allocate exactly once for to_bytes, then grow geometrically for builders.
define internal void @__minst_append_bytes(ptr %out, %MinstStr %s, i64 %start, i64 %end) nounwind {
entry:
  %view = call { ptr, i64 } @__minst_byte_view(%MinstStr %s, i64 %start, i64 %end)
  %count = extractvalue { ptr, i64 } %view, 1
  %empty = icmp eq i64 %count, 0
  br i1 %empty, label %done, label %reserve
reserve:
  %list = load %MinstList, ptr %out
  %data = extractvalue %MinstList %list, 0
  %len = extractvalue %MinstList %list, 1
  %cap = extractvalue %MinstList %list, 2
  %next = call i64 @__minst_size_add(i64 %len, i64 %count)
  %fits = icmp ule i64 %next, %cap
  br i1 %fits, label %copy, label %grow
grow:
  %twice = call i64 @__minst_size_mul(i64 %cap, i64 2)
  %large = icmp ugt i64 %next, %twice
  %size = select i1 %large, i64 %next, i64 %twice
  %buf = call ptr @__minst_realloc(ptr %data, i64 %size)
  br label %copy
copy:
  %dst = phi ptr [ %data, %reserve ], [ %buf, %grow ]
  %capacity = phi i64 [ %cap, %reserve ], [ %size, %grow ]
  %tail = getelementptr i8, ptr %dst, i64 %len
  %src = extractvalue { ptr, i64 } %view, 0
  call ptr @minst.copy(ptr %tail, ptr %src, i64 %count)
  %v0 = insertvalue %MinstList zeroinitializer, ptr %dst, 0
  %v1 = insertvalue %MinstList %v0, i64 %next, 1
  %v2 = insertvalue %MinstList %v1, i64 %capacity, 2
  store %MinstList %v2, ptr %out
  br label %done
done:
  ret void
}

; Consume a private [u8] builder containing valid UTF-8. The sentinel is not
; part of the payload. A full or null buffer needs one additional byte.
define internal %MinstStr @__minst_finish_utf8(%MinstList %bytes) nounwind {
entry:
  %data = extractvalue %MinstList %bytes, 0
  %len = extractvalue %MinstList %bytes, 1
  %cap = extractvalue %MinstList %bytes, 2
  %needed = call i64 @__minst_size_add(i64 %len, i64 1)
  %fits = icmp uge i64 %cap, %needed
  br i1 %fits, label %finish, label %grow
grow:
  %new = call ptr @__minst_realloc(ptr %data, i64 %needed)
  br label %finish
finish:
  %buf = phi ptr [ %data, %entry ], [ %new, %grow ]
  %size = phi i64 [ %cap, %entry ], [ %needed, %grow ]
  %nul = getelementptr i8, ptr %buf, i64 %len
  store i8 0, ptr %nul
  %s0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %s1 = insertvalue %MinstStr %s0, i64 %len, 1
  %s2 = insertvalue %MinstStr %s1, i64 %size, 2
  ret %MinstStr %s2
}

; The wrapper handles empty inputs and zero repetitions. Check the complete
; payload and sentinel before touching the source or allocating any storage.
define internal %MinstStr @__minst_repeat_nonempty(%MinstStr %s, i64 %count) nounwind {
entry:
  %src = extractvalue %MinstStr %s, 0
  %width = extractvalue %MinstStr %s, 1
  %len = call i64 @__minst_size_mul(i64 %width, i64 %count)
  %cap = call i64 @__minst_size_add(i64 %len, i64 1)
  %buf = call ptr @__minst_alloc(i64 %cap)
  %single = icmp eq i64 %width, 1
  br i1 %single, label %fill, label %seed
fill:
  %byte = load i8, ptr %src
  %value = zext i8 %byte to i32
  call ptr @memset(ptr %buf, i32 %value, i64 %len)
  br label %finish
seed:
  call ptr @minst.copy(ptr %buf, ptr %src, i64 %width)
  br label %check
check:
  %used = phi i64 [ %width, %seed ], [ %next, %copy ]
  %remaining = sub i64 %len, %used
  %done = icmp eq i64 %remaining, 0
  br i1 %done, label %finish, label %copy
copy:
  ; Copy at most the initialized prefix, so the two ranges cannot overlap.
  %short = icmp ult i64 %remaining, %used
  %size = select i1 %short, i64 %remaining, i64 %used
  %dst = getelementptr i8, ptr %buf, i64 %used
  call ptr @minst.copy(ptr %dst, ptr %buf, i64 %size)
  %next = add i64 %used, %size
  br label %check
finish:
  %nul = getelementptr i8, ptr %buf, i64 %len
  store i8 0, ptr %nul
  %v0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %v1 = insertvalue %MinstStr %v0, i64 %len, 1
  %v2 = insertvalue %MinstStr %v1, i64 %cap, 2
  ret %MinstStr %v2
}

; At most four bytes are needed, even when the full string exceeds i32::MAX.
define internal i32 @__minst_utf8_next(%MinstStr %s, ptr %pos) nounwind {
entry:
  %p = extractvalue %MinstStr %s, 0
  %n = extractvalue %MinstStr %s, 1
  %i = load i64, ptr %pos, align 8
  %step = call %struct.LmlUtf8Step @__minst_utf8_step(ptr %p, i64 %n, i64 %i)
  %cp = extractvalue %struct.LmlUtf8Step %step, 0
  %width = extractvalue %struct.LmlUtf8Step %step, 1
  %width64 = zext i32 %width to i64
  %next = add i64 %i, %width64
  store i64 %next, ptr %pos, align 8
  ret i32 %cp
}

define internal %struct.LmlUtf8Step @__minst_utf8_step(ptr %p, i64 %n, i64 %i) nounwind {
entry:
  %remaining = sub i64 %n, %i
  %short = icmp ult i64 %remaining, 4
  %count = select i1 %short, i64 %remaining, i64 4
  %len = trunc i64 %count to i32
  %at = getelementptr i8, ptr %p, i64 %i
  %step = call %struct.LmlUtf8Step @lml_utf8_next(ptr %at, i32 %len, i32 0)
  ret %struct.LmlUtf8Step %step
}

; Validate counted input without first constructing a str. A valid U+FFFD
; occupies three bytes; decoder recovery consumes a single invalid byte.
define internal i1 @__minst_valid_utf8(ptr %p, i64 %n) nounwind {
entry:
  br label %check
check:
  %i = phi i64 [ 0, %entry ], [ %next, %read ]
  %more = icmp ult i64 %i, %n
  br i1 %more, label %read, label %valid
read:
  %step = call %struct.LmlUtf8Step @__minst_utf8_step(ptr %p, i64 %n, i64 %i)
  %cp = extractvalue %struct.LmlUtf8Step %step, 0
  %width = extractvalue %struct.LmlUtf8Step %step, 1
  %w = zext i32 %width to i64
  %next = add i64 %i, %w
  %replacement = icmp eq i32 %cp, 65533
  %short = icmp ne i32 %width, 3
  %invalid = and i1 %replacement, %short
  br i1 %invalid, label %fail, label %check
valid:
  ret i1 true
fail:
  ret i1 false
}
