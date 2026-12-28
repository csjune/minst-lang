declare i32 @lml_http1_post_json(ptr, ptr, i32, ptr, ptr, ptr) nounwind

define internal { i8, %MinstStr } @__minst_http1_post_json(%MinstStr %url, %MinstStr %body) nounwind {
entry:
  %out = alloca %struct.LmlByteBuf, align 8
  %u = extractvalue %MinstStr %url, 0
  %p = extractvalue %MinstStr %body, 0
  %n = extractvalue %MinstStr %body, 1
  %len = trunc i64 %n to i32
  call void @lml_buf_init(ptr %out)
  %rc = call i32 @lml_http1_post_json(ptr %u, ptr %p, i32 %len, ptr null, ptr null, ptr %out)
  %result = call { i8, %MinstStr } @__minst_buf_option(i32 %rc, ptr %out)
  ret { i8, %MinstStr } %result
}
