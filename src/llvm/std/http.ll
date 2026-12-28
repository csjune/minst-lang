declare void @lml_http_session_init(ptr) nounwind
declare void @lml_http_session_close(ptr) nounwind
declare i32 @lml_http_request_w(ptr, ptr, ptr, ptr, i16, i32, ptr, ptr, ptr, i32, i32, ptr, ptr, ptr) nounwind
declare ptr @lml_utf8_to_utf16_alloc(ptr, i32) nounwind

; std.http checks the signed length and embedded NULs before calling.
; A null header pointer means no headers, never a failed conversion.
define internal ptr @__minst_http_wide(%MinstStr %s) nounwind {
entry:
  %data = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %n = trunc i64 %len to i32
  %raw = call ptr @lml_utf8_to_utf16_alloc(ptr %data, i32 %n)
  %wide = call ptr @__minst_require_memory(ptr %raw)
  ret ptr %wide
}

@.str_http_err = private unnamed_addr constant [20 x i8] c"http request failed\00"
define internal { i8, %MinstList, %MinstStr } @__minst_http_request(%MinstStr %method, %MinstStr %host, i16 %port, i1 %secure, %MinstStr %target, %MinstStr %headers, %MinstList %body, i32 %timeout_ms, ptr %out_status) nounwind {
entry:
  %sess = alloca { ptr }, align 8
  %out_buf = alloca %struct.LmlByteBuf, align 8
  %out_err = alloca i32, align 4
  store i32 0, ptr %out_err
  store i32 0, ptr %out_status
  %mw = call ptr @__minst_http_wide(%MinstStr %method)
  %hw = call ptr @__minst_http_wide(%MinstStr %host)
  %tw = call ptr @__minst_http_wide(%MinstStr %target)
  %header_len = extractvalue %MinstStr %headers, 1
  %has_hdr = icmp ne i64 %header_len, 0
  br i1 %has_hdr, label %conv_hdr, label %do_req
conv_hdr:
  %hdw_a = call ptr @__minst_http_wide(%MinstStr %headers)
  br label %do_req
do_req:
  %hdw = phi ptr [ %hdw_a, %conv_hdr ], [ null, %entry ]
  call void @lml_http_session_init(ptr %sess)
  call void @lml_buf_init(ptr %out_buf)
  %bp = extractvalue %MinstList %body, 0
  %bl64 = extractvalue %MinstList %body, 1
  %bl = trunc i64 %bl64 to i32
  %sec32 = zext i1 %secure to i32
  %rc = call i32 @lml_http_request_w(ptr %sess, ptr null, ptr %mw, ptr %hw, i16 %port, i32 %sec32, ptr %tw, ptr %hdw, ptr %bp, i32 %bl, i32 %timeout_ms, ptr %out_buf, ptr %out_status, ptr %out_err)
  call void @lml_free(ptr %mw)
  call void @lml_free(ptr %hw)
  call void @lml_free(ptr %tw)
  call void @lml_free(ptr %hdw)
  call void @lml_http_session_close(ptr %sess)
  %ok = icmp ne i32 %rc, 0
  br i1 %ok, label %copy_ok, label %ret_err
copy_ok:
  %bp_ptr = getelementptr %struct.LmlByteBuf, ptr %out_buf, i32 0, i32 0
  %bl_ptr = getelementptr %struct.LmlByteBuf, ptr %out_buf, i32 0, i32 1
  %bdata = load ptr, ptr %bp_ptr
  %blen32 = load i32, ptr %bl_ptr
  %blen = sext i32 %blen32 to i64
  %nonempty = icmp sgt i64 %blen, 0
  br i1 %nonempty, label %alloc_copy, label %empty_ok
alloc_copy:
  %dst = call ptr @__minst_alloc(i64 %blen)
  call ptr @minst.copy(ptr %dst, ptr %bdata, i64 %blen)
  call void @lml_buf_free(ptr %out_buf)
  %l0 = insertvalue %MinstList zeroinitializer, ptr %dst, 0
  %l1 = insertvalue %MinstList %l0, i64 %blen, 1
  %l2 = insertvalue %MinstList %l1, i64 %blen, 2
  %r0 = insertvalue { i8, %MinstList, %MinstStr } zeroinitializer, i8 0, 0
  %r1 = insertvalue { i8, %MinstList, %MinstStr } %r0, %MinstList %l2, 1
  ret { i8, %MinstList, %MinstStr } %r1
empty_ok:
  call void @lml_buf_free(ptr %out_buf)
  %re0 = insertvalue { i8, %MinstList, %MinstStr } zeroinitializer, i8 0, 0
  ret { i8, %MinstList, %MinstStr } %re0
ret_err:
  call void @lml_buf_free(ptr %out_buf)
  %es0 = insertvalue %MinstStr zeroinitializer, ptr @.str_http_err, 0
  %es1 = insertvalue %MinstStr %es0, i64 19, 1
  %e0 = insertvalue { i8, %MinstList, %MinstStr } zeroinitializer, i8 1, 0
  %e1 = insertvalue { i8, %MinstList, %MinstStr } %e0, %MinstStr %es1, 2
  ret { i8, %MinstList, %MinstStr } %e1
}
