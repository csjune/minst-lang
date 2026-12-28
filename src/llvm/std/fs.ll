declare i64 @lml_fs_read(i64, ptr, i64) nounwind

@.str_fs_fd_read_err = private unnamed_addr constant [17 x i8] c"file read failed\00"
define internal { i8, %MinstList, %MinstStr } @__minst_fs_fd_read(i64 %fd, i64 %max_bytes) nounwind {
entry:
  %zero = icmp eq i64 %max_bytes, 0
  br i1 %zero, label %ret_empty, label %do_alloc
do_alloc:
  ; try_alloc also rejects usize values beyond the signed allocation limit.
  %buf = call ptr @__minst_try_alloc(i64 %max_bytes)
  %unavailable = icmp eq ptr %buf, null
  br i1 %unavailable, label %failed, label %read
read:
  %n = call i64 @lml_fs_read(i64 %fd, ptr %buf, i64 %max_bytes)
  %is_err = icmp slt i64 %n, 0
  br i1 %is_err, label %fail_free, label %chk_eof
chk_eof:
  %is_eof = icmp eq i64 %n, 0
  br i1 %is_eof, label %eof_free, label %ret_data
eof_free:
  call void @__minst_free(ptr %buf)
  br label %ret_empty
ret_empty:
  ret { i8, %MinstList, %MinstStr } zeroinitializer
ret_data:
  %l0 = insertvalue %MinstList zeroinitializer, ptr %buf, 0
  %l1 = insertvalue %MinstList %l0, i64 %n, 1
  %l2 = insertvalue %MinstList %l1, i64 %max_bytes, 2
  %r1 = insertvalue { i8, %MinstList, %MinstStr } zeroinitializer, %MinstList %l2, 1
  ret { i8, %MinstList, %MinstStr } %r1
fail_free:
  call void @__minst_free(ptr %buf)
  br label %failed
failed:
  ret { i8, %MinstList, %MinstStr } { i8 1, %MinstList zeroinitializer, %MinstStr { ptr @.str_fs_fd_read_err, i64 16, i64 0 } }
}
