declare i32 @lml_cli_env_read(ptr, ptr, i32) nounwind

; lml returns the complete byte length even if the buffer was too small.
; Most lookups take one call. A second read must fit including the sentinel.
define internal { i8, %MinstStr } @__minst_env_get(%MinstStr %name) nounwind {
entry:
  %local = alloca [256 x i8], align 1
  %key = extractvalue %MinstStr %name, 0
  %n = call i32 @lml_cli_env_read(ptr %key, ptr %local, i32 256)
  %valid = icmp ult i32 %n, 2147483647
  br i1 %valid, label %size, label %missing
size:
  %fits = icmp ult i32 %n, 256
  br i1 %fits, label %small, label %large
small:
  %copy = call %MinstStr @__minst_str_from_cstr_copy(ptr %local)
  br label %found
large:
  %cap = add i32 %n, 1
  %bytes = zext i32 %cap to i64
  %buf = call ptr @__minst_alloc(i64 %bytes)
  %actual = call i32 @lml_cli_env_read(ptr %key, ptr %buf, i32 %cap)
  %complete = icmp ult i32 %actual, %cap
  br i1 %complete, label %wrap, label %discard
wrap:
  %len = zext i32 %actual to i64
  %s0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %s1 = insertvalue %MinstStr %s0, i64 %len, 1
  %owned = insertvalue %MinstStr %s1, i64 %bytes, 2
  br label %found
found:
  %s = phi %MinstStr [ %copy, %small ], [ %owned, %wrap ]
  %tag = insertvalue { i8, %MinstStr } zeroinitializer, i8 1, 0
  %out = insertvalue { i8, %MinstStr } %tag, %MinstStr %s, 1
  ret { i8, %MinstStr } %out
discard:
  call void @__minst_free(ptr %buf)
  br label %missing
missing:
  ret { i8, %MinstStr } zeroinitializer
}
