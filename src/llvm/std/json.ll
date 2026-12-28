declare i32 @lml_json_obj_get_raw(ptr, i32, ptr, ptr, ptr) nounwind
declare i32 @lml_json_append_escaped_string(ptr, ptr, i32) nounwind

; At most six bytes per input byte, two quotes and the trailing NUL must
; fit in one signed lml buffer. std.json sends smaller, scalar-aligned spans.
define internal %MinstStr @__minst_json_escape_part(%MinstStr %s, i64 %start, i64 %end) nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  %view = call { ptr, i64 } @__minst_byte_view(%MinstStr %s, i64 %start, i64 %end)
  %len = extractvalue { ptr, i64 } %view, 1
  %fits = icmp ule i64 %len, 357913940
  br i1 %fits, label %escape, label %fail
escape:
  %p = extractvalue { ptr, i64 } %view, 0
  %n = trunc i64 %len to i32
  %rc = call i32 @lml_json_append_escaped_string(ptr %buf, ptr %p, i32 %n)
  %ok = icmp eq i32 %rc, 1
  br i1 %ok, label %done, label %fail
fail:
  call void @lml_buf_free(ptr %buf)
  call void @__minst_allocation_failure()
  unreachable
done:
  %out = call %MinstStr @__minst_buf_to_str(ptr %buf)
  ret %MinstStr %out
}

define internal i64 @__minst_json_f64_bits(double %x) nounwind memory(none) {
entry:
  %bits = bitcast double %x to i64
  ret i64 %bits
}

define internal { i8, %MinstStr } @__minst_json_get_raw(%MinstStr %text, %MinstStr %key) nounwind {
entry:
  %out = alloca ptr, align 8
  %size = alloca i32, align 4
  %p = extractvalue %MinstStr %text, 0
  %n = extractvalue %MinstStr %text, 1
  %k = extractvalue %MinstStr %key, 0
  %len = trunc i64 %n to i32
  %rc = call i32 @lml_json_obj_get_raw(ptr %p, i32 %len, ptr %k, ptr %out, ptr %size)
  %found = icmp ne i32 %rc, 0
  br i1 %found, label %copy, label %missing
copy:
  ; The library returns a borrowed non-sentinel slice. Own it before text drops.
  %data = load ptr, ptr %out, align 8
  %count = load i32, ptr %size, align 4
  %start = ptrtoaddr ptr %data to i64
  %base = ptrtoaddr ptr %p to i64
  %lo = sub i64 %start, %base
  %w = zext i32 %count to i64
  %hi = add i64 %lo, %w
  %s = call %MinstStr @__minst_str_slice(%MinstStr %text, i64 %lo, i64 %hi)
  %tag = insertvalue { i8, %MinstStr } zeroinitializer, i8 1, 0
  %res = insertvalue { i8, %MinstStr } %tag, %MinstStr %s, 1
  ret { i8, %MinstStr } %res
missing:
  ret { i8, %MinstStr } zeroinitializer
}
