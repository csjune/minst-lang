use super::LlvmCodegen;

impl<'a> LlvmCodegen<'a> {
    // The private extern signatures in the embedded std modules type-check like
    // any other FFI. Their definitions bridge Minst aggregates to the lml ABI.
    pub(super) fn add_std_adapters(&mut self, loaded: &crate::module::LoadedProgram) {
        self.register_embedded(Self::runtime_prefix());
        // io validates external buffers even without an explicit str import.
        if !loaded.modules.iter().any(|m| m.id == "std.str")
            && loaded.modules.iter().any(|m| m.id == "std.io")
        {
            let ir = include_str!("std/str.ll");
            self.register_embedded(ir);
            self.functions_ir.push(ir.to_string());
        }
        for module in &loaded.modules {
            let ir = match module.id.as_str() {
                "std.compress" => include_str!("std/compress.ll"),
                "std.env" => include_str!("std/env.ll"),
                "std.fs" => include_str!("std/fs.ll"),
                "std.io" => include_str!("std/io.ll"),
                "std.net" => include_str!("std/net.ll"),
                "std.http" => include_str!("std/http.ll"),
                "std.http1" => include_str!("std/http1.ll"),
                "std.process" => include_str!("std/process.ll"),
                "std.json" => include_str!("std/json.ll"),
                "std.str" => include_str!("std/str.ll"),
                "std.gfx" => include_str!("std/gfx.ll"),
                "std.hex" => include_str!("std/hex.ll"),
                "std.bitmap" => include_str!("std/bitmap.ll"),
                "std.audio" => include_str!("std/audio.ll"),
                "std.window" => include_str!("std/window.ll"),
                _ => continue,
            };
            for item in &module.program.items {
                if let crate::ast::Item::ExternFn(f) = item
                    && f.name.starts_with("__minst_")
                {
                    self.emitted_helpers.insert(f.name.clone());
                }
            }
            self.register_embedded(ir);
            self.functions_ir.push(ir.to_string());
        }
    }

    fn runtime_prefix() -> &'static str {
        r#"%MinstStr = type { ptr, i64, i64 }
%MinstList = type { ptr, i64, i64 }
%MinstMap = type { ptr, i64, i64, i64, ptr, i64, i64 }
%struct.LmlByteBuf = type { ptr, i32, i32 }

declare ptr @lml_alloc(i64)
declare ptr @lml_realloc(ptr, i64)
declare void @lml_free(ptr)
declare ptr @memcpy(ptr, ptr, i64)
declare ptr @memset(ptr, i32, i64)
declare void @lml_stdout_write(ptr, i32)
declare void @lml_stderr_write(ptr, i32)
declare void @lml_exit(i32)
declare i32 @lml_os_pid()
declare i64 @lml_mix_bits(i64)
declare void @lml_buf_init(ptr)
declare void @lml_buf_free(ptr)
declare i32 @lml_buf_push_u8(ptr, i8)
declare i32 @lml_buf_push_bytes(ptr, ptr, i32)
declare i32 @lml_buf_push_cstr(ptr, ptr)
declare void @lml_fmt_i64(ptr, i64)
declare void @lml_fmt_u64(ptr, i64)
declare void @lml_fmt_f64_general(ptr, double, i32)
declare i32 @lml_parse_f32(ptr, ptr, ptr)
declare i32 @lml_parse_f64_slice(ptr, i64, ptr, ptr)
declare i1 @llvm.is.fpclass.f32(float, i32 immarg)
declare i1 @llvm.is.fpclass.f64(double, i32 immarg)
declare i64 @lml_strnlen(ptr, i64)
declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64)

@__minst_live_allocs = internal global i64 0, align 8
@__minst_hash_seed = internal global i64 0, align 8
@.str_nl = private unnamed_addr constant [2 x i8] c"\0A\00"
@.str_empty = private unnamed_addr constant [1 x i8] c"\00"
@.fmt_true = private unnamed_addr constant [5 x i8] c"true\00"
@.fmt_false = private unnamed_addr constant [6 x i8] c"false\00"
@.msg_assert = private unnamed_addr constant [32 x i8] c"minst assertion failed at line \00"
@.msg_bounds_a = private unnamed_addr constant [28 x i8] c"minst index out of bounds (\00"
@.msg_bounds_b = private unnamed_addr constant [5 x i8] c" >= \00"
@.msg_bounds_c = private unnamed_addr constant [3 x i8] c")\0A\00"
@.err_parse_int = private unnamed_addr constant [16 x i8] c"invalid integer\00"
@.err_parse_uint = private unnamed_addr constant [25 x i8] c"invalid unsigned integer\00"
@.err_parse_float = private unnamed_addr constant [14 x i8] c"invalid float\00"
@.err_parse_bool = private unnamed_addr constant [13 x i8] c"invalid bool\00"
@.err_parse_range = private unnamed_addr constant [21 x i8] c"integer out of range\00"

define internal void @__minst_allocation_failure() noreturn nounwind {
entry:
  call void @lml_exit(i32 71)
  unreachable
}

define internal i64 @__minst_size_add(i64 %a, i64 %b) nounwind {
entry:
  %pair = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %a, i64 %b)
  %size = extractvalue { i64, i1 } %pair, 0
  %overflow = extractvalue { i64, i1 } %pair, 1
  %negative = icmp slt i64 %size, 0
  %bad = or i1 %overflow, %negative
  br i1 %bad, label %fail, label %done
fail:
  call void @__minst_allocation_failure()
  unreachable
done:
  ret i64 %size
}

define internal i64 @__minst_size_mul(i64 %a, i64 %b) nounwind {
entry:
  %pair = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %a, i64 %b)
  %size = extractvalue { i64, i1 } %pair, 0
  %overflow = extractvalue { i64, i1 } %pair, 1
  %negative = icmp slt i64 %size, 0
  %bad = or i1 %overflow, %negative
  br i1 %bad, label %fail, label %done
fail:
  call void @__minst_allocation_failure()
  unreachable
done:
  ret i64 %size
}

define ptr @__minst_try_alloc(i64 %n) nounwind {
entry:
  %bad = icmp slt i64 %n, 0
  br i1 %bad, label %reject, label %alloc
reject:
  ret ptr null
alloc:
  %p = call ptr @lml_alloc(i64 %n)
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %inc, label %done
inc:
"#
    }

    pub(super) fn emit_runtime_preamble(&self) -> String {
        let mut ir = Self::runtime_prefix().to_string();
        if self.test_stats {
            ir.push_str("  call void @test.allocated(i64 %n)\n");
        }
        if self.memory_check {
            ir.push_str(
                r#"  call ptr @mc.register(ptr %p, i64 %n, ptr null)
"#,
            );
        }
        ir.push_str(
            r#"  %c = atomicrmw add ptr @__minst_live_allocs, i64 1 monotonic
  br label %done
done:
  ret ptr %p
}

define internal ptr @__minst_require_memory(ptr %p) nounwind {
entry:
  %missing = icmp eq ptr %p, null
  br i1 %missing, label %fail, label %done
fail:
  call void @__minst_allocation_failure()
  unreachable
done:
  ret ptr %p
}

define ptr @__minst_alloc(i64 %n) nounwind {
entry:
  %p = call ptr @__minst_try_alloc(i64 %n)
  %valid = call ptr @__minst_require_memory(ptr %p)
  ret ptr %valid
}

define ptr @__minst_realloc(ptr %old, i64 %n) nounwind {
entry:
  %size = call i64 @__minst_size_add(i64 %n, i64 0)
"#,
        );
        // mc.realloc obtains its new block through __minst_alloc. Its own
        // quarantine copy is deliberately outside the compiler copy counter.
        if self.memory_check {
            ir.push_str(
                r#"  %new = call ptr @mc.realloc(ptr %old, i64 %size)
  ret ptr %new
"#,
            );
        } else {
            ir.push_str(
                r#"  %was_null = icmp eq ptr %old, null
  %p = call ptr @lml_realloc(ptr %old, i64 %size)
  %valid = call ptr @__minst_require_memory(ptr %p)
"#,
            );
            if self.test_stats {
                ir.push_str("  call void @test.allocated(i64 %size)\n");
            }
            ir.push_str(
                r#"  br i1 %was_null, label %inc, label %done
inc:
  %c = atomicrmw add ptr @__minst_live_allocs, i64 1 monotonic
  br label %done
done:
  ret ptr %valid
"#,
            );
        }
        ir.push_str(
            r#"}

define void @__minst_free(ptr %p) nounwind {
entry:
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %dec, label %done
dec:
  %c = atomicrmw sub ptr @__minst_live_allocs, i64 1 monotonic
"#,
        );
        if self.memory_check {
            ir.push_str(
                r#"  call i64 @mc.check(ptr %p, ptr @mc.msg.free, i1 false, i1 true)
"#,
            );
        } else {
            ir.push_str(
                r#"  call void @lml_free(ptr %p)
"#,
            );
        }
        ir.push_str(
            r#"  br label %done
done:
  ret void
}

define internal ptr @minst.copy(ptr %dst, ptr %src, i64 %n) alwaysinline nounwind {
entry:
"#,
        );
        if self.test_stats {
            ir.push_str("  call void @test.copied(i64 %n)\n");
        }
        ir.push_str(
            r#"  %out = call ptr @memcpy(ptr %dst, ptr %src, i64 %n)
  ret ptr %out
}

define internal i64 @__minst_get_hash_seed() nounwind {
entry:
  %stack_var = alloca i64, align 8
  %cur = load atomic i64, ptr @__minst_hash_seed acquire, align 8
  %ready = icmp ne i64 %cur, 0
  br i1 %ready, label %done, label %init
init:
  %g_addr = ptrtoint ptr @__minst_hash_seed to i64
  %s_addr = ptrtoint ptr %stack_var to i64
  %pid32 = call i32 @lml_os_pid()
  %pid64 = zext i32 %pid32 to i64
  %m0 = call i64 @lml_mix_bits(i64 %g_addr)
  %x1 = xor i64 %m0, %s_addr
  %m1 = call i64 @lml_mix_bits(i64 %x1)
  %x2 = xor i64 %m1, %pid64
  %m2 = call i64 @lml_mix_bits(i64 %x2)
  %cand = or i64 %m2, 1
  %res = cmpxchg ptr @__minst_hash_seed, i64 0, i64 %cand acq_rel acquire, align 8
  %prev = extractvalue { i64, i1 } %res, 0
  %won = extractvalue { i64, i1 } %res, 1
  %chosen = select i1 %won, i64 %cand, i64 %prev
  ret i64 %chosen
done:
  ret i64 %cur
}

define i64 @__minst_hash_u64(i64 %v) nounwind {
entry:
  %seed = call i64 @__minst_get_hash_seed()
  %vs = xor i64 %v, %seed
  %x0 = add i64 %vs, -7046029254386353131
  %s1 = lshr i64 %x0, 30
  %x1 = xor i64 %x0, %s1
  %m1 = mul i64 %x1, -4658895280553007687
  %s2 = lshr i64 %m1, 27
  %x2 = xor i64 %m1, %s2
  %m2 = mul i64 %x2, -7723592293110705685
  %s3 = lshr i64 %m2, 31
  %r = xor i64 %m2, %s3
  ret i64 %r
}

define i64 @__minst_hash_mix(i64 %h, i64 %v) nounwind {
entry:
  %hv = call i64 @__minst_hash_u64(i64 %v)
  %x = xor i64 %h, %hv
  %m = mul i64 %x, -7046029254386353131
  %s = lshr i64 %m, 33
  %r = xor i64 %m, %s
  ret i64 %r
}

define void @__minst_track_ext_alloc(ptr %p, i64 %n) nounwind {
entry:
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %inc, label %done
inc:
"#,
        );
        if self.test_stats {
            ir.push_str("  call void @test.allocated(i64 %n)\n");
        }
        if self.memory_check {
            ir.push_str("  call ptr @mc.register(ptr %p, i64 %n, ptr null)\n");
        }
        ir.push_str(
            r#"  %c = atomicrmw add ptr @__minst_live_allocs, i64 1 monotonic
  br label %done
done:
  ret void
}

define i64 @__minst_live_alloc_count() nounwind {
entry:
  %c = load atomic i64, ptr @__minst_live_allocs monotonic, align 8
  ret i64 %c
}

define void @__minst_str_drop(%MinstStr %s) nounwind {
entry:
  %cap = extractvalue %MinstStr %s, 2
  %owned = icmp sgt i64 %cap, 0
  br i1 %owned, label %do_free, label %done
do_free:
  %p = extractvalue %MinstStr %s, 0
  call void @__minst_free(ptr %p)
  br label %done
done:
  ret void
}

define %MinstStr @__minst_str_clone_if_owned(%MinstStr %s) nounwind {
entry:
  %cap = extractvalue %MinstStr %s, 2
  %owned = icmp sgt i64 %cap, 0
  br i1 %owned, label %do_clone, label %ret_static
do_clone:
  %c = call %MinstStr @__minst_str_clone(%MinstStr %s)
  ret %MinstStr %c
ret_static:
  ret %MinstStr %s
}

define i32 @__minst_memcmp(ptr %a, ptr %b, i64 %n) nounwind {
entry:
  br label %word_loop
word_loop:
  %wi = phi i64 [ 0, %entry ], [ %wnext, %word_step ]
  %rem = sub i64 %n, %wi
  %has8 = icmp uge i64 %rem, 8
  br i1 %has8, label %word_cmp, label %byte_loop
word_cmp:
  %wpa = getelementptr i8, ptr %a, i64 %wi
  %wpb = getelementptr i8, ptr %b, i64 %wi
  %wa = load i64, ptr %wpa, align 1
  %wb = load i64, ptr %wpb, align 1
  %weq = icmp eq i64 %wa, %wb
  br i1 %weq, label %word_step, label %byte_loop
word_step:
  %wnext = add i64 %wi, 8
  br label %word_loop
byte_loop:
  %i = phi i64 [ %wi, %word_loop ], [ %wi, %word_cmp ], [ %next, %step ]
  %done = icmp uge i64 %i, %n
  br i1 %done, label %ret_eq, label %cmp
cmp:
  %pa = getelementptr i8, ptr %a, i64 %i
  %pb = getelementptr i8, ptr %b, i64 %i
  %ca = load i8, ptr %pa, align 1
  %cb = load i8, ptr %pb, align 1
  %eq = icmp eq i8 %ca, %cb
  br i1 %eq, label %step, label %diff
step:
  %next = add i64 %i, 1
  br label %byte_loop
diff:
  %za = zext i8 %ca to i32
  %zb = zext i8 %cb to i32
  %d = sub i32 %za, %zb
  ret i32 %d
ret_eq:
  ret i32 0
}

; lml takes a signed i32 length. Each call must also be valid UTF-8 on
; its own, since the Windows console converts individual writes to UTF-16.
define internal void @__minst_write(%MinstStr %s, ptr %sink) nounwind {
entry:
  %p = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %empty = icmp eq i64 %len, 0
  br i1 %empty, label %done, label %chunk
chunk:
  %data = phi ptr [ %p, %entry ], [ %next, %write ]
  %left = phi i64 [ %len, %entry ], [ %rest, %write ]
  %large = icmp ugt i64 %left, 2147483647
  br i1 %large, label %boundary, label %write
boundary:
  %cut = phi i64 [ 2147483647, %chunk ], [ %prev, %boundary ]
  %at = getelementptr i8, ptr %data, i64 %cut
  %byte = load i8, ptr %at
  %bits = and i8 %byte, -64
  %continuation = icmp eq i8 %bits, -128
  %prev = sub i64 %cut, 1
  %can_shorten = icmp ugt i64 %cut, 1
  %split = and i1 %continuation, %can_shorten
  br i1 %split, label %boundary, label %write
write:
  %count = phi i64 [ %left, %chunk ], [ %cut, %boundary ]
  %n = trunc i64 %count to i32
  call void %sink(ptr %data, i32 %n)
  %next = getelementptr i8, ptr %data, i64 %count
  %rest = sub i64 %left, %count
  %more = icmp ne i64 %rest, 0
  br i1 %more, label %chunk, label %done
done:
  ret void
}

define void @__minst_print(%MinstStr %s) nounwind {
entry:
  call void @__minst_write(%MinstStr %s, ptr @lml_stdout_write)
  call void @lml_stdout_write(ptr @.str_nl, i32 1)
  ret void
}

define void @__minst_eprint(%MinstStr %s) nounwind {
entry:
  call void @__minst_write(%MinstStr %s, ptr @lml_stderr_write)
  call void @lml_stderr_write(ptr @.str_nl, i32 1)
  ret void
}

define void @__minst_assert_fail(i32 %line) nounwind {
entry:
  call void @minst.assert_message(i32 %line)
  call void @minst.assert_exit()
  unreachable
}

define internal void @minst.assert_message(i32 %line) nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  %r1 = call i32 @lml_buf_push_cstr(ptr %buf, ptr @.msg_assert)
  %line64 = sext i32 %line to i64
  call void @lml_fmt_i64(ptr %buf, i64 %line64)
  %r2 = call i32 @lml_buf_push_u8(ptr %buf, i8 10)
  %data = load ptr, ptr %buf, align 8
  %lp = getelementptr %struct.LmlByteBuf, ptr %buf, i32 0, i32 1
  %len32 = load i32, ptr %lp, align 4
  call void @lml_stderr_write(ptr %data, i32 %len32)
  call void @lml_buf_free(ptr %buf)
  ret void
}

define internal void @minst.assert_exit() noreturn nounwind {
entry:
"#,
        );
        if self.test_stats {
            ir.push_str("  call void @test.report()\n");
        }
        if self.test_sites.is_some() {
            ir.push_str("  store atomic i32 2, ptr @test.reporting release, align 4\n");
        }
        ir.push_str(
            r#"  call void @lml_exit(i32 1)
  unreachable
}

define void @__minst_bounds_fail(i64 %idx, i64 %len) nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  %r1 = call i32 @lml_buf_push_cstr(ptr %buf, ptr @.msg_bounds_a)
  call void @lml_fmt_i64(ptr %buf, i64 %idx)
  %r2 = call i32 @lml_buf_push_cstr(ptr %buf, ptr @.msg_bounds_b)
  call void @lml_fmt_i64(ptr %buf, i64 %len)
  %r3 = call i32 @lml_buf_push_cstr(ptr %buf, ptr @.msg_bounds_c)
  %data = load ptr, ptr %buf, align 8
  %lp = getelementptr %struct.LmlByteBuf, ptr %buf, i32 0, i32 1
  %len32 = load i32, ptr %lp, align 4
  call void @lml_stderr_write(ptr %data, i32 %len32)
  call void @lml_buf_free(ptr %buf)
  call void @lml_exit(i32 1)
  unreachable
}

; Appends a counted byte slice to an LmlByteBuf, aborting cleanly on overflow/OOM.
define internal void @__minst_buf_push_slice(ptr %buf, ptr %p, i64 %len) nounwind {
entry:
  %empty = icmp eq i64 %len, 0
  br i1 %empty, label %done, label %check_len
check_len:
  %too_big = icmp ugt i64 %len, 2147483647
  br i1 %too_big, label %fail, label %push
push:
  %len32 = trunc i64 %len to i32
  %ok = call i32 @lml_buf_push_bytes(ptr %buf, ptr %p, i32 %len32)
  %failed = icmp eq i32 %ok, 0
  br i1 %failed, label %fail, label %done
fail:
  call void @lml_buf_free(ptr %buf)
  call void @__minst_allocation_failure()
  unreachable
done:
  ret void
}

; Encodes a Unicode scalar value directly into an LmlByteBuf with zero heap intermediates.
define internal void @__minst_buf_push_char(ptr %buf, i32 %c) nounwind {
entry:
  %tmp = alloca [4 x i8], align 1
  %le7f = icmp ule i32 %c, 127
  br i1 %le7f, label %enc1, label %chk2
enc1:
  %b0_1 = trunc i32 %c to i8
  store i8 %b0_1, ptr %tmp, align 1
  call void @__minst_buf_push_slice(ptr %buf, ptr %tmp, i64 1)
  ret void
chk2:
  %le7ff = icmp ule i32 %c, 2047
  br i1 %le7ff, label %enc2, label %chk3
enc2:
  %t2_0 = lshr i32 %c, 6
  %t2_1 = or i32 %t2_0, 192
  %b2_0 = trunc i32 %t2_1 to i8
  %t2_2 = and i32 %c, 63
  %t2_3 = or i32 %t2_2, 128
  %b2_1 = trunc i32 %t2_3 to i8
  store i8 %b2_0, ptr %tmp, align 1
  %p2_1 = getelementptr i8, ptr %tmp, i64 1
  store i8 %b2_1, ptr %p2_1, align 1
  call void @__minst_buf_push_slice(ptr %buf, ptr %tmp, i64 2)
  ret void
chk3:
  %is_surr_lo = icmp uge i32 %c, 55296
  %is_surr_hi = icmp ule i32 %c, 57343
  %is_surr = and i1 %is_surr_lo, %is_surr_hi
  %gt_max = icmp ugt i32 %c, 1114111
  %invalid = or i1 %is_surr, %gt_max
  %cp = select i1 %invalid, i32 65533, i32 %c
  %leffff = icmp ule i32 %cp, 65535
  br i1 %leffff, label %enc3, label %enc4
enc3:
  %t3_0 = lshr i32 %cp, 12
  %t3_1 = or i32 %t3_0, 224
  %b3_0 = trunc i32 %t3_1 to i8
  %t3_2 = lshr i32 %cp, 6
  %t3_3 = and i32 %t3_2, 63
  %t3_4 = or i32 %t3_3, 128
  %b3_1 = trunc i32 %t3_4 to i8
  %t3_5 = and i32 %cp, 63
  %t3_6 = or i32 %t3_5, 128
  %b3_2 = trunc i32 %t3_6 to i8
  store i8 %b3_0, ptr %tmp, align 1
  %p3_1 = getelementptr i8, ptr %tmp, i64 1
  store i8 %b3_1, ptr %p3_1, align 1
  %p3_2 = getelementptr i8, ptr %tmp, i64 2
  store i8 %b3_2, ptr %p3_2, align 1
  call void @__minst_buf_push_slice(ptr %buf, ptr %tmp, i64 3)
  ret void
enc4:
  %t4_0 = lshr i32 %cp, 18
  %t4_1 = or i32 %t4_0, 240
  %b4_0 = trunc i32 %t4_1 to i8
  %t4_2 = lshr i32 %cp, 12
  %t4_3 = and i32 %t4_2, 63
  %t4_4 = or i32 %t4_3, 128
  %b4_1 = trunc i32 %t4_4 to i8
  %t4_5 = lshr i32 %cp, 6
  %t4_6 = and i32 %t4_5, 63
  %t4_7 = or i32 %t4_6, 128
  %b4_2 = trunc i32 %t4_7 to i8
  %t4_8 = and i32 %cp, 63
  %t4_9 = or i32 %t4_8, 128
  %b4_3 = trunc i32 %t4_9 to i8
  store i8 %b4_0, ptr %tmp, align 1
  %p4_1 = getelementptr i8, ptr %tmp, i64 1
  store i8 %b4_1, ptr %p4_1, align 1
  %p4_2 = getelementptr i8, ptr %tmp, i64 2
  store i8 %b4_2, ptr %p4_2, align 1
  %p4_3 = getelementptr i8, ptr %tmp, i64 3
  store i8 %b4_3, ptr %p4_3, align 1
  call void @__minst_buf_push_slice(ptr %buf, ptr %tmp, i64 4)
  ret void
}

; Finalizes an LmlByteBuf into an owned Zig-style [:0]const u8 %MinstStr (NUL sentinel at ptr[len]).
define %MinstStr @__minst_buf_to_str(ptr %buf) nounwind {
entry:
  %lp = getelementptr %struct.LmlByteBuf, ptr %buf, i32 0, i32 1
  %len32 = load i32, ptr %lp, align 4
  %ok = call i32 @lml_buf_push_u8(ptr %buf, i8 0)
  %data = load ptr, ptr %buf, align 8
  %failed = icmp eq i32 %ok, 0
  br i1 %failed, label %fail, label %ret_heap
fail:
  call void @lml_buf_free(ptr %buf)
  call void @__minst_allocation_failure()
  unreachable
ret_heap:
  %len64 = zext i32 %len32 to i64
  ; Appending the sentinel may have grown the allocation.
  %cp = getelementptr %struct.LmlByteBuf, ptr %buf, i32 0, i32 2
  %cap32 = load i32, ptr %cp, align 4
  %cap = zext i32 %cap32 to i64
  call void @__minst_track_ext_alloc(ptr %data, i64 %cap)
  %r0 = insertvalue %MinstStr zeroinitializer, ptr %data, 0
  %r1 = insertvalue %MinstStr %r0, i64 %len64, 1
  %r2 = insertvalue %MinstStr %r1, i64 %cap, 2
  ret %MinstStr %r2
}

; Convert synchronous lml buffer results without leaking partial output on failure.
define internal { i8, %MinstStr } @__minst_buf_option(i32 %rc, ptr %buf) nounwind {
entry:
  %ok = icmp eq i32 %rc, 1
  br i1 %ok, label %some, label %fail
fail:
  call void @lml_buf_free(ptr %buf)
  ret { i8, %MinstStr } zeroinitializer
some:
  %s = call %MinstStr @__minst_buf_to_str(ptr %buf)
  %tag = insertvalue { i8, %MinstStr } zeroinitializer, i8 1, 0
  %res = insertvalue { i8, %MinstStr } %tag, %MinstStr %s, 1
  ret { i8, %MinstStr } %res
}

define %MinstStr @__minst_fmt_i64(i64 %v) nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  call void @lml_fmt_i64(ptr %buf, i64 %v)
  %s = call %MinstStr @__minst_buf_to_str(ptr %buf)
  ret %MinstStr %s
}

define %MinstStr @__minst_fmt_u64(i64 %v) nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  call void @lml_fmt_u64(ptr %buf, i64 %v)
  %s = call %MinstStr @__minst_buf_to_str(ptr %buf)
  ret %MinstStr %s
}

define %MinstStr @__minst_fmt_f64(double %v) nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf, align 8
  call void @lml_buf_init(ptr %buf)
  call void @lml_fmt_f64_general(ptr %buf, double %v, i32 6)
  %s = call %MinstStr @__minst_buf_to_str(ptr %buf)
  ret %MinstStr %s
}

define %MinstStr @__minst_fmt_bool(i1 %v) nounwind {
entry:
  %p = select i1 %v, ptr @.fmt_true, ptr @.fmt_false
  %len = select i1 %v, i64 4, i64 5
  %r0 = insertvalue %MinstStr zeroinitializer, ptr %p, 0
  %r1 = insertvalue %MinstStr %r0, i64 %len, 1
  ret %MinstStr %r1
}

; Encodes Unicode scalar value %c into valid UTF-8 with trailing NUL sentinel.
define %MinstStr @__minst_fmt_char(i32 %c) nounwind {
entry:
  %buf = call ptr @__minst_alloc(i64 5)
  %le7f = icmp ule i32 %c, 127
  br i1 %le7f, label %enc1, label %chk2
enc1:
  %b0_1 = trunc i32 %c to i8
  store i8 %b0_1, ptr %buf
  %n1 = getelementptr i8, ptr %buf, i64 1
  store i8 0, ptr %n1
  %s1_0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %s1_1 = insertvalue %MinstStr %s1_0, i64 1, 1
  %s1_2 = insertvalue %MinstStr %s1_1, i64 5, 2
  ret %MinstStr %s1_2
chk2:
  %le7ff = icmp ule i32 %c, 2047
  br i1 %le7ff, label %enc2, label %chk3
enc2:
  %t2_0 = lshr i32 %c, 6
  %t2_1 = or i32 %t2_0, 192
  %b2_0 = trunc i32 %t2_1 to i8
  %t2_2 = and i32 %c, 63
  %t2_3 = or i32 %t2_2, 128
  %b2_1 = trunc i32 %t2_3 to i8
  store i8 %b2_0, ptr %buf
  %p2_1 = getelementptr i8, ptr %buf, i64 1
  store i8 %b2_1, ptr %p2_1
  %p2_2 = getelementptr i8, ptr %buf, i64 2
  store i8 0, ptr %p2_2
  %s2_0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %s2_1 = insertvalue %MinstStr %s2_0, i64 2, 1
  %s2_2 = insertvalue %MinstStr %s2_1, i64 5, 2
  ret %MinstStr %s2_2
chk3:
  %is_surr_lo = icmp uge i32 %c, 55296
  %is_surr_hi = icmp ule i32 %c, 57343
  %is_surr = and i1 %is_surr_lo, %is_surr_hi
  %gt_max = icmp ugt i32 %c, 1114111
  %invalid = or i1 %is_surr, %gt_max
  %cp = select i1 %invalid, i32 65533, i32 %c
  %leffff = icmp ule i32 %cp, 65535
  br i1 %leffff, label %enc3, label %enc4
enc3:
  %t3_0 = lshr i32 %cp, 12
  %t3_1 = or i32 %t3_0, 224
  %b3_0 = trunc i32 %t3_1 to i8
  %t3_2 = lshr i32 %cp, 6
  %t3_3 = and i32 %t3_2, 63
  %t3_4 = or i32 %t3_3, 128
  %b3_1 = trunc i32 %t3_4 to i8
  %t3_5 = and i32 %cp, 63
  %t3_6 = or i32 %t3_5, 128
  %b3_2 = trunc i32 %t3_6 to i8
  store i8 %b3_0, ptr %buf
  %p3_1 = getelementptr i8, ptr %buf, i64 1
  store i8 %b3_1, ptr %p3_1
  %p3_2 = getelementptr i8, ptr %buf, i64 2
  store i8 %b3_2, ptr %p3_2
  %p3_3 = getelementptr i8, ptr %buf, i64 3
  store i8 0, ptr %p3_3
  %s3_0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %s3_1 = insertvalue %MinstStr %s3_0, i64 3, 1
  %s3_2 = insertvalue %MinstStr %s3_1, i64 5, 2
  ret %MinstStr %s3_2
enc4:
  %t4_0 = lshr i32 %cp, 18
  %t4_1 = or i32 %t4_0, 240
  %b4_0 = trunc i32 %t4_1 to i8
  %t4_2 = lshr i32 %cp, 12
  %t4_3 = and i32 %t4_2, 63
  %t4_4 = or i32 %t4_3, 128
  %b4_1 = trunc i32 %t4_4 to i8
  %t4_5 = lshr i32 %cp, 6
  %t4_6 = and i32 %t4_5, 63
  %t4_7 = or i32 %t4_6, 128
  %b4_2 = trunc i32 %t4_7 to i8
  %t4_8 = and i32 %cp, 63
  %t4_9 = or i32 %t4_8, 128
  %b4_3 = trunc i32 %t4_9 to i8
  store i8 %b4_0, ptr %buf
  %p4_1 = getelementptr i8, ptr %buf, i64 1
  store i8 %b4_1, ptr %p4_1
  %p4_2 = getelementptr i8, ptr %buf, i64 2
  store i8 %b4_2, ptr %p4_2
  %p4_3 = getelementptr i8, ptr %buf, i64 3
  store i8 %b4_3, ptr %p4_3
  %p4_4 = getelementptr i8, ptr %buf, i64 4
  store i8 0, ptr %p4_4
  %s4_0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %s4_1 = insertvalue %MinstStr %s4_0, i64 4, 1
  %s4_2 = insertvalue %MinstStr %s4_1, i64 5, 2
  ret %MinstStr %s4_2
}

define %MinstStr @__minst_str_concat(%MinstStr %a, %MinstStr %b) nounwind {
entry:
  %ap = extractvalue %MinstStr %a, 0
  %al = extractvalue %MinstStr %a, 1
  %bp = extractvalue %MinstStr %b, 0
  %bl = extractvalue %MinstStr %b, 1
  %total = call i64 @__minst_size_add(i64 %al, i64 %bl)
  %alloc_sz = call i64 @__minst_size_add(i64 %total, i64 1)
  %buf = call ptr @__minst_alloc(i64 %alloc_sz)
  %al_pos = icmp sgt i64 %al, 0
  br i1 %al_pos, label %copy_a, label %check_b
copy_a:
  call ptr @minst.copy(ptr %buf, ptr %ap, i64 %al)
  br label %check_b
check_b:
  %bl_pos = icmp sgt i64 %bl, 0
  br i1 %bl_pos, label %copy_b, label %finish
copy_b:
  %dst_b = getelementptr i8, ptr %buf, i64 %al
  call ptr @minst.copy(ptr %dst_b, ptr %bp, i64 %bl)
  br label %finish
finish:
  %nul = getelementptr i8, ptr %buf, i64 %total
  store i8 0, ptr %nul
  %r0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %r1 = insertvalue %MinstStr %r0, i64 %total, 1
  %r2 = insertvalue %MinstStr %r1, i64 %alloc_sz, 2
  ret %MinstStr %r2
}

define i1 @__minst_str_eq(%MinstStr %a, %MinstStr %b) nounwind {
entry:
  %al = extractvalue %MinstStr %a, 1
  %bl = extractvalue %MinstStr %b, 1
  %same_len = icmp eq i64 %al, %bl
  br i1 %same_len, label %cmp_bytes, label %ret_false
cmp_bytes:
  %is_empty = icmp eq i64 %al, 0
  br i1 %is_empty, label %ret_true, label %do_memcmp
do_memcmp:
  %ap = extractvalue %MinstStr %a, 0
  %bp = extractvalue %MinstStr %b, 0
  %c = call i32 @__minst_memcmp(ptr %ap, ptr %bp, i64 %al)
  %eq = icmp eq i32 %c, 0
  ret i1 %eq
ret_true:
  ret i1 true
ret_false:
  ret i1 false
}

define i32 @__minst_str_cmp(%MinstStr %a, %MinstStr %b) nounwind {
entry:
  %ap = extractvalue %MinstStr %a, 0
  %al = extractvalue %MinstStr %a, 1
  %bp = extractvalue %MinstStr %b, 0
  %bl = extractvalue %MinstStr %b, 1
  %a_lt_b = icmp slt i64 %al, %bl
  %min_len = select i1 %a_lt_b, i64 %al, i64 %bl
  %nonempty = icmp sgt i64 %min_len, 0
  br i1 %nonempty, label %do_cmp, label %cmp_len
do_cmp:
  %c = call i32 @__minst_memcmp(ptr %ap, ptr %bp, i64 %min_len)
  %nz = icmp ne i32 %c, 0
  br i1 %nz, label %ret_c, label %cmp_len
ret_c:
  ret i32 %c
cmp_len:
  %lt = icmp slt i64 %al, %bl
  br i1 %lt, label %ret_neg, label %check_gt
ret_neg:
  ret i32 -1
check_gt:
  %gt = icmp sgt i64 %al, %bl
  %res = select i1 %gt, i32 1, i32 0
  ret i32 %res
}

define { i8, i64, %MinstStr } @__minst_parse_u64(%MinstStr %s) nounwind {
entry:
  %i_slot = alloca i64
  %acc_slot = alloca i64
  store i64 0, ptr %i_slot
  store i64 0, ptr %acc_slot
  %p = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %nonempty = icmp sgt i64 %len, 0
  br i1 %nonempty, label %check_sign, label %fail
check_sign:
  %c0 = load i8, ptr %p
  %is_plus = icmp eq i8 %c0, 43
  br i1 %is_plus, label %skip_plus, label %loop_cond
skip_plus:
  store i64 1, ptr %i_slot
  %has_digit = icmp sgt i64 %len, 1
  br i1 %has_digit, label %loop_cond, label %fail
loop_cond:
  %idx = load i64, ptr %i_slot
  %more = icmp slt i64 %idx, %len
  br i1 %more, label %loop_body, label %done
loop_body:
  %cp = getelementptr i8, ptr %p, i64 %idx
  %ch = load i8, ptr %cp
  %ge0 = icmp uge i8 %ch, 48
  %le9 = icmp ule i8 %ch, 57
  %is_dig = and i1 %ge0, %le9
  br i1 %is_dig, label %step, label %fail
step:
  %d8 = sub i8 %ch, 48
  %d64 = zext i8 %d8 to i64
  %acc = load i64, ptr %acc_slot
  %mres = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %acc, i64 10)
  %mval = extractvalue { i64, i1 } %mres, 0
  %movf = extractvalue { i64, i1 } %mres, 1
  br i1 %movf, label %fail, label %step_add
step_add:
  %ares = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %mval, i64 %d64)
  %aval = extractvalue { i64, i1 } %ares, 0
  %aovf = extractvalue { i64, i1 } %ares, 1
  br i1 %aovf, label %fail, label %step_next
step_next:
  store i64 %aval, ptr %acc_slot
  %nidx = add i64 %idx, 1
  store i64 %nidx, ptr %i_slot
  br label %loop_cond
done:
  %out = load i64, ptr %acc_slot
  %ok0 = insertvalue { i8, i64, %MinstStr } zeroinitializer, i8 0, 0
  %ok1 = insertvalue { i8, i64, %MinstStr } %ok0, i64 %out, 1
  ret { i8, i64, %MinstStr } %ok1
fail:
  %es0 = insertvalue %MinstStr zeroinitializer, ptr @.err_parse_uint, 0
  %es1 = insertvalue %MinstStr %es0, i64 24, 1
  %er0 = insertvalue { i8, i64, %MinstStr } zeroinitializer, i8 1, 0
  %er1 = insertvalue { i8, i64, %MinstStr } %er0, %MinstStr %es1, 2
  ret { i8, i64, %MinstStr } %er1
}

define { i8, i64, %MinstStr } @__minst_parse_i64(%MinstStr %s) nounwind {
entry:
  %p = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %value = call { i8, i64, %MinstStr } @__minst_parse_i64_bytes(ptr %p, i64 %len)
  ret { i8, i64, %MinstStr } %value
}

define internal { i8, i64, %MinstStr } @__minst_parse_i64_bytes(ptr %p, i64 %len) nounwind {
entry:
  %i_slot = alloca i64
  %acc_slot = alloca i64
  %neg_slot = alloca i1
  store i64 0, ptr %i_slot
  store i64 0, ptr %acc_slot
  store i1 false, ptr %neg_slot
  %nonempty = icmp sgt i64 %len, 0
  br i1 %nonempty, label %check_sign, label %fail
check_sign:
  %c0 = load i8, ptr %p
  %is_minus = icmp eq i8 %c0, 45
  br i1 %is_minus, label %set_neg, label %check_plus
set_neg:
  store i1 true, ptr %neg_slot
  store i64 1, ptr %i_slot
  %has_neg_dig = icmp sgt i64 %len, 1
  br i1 %has_neg_dig, label %loop_cond, label %fail
check_plus:
  %is_plus = icmp eq i8 %c0, 43
  br i1 %is_plus, label %skip_plus, label %loop_cond
skip_plus:
  store i64 1, ptr %i_slot
  %has_pos_dig = icmp sgt i64 %len, 1
  br i1 %has_pos_dig, label %loop_cond, label %fail
loop_cond:
  %idx = load i64, ptr %i_slot
  %more = icmp slt i64 %idx, %len
  br i1 %more, label %loop_body, label %done
loop_body:
  %cp = getelementptr i8, ptr %p, i64 %idx
  %ch = load i8, ptr %cp
  %ge0 = icmp uge i8 %ch, 48
  %le9 = icmp ule i8 %ch, 57
  %is_dig = and i1 %ge0, %le9
  br i1 %is_dig, label %step, label %fail
step:
  %d8 = sub i8 %ch, 48
  %d64 = zext i8 %d8 to i64
  %acc = load i64, ptr %acc_slot
  %mres = call { i64, i1 } @llvm.umul.with.overflow.i64(i64 %acc, i64 10)
  %mval = extractvalue { i64, i1 } %mres, 0
  %movf = extractvalue { i64, i1 } %mres, 1
  br i1 %movf, label %fail, label %step_add
step_add:
  %ares = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %mval, i64 %d64)
  %aval = extractvalue { i64, i1 } %ares, 0
  %aovf = extractvalue { i64, i1 } %ares, 1
  br i1 %aovf, label %fail, label %step_next
step_next:
  store i64 %aval, ptr %acc_slot
  %nidx = add i64 %idx, 1
  store i64 %nidx, ptr %i_slot
  br label %loop_cond
done:
  %mag = load i64, ptr %acc_slot
  %is_neg = load i1, ptr %neg_slot
  br i1 %is_neg, label %finish_neg, label %finish_pos
finish_neg:
  %neg_ok = icmp ule i64 %mag, -9223372036854775808
  br i1 %neg_ok, label %ret_neg, label %fail
ret_neg:
  %nval = sub i64 0, %mag
  %nok0 = insertvalue { i8, i64, %MinstStr } zeroinitializer, i8 0, 0
  %nok1 = insertvalue { i8, i64, %MinstStr } %nok0, i64 %nval, 1
  ret { i8, i64, %MinstStr } %nok1
finish_pos:
  %pos_ok = icmp ule i64 %mag, 9223372036854775807
  br i1 %pos_ok, label %ret_pos, label %fail
ret_pos:
  %pok0 = insertvalue { i8, i64, %MinstStr } zeroinitializer, i8 0, 0
  %pok1 = insertvalue { i8, i64, %MinstStr } %pok0, i64 %mag, 1
  ret { i8, i64, %MinstStr } %pok1
fail:
  %es0 = insertvalue %MinstStr zeroinitializer, ptr @.err_parse_int, 0
  %es1 = insertvalue %MinstStr %es0, i64 15, 1
  %er0 = insertvalue { i8, i64, %MinstStr } zeroinitializer, i8 1, 0
  %er1 = insertvalue { i8, i64, %MinstStr } %er0, %MinstStr %es1, 2
  ret { i8, i64, %MinstStr } %er1
}

; lml skips leading whitespace. Require a numeric prefix and consume every byte.
define internal i1 @__minst_float_prefix(ptr %p, i64 %len) nounwind {
entry:
  %nonempty = icmp sgt i64 %len, 0
  br i1 %nonempty, label %first, label %empty
first:
  %ch = load i8, ptr %p
  %digit = sub i8 %ch, 48
  %number = icmp ule i8 %digit, 9
  %minus = icmp eq i8 %ch, 45
  %plus = icmp eq i8 %ch, 43
  %dot = icmp eq i8 %ch, 46
  %sign = or i1 %minus, %plus
  %decimal = or i1 %number, %dot
  %valid = or i1 %sign, %decimal
  ret i1 %valid
empty:
  ret i1 false
}

; Only full sentinel-terminated strings reach the native binary32 parser.
; Reading as binary64 then truncating would round some inputs twice.
define { i8, float, %MinstStr } @__minst_parse_f32(%MinstStr %s) nounwind {
entry:
  %end_slot = alloca ptr
  %val_slot = alloca float
  %p = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %valid = call i1 @__minst_float_prefix(ptr %p, i64 %len)
  br i1 %valid, label %parse, label %fail
parse:
  %parsed = call i32 @lml_parse_f32(ptr %p, ptr %end_slot, ptr %val_slot)
  %ok = icmp ne i32 %parsed, 0
  br i1 %ok, label %check, label %fail
check:
  %endp = load ptr, ptr %end_slot
  %expected = getelementptr i8, ptr %p, i64 %len
  %complete = icmp eq ptr %endp, %expected
  %val = load float, ptr %val_slot
  ; 504 covers both signs of normal, subnormal and zero.
  %finite = call i1 @llvm.is.fpclass.f32(float %val, i32 504)
  %good = and i1 %complete, %finite
  br i1 %good, label %success, label %fail
success:
  %result = insertvalue { i8, float, %MinstStr } zeroinitializer, float %val, 1
  ret { i8, float, %MinstStr } %result
fail:
  ret { i8, float, %MinstStr } { i8 1, float 0x0000000000000000, %MinstStr { ptr @.err_parse_float, i64 13, i64 0 } }
}

define { i8, double, %MinstStr } @__minst_parse_f64(%MinstStr %s) nounwind {
entry:
  %p = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %value = call { i8, double, %MinstStr } @__minst_parse_f64_bytes(ptr %p, i64 %len)
  ret { i8, double, %MinstStr } %value
}

define internal { i8, double, %MinstStr } @__minst_parse_f64_bytes(ptr %p, i64 %len) nounwind {
entry:
  %end_slot = alloca ptr
  %val_slot = alloca double
  %valid = call i1 @__minst_float_prefix(ptr %p, i64 %len)
  br i1 %valid, label %parse, label %fail
parse:
  %parsed = call i32 @lml_parse_f64_slice(ptr %p, i64 %len, ptr %end_slot, ptr %val_slot)
  %ok = icmp ne i32 %parsed, 0
  br i1 %ok, label %check, label %fail
check:
  %endp = load ptr, ptr %end_slot
  %expected = getelementptr i8, ptr %p, i64 %len
  %complete = icmp eq ptr %endp, %expected
  %val = load double, ptr %val_slot
  %finite = call i1 @llvm.is.fpclass.f64(double %val, i32 504)
  %good = and i1 %complete, %finite
  br i1 %good, label %success, label %fail
success:
  %result = insertvalue { i8, double, %MinstStr } zeroinitializer, double %val, 1
  ret { i8, double, %MinstStr } %result
fail:
  ret { i8, double, %MinstStr } { i8 1, double 0x0000000000000000, %MinstStr { ptr @.err_parse_float, i64 13, i64 0 } }
}

define { i8, i1, %MinstStr } @__minst_parse_bool(%MinstStr %s) nounwind {
entry:
  %t0 = insertvalue %MinstStr zeroinitializer, ptr @.fmt_true, 0
  %t1 = insertvalue %MinstStr %t0, i64 4, 1
  %is_t = call i1 @__minst_str_eq(%MinstStr %s, %MinstStr %t1)
  br i1 %is_t, label %ret_true, label %check_false
ret_true:
  %rt0 = insertvalue { i8, i1, %MinstStr } zeroinitializer, i8 0, 0
  %rt1 = insertvalue { i8, i1, %MinstStr } %rt0, i1 true, 1
  ret { i8, i1, %MinstStr } %rt1
check_false:
  %f0 = insertvalue %MinstStr zeroinitializer, ptr @.fmt_false, 0
  %f1 = insertvalue %MinstStr %f0, i64 5, 1
  %is_f = call i1 @__minst_str_eq(%MinstStr %s, %MinstStr %f1)
  br i1 %is_f, label %ret_false, label %fail
ret_false:
  %rf0 = insertvalue { i8, i1, %MinstStr } zeroinitializer, i8 0, 0
  %rf1 = insertvalue { i8, i1, %MinstStr } %rf0, i1 false, 1
  ret { i8, i1, %MinstStr } %rf1
fail:
  %es0 = insertvalue %MinstStr zeroinitializer, ptr @.err_parse_bool, 0
  %es1 = insertvalue %MinstStr %es0, i64 12, 1
  %er0 = insertvalue { i8, i1, %MinstStr } zeroinitializer, i8 1, 0
  %er1 = insertvalue { i8, i1, %MinstStr } %er0, %MinstStr %es1, 2
  ret { i8, i1, %MinstStr } %er1
}

define %MinstStr @__minst_str_clone(%MinstStr %s) nounwind {
entry:
  %p = extractvalue %MinstStr %s, 0
  %len = extractvalue %MinstStr %s, 1
  %alloc_sz = call i64 @__minst_size_add(i64 %len, i64 1)
  %buf = call ptr @__minst_alloc(i64 %alloc_sz)
  %pos = icmp sgt i64 %len, 0
  br i1 %pos, label %copy, label %finish
copy:
  call ptr @minst.copy(ptr %buf, ptr %p, i64 %len)
  br label %finish
finish:
  %nul = getelementptr i8, ptr %buf, i64 %len
  store i8 0, ptr %nul
  %r0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %r1 = insertvalue %MinstStr %r0, i64 %len, 1
  %r2 = insertvalue %MinstStr %r1, i64 %alloc_sz, 2
  ret %MinstStr %r2
}

define %MinstStr @__minst_str_from_cstr_copy(ptr %cstr) nounwind {
entry:
  %is_null = icmp eq ptr %cstr, null
  br i1 %is_null, label %ret_empty, label %do_copy
ret_empty:
  %e0 = insertvalue %MinstStr zeroinitializer, ptr @.str_empty, 0
  %e1 = insertvalue %MinstStr %e0, i64 0, 1
  ret %MinstStr %e1
do_copy:
  %len = call i64 @lml_strnlen(ptr %cstr, i64 2147483647)
  %s0 = insertvalue %MinstStr zeroinitializer, ptr %cstr, 0
  %s1 = insertvalue %MinstStr %s0, i64 %len, 1
  %owned = call %MinstStr @__minst_str_clone(%MinstStr %s1)
  ret %MinstStr %owned
}

; Wraps a freshly lml_alloc'd NUL-terminated buffer with zero copy (Zig [:0]const u8).
define %MinstStr @__minst_str_from_owned_cstr(ptr %cstr) nounwind {
entry:
  %is_null = icmp eq ptr %cstr, null
  br i1 %is_null, label %ret_empty, label %do_wrap
ret_empty:
  %e0 = insertvalue %MinstStr zeroinitializer, ptr @.str_empty, 0
  %e1 = insertvalue %MinstStr %e0, i64 0, 1
  ret %MinstStr %e1
do_wrap:
  %len = call i64 @lml_strnlen(ptr %cstr, i64 2147483647)
  %cap = call i64 @__minst_size_add(i64 %len, i64 1)
  call void @__minst_track_ext_alloc(ptr %cstr, i64 %cap)
  %s0 = insertvalue %MinstStr zeroinitializer, ptr %cstr, 0
  %s1 = insertvalue %MinstStr %s0, i64 %len, 1
  %s2 = insertvalue %MinstStr %s1, i64 %cap, 2
  ret %MinstStr %s2
}

; Offsets are bytes. Valid str storage has a sentinel at len, so testing
; the byte just past the final scalar is valid even on an empty string.
define internal i1 @__minst_valid_range(%MinstStr %s, i64 %start, i64 %end) nounwind {
entry:
  %len = extractvalue %MinstStr %s, 1
  %ordered = icmp ule i64 %start, %end
  %within = icmp ule i64 %end, %len
  %ok = and i1 %ordered, %within
  br i1 %ok, label %edges, label %bad
edges:
  %p = extractvalue %MinstStr %s, 0
  %lo = getelementptr i8, ptr %p, i64 %start
  %hi = getelementptr i8, ptr %p, i64 %end
  %a = load i8, ptr %lo
  %b = load i8, ptr %hi
  %aa = and i8 %a, -64
  %bb = and i8 %b, -64
  %left = icmp ne i8 %aa, -128
  %right = icmp ne i8 %bb, -128
  %both = and i1 %left, %right
  ret i1 %both
bad:
  ret i1 false
}

; Never NUL-terminated by contract. A missing range maps to an empty
; counted view only for trusted internal slices and explicit ?? "" parses.
define internal { ptr, i64 } @__minst_byte_view(%MinstStr %s, i64 %start, i64 %end) nounwind {
entry:
  %ok = call i1 @__minst_valid_range(%MinstStr %s, i64 %start, i64 %end)
  br i1 %ok, label %valid, label %bad
bad:
  ret { ptr, i64 } { ptr @.str_empty, i64 0 }
valid:
  %p = extractvalue %MinstStr %s, 0
  %size = sub i64 %end, %start
  %begin = getelementptr i8, ptr %p, i64 %start
  %v0 = insertvalue { ptr, i64 } zeroinitializer, ptr %begin, 0
  %v1 = insertvalue { ptr, i64 } %v0, i64 %size, 1
  ret { ptr, i64 } %v1
}

; Checked byte slice, preserving NUL sentinel at ptr[new_len].
define %MinstStr @__minst_str_slice(%MinstStr %s, i64 %start_in, i64 %end_in) nounwind {
entry:
  %view = call { ptr, i64 } @__minst_byte_view(%MinstStr %s, i64 %start_in, i64 %end_in)
  %src = extractvalue { ptr, i64 } %view, 0
  %nlen = extractvalue { ptr, i64 } %view, 1
  %empty_ord = icmp eq i64 %nlen, 0
  br i1 %empty_ord, label %ret_empty, label %alloc_slice
ret_empty:
  %em0 = insertvalue %MinstStr zeroinitializer, ptr @.str_empty, 0
  %em1 = insertvalue %MinstStr %em0, i64 0, 1
  ret %MinstStr %em1
alloc_slice:
  %alloc_sz = call i64 @__minst_size_add(i64 %nlen, i64 1)
  %buf = call ptr @__minst_alloc(i64 %alloc_sz)
  call ptr @minst.copy(ptr %buf, ptr %src, i64 %nlen)
  %nul = getelementptr i8, ptr %buf, i64 %nlen
  store i8 0, ptr %nul
  %r0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %r1 = insertvalue %MinstStr %r0, i64 %nlen, 1
  %r2 = insertvalue %MinstStr %r1, i64 %alloc_sz, 2
  ret %MinstStr %r2
}

; Builds an owned [:0]const u8 %MinstStr from a [u8] %MinstList.
define %MinstStr @__minst_str_from_bytes(%MinstList %xs) nounwind {
entry:
  %p = extractvalue %MinstList %xs, 0
  %len = extractvalue %MinstList %xs, 1
  %alloc_sz = call i64 @__minst_size_add(i64 %len, i64 1)
  %buf = call ptr @__minst_alloc(i64 %alloc_sz)
  %pos = icmp sgt i64 %len, 0
  br i1 %pos, label %copy, label %finish
copy:
  call ptr @minst.copy(ptr %buf, ptr %p, i64 %len)
  br label %finish
finish:
  %nul = getelementptr i8, ptr %buf, i64 %len
  store i8 0, ptr %nul
  %r0 = insertvalue %MinstStr zeroinitializer, ptr %buf, 0
  %r1 = insertvalue %MinstStr %r0, i64 %len, 1
  %r2 = insertvalue %MinstStr %r1, i64 %alloc_sz, 2
  ret %MinstStr %r2
}

"#,
        );
        if !self.memory_check {
            // The same native adapter links in both modes. Full LTO eliminates
            // the calls and their tokens entirely in an ordinary build.
            ir.push_str(
                r#"define i64 @__minst_begin_list_borrow(ptr %slot) alwaysinline nounwind memory(none) {
entry:
  ret i64 0
}

define void @__minst_end_list_borrow(ptr %slot, i64 %id) alwaysinline nounwind memory(none) {
entry:
  ret void
}

"#,
            );
        }
        ir
    }
}
