declare i32 @lml_process_run_filter(ptr, ptr, i32, ptr) nounwind

; The checked, nonempty argv is borrowed for the entire synchronous call.
define internal { i8, %MinstStr } @__minst_run_filter(%MinstList %args, %MinstStr %input) nounwind {
entry:
  %out = alloca %struct.LmlByteBuf, align 8
  %items = extractvalue %MinstList %args, 0
  %count = extractvalue %MinstList %args, 1
  %size = call i64 @__minst_size_add(i64 %count, i64 1)
  %bytes = call i64 @__minst_size_mul(i64 %size, i64 8)
  %argv = call ptr @__minst_try_alloc(i64 %bytes)
  %oom = icmp eq ptr %argv, null
  br i1 %oom, label %fail, label %fill
fill:
  %i = phi i64 [ 0, %entry ], [ %next, %fill ]
  %str = getelementptr %MinstStr, ptr %items, i64 %i
  %data = load ptr, ptr %str, align 8
  %slot = getelementptr ptr, ptr %argv, i64 %i
  store ptr %data, ptr %slot, align 8
  %next = add i64 %i, 1
  %more = icmp ult i64 %next, %count
  br i1 %more, label %fill, label %run
run:
  %end = getelementptr ptr, ptr %argv, i64 %count
  store ptr null, ptr %end, align 8
  %p = extractvalue %MinstStr %input, 0
  %n = extractvalue %MinstStr %input, 1
  %len = trunc i64 %n to i32
  call void @lml_buf_init(ptr %out)
  %rc = call i32 @lml_process_run_filter(ptr %argv, ptr %p, i32 %len, ptr %out)
  call void @__minst_free(ptr %argv)
  %result = call { i8, %MinstStr } @__minst_buf_option(i32 %rc, ptr %out)
  ret { i8, %MinstStr } %result
fail:
  ret { i8, %MinstStr } zeroinitializer
}
