declare i32 @lml_inflate_raw(ptr, i64, ptr, i64, ptr) nounwind
declare i32 @lml_zlib_decompress(ptr, i64, ptr, i64, ptr) nounwind
declare i64 @llvm.umin.i64(i64, i64)
declare i64 @llvm.umax.i64(i64, i64)

declare i32 @lml_crc32(ptr, i64, i32) nounwind
declare i32 @lml_adler32(ptr, i64) nounwind
declare i32 @lml_deflate_raw(ptr, i64, ptr, i64, ptr) nounwind
declare i32 @lml_zlib_compress(ptr, i64, ptr, i64, ptr) nounwind
declare i32 @lml_gzip_decompress_alloc(ptr, i64, ptr, ptr) nounwind

@.encode_error = private unnamed_addr constant [19 x i8] c"compression failed\00"
@.gunzip_error = private unnamed_addr constant [26 x i8] c"gzip decompression failed\00"
@.gzip_header = private unnamed_addr constant [10 x i8] c"\1F\8B\08\00\00\00\00\00\00\FF"

; An empty list may have no storage. Text always has a non-null sentinel.
define internal ptr @__minst_compress_data(%MinstList %data) nounwind {
entry:
  %p = extractvalue %MinstList %data, 0
  %null = icmp eq ptr %p, null
  %src = select i1 %null, ptr @.str_empty, ptr %p
  ret ptr %src
}

define internal i32 @__minst_crc32(%MinstList %data) nounwind {
entry:
  %src = call ptr @__minst_compress_data(%MinstList %data)
  %n = extractvalue %MinstList %data, 1
  %crc = call i32 @lml_crc32(ptr %src, i64 %n, i32 0)
  ret i32 %crc
}

define internal i32 @__minst_crc32_text(%MinstStr %s) nounwind {
entry:
  %src = extractvalue %MinstStr %s, 0
  %n = extractvalue %MinstStr %s, 1
  %crc = call i32 @lml_crc32(ptr %src, i64 %n, i32 0)
  ret i32 %crc
}

define internal i32 @__minst_adler32(%MinstList %data) nounwind {
entry:
  %src = call ptr @__minst_compress_data(%MinstList %data)
  %n = extractvalue %MinstList %data, 1
  %adler = call i32 @lml_adler32(ptr %src, i64 %n)
  ret i32 %adler
}

define internal i32 @__minst_adler32_text(%MinstStr %s) nounwind {
entry:
  %src = extractvalue %MinstStr %s, 0
  %n = extractvalue %MinstStr %s, 1
  %adler = call i32 @lml_adler32(ptr %src, i64 %n)
  ret i32 %adler
}

define internal { i8, %MinstList, %MinstStr } @__minst_compress_ok(ptr %p, i64 %len, i64 %cap) nounwind {
entry:
  %l0 = insertvalue %MinstList zeroinitializer, ptr %p, 0
  %l1 = insertvalue %MinstList %l0, i64 %len, 1
  %list = insertvalue %MinstList %l1, i64 %cap, 2
  %result = insertvalue { i8, %MinstList, %MinstStr } zeroinitializer, %MinstList %list, 1
  ret { i8, %MinstList, %MinstStr } %result
}

define internal { i8, %MinstList, %MinstStr } @__minst_encode(%MinstList %data, i8 %format) nounwind {
entry:
  %src = call ptr @__minst_compress_data(%MinstList %data)
  %n = extractvalue %MinstList %data, 1
  %result = call { i8, %MinstList, %MinstStr } @__minst_encode_range(ptr %src, i64 %n, i8 %format)
  ret { i8, %MinstList, %MinstStr } %result
}

define internal { i8, %MinstList, %MinstStr } @__minst_encode_text(%MinstStr %s, i8 %format) nounwind {
entry:
  %src = extractvalue %MinstStr %s, 0
  %n = extractvalue %MinstStr %s, 1
  %result = call { i8, %MinstList, %MinstStr } @__minst_encode_range(ptr %src, i64 %n, i8 %format)
  ret { i8, %MinstList, %MinstStr } %result
}

; RAW = 0, ZLIB = 1, GZIP = 2. Leave room for the ten-byte gzip header and
; eight-byte trailer around the raw payload in the final allocation.
define internal { i8, %MinstList, %MinstStr } @__minst_encode_range(ptr %src, i64 %n, i8 %format) nounwind {
entry:
  %out = alloca i64, align 8
  %zlib = icmp eq i8 %format, 1
  %gzip = icmp eq i8 %format, 2
  %encode = select i1 %zlib, ptr @lml_zlib_compress, ptr @lml_deflate_raw
  %offset = select i1 %gzip, i64 10, i64 0
  %frame = select i1 %gzip, i64 18, i64 0
  ; Covers the stored-block fallback plus the zlib wrapper.
  %extra = lshr i64 %n, 10
  %sum = call i64 @__minst_size_add(i64 %n, i64 %extra)
  %room = call i64 @__minst_size_add(i64 %sum, i64 128)
  %cap = call i64 @__minst_size_add(i64 %room, i64 %frame)
  %dst = call ptr @__minst_try_alloc(i64 %cap)
  %oom = icmp eq ptr %dst, null
  br i1 %oom, label %error, label %write
write:
  %body = getelementptr i8, ptr %dst, i64 %offset
  %rc = call i32 %encode(ptr %src, i64 %n, ptr %body, i64 %room, ptr %out)
  %ok = icmp ne i32 %rc, 0
  br i1 %ok, label %encoded, label %release
encoded:
  %bytes = load i64, ptr %out, align 8
  %len = add nuw i64 %bytes, %frame
  br i1 %gzip, label %wrap, label %finish
wrap:
  call ptr @minst.copy(ptr %dst, ptr @.gzip_header, i64 10)
  %crc = call i32 @lml_crc32(ptr %src, i64 %n, i32 0)
  %isize = trunc i64 %n to i32
  %tail = getelementptr i8, ptr %body, i64 %bytes
  %size = getelementptr i8, ptr %tail, i64 4
  ; All supported targets are little endian. The payload can end at any byte.
  store i32 %crc, ptr %tail, align 1
  store i32 %isize, ptr %size, align 1
  br label %finish
finish:
  ; Avoid keeping an input-sized allocation for highly compressed results.
  %large = icmp ugt i64 %cap, 4096
  %half = lshr i64 %cap, 1
  %sparse = icmp ult i64 %len, %half
  %shrink = and i1 %large, %sparse
  br i1 %shrink, label %compact, label %keep
compact:
  %small = call ptr @__minst_try_alloc(i64 %len)
  %missing = icmp eq ptr %small, null
  br i1 %missing, label %keep, label %copy
copy:
  call ptr @minst.copy(ptr %small, ptr %dst, i64 %len)
  call void @__minst_free(ptr %dst)
  %packed = call { i8, %MinstList, %MinstStr } @__minst_compress_ok(ptr %small, i64 %len, i64 %len)
  ret { i8, %MinstList, %MinstStr } %packed
keep:
  %result = call { i8, %MinstList, %MinstStr } @__minst_compress_ok(ptr %dst, i64 %len, i64 %cap)
  ret { i8, %MinstList, %MinstStr } %result
release:
  call void @__minst_free(ptr %dst)
  br label %error
error:
  ret { i8, %MinstList, %MinstStr } { i8 1, %MinstList zeroinitializer, %MinstStr { ptr @.encode_error, i64 18, i64 0 } }
}

define internal { i8, %MinstList, %MinstStr } @__minst_gunzip(%MinstList %data) nounwind {
entry:
  %buffer = alloca ptr, align 8
  %out = alloca i64, align 8
  %src = call ptr @__minst_compress_data(%MinstList %data)
  %n = extractvalue %MinstList %data, 1
  %rc = call i32 @lml_gzip_decompress_alloc(ptr %src, i64 %n, ptr %buffer, ptr %out)
  %ok = icmp ne i32 %rc, 0
  br i1 %ok, label %decoded, label %error
decoded:
  %p = load ptr, ptr %buffer, align 8
  %len = load i64, ptr %out, align 8
  %empty = icmp eq i64 %len, 0
  br i1 %empty, label %release, label %adopt
release:
  call void @lml_free(ptr %p)
  ret { i8, %MinstList, %MinstStr } zeroinitializer
adopt:
  call void @__minst_track_ext_alloc(ptr %p, i64 %len)
  %result = call { i8, %MinstList, %MinstStr } @__minst_compress_ok(ptr %p, i64 %len, i64 %len)
  ret { i8, %MinstList, %MinstStr } %result
error:
  ret { i8, %MinstList, %MinstStr } { i8 1, %MinstList zeroinitializer, %MinstStr { ptr @.gunzip_error, i64 25, i64 0 } }
}

@.inflate_error = private unnamed_addr constant [21 x i8] c"decompression failed\00"

; Both codecs return zero for either a short output buffer or a bad stream.
; A DEFLATE match emits at most 258 bytes for at least two bits. Bound retries
; by 1032 bytes per input byte and the same 256 MiB limit as lml gzip.
define internal { i8, %MinstList, %MinstStr } @__minst_inflate(%MinstList %src, i1 %zlib) nounwind {
entry:
  %out_len = alloca i64, align 8
  %p = extractvalue %MinstList %src, 0
  %n = extractvalue %MinstList %src, 1
  %empty = icmp eq i64 %n, 0
  %base = call i64 @llvm.umin.i64(i64 %n, i64 268435456)
  %estimate = mul nuw i64 %base, 1032
  %limit = call i64 @llvm.umin.i64(i64 %estimate, i64 268435456)
  %initial = call i64 @llvm.umax.i64(i64 %base, i64 256)
  %decode = select i1 %zlib, ptr @lml_zlib_decompress, ptr @lml_inflate_raw
  br i1 %empty, label %error, label %allocate
allocate:
  %cap = phi i64 [ %initial, %entry ], [ %next, %retry ]
  %dst = call ptr @__minst_try_alloc(i64 %cap)
  %oom = icmp eq ptr %dst, null
  br i1 %oom, label %error, label %attempt
attempt:
  %rc = call i32 %decode(ptr %p, i64 %n, ptr %dst, i64 %cap, ptr %out_len)
  %ok = icmp ne i32 %rc, 0
  br i1 %ok, label %done, label %retry
retry:
  call void @__minst_free(ptr %dst)
  %full = icmp eq i64 %cap, %limit
  %twice = shl nuw i64 %cap, 1
  %next = call i64 @llvm.umin.i64(i64 %twice, i64 %limit)
  br i1 %full, label %error, label %allocate
done:
  %len = load i64, ptr %out_len, align 8
  %zero = icmp eq i64 %len, 0
  br i1 %zero, label %release, label %keep
release:
  call void @__minst_free(ptr %dst)
  ret { i8, %MinstList, %MinstStr } zeroinitializer
keep:
  %result = call { i8, %MinstList, %MinstStr } @__minst_compress_ok(ptr %dst, i64 %len, i64 %cap)
  ret { i8, %MinstList, %MinstStr } %result
error:
  ret { i8, %MinstList, %MinstStr } { i8 1, %MinstList zeroinitializer, %MinstStr { ptr @.inflate_error, i64 20, i64 0 } }
}
