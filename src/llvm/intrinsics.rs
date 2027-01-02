use crate::ast::*;
use crate::diagnostic::Span;

use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    // A never-allocated empty list can have a null data pointer. The lml
    // write APIs require a non-null input even for a zero-byte request.
    fn byte_input(fb: &mut FnBuilder, list: &str) -> (String, String) {
        let data = fb.tmp();
        let len = fb.tmp();
        let null = fb.tmp();
        let input = fb.tmp();
        fb.emit(format!("{data} = extractvalue %MinstList {list}, 0"));
        fb.emit(format!("{len} = extractvalue %MinstList {list}, 1"));
        fb.emit(format!("{null} = icmp eq ptr {data}, null"));
        fb.emit(format!(
            "{input} = select i1 {null}, ptr @.str_empty, ptr {data}"
        ));
        (input, len)
    }

    // These adapters allocate their own storage. Keep its full capacity on
    // success and release it on failure, using one managed allocation either way.
    fn emit_path_query(
        &mut self,
        fb: &mut FnBuilder,
        symbol: &str,
        error: &str,
    ) -> (String, IrType) {
        const CAP: usize = 4096;
        self.ensure_decl(symbol, &format!("declare i32 @{symbol}(ptr, i32) nounwind"));
        let ty = IrType::Result(Box::new(IrType::Str), Box::new(IrType::Str));
        let layout = ty.llvm_val_ty();
        let buf = fb.tmp();
        let rc = fb.tmp();
        let ok = fb.tmp();
        let success = fb.label("path.ok");
        let failure = fb.label("path.err");
        let done = fb.label("path.done");
        fb.emit(format!("{buf} = call ptr @__minst_alloc(i64 {CAP})"));
        fb.emit(format!("{rc} = call i32 @{symbol}(ptr {buf}, i32 {CAP})"));
        fb.emit(format!("{ok} = icmp sgt i32 {rc}, 0"));
        fb.emit(format!("br i1 {ok}, label %{success}, label %{failure}"));

        fb.start_block(&success);
        let len = fb.tmp();
        // Only get_cwd returns a length. The two other calls return a success flag.
        if symbol == "lml_fs_get_cwd" {
            fb.emit(format!("{len} = zext i32 {rc} to i64"));
        } else {
            fb.emit(format!(
                "{len} = call i64 @lml_strnlen(ptr {buf}, i64 {CAP})"
            ));
        }
        let base = fb.tmp();
        let text = fb.tmp();
        let owned = fb.tmp();
        let value = fb.tmp();
        fb.emit(format!(
            "{base} = insertvalue %MinstStr zeroinitializer, ptr {buf}, 0"
        ));
        fb.emit(format!(
            "{text} = insertvalue %MinstStr {base}, i64 {len}, 1"
        ));
        fb.emit(format!(
            "{owned} = insertvalue %MinstStr {text}, i64 {CAP}, 2"
        ));
        fb.emit(format!(
            "{value} = insertvalue {layout} zeroinitializer, %MinstStr {owned}, 1"
        ));
        fb.emit(format!("br label %{done}"));

        fb.start_block(&failure);
        fb.emit(format!("call void @__minst_free(ptr {buf})"));
        let message = self.make_str_const(fb, error);
        let tag = fb.tmp();
        let err = fb.tmp();
        fb.emit(format!(
            "{tag} = insertvalue {layout} zeroinitializer, i8 1, 0"
        ));
        fb.emit(format!(
            "{err} = insertvalue {layout} {tag}, %MinstStr {message}, 2"
        ));
        fb.emit(format!("br label %{done}"));

        fb.start_block(&done);
        let result = fb.tmp();
        fb.emit(format!(
            "{result} = phi {layout} [ {value}, %{success} ], [ {err}, %{failure} ]"
        ));
        (result, ty)
    }

    pub(super) fn emit_std_intrinsic(
        &mut self,
        fb: &mut FnBuilder,
        fname: &str,
        args: &[CallArg],
        span: Span,
    ) -> Option<(String, IrType)> {
        match fname {
            "__minst_checked_add" | "__minst_checked_mul" if args.len() == 2 => {
                let (left, ty) = self.emit_expr(fb, &args[0].expr, None);
                let IrType::Int(kind) = ty else {
                    self.error("E304", span, "expected a checked integer specialization");
                    return None;
                };
                let (right, _) = self.emit_expr(fb, &args[1].expr, Some(&ty));
                let op = if fname == "__minst_checked_add" {
                    "add"
                } else {
                    "mul"
                };
                let sign = if kind.is_signed() { "s" } else { "u" };
                let int = kind.llvm_ty();
                let intrinsic = format!("llvm.{sign}{op}.with.overflow.{int}");
                let pair = format!("{{ {int}, i1 }}");
                self.ensure_decl(
                    &intrinsic,
                    &format!("declare {pair} @{intrinsic}({int}, {int})"),
                );
                let result = fb.tmp();
                let value = fb.tmp();
                let overflow = fb.tmp();
                fb.emit(format!(
                    "{result} = call {pair} @{intrinsic}({int} {left}, {int} {right})"
                ));
                fb.emit(format!("{value} = extractvalue {pair} {result}, 0"));
                fb.emit(format!("{overflow} = extractvalue {pair} {result}, 1"));
                let optional = IrType::Option(Box::new(ty));
                let layout = optional.llvm_val_ty();
                let tagged = fb.tmp();
                let some = fb.tmp();
                let out = fb.tmp();
                fb.emit(format!(
                    "{tagged} = insertvalue {layout} zeroinitializer, i8 1, 0"
                ));
                fb.emit(format!(
                    "{some} = insertvalue {layout} {tagged}, {int} {value}, 1"
                ));
                fb.emit(format!(
                    "{out} = select i1 {overflow}, {layout} zeroinitializer, {layout} {some}"
                ));
                Some((out, optional))
            }
            "__minst_text_valid" | "__minst_bytes_valid" if args.len() == 1 => {
                let (v, ty) = self.emit_expr(fb, &args[0].expr, None);
                let l = ty.llvm_val_ty();
                let ptr = fb.tmp();
                let len = fb.tmp();
                let valid = fb.tmp();
                fb.emit(format!("{ptr} = extractvalue {l} {v}, 0"));
                fb.emit(format!("{len} = extractvalue {l} {v}, 1"));
                fb.emit(format!(
                    "{valid} = call i1 @__minst_valid_utf8(ptr {ptr}, i64 {len})"
                ));
                self.drop_if_temp(fb, &args[0].expr, v, &ty);
                Some((valid, IrType::Bool))
            }
            "__minst_str_byte_at" if args.len() == 2 => {
                let (sv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (iv, it) =
                    self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::Usize)));
                let i64v = self.coerce_value(fb, iv, &it, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let len = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, sv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", len, sv));
                self.emit_bounds_check(fb, &i64v, &len);
                let gep = fb.tmp();
                let byte = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr i8, ptr {}, i64 {}",
                    gep, p, i64v
                ));
                fb.emit(format!("{} = load i8, ptr {}", byte, gep));
                self.drop_if_temp(fb, &args[0].expr, sv, &IrType::Str);
                Some((byte, IrType::Int(IntKind::U8)))
            }
            "__minst_str_slice" | "__minst_valid_range" if args.len() == 3 => {
                let (sv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (st, stt) =
                    self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::Usize)));
                let (en, ent) =
                    self.emit_expr(fb, &args[2].expr, Some(&IrType::Int(IntKind::Usize)));
                let st64 = self.coerce_value(fb, st, &stt, &IrType::Int(IntKind::I64));
                let en64 = self.coerce_value(fb, en, &ent, &IrType::Int(IntKind::I64));
                let out = fb.tmp();
                let ty = if fname == "__minst_valid_range" {
                    IrType::Bool
                } else {
                    IrType::Str
                };
                fb.emit(format!(
                    "{out} = call {} @{fname}(%MinstStr {sv}, i64 {st64}, i64 {en64})",
                    ty.llvm_val_ty()
                ));
                self.drop_if_temp(fb, &args[0].expr, sv, &IrType::Str);
                Some((out, ty))
            }
            "__minst_str_from_bytes" if args.len() == 1 => {
                let list_ty = IrType::List(Box::new(IrType::Int(IntKind::U8)));
                let (lv, _) = self.emit_expr(fb, &args[0].expr, Some(&list_ty));
                let out = fb.tmp();
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_str_from_bytes(%MinstList {})",
                    out, lv
                ));
                self.drop_if_temp(fb, &args[0].expr, lv, &list_ty);
                Some((out, IrType::Str))
            }
            "__minst_fs_exists" | "__minst_fs_is_file" | "__minst_fs_is_dir" if args.len() == 1 => {
                let sym = match fname {
                    "__minst_fs_exists" => "lml_fs_exists",
                    "__minst_fs_is_file" => "lml_fs_is_file",
                    _ => "lml_fs_is_dir",
                };
                self.ensure_decl(sym, &format!("declare i32 @{}(ptr) nounwind", sym));
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let r = fb.tmp();
                let b = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!("{} = call i32 @{}(ptr {})", r, sym, p));
                fb.emit(format!("{} = icmp ne i32 {}, 0", b, r));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                Some((b, IrType::Bool))
            }
            "__minst_fs_mkdir_p" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_fs_mkdir_p",
                    "declare i32 @lml_fs_mkdir_p(ptr, i32) nounwind",
                );
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let r = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!(
                    "{} = call i32 @lml_fs_mkdir_p(ptr {}, i32 493)",
                    r, p
                ));
                fb.emit(format!("{} = icmp ne i32 {}, 0", ok, r));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                Some(self.emit_unit_result_from_cond(fb, &ok, "failed to create directory"))
            }
            "__minst_fs_remove" if args.len() == 1 => {
                self.ensure_decl("lml_fs_remove", "declare i32 @lml_fs_remove(ptr) nounwind");
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let r = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!("{} = call i32 @lml_fs_remove(ptr {})", r, p));
                fb.emit(format!("{} = icmp ne i32 {}, 0", ok, r));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                Some(self.emit_unit_result_from_cond(fb, &ok, "failed to remove path"))
            }
            "__minst_fs_rename" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_rename",
                    "declare i32 @lml_fs_rename(ptr, ptr) nounwind",
                );
                let (sv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (dv, _) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Str));
                let sp = fb.tmp();
                let dp = fb.tmp();
                let r = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", sp, sv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", dp, dv));
                fb.emit(format!(
                    "{} = call i32 @lml_fs_rename(ptr {}, ptr {})",
                    r, sp, dp
                ));
                fb.emit(format!("{} = icmp ne i32 {}, 0", ok, r));
                self.drop_if_temp(fb, &args[0].expr, sv, &IrType::Str);
                self.drop_if_temp(fb, &args[1].expr, dv, &IrType::Str);
                Some(self.emit_unit_result_from_cond(fb, &ok, "failed to rename path"))
            }
            "__minst_fs_read_text" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_fs_read_file_alloc",
                    "declare ptr @lml_fs_read_file_alloc(ptr, ptr) nounwind",
                );
                let res_ty = IrType::Result(Box::new(IrType::Str), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("fs_rres", &rlty);
                let len_slot = fb.alloca("fs_rlen", "i64");
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let data = fb.tmp();
                let is_null = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!(
                    "{} = call ptr @lml_fs_read_file_alloc(ptr {}, ptr {})",
                    data, p, len_slot
                ));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                fb.emit(format!("{} = icmp eq ptr {}, null", is_null, data));
                let err_lbl = fb.label("fs.read.err");
                let ok_lbl = fb.label("fs.read.ok");
                let done_lbl = fb.label("fs.read.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_null, err_lbl, ok_lbl
                ));

                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "failed to read file");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&ok_lbl);
                let rlen = fb.tmp();
                let rcap = fb.tmp();
                let s0 = fb.tmp();
                let s1 = fb.tmp();
                let s2 = fb.tmp();
                let o0 = fb.tmp();
                let o1 = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", rlen, len_slot));
                fb.emit(format!(
                    "{} = call i64 @__minst_size_add(i64 {}, i64 1)",
                    rcap, rlen
                ));
                fb.emit(format!(
                    "call void @__minst_track_ext_alloc(ptr {data}, i64 {rcap})"
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstStr zeroinitializer, ptr {}, 0",
                    s0, data
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstStr {}, i64 {}, 1",
                    s1, s0, rlen
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstStr {}, i64 {}, 2",
                    s2, s1, rcap
                ));
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    o0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 1",
                    o1, rlty, o0, s2
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, o1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_write_text" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_write_file_direct_status",
                    "declare i32 @lml_fs_write_file_direct_status(ptr, ptr, i64) nounwind",
                );
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (cv, _) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Str));
                let pp = fb.tmp();
                let cp = fb.tmp();
                let cl = fb.tmp();
                let st = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", pp, pv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", cp, cv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", cl, cv));
                fb.emit(format!(
                    "{} = call i32 @lml_fs_write_file_direct_status(ptr {}, ptr {}, i64 {})",
                    st, pp, cp, cl
                ));
                fb.emit(format!("{} = icmp eq i32 {}, 0", ok, st));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                self.drop_if_temp(fb, &args[1].expr, cv, &IrType::Str);
                Some(self.emit_unit_result_from_cond(fb, &ok, "failed to write file"))
            }
            "__minst_path_join" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_path_join_alloc",
                    "declare ptr @lml_path_join_alloc(ptr, ptr) nounwind",
                );
                let (bv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (rv, _) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Str));
                let bp = fb.tmp();
                let rp = fb.tmp();
                let jp = fb.tmp();
                let out = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", bp, bv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", rp, rv));
                fb.emit(format!(
                    "{} = call ptr @lml_path_join_alloc(ptr {}, ptr {})",
                    jp, bp, rp
                ));
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_str_from_owned_cstr(ptr {})",
                    out, jp
                ));
                self.drop_if_temp(fb, &args[0].expr, bv, &IrType::Str);
                self.drop_if_temp(fb, &args[1].expr, rv, &IrType::Str);
                Some((out, IrType::Str))
            }
            "__minst_path_dirname" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_path_dirname_alloc",
                    "declare ptr @lml_path_dirname_alloc(ptr) nounwind",
                );
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let dp = fb.tmp();
                let out = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!(
                    "{} = call ptr @lml_path_dirname_alloc(ptr {})",
                    dp, p
                ));
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_str_from_owned_cstr(ptr {})",
                    out, dp
                ));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                Some((out, IrType::Str))
            }
            "__minst_path_is_absolute" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_path_is_absolute",
                    "declare i32 @lml_path_is_absolute(ptr) nounwind",
                );
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let r = fb.tmp();
                let b = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!("{} = call i32 @lml_path_is_absolute(ptr {})", r, p));
                fb.emit(format!("{} = icmp ne i32 {}, 0", b, r));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                Some((b, IrType::Bool))
            }
            "__minst_env_args" if args.is_empty() => {
                self.ensure_decl("lml_os_argc", "declare i32 @lml_os_argc() nounwind");
                self.ensure_decl("lml_os_argv", "declare ptr @lml_os_argv() nounwind");
                let list_slot = fb.alloca("env_args", "%MinstList");
                let idx_slot = fb.alloca("env_argi", "i64");
                fb.emit(format!(
                    "store %MinstList zeroinitializer, ptr {}",
                    list_slot
                ));
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let ac32 = fb.tmp();
                let av = fb.tmp();
                let ac64 = fb.tmp();
                let av_ok = fb.tmp();
                fb.emit(format!("{} = call i32 @lml_os_argc()", ac32));
                fb.emit(format!("{} = call ptr @lml_os_argv()", av));
                fb.emit(format!("{} = sext i32 {} to i64", ac64, ac32));
                fb.emit(format!("{} = icmp ne ptr {}, null", av_ok, av));
                let cond_lbl = fb.label("env.args.cond");
                let body_lbl = fb.label("env.args.body");
                let done_lbl = fb.label("env.args.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    av_ok, cond_lbl, done_lbl
                ));

                fb.start_block(&cond_lbl);
                let i = fb.tmp();
                let more = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
                fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, ac64));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    more, body_lbl, done_lbl
                ));

                fb.start_block(&body_lbl);
                let gep = fb.tmp();
                let cptr = fb.tmp();
                let s = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr ptr, ptr {}, i64 {}",
                    gep, av, i
                ));
                fb.emit(format!("{} = load ptr, ptr {}", cptr, gep));
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_str_from_cstr_copy(ptr {})",
                    s, cptr
                ));
                self.emit_list_push(fb, &list_slot, &IrType::Str, &s);
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load %MinstList, ptr {}", out, list_slot));
                Some((out, IrType::List(Box::new(IrType::Str))))
            }
            "__minst_env_cwd" if args.is_empty() => Some(self.emit_path_query(
                fb,
                "lml_fs_get_cwd",
                "failed to get current working directory",
            )),
            "__minst_env_exe_path" if args.is_empty() => {
                Some(self.emit_path_query(fb, "lml_fs_exe_path", "failed to get executable path"))
            }
            "__minst_env_exit" if args.len() == 1 => {
                let (cv, ct) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I32)));
                let c32 = self.coerce_value(fb, cv, &ct, &IrType::Int(IntKind::I32));
                fb.emit(format!("call void @lml_exit(i32 {})", c32));
                Some(("0".to_string(), IrType::Unit))
            }
            "__minst_math_sqrt" if args.len() == 1 => {
                self.ensure_decl(
                    "llvm.sqrt.f64",
                    "declare double @llvm.sqrt.f64(double) nounwind",
                );
                let (xv, xt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Float(FloatKind::F64)));
                let xd = self.coerce_value(fb, xv, &xt, &IrType::Float(FloatKind::F64));
                let out = fb.tmp();
                fb.emit(format!(
                    "{} = call double @llvm.sqrt.f64(double {})",
                    out, xd
                ));
                Some((out, IrType::Float(FloatKind::F64)))
            }
            "__minst_math_abs" if args.len() == 1 => {
                self.ensure_decl(
                    "llvm.fabs.f64",
                    "declare double @llvm.fabs.f64(double) nounwind",
                );
                let (xv, xt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Float(FloatKind::F64)));
                let xd = self.coerce_value(fb, xv, &xt, &IrType::Float(FloatKind::F64));
                let out = fb.tmp();
                fb.emit(format!(
                    "{} = call double @llvm.fabs.f64(double {})",
                    out, xd
                ));
                Some((out, IrType::Float(FloatKind::F64)))
            }
            "__minst_fs_append_text" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_open",
                    "declare i64 @lml_fs_open(ptr, i32, i32) nounwind",
                );
                self.ensure_decl(
                    "lml_fs_write",
                    "declare i64 @lml_fs_write(i64, ptr, i64) nounwind",
                );
                self.ensure_decl("lml_fs_close", "declare i32 @lml_fs_close(i64) nounwind");
                self.ensure_helper(
                    "__minst_fs_append_helper",
                    r#"define i1 @__minst_fs_append_raw(ptr %path, ptr %data, i64 %len) nounwind {
entry:
  %fd = call i64 @lml_fs_open(ptr %path, i32 3, i32 420)
  %bad = icmp slt i64 %fd, 0
  br i1 %bad, label %fail_open, label %write_loop
write_loop:
  %off = phi i64 [ 0, %entry ], [ %noff, %write_step ]
  %done = icmp sge i64 %off, %len
  br i1 %done, label %ok_close, label %do_write
do_write:
  %rem = sub i64 %len, %off
  %ptr = getelementptr i8, ptr %data, i64 %off
  %w = call i64 @lml_fs_write(i64 %fd, ptr %ptr, i64 %rem)
  %wbad = icmp sle i64 %w, 0
  br i1 %wbad, label %fail_close, label %write_step
write_step:
  %noff = add i64 %off, %w
  br label %write_loop
ok_close:
  %c1 = call i32 @lml_fs_close(i64 %fd)
  ret i1 true
fail_close:
  %c2 = call i32 @lml_fs_close(i64 %fd)
  ret i1 false
fail_open:
  ret i1 false
}
"#,
                );
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (cv, _) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Str));
                let pp = fb.tmp();
                let cp = fb.tmp();
                let cl = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", pp, pv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", cp, cv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", cl, cv));
                fb.emit(format!(
                    "{} = call i1 @__minst_fs_append_raw(ptr {}, ptr {}, i64 {})",
                    ok, pp, cp, cl
                ));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                self.drop_if_temp(fb, &args[1].expr, cv, &IrType::Str);
                Some(self.emit_unit_result_from_cond(fb, &ok, "failed to append file"))
            }
            "__minst_fs_list_dir" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_fs_list_dir",
                    "declare i32 @lml_fs_list_dir(ptr, ptr, ptr) nounwind",
                );
                self.ensure_helper(
                    "__minst_fs_list_dir_cb",
                    r#"define i32 @__minst_fs_list_dir_cb(ptr %name, i32 %is_dir, ptr %ctx) nounwind {
entry:
  %s = call %MinstStr @__minst_str_from_cstr_copy(ptr %name)
  %lv = load %MinstList, ptr %ctx
  %data = extractvalue %MinstList %lv, 0
  %len = extractvalue %MinstList %lv, 1
  %cap = extractvalue %MinstList %lv, 2
  %need = icmp sge i64 %len, %cap
  br i1 %need, label %grow, label %store_item
grow:
  %is_z = icmp eq i64 %cap, 0
  %dbl = call i64 @__minst_size_mul(i64 %cap, i64 2)
  %ncap = select i1 %is_z, i64 8, i64 %dbl
  %szp = getelementptr %MinstStr, ptr null, i64 1
  %stride = ptrtoint ptr %szp to i64
  %bytes = call i64 @__minst_size_mul(i64 %ncap, i64 %stride)
  %ndata = call ptr @__minst_realloc(ptr %data, i64 %bytes)
  br label %store_item
store_item:
  %cur_data = phi ptr [ %data, %entry ], [ %ndata, %grow ]
  %cur_cap = phi i64 [ %cap, %entry ], [ %ncap, %grow ]
  %gep = getelementptr inbounds %MinstStr, ptr %cur_data, i64 %len
  store %MinstStr %s, ptr %gep
  %nlen = call i64 @__minst_size_add(i64 %len, i64 1)
  %u0 = insertvalue %MinstList zeroinitializer, ptr %cur_data, 0
  %u1 = insertvalue %MinstList %u0, i64 %nlen, 1
  %u2 = insertvalue %MinstList %u1, i64 %cur_cap, 2
  store %MinstList %u2, ptr %ctx
  ret i32 0
}
"#,
                );
                let list_ty = IrType::List(Box::new(IrType::Str));
                let res_ty = IrType::Result(Box::new(list_ty.clone()), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let list_slot = fb.alloca("ldir_list", "%MinstList");
                let res_slot = fb.alloca("ldir_res", &rlty);
                fb.emit(format!(
                    "store %MinstList zeroinitializer, ptr {}",
                    list_slot
                ));
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let rc = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!(
                    "{} = call i32 @lml_fs_list_dir(ptr {}, ptr @__minst_fs_list_dir_cb, ptr {})",
                    rc, p, list_slot
                ));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                fb.emit(format!("{} = icmp eq i32 {}, 0", ok, rc));
                let ok_lbl = fb.label("ldir.ok");
                let err_lbl = fb.label("ldir.err");
                let done_lbl = fb.label("ldir.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                let lv = fb.tmp();
                let o0 = fb.tmp();
                let o1 = fb.tmp();
                fb.emit(format!("{} = load %MinstList, ptr {}", lv, list_slot));
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    o0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstList {}, 1",
                    o1, rlty, o0, lv
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, o1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&err_lbl);
                self.emit_drop_slot(fb, &list_slot, &list_ty);
                let emsg = self.make_str_const(fb, "failed to list directory");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_config_dir" if args.is_empty() => Some(self.emit_path_query(
                fb,
                "lml_fs_user_config_dir",
                "config directory unavailable",
            )),
            "__minst_io_write" | "__minst_io_ewrite" if args.len() == 1 => {
                let sym = if fname == "__minst_io_write" {
                    "lml_stdout_write"
                } else {
                    "lml_stderr_write"
                };
                let (sv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                fb.emit(format!(
                    "call void @__minst_write(%MinstStr {sv}, ptr @{sym})"
                ));
                self.drop_if_temp(fb, &args[0].expr, sv, &IrType::Str);
                Some(("0".to_string(), IrType::Unit))
            }
            "__minst_hash_str" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_murmur_hash64a",
                    "declare i64 @lml_murmur_hash64a(ptr, i64, i64) nounwind",
                );
                let (sv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (seedv, seedt) =
                    self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::U64)));
                let seed64 = self.coerce_value(fb, seedv, &seedt, &IrType::Int(IntKind::U64));
                let p = fb.tmp();
                let len = fb.tmp();
                let out = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, sv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", len, sv));
                fb.emit(format!(
                    "{} = call i64 @lml_murmur_hash64a(ptr {}, i64 {}, i64 {})",
                    out, p, len, seed64
                ));
                self.drop_if_temp(fb, &args[0].expr, sv, &IrType::Str);
                Some((out, IrType::Int(IntKind::U64)))
            }
            "__minst_net_parse_ipv4_endpoint" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_ipv4_parse_endpoint",
                    "declare i32 @lml_ipv4_parse_endpoint(ptr, ptr, ptr) nounwind",
                );
                let res_ty =
                    IrType::Result(Box::new(IrType::Int(IntKind::U64)), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("net_ep", &rlty);
                let ip_slot = fb.alloca("net_ip", "i32");
                let port_slot = fb.alloca("net_port", "i32");
                let (sv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let rc = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, sv));
                fb.emit(format!(
                    "{} = call i32 @lml_ipv4_parse_endpoint(ptr {}, ptr {}, ptr {})",
                    rc, p, ip_slot, port_slot
                ));
                self.drop_if_temp(fb, &args[0].expr, sv, &IrType::Str);
                fb.emit(format!("{} = icmp ne i32 {}, 0", ok, rc));
                let ok_lbl = fb.label("net.ep.ok");
                let err_lbl = fb.label("net.ep.err");
                let done_lbl = fb.label("net.ep.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                let ip32 = fb.tmp();
                let pt32 = fb.tmp();
                let ip64 = fb.tmp();
                let pt64 = fb.tmp();
                let hi = fb.tmp();
                let packed = fb.tmp();
                let o0 = fb.tmp();
                let o1 = fb.tmp();
                fb.emit(format!("{} = load i32, ptr {}", ip32, ip_slot));
                fb.emit(format!("{} = load i32, ptr {}", pt32, port_slot));
                fb.emit(format!("{} = zext i32 {} to i64", ip64, ip32));
                fb.emit(format!("{} = zext i32 {} to i64", pt64, pt32));
                fb.emit(format!("{} = shl i64 {}, 32", hi, ip64));
                fb.emit(format!("{} = or i64 {}, {}", packed, hi, pt64));
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    o0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, i64 {}, 1",
                    o1, rlty, o0, packed
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, o1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "invalid IPv4 endpoint");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_net_tcp_connect" if args.len() == 3 => {
                self.ensure_decl(
                    "lml_tcp_connect_ipv4",
                    "declare i64 @lml_tcp_connect_ipv4(i32, i32, i32) nounwind",
                );
                let res_ty =
                    IrType::Result(Box::new(IrType::Int(IntKind::I64)), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("net_conn", &rlty);
                let (ipv, ipt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::U32)));
                let (ptv, ptt) =
                    self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::U16)));
                let (tov, tot) =
                    self.emit_expr(fb, &args[2].expr, Some(&IrType::Int(IntKind::I32)));
                let ip32 = self.coerce_value(fb, ipv, &ipt, &IrType::Int(IntKind::U32));
                let pt32 = self.coerce_value(fb, ptv, &ptt, &IrType::Int(IntKind::U32));
                let to32 = self.coerce_value(fb, tov, &tot, &IrType::Int(IntKind::I32));
                let fd = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @lml_tcp_connect_ipv4(i32 {}, i32 {}, i32 {})",
                    fd, ip32, pt32, to32
                ));
                fb.emit(format!("{} = icmp sge i64 {}, 0", ok, fd));
                let ok_lbl = fb.label("net.conn.ok");
                let err_lbl = fb.label("net.conn.err");
                let done_lbl = fb.label("net.conn.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                let o0 = fb.tmp();
                let o1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    o0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, i64 {}, 1",
                    o1, rlty, o0, fd
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, o1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "tcp connect failed");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_net_tcp_send" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_tcp_send_all",
                    "declare i32 @lml_tcp_send_all(i64, ptr, i64) nounwind",
                );
                let list_ty = IrType::List(Box::new(IrType::Int(IntKind::U8)));
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let (lv, _) = self.emit_expr(fb, &args[1].expr, Some(&list_ty));
                let (safe_p, len) = Self::byte_input(fb, &lv);
                let rc = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!(
                    "{} = call i32 @lml_tcp_send_all(i64 {}, ptr {}, i64 {})",
                    rc, fd64, safe_p, len
                ));
                fb.emit(format!("{} = icmp ne i32 {}, 0", ok, rc));
                self.drop_if_temp(fb, &args[1].expr, lv, &list_ty);
                Some(self.emit_unit_result_from_cond(fb, &ok, "tcp send failed"))
            }
            "__minst_net_tcp_send_str" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_tcp_send_all",
                    "declare i32 @lml_tcp_send_all(i64, ptr, i64) nounwind",
                );
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let (sv, _) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let len = fb.tmp();
                let rc = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, sv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", len, sv));
                fb.emit(format!(
                    "{} = call i32 @lml_tcp_send_all(i64 {}, ptr {}, i64 {})",
                    rc, fd64, p, len
                ));
                fb.emit(format!("{} = icmp ne i32 {}, 0", ok, rc));
                self.drop_if_temp(fb, &args[1].expr, sv, &IrType::Str);
                Some(self.emit_unit_result_from_cond(fb, &ok, "tcp send failed"))
            }
            "__minst_net_tcp_close" if args.len() == 1 => {
                self.ensure_decl("lml_tcp_close", "declare i64 @lml_tcp_close(i64) nounwind");
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let _rc = fb.tmp();
                fb.emit(format!("{} = call i64 @lml_tcp_close(i64 {})", _rc, fd64));
                Some(("0".to_string(), IrType::Unit))
            }
            "__minst_fs_read_bytes" if args.len() == 1 => {
                self.ensure_decl(
                    "lml_fs_read_file_alloc",
                    "declare ptr @lml_fs_read_file_alloc(ptr, ptr) nounwind",
                );
                let list_ty = IrType::List(Box::new(IrType::Int(IntKind::U8)));
                let res_ty = IrType::Result(Box::new(list_ty), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("fs_rbres", &rlty);
                let len_slot = fb.alloca("fs_rblen", "i64");
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let p = fb.tmp();
                let data = fb.tmp();
                let is_null = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, pv));
                fb.emit(format!(
                    "{} = call ptr @lml_fs_read_file_alloc(ptr {}, ptr {})",
                    data, p, len_slot
                ));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                fb.emit(format!("{} = icmp eq ptr {}, null", is_null, data));
                let err_lbl = fb.label("fs.rbytes.err");
                let ok_lbl = fb.label("fs.rbytes.ok");
                let done_lbl = fb.label("fs.rbytes.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_null, err_lbl, ok_lbl
                ));

                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "failed to read file");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&ok_lbl);
                let rlen = fb.tmp();
                let rcap = fb.tmp();
                fb.emit(format!("{rlen} = load i64, ptr {len_slot}"));
                // lml_fs_read_file_alloc guarantees a trailing NUL for binary files too.
                fb.emit(format!(
                    "{rcap} = call i64 @__minst_size_add(i64 {rlen}, i64 1)"
                ));
                fb.emit(format!(
                    "call void @__minst_track_ext_alloc(ptr {data}, i64 {rcap})"
                ));
                let l0 = fb.tmp();
                let l1 = fb.tmp();
                let l2 = fb.tmp();
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue %MinstList zeroinitializer, ptr {}, 0",
                    l0, data
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstList {}, i64 {}, 1",
                    l1, l0, rlen
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstList {}, i64 {}, 2",
                    l2, l1, rcap
                ));
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstList {}, 1",
                    r1, rlty, r0, l2
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, r1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_write_bytes" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_write_file_direct_status",
                    "declare i32 @lml_fs_write_file_direct_status(ptr, ptr, i64) nounwind",
                );
                let list_ty = IrType::List(Box::new(IrType::Int(IntKind::U8)));
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (dv, _) = self.emit_expr(fb, &args[1].expr, Some(&list_ty));
                let pp = fb.tmp();
                let (dp, dl) = Self::byte_input(fb, &dv);
                let st = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", pp, pv));
                fb.emit(format!(
                    "{} = call i32 @lml_fs_write_file_direct_status(ptr {}, ptr {}, i64 {})",
                    st, pp, dp, dl
                ));
                fb.emit(format!("{} = icmp eq i32 {}, 0", ok, st));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                self.drop_if_temp(fb, &args[1].expr, dv, &list_ty);
                Some(self.emit_unit_result_from_cond(fb, &ok, "failed to write file"))
            }
            "__minst_fs_open" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_open",
                    "declare i64 @lml_fs_open(ptr, i32, i32) nounwind",
                );
                let res_ty =
                    IrType::Result(Box::new(IrType::Int(IntKind::I64)), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("fs_open_res", &rlty);
                let (pv, _) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Str));
                let (fv, ft) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I32)));
                let f32v = self.coerce_value(fb, fv, &ft, &IrType::Int(IntKind::I32));
                let pp = fb.tmp();
                let fd = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", pp, pv));
                fb.emit(format!(
                    "{} = call i64 @lml_fs_open(ptr {}, i32 {}, i32 420)",
                    fd, pp, f32v
                ));
                self.drop_if_temp(fb, &args[0].expr, pv, &IrType::Str);
                fb.emit(format!("{} = icmp sge i64 {}, 0", is_ok, fd));
                let ok_lbl = fb.label("fs.open.ok");
                let err_lbl = fb.label("fs.open.err");
                let done_lbl = fb.label("fs.open.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, i64 {}, 1",
                    r1, rlty, r0, fd
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, r1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "failed to open file");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_fd_write" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_write",
                    "declare i64 @lml_fs_write(i64, ptr, i64) nounwind",
                );
                let list_ty = IrType::List(Box::new(IrType::Int(IntKind::U8)));
                let res_ty =
                    IrType::Result(Box::new(IrType::Int(IntKind::Usize)), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("fs_fw_res", &rlty);
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let (dv, _) = self.emit_expr(fb, &args[1].expr, Some(&list_ty));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let (dp, dl) = Self::byte_input(fb, &dv);
                let n = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @lml_fs_write(i64 {}, ptr {}, i64 {})",
                    n, fd64, dp, dl
                ));
                self.drop_if_temp(fb, &args[1].expr, dv, &list_ty);
                fb.emit(format!("{} = icmp sge i64 {}, 0", is_ok, n));
                let ok_lbl = fb.label("fs.fw.ok");
                let err_lbl = fb.label("fs.fw.err");
                let done_lbl = fb.label("fs.fw.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));
                fb.start_block(&ok_lbl);
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, i64 {}, 1",
                    r1, rlty, r0, n
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, r1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "file write failed");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_fd_write_str" if args.len() == 2 => {
                self.ensure_decl(
                    "lml_fs_write",
                    "declare i64 @lml_fs_write(i64, ptr, i64) nounwind",
                );
                let res_ty =
                    IrType::Result(Box::new(IrType::Int(IntKind::Usize)), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("fs_fws_res", &rlty);
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let (sv, _) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Str));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let sp = fb.tmp();
                let sl = fb.tmp();
                let n = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", sp, sv));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", sl, sv));
                fb.emit(format!(
                    "{} = call i64 @lml_fs_write(i64 {}, ptr {}, i64 {})",
                    n, fd64, sp, sl
                ));
                self.drop_if_temp(fb, &args[1].expr, sv, &IrType::Str);
                fb.emit(format!("{} = icmp sge i64 {}, 0", is_ok, n));
                let ok_lbl = fb.label("fs.fws.ok");
                let err_lbl = fb.label("fs.fws.err");
                let done_lbl = fb.label("fs.fws.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));
                fb.start_block(&ok_lbl);
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, i64 {}, 1",
                    r1, rlty, r0, n
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, r1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "file write failed");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_fd_seek" if args.len() == 3 => {
                self.ensure_decl(
                    "lml_fs_seek",
                    "declare i64 @lml_fs_seek(i64, i64, i32) nounwind",
                );
                let res_ty =
                    IrType::Result(Box::new(IrType::Int(IntKind::I64)), Box::new(IrType::Str));
                let rlty = res_ty.llvm_val_ty();
                let res_slot = fb.alloca("fs_seek_res", &rlty);
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let (ov, ot) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I64)));
                let (wv, wt) = self.emit_expr(fb, &args[2].expr, Some(&IrType::Int(IntKind::I32)));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let off64 = self.coerce_value(fb, ov, &ot, &IrType::Int(IntKind::I64));
                let w32 = self.coerce_value(fb, wv, &wt, &IrType::Int(IntKind::I32));
                let pos = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @lml_fs_seek(i64 {}, i64 {}, i32 {})",
                    pos, fd64, off64, w32
                ));
                fb.emit(format!("{} = icmp sge i64 {}, 0", is_ok, pos));
                let ok_lbl = fb.label("fs.seek.ok");
                let err_lbl = fb.label("fs.seek.err");
                let done_lbl = fb.label("fs.seek.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));
                fb.start_block(&ok_lbl);
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, i64 {}, 1",
                    r1, rlty, r0, pos
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, r1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&err_lbl);
                let emsg = self.make_str_const(fb, "file seek failed");
                let e0 = fb.tmp();
                let e1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    e0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, %MinstStr {}, 2",
                    e1, rlty, e0, emsg
                ));
                fb.emit(format!("store {} {}, ptr {}", rlty, e1, res_slot));
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", out, rlty, res_slot));
                Some((out, res_ty))
            }
            "__minst_fs_fd_close" if args.len() == 1 => {
                self.ensure_decl("lml_fs_close", "declare i32 @lml_fs_close(i64) nounwind");
                let (fdv, fdt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let fd64 = self.coerce_value(fb, fdv, &fdt, &IrType::Int(IntKind::I64));
                let _rc = fb.tmp();
                fb.emit(format!("{} = call i32 @lml_fs_close(i64 {})", _rc, fd64));
                Some(("0".to_string(), IrType::Unit))
            }
            "__minst_math_sqrt_f32" if args.len() == 1 => {
                self.ensure_decl(
                    "llvm.sqrt.f32",
                    "declare float @llvm.sqrt.f32(float) nounwind",
                );
                let (v, vt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Float(FloatKind::F32)));
                let fv = self.coerce_value(fb, v, &vt, &IrType::Float(FloatKind::F32));
                let r = fb.tmp();
                fb.emit(format!("{} = call float @llvm.sqrt.f32(float {})", r, fv));
                Some((r, IrType::Float(FloatKind::F32)))
            }
            "__minst_math_abs_f32" if args.len() == 1 => {
                self.ensure_decl(
                    "llvm.fabs.f32",
                    "declare float @llvm.fabs.f32(float) nounwind",
                );
                let (v, vt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Float(FloatKind::F32)));
                let fv = self.coerce_value(fb, v, &vt, &IrType::Float(FloatKind::F32));
                let r = fb.tmp();
                fb.emit(format!("{} = call float @llvm.fabs.f32(float {})", r, fv));
                Some((r, IrType::Float(FloatKind::F32)))
            }
            "__minst_atomic_i64_new" if args.len() == 1 => {
                let (v, vt) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let v64 = self.coerce_value(fb, v, &vt, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let addr = fb.tmp();
                fb.emit(format!("{} = call ptr @__minst_alloc(i64 8)", p));
                fb.emit(format!(
                    "store atomic i64 {}, ptr {} seq_cst, align 8",
                    v64, p
                ));
                fb.emit(format!("{} = ptrtoint ptr {} to i64", addr, p));
                Some((addr, IrType::Int(IntKind::I64)))
            }
            "__minst_atomic_i64_load" if args.len() == 1 => {
                let (av, at) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let r = fb.tmp();
                fb.emit(format!("{} = inttoptr i64 {} to ptr", p, a64));
                self.check_atomic(fb, &p);
                fb.emit(format!(
                    "{} = load atomic i64, ptr {} seq_cst, align 8",
                    r, p
                ));
                Some((r, IrType::Int(IntKind::I64)))
            }
            "__minst_atomic_i64_store" if args.len() == 2 => {
                let (av, at) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let (vv, vt) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I64)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let v64 = self.coerce_value(fb, vv, &vt, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                fb.emit(format!("{} = inttoptr i64 {} to ptr", p, a64));
                self.check_atomic(fb, &p);
                fb.emit(format!(
                    "store atomic i64 {}, ptr {} seq_cst, align 8",
                    v64, p
                ));
                Some(("0".to_string(), IrType::Unit))
            }
            "__minst_atomic_i64_fetch_add" | "__minst_atomic_i64_fetch_sub" if args.len() == 2 => {
                let op = if fname == "__minst_atomic_i64_fetch_add" {
                    "add"
                } else {
                    "sub"
                };
                let (av, at) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let (dv, dt) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I64)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let d64 = self.coerce_value(fb, dv, &dt, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let r = fb.tmp();
                fb.emit(format!("{} = inttoptr i64 {} to ptr", p, a64));
                self.check_atomic(fb, &p);
                fb.emit(format!(
                    "{} = atomicrmw {} ptr {}, i64 {} seq_cst",
                    r, op, p, d64
                ));
                Some((r, IrType::Int(IntKind::I64)))
            }
            "__minst_atomic_i64_cas" if args.len() == 3 => {
                let (av, at) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let (ev, et) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I64)));
                let (dv, dt) = self.emit_expr(fb, &args[2].expr, Some(&IrType::Int(IntKind::I64)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let e64 = self.coerce_value(fb, ev, &et, &IrType::Int(IntKind::I64));
                let d64 = self.coerce_value(fb, dv, &dt, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let res = fb.tmp();
                let ok = fb.tmp();
                fb.emit(format!("{} = inttoptr i64 {} to ptr", p, a64));
                self.check_atomic(fb, &p);
                fb.emit(format!(
                    "{} = cmpxchg ptr {}, i64 {}, i64 {} seq_cst seq_cst",
                    res, p, e64, d64
                ));
                fb.emit(format!("{} = extractvalue {{ i64, i1 }} {}, 1", ok, res));
                Some((ok, IrType::Bool))
            }
            "__minst_atomic_i64_free" if args.len() == 1 => {
                let (av, at) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                fb.emit(format!("{} = inttoptr i64 {} to ptr", p, a64));
                fb.emit(format!("call void @__minst_free(ptr {})", p));
                Some(("0".to_string(), IrType::Unit))
            }
            "__minst_json_arr_data" if args.len() == 1 => {
                let val_ty = IrType::Enum("std.json.Value".to_string());
                let list_ty = IrType::List(Box::new(val_ty));
                let mut cleanup = Vec::new();
                let (lv, _) = self.emit_read_value(fb, &args[0].expr, Some(&list_ty), &mut cleanup);
                let p = fb.tmp();
                let addr = fb.tmp();
                fb.emit(format!("{p} = extractvalue %MinstList {lv}, 0"));
                fb.emit(format!("{addr} = ptrtoint ptr {p} to i64"));
                self.release_read_args(fb, cleanup);
                Some((addr, IrType::Int(IntKind::Usize)))
            }
            "__minst_json_arr_elem_addr" if args.len() == 2 => {
                let val_lty = IrType::Enum("std.json.Value".to_string()).llvm_val_ty();
                let (dv, dt) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::Usize)));
                let (iv, it) =
                    self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::Usize)));
                let d64 = self.coerce_value(fb, dv, &dt, &IrType::Int(IntKind::I64));
                let i64v = self.coerce_value(fb, iv, &it, &IrType::Int(IntKind::I64));
                let base = fb.tmp();
                let ep = fb.tmp();
                let addr = fb.tmp();
                fb.emit(format!("{base} = inttoptr i64 {d64} to ptr"));
                fb.emit(format!(
                    "{ep} = getelementptr inbounds {val_lty}, ptr {base}, i64 {i64v}"
                ));
                fb.emit(format!("{addr} = ptrtoint ptr {ep} to i64"));
                Some((addr, IrType::Int(IntKind::Usize)))
            }
            "__minst_json_obj_data" | "__minst_json_obj_slots" if args.len() == 1 => {
                let val_ty = IrType::Enum("std.json.Value".to_string());
                let map_ty = IrType::Map(Box::new(IrType::Str), Box::new(val_ty));
                let mut cleanup = Vec::new();
                let (mv, _) = self.emit_read_value(fb, &args[0].expr, Some(&map_ty), &mut cleanup);
                let out = if fname == "__minst_json_obj_data" {
                    let p = fb.tmp();
                    let addr = fb.tmp();
                    fb.emit(format!("{p} = extractvalue %MinstMap {mv}, 0"));
                    fb.emit(format!("{addr} = ptrtoint ptr {p} to i64"));
                    addr
                } else {
                    let slots = fb.tmp();
                    fb.emit(format!("{slots} = extractvalue %MinstMap {mv}, 2"));
                    slots
                };
                self.release_read_args(fb, cleanup);
                Some((out, IrType::Int(IntKind::Usize)))
            }
            "__minst_json_obj_entry_alive"
            | "__minst_json_obj_entry_key"
            | "__minst_json_obj_entry_val_addr"
                if args.len() == 2 =>
            {
                let val_lty = IrType::Enum("std.json.Value".to_string()).llvm_val_ty();
                let entry_lty = format!("{{ i8, {}, {} }}", IrType::Str.llvm_val_ty(), val_lty);
                let (ev, et) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::Usize)));
                let (iv, it) =
                    self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::Usize)));
                let e64 = self.coerce_value(fb, ev, &et, &IrType::Int(IntKind::I64));
                let i64v = self.coerce_value(fb, iv, &it, &IrType::Int(IntKind::I64));
                let base = fb.tmp();
                let ep = fb.tmp();
                fb.emit(format!("{base} = inttoptr i64 {e64} to ptr"));
                fb.emit(format!(
                    "{ep} = getelementptr inbounds {entry_lty}, ptr {base}, i64 {i64v}"
                ));
                match fname {
                    "__minst_json_obj_entry_alive" => {
                        let ap = fb.tmp();
                        let alive = fb.tmp();
                        let ok = fb.tmp();
                        fb.emit(format!(
                            "{ap} = getelementptr inbounds {entry_lty}, ptr {ep}, i32 0, i32 0"
                        ));
                        fb.emit(format!("{alive} = load i8, ptr {ap}"));
                        fb.emit(format!("{ok} = icmp eq i8 {alive}, 1"));
                        Some((ok, IrType::Bool))
                    }
                    "__minst_json_obj_entry_key" => {
                        let kp = fb.tmp();
                        let k = fb.tmp();
                        let borrowed = fb.tmp();
                        fb.emit(format!(
                            "{kp} = getelementptr inbounds {entry_lty}, ptr {ep}, i32 0, i32 1"
                        ));
                        fb.emit(format!("{k} = load %MinstStr, ptr {kp}"));
                        // Borrowed view (cap = 0): zero clone, zero double-free;
                        // caller keeps the root json.Value borrowed across the read.
                        fb.emit(format!("{borrowed} = insertvalue %MinstStr {k}, i64 0, 2"));
                        Some((borrowed, IrType::Str))
                    }
                    _ => {
                        let vp = fb.tmp();
                        let addr = fb.tmp();
                        fb.emit(format!(
                            "{vp} = getelementptr inbounds {entry_lty}, ptr {ep}, i32 0, i32 2"
                        ));
                        fb.emit(format!("{addr} = ptrtoint ptr {vp} to i64"));
                        Some((addr, IrType::Int(IntKind::Usize)))
                    }
                }
            }
            "__minst_json_val_tag" if args.len() == 1 => {
                let val_lty = IrType::Enum("std.json.Value".to_string()).llvm_val_ty();
                let (av, at) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::Usize)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let tp = fb.tmp();
                let tag = fb.tmp();
                fb.emit(format!("{p} = inttoptr i64 {a64} to ptr"));
                fb.emit(format!(
                    "{tp} = getelementptr inbounds {val_lty}, ptr {p}, i32 0, i32 0"
                ));
                fb.emit(format!("{tag} = load i32, ptr {tp}"));
                Some((tag, IrType::Int(IntKind::I32)))
            }
            "__minst_json_val_bool"
            | "__minst_json_val_int"
            | "__minst_json_val_float"
            | "__minst_json_val_str"
            | "__minst_json_val_arr_data"
            | "__minst_json_val_arr_len"
            | "__minst_json_val_obj_data"
            | "__minst_json_val_obj_slots"
                if args.len() == 1 =>
            {
                let variant = match fname {
                    "__minst_json_val_bool" => "Bool",
                    "__minst_json_val_int" => "Int",
                    "__minst_json_val_float" => "Float",
                    "__minst_json_val_str" => "Str",
                    "__minst_json_val_arr_data" | "__minst_json_val_arr_len" => "Array",
                    _ => "Object",
                };
                let Some(el) = self.enum_layouts.get("std.json.Value").cloned() else {
                    self.error("E304", span, "missing layout for std.json.Value");
                    return None;
                };
                let Some(vl) = el.variants.get(variant) else {
                    self.error("E304", span, format!("missing std.json.Value.{variant}"));
                    return None;
                };
                let val_lty = IrType::Enum("std.json.Value".to_string()).llvm_val_ty();
                let pay_lty = vl.payload_llvm_ty();
                let fty = vl.field_types[0].clone();
                let (av, at) =
                    self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::Usize)));
                let a64 = self.coerce_value(fb, av, &at, &IrType::Int(IntKind::I64));
                let p = fb.tmp();
                let pay = fb.tmp();
                let fp = fb.tmp();
                let raw = fb.tmp();
                fb.emit(format!("{p} = inttoptr i64 {a64} to ptr"));
                fb.emit(format!(
                    "{pay} = getelementptr inbounds {val_lty}, ptr {p}, i32 0, i32 1"
                ));
                fb.emit(format!(
                    "{fp} = getelementptr inbounds {pay_lty}, ptr {pay}, i32 0, i32 0"
                ));
                fb.emit(format!("{raw} = load {}, ptr {fp}", fty.llvm_val_ty()));
                match fname {
                    "__minst_json_val_bool" | "__minst_json_val_int" | "__minst_json_val_float" => {
                        Some((raw, fty))
                    }
                    "__minst_json_val_str" => {
                        let borrowed = fb.tmp();
                        // Borrowed view (cap = 0): zero clone, zero double-free.
                        fb.emit(format!(
                            "{borrowed} = insertvalue %MinstStr {raw}, i64 0, 2"
                        ));
                        Some((borrowed, IrType::Str))
                    }
                    "__minst_json_val_arr_data" => {
                        let dp = fb.tmp();
                        let addr = fb.tmp();
                        fb.emit(format!("{dp} = extractvalue %MinstList {raw}, 0"));
                        fb.emit(format!("{addr} = ptrtoint ptr {dp} to i64"));
                        Some((addr, IrType::Int(IntKind::Usize)))
                    }
                    "__minst_json_val_arr_len" => {
                        let n = fb.tmp();
                        fb.emit(format!("{n} = extractvalue %MinstList {raw}, 1"));
                        Some((n, IrType::Int(IntKind::Usize)))
                    }
                    "__minst_json_val_obj_data" => {
                        let ep = fb.tmp();
                        let addr = fb.tmp();
                        fb.emit(format!("{ep} = extractvalue %MinstMap {raw}, 0"));
                        fb.emit(format!("{addr} = ptrtoint ptr {ep} to i64"));
                        Some((addr, IrType::Int(IntKind::Usize)))
                    }
                    _ => {
                        let slots = fb.tmp();
                        fb.emit(format!("{slots} = extractvalue %MinstMap {raw}, 2"));
                        Some((slots, IrType::Int(IntKind::Usize)))
                    }
                }
            }
            _ => None,
        }
    }

    pub(super) fn emit_parse(
        &mut self,
        fb: &mut FnBuilder,
        explicit_type_args: &[TypeExpr],
        arg_expr: &Expr,
        expected: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let target_ty = if let Some(ta) = explicit_type_args.first() {
            self.resolve_type(ta, &fb.subst)
        } else if let Some(IrType::Result(ok_ty, _)) = expected {
            ok_ty.as_ref().clone()
        } else {
            self.error(
                "E305",
                span,
                "cannot infer target type for `parse`; specify it directly like `parse<i32>(s)`",
            );
            return (
                "zeroinitializer".to_string(),
                IrType::Result(Box::new(IrType::Int(IntKind::I32)), Box::new(IrType::Str)),
            );
        };
        // A bounded parse cannot retain its input. Only fuse the known std
        // operation, never an unrelated user function named `slice`.
        let (candidate, empty_default) = match arg_expr {
            Expr::Fallback { input, default, .. } if matches!(default.as_ref(),Expr::Str(parts,_) if parts.iter().all(|p|matches!(p,StrPart::Literal(t) if t.is_empty()))) => {
                (input.as_ref(), true)
            }
            _ => (arg_expr, false),
        };
        if let Expr::Call { callee, args, .. } = candidate {
            let slice = match callee.as_ref() {
                Expr::Ident(n, _) => n == "__minst_str_slice" && self.current_mod == "std.json",
                Expr::Member { object, field, .. } if empty_default && field == "slice" => {
                    matches!(object.as_ref(), Expr::Ident(alias, _) if fb.lookup(alias).is_none() && self.resolve_import_mod(alias).as_deref() == Some("std.str"))
                }
                _ => false,
            };
            if slice
                && args.len() == 3
                && matches!(
                    target_ty,
                    IrType::Int(IntKind::I64) | IrType::Float(FloatKind::F64)
                )
                && args[1..]
                    .iter()
                    .all(|arg| matches!(arg.expr, Expr::Int(..)) || fb.is_place(&arg.expr))
            {
                // A bound can be a place with an effectful index, including
                // one that propagates out of the call. Keep the text (or the
                // owner of a borrowed field) pending through both evaluations.
                let mut cleanup = Vec::new();
                let (s, _) =
                    self.emit_read_value(fb, &args[0].expr, Some(&IrType::Str), &mut cleanup);
                let offset = IrType::Int(IntKind::Usize);
                let (start, a) = self.emit_expr(fb, &args[1].expr, Some(&offset));
                let start = self.coerce_value(fb, start, &a, &offset);
                let (end, b) = self.emit_expr(fb, &args[2].expr, Some(&offset));
                let end = self.coerce_value(fb, end, &b, &offset);
                let view = fb.tmp();
                let ptr = fb.tmp();
                let len = fb.tmp();
                let r = fb.tmp();
                let kind = if matches!(target_ty, IrType::Int(_)) {
                    "i64"
                } else {
                    "f64"
                };
                let result = IrType::Result(Box::new(target_ty), Box::new(IrType::Str));
                fb.emit(format!("{view} = call {{ ptr, i64 }} @__minst_byte_view(%MinstStr {s}, i64 {start}, i64 {end})"));
                fb.emit(format!("{ptr} = extractvalue {{ ptr, i64 }} {view}, 0"));
                fb.emit(format!("{len} = extractvalue {{ ptr, i64 }} {view}, 1"));
                fb.emit(format!(
                    "{r} = call {} @__minst_parse_{kind}_bytes(ptr {ptr}, i64 {len})",
                    result.llvm_val_ty()
                ));
                self.release_read_args(fb, cleanup);
                return (r, result);
            }
        }
        let (sval, sty) = self.emit_expr(fb, arg_expr, Some(&IrType::Str));
        if sty != IrType::Str {
            self.error("E304", span, "`parse` expects a `str` argument");
        }
        let res = self.emit_parse_value(fb, sval.clone(), &target_ty, span);
        self.drop_if_temp(fb, arg_expr, sval, &sty);
        res
    }

    pub(super) fn emit_parse_value(
        &mut self,
        fb: &mut FnBuilder,
        sval: String,
        target_ty: &IrType,
        span: Span,
    ) -> (String, IrType) {
        let res_ty = IrType::Result(Box::new(target_ty.clone()), Box::new(IrType::Str));
        let res_lty = res_ty.llvm_val_ty();
        match target_ty {
            IrType::Bool
            | IrType::Float(_)
            | IrType::Int(IntKind::I64 | IntKind::Isize | IntKind::U64 | IntKind::Usize) => {
                let kind = match target_ty {
                    IrType::Int(IntKind::Isize) => "i64".into(),
                    IrType::Int(IntKind::Usize) => "u64".into(),
                    _ => target_ty.mangle(),
                };
                let r = fb.tmp();
                fb.emit(format!(
                    "{r} = call {res_lty} @__minst_parse_{kind}(%MinstStr {sval})"
                ));
                (r, res_ty)
            }
            IrType::Int(
                kind @ (IntKind::I8
                | IntKind::I16
                | IntKind::I32
                | IntKind::U8
                | IntKind::U16
                | IntKind::U32),
            ) => self.emit_parse_narrow_int(fb, sval, *kind, res_ty),
            _ => {
                self.error("E304", span, "unsupported target type for `parse<T>`");
                ("zeroinitializer".to_string(), res_ty)
            }
        }
    }

    fn emit_parse_narrow_int(
        &self,
        fb: &mut FnBuilder,
        sval: String,
        kind: IntKind,
        res_ty: IrType,
    ) -> (String, IrType) {
        let res_lty = res_ty.llvm_val_ty();
        let bits_ty = kind.llvm_ty();
        let parser_sym = if kind.is_signed() {
            "@__minst_parse_i64"
        } else {
            "@__minst_parse_u64"
        };
        let raw = fb.tmp();
        fb.emit(format!(
            "{} = call {{ i8, i64, %MinstStr }} {}(%MinstStr {})",
            raw, parser_sym, sval
        ));
        let slot = fb.alloca("parse_res", &res_lty);
        let tag = fb.tmp();
        let is_ok = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue {{ i8, i64, %MinstStr }} {}, 0",
            tag, raw
        ));
        fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
        let check_lbl = fb.label("parse.range");
        let err_lbl = fb.label("parse.err");
        let ok_lbl = fb.label("parse.ok");
        let oor_lbl = fb.label("parse.oor");
        let done_lbl = fb.label("parse.done");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_ok, check_lbl, err_lbl
        ));

        fb.start_block(&check_lbl);
        let val64 = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue {{ i8, i64, %MinstStr }} {}, 1",
            val64, raw
        ));
        let in_rng = match kind {
            IntKind::I8 | IntKind::I16 | IntKind::I32 => {
                let (min_v, max_v): (i64, i64) = match kind {
                    IntKind::I8 => (i8::MIN as i64, i8::MAX as i64),
                    IntKind::I16 => (i16::MIN as i64, i16::MAX as i64),
                    IntKind::I32 => (i32::MIN as i64, i32::MAX as i64),
                    _ => unreachable!(),
                };
                let ge = fb.tmp();
                let le = fb.tmp();
                let both = fb.tmp();
                fb.emit(format!("{} = icmp sge i64 {}, {}", ge, val64, min_v));
                fb.emit(format!("{} = icmp sle i64 {}, {}", le, val64, max_v));
                fb.emit(format!("{} = and i1 {}, {}", both, ge, le));
                both
            }
            IntKind::U8 | IntKind::U16 | IntKind::U32 => {
                let max_v: u64 = match kind {
                    IntKind::U8 => u8::MAX as u64,
                    IntKind::U16 => u16::MAX as u64,
                    IntKind::U32 => u32::MAX as u64,
                    _ => unreachable!(),
                };
                let le = fb.tmp();
                fb.emit(format!("{} = icmp ule i64 {}, {}", le, val64, max_v));
                le
            }
            _ => unreachable!(),
        };
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            in_rng, ok_lbl, oor_lbl
        ));

        fb.start_block(&ok_lbl);
        let narrow = fb.tmp();
        let r0 = fb.tmp();
        let r1 = fb.tmp();
        fb.emit(format!("{} = trunc i64 {} to {}", narrow, val64, bits_ty));
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 0, 0",
            r0, res_lty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, {} {}, 1",
            r1, res_lty, r0, bits_ty, narrow
        ));
        fb.emit(format!("store {} {}, ptr {}", res_lty, r1, slot));
        fb.emit(format!("br label %{}", done_lbl));

        fb.start_block(&oor_lbl);
        let es0 = fb.tmp();
        let es1 = fb.tmp();
        let er0 = fb.tmp();
        let er1 = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue %MinstStr zeroinitializer, ptr @.err_parse_range, 0",
            es0
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstStr {}, i64 20, 1",
            es1, es0
        ));
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 1, 0",
            er0, res_lty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, %MinstStr {}, 2",
            er1, res_lty, er0, es1
        ));
        fb.emit(format!("store {} {}, ptr {}", res_lty, er1, slot));
        fb.emit(format!("br label %{}", done_lbl));

        fb.start_block(&err_lbl);
        let e_msg = fb.tmp();
        let pe0 = fb.tmp();
        let pe1 = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue {{ i8, i64, %MinstStr }} {}, 2",
            e_msg, raw
        ));
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 1, 0",
            pe0, res_lty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, %MinstStr {}, 2",
            pe1, res_lty, pe0, e_msg
        ));
        fb.emit(format!("store {} {}, ptr {}", res_lty, pe1, slot));
        fb.emit(format!("br label %{}", done_lbl));

        fb.start_block(&done_lbl);
        let out = fb.tmp();
        fb.emit(format!("{} = load {}, ptr {}", out, res_lty, slot));
        (out, res_ty)
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn byte_writes_pass_a_non_null_buffer_to_lml() {
        let out = crate::compile_to_llvm_ir(
            "empty.ms",
            r#"use std.fs
use std.net
fn main() -> Result<(), str> {
    fs.write_bytes("a", [])?
    let f = fs.File.open_write("a")?
    let _ = f.write([])?
    let s = net.TcpStream.connect("127.0.0.1:1", 1)?
    s.send_bytes([])?
    return ok(())
}"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        for symbol in [
            "@lml_fs_write_file_direct_status(",
            "@lml_fs_write(",
            "@lml_tcp_send_all(",
        ] {
            assert!(
                ir.split("\ndefine ").any(|body| {
                    let Some((before, call)) = body.split_once(symbol) else {
                        return false;
                    };
                    let Some(input) = before
                        .lines()
                        .rev()
                        .find(|l| l.contains("select i1") && l.contains("ptr @.str_empty"))
                    else {
                        return false;
                    };
                    let ptr = input.split_whitespace().next().unwrap();
                    call.lines()
                        .next()
                        .unwrap()
                        .contains(&format!("ptr {ptr},"))
                }),
                "{symbol}"
            );
        }
    }

    #[test]
    fn indexed_slice_bounds_keep_the_bounded_parser() {
        for ty in ["i64", "f64"] {
            let source = r#"use std.str
fn number(s:str, offsets:[usize], i:usize?)->Result<T,str>? {
    return some(parse<T>(str.slice(s, offsets[i?], offsets[1]) ?? ""))
}
fn main() { print(number("42", [0,2], some(0))) }"#
                .replace('T', ty);
            let out = crate::compile_to_llvm_ir("bounded.ms", &source);
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            let ir = out.llvm_ir.unwrap();
            let body = ir
                .split("\ndefine ")
                .find(|f| {
                    f.lines()
                        .next()
                        .is_some_and(|line| line.contains("@minst_fn_number("))
                })
                .unwrap();
            assert!(body.contains(&format!("@__minst_parse_{ty}_bytes(")));
        }
    }
}
