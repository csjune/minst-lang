use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    pub(super) fn request_hasher(&mut self, ty: &IrType) -> String {
        let sym = format!("__minst_hash_{}", ty.mangle());
        if self.emitted_hashers.insert(sym.clone()) {
            self.hash_queue.push_back((sym.clone(), ty.clone()));
        }
        sym
    }

    pub(super) fn emit_hash_val(&mut self, fb: &mut FnBuilder, val: &str, ty: &IrType) -> String {
        match ty {
            IrType::Unit => "0".to_string(),
            IrType::Bool => {
                let z = fb.tmp();
                let h = fb.tmp();
                fb.emit(format!("{} = zext i1 {} to i64", z, val));
                fb.emit(format!("{} = call i64 @__minst_hash_u64(i64 {})", h, z));
                h
            }
            IrType::Char => {
                let z = fb.tmp();
                let h = fb.tmp();
                fb.emit(format!("{} = zext i32 {} to i64", z, val));
                fb.emit(format!("{} = call i64 @__minst_hash_u64(i64 {})", h, z));
                h
            }
            IrType::Int(k) => {
                let v64 = if k.bits() < 64 {
                    let ext = fb.tmp();
                    let op = if k.is_signed() { "sext" } else { "zext" };
                    fb.emit(format!("{} = {} {} {} to i64", ext, op, k.llvm_ty(), val));
                    ext
                } else {
                    val.to_string()
                };
                let h = fb.tmp();
                fb.emit(format!("{} = call i64 @__minst_hash_u64(i64 {})", h, v64));
                h
            }
            IrType::Float(FloatKind::F32) => {
                let is_nan = fb.tmp();
                let is_zero = fb.tmp();
                let raw_bits = fb.tmp();
                let z_bits = fb.tmp();
                let canon_bits = fb.tmp();
                let z = fb.tmp();
                let h = fb.tmp();
                fb.emit(format!("{} = fcmp uno float {}, {}", is_nan, val, val));
                fb.emit(format!(
                    "{} = fcmp oeq float {}, 0.000000e+00",
                    is_zero, val
                ));
                fb.emit(format!("{} = bitcast float {} to i32", raw_bits, val));
                fb.emit(format!(
                    "{} = select i1 {}, i32 0, i32 {}",
                    z_bits, is_zero, raw_bits
                ));
                fb.emit(format!(
                    "{} = select i1 {}, i32 2143289344, i32 {}",
                    canon_bits, is_nan, z_bits
                ));
                fb.emit(format!("{} = zext i32 {} to i64", z, canon_bits));
                fb.emit(format!("{} = call i64 @__minst_hash_u64(i64 {})", h, z));
                h
            }
            IrType::Float(FloatKind::F64) => {
                let is_nan = fb.tmp();
                let is_zero = fb.tmp();
                let raw_bits = fb.tmp();
                let z_bits = fb.tmp();
                let canon_bits = fb.tmp();
                let h = fb.tmp();
                fb.emit(format!("{} = fcmp uno double {}, {}", is_nan, val, val));
                fb.emit(format!(
                    "{} = fcmp oeq double {}, 0.000000e+00",
                    is_zero, val
                ));
                fb.emit(format!("{} = bitcast double {} to i64", raw_bits, val));
                fb.emit(format!(
                    "{} = select i1 {}, i64 0, i64 {}",
                    z_bits, is_zero, raw_bits
                ));
                fb.emit(format!(
                    "{} = select i1 {}, i64 9221120237041090560, i64 {}",
                    canon_bits, is_nan, z_bits
                ));
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_u64(i64 {})",
                    h, canon_bits
                ));
                h
            }
            IrType::Str => {
                self.ensure_decl(
                    "lml_murmur_hash64a",
                    "declare i64 @lml_murmur_hash64a(ptr, i64, i64) nounwind",
                );
                let p = fb.tmp();
                let l = fb.tmp();
                let seed = fb.tmp();
                let h = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, val));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", l, val));
                fb.emit(format!("{} = call i64 @__minst_get_hash_seed()", seed));
                fb.emit(format!(
                    "{} = call i64 @lml_murmur_hash64a(ptr {}, i64 {}, i64 {})",
                    h, p, l, seed
                ));
                h
            }
            _ => {
                let sym = self.request_hasher(ty);
                let h = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @{}({} {})",
                    h,
                    sym,
                    ty.llvm_val_ty(),
                    val
                ));
                h
            }
        }
    }

    pub(super) fn emit_hasher_fn(&mut self, sym: &str, ty: &IrType) {
        let lty = ty.llvm_val_ty();
        let mut fb = FnBuilder::new(IrType::Int(IntKind::U64));

        match ty {
            IrType::Option(inner) => {
                let tag = fb.tmp();
                let is_some = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                let some_lbl = fb.label("hash.some");
                let none_lbl = fb.label("hash.none");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, some_lbl, none_lbl
                ));
                fb.start_block(&none_lbl);
                fb.emit("ret i64 1469598103934665603".to_string());
                fb.terminated = true;
                fb.start_block(&some_lbl);
                let iv = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 1", iv, lty));
                let ih = self.emit_hash_val(&mut fb, &iv, inner);
                let mixed = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_mix(i64 1, i64 {})",
                    mixed, ih
                ));
                fb.emit(format!("ret i64 {}", mixed));
                fb.terminated = true;
            }
            IrType::Result(ok, err) => {
                let tag = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                let ok_lbl = fb.label("hash.ok");
                let err_lbl = fb.label("hash.err");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));
                fb.start_block(&ok_lbl);
                let ov = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 1", ov, lty));
                let oh = self.emit_hash_val(&mut fb, &ov, ok);
                let m1 = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_mix(i64 11, i64 {})",
                    m1, oh
                ));
                fb.emit(format!("ret i64 {}", m1));
                fb.terminated = true;
                fb.start_block(&err_lbl);
                let ev = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 2", ev, lty));
                let eh = self.emit_hash_val(&mut fb, &ev, err);
                let m2 = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_mix(i64 23, i64 {})",
                    m2, eh
                ));
                fb.emit(format!("ret i64 {}", m2));
                fb.terminated = true;
            }
            IrType::List(elem_ty) => {
                let data = fb.tmp();
                let len = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstList %src, 0", data));
                fb.emit(format!("{} = extractvalue %MinstList %src, 1", len));
                let acc_slot = fb.alloca("hacc", "i64");
                let init_h = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_u64(i64 {})",
                    init_h, len
                ));
                fb.emit(format!("store i64 {}, ptr {}", init_h, acc_slot));
                let idx_slot = fb.alloca("hi", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let cond_lbl = fb.label("hash.cond");
                let body_lbl = fb.label("hash.body");
                let done_lbl = fb.label("hash.done");
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&cond_lbl);
                let i = fb.tmp();
                let more = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
                fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, len));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    more, body_lbl, done_lbl
                ));

                fb.start_block(&body_lbl);
                let elty = elem_ty.llvm_val_ty();
                let gep = fb.tmp();
                let ev = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    gep, elty, data, i
                ));
                fb.emit(format!("{} = load {}, ptr {}", ev, elty, gep));
                let eh = self.emit_hash_val(&mut fb, &ev, elem_ty);
                let cur = fb.tmp();
                let nxt = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", cur, acc_slot));
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_mix(i64 {}, i64 {})",
                    nxt, cur, eh
                ));
                fb.emit(format!("store i64 {}, ptr {}", nxt, acc_slot));
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&done_lbl);
                let out = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", out, acc_slot));
                fb.emit(format!("ret i64 {}", out));
                fb.terminated = true;
            }
            IrType::Map(k_ty, v_ty) => {
                // Order-independent hash (sum of per-entry hashes mixed with live_len)
                let entries = fb.tmp();
                let live_len = fb.tmp();
                let ent_len = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstMap %src, 0", entries));
                fb.emit(format!("{} = extractvalue %MinstMap %src, 1", live_len));
                fb.emit(format!("{} = extractvalue %MinstMap %src, 2", ent_len));
                let acc_slot = fb.alloca("hacc", "i64");
                fb.emit(format!("store i64 0, ptr {}", acc_slot));
                let idx_slot = fb.alloca("hi", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let entry_lty = format!("{{ i8, {}, {} }}", k_ty.llvm_val_ty(), v_ty.llvm_val_ty());
                let cond_lbl = fb.label("hash.cond");
                let body_lbl = fb.label("hash.body");
                let live_lbl = fb.label("hash.live");
                let step_lbl = fb.label("hash.step");
                let done_lbl = fb.label("hash.done");
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&cond_lbl);
                let i = fb.tmp();
                let more = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
                fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, ent_len));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    more, body_lbl, done_lbl
                ));

                fb.start_block(&body_lbl);
                let gep = fb.tmp();
                let ent = fb.tmp();
                let alive = fb.tmp();
                let is_alive = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    gep, entry_lty, entries, i
                ));
                fb.emit(format!("{} = load {}, ptr {}", ent, entry_lty, gep));
                fb.emit(format!("{} = extractvalue {} {}, 0", alive, entry_lty, ent));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_alive, alive));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_alive, live_lbl, step_lbl
                ));

                fb.start_block(&live_lbl);
                let kv = fb.tmp();
                let vv = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 1", kv, entry_lty, ent));
                fb.emit(format!("{} = extractvalue {} {}, 2", vv, entry_lty, ent));
                let kh = self.emit_hash_val(&mut fb, &kv, k_ty);
                let vh = self.emit_hash_val(&mut fb, &vv, v_ty);
                let eh = fb.tmp();
                let cur = fb.tmp();
                let nxt = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_mix(i64 {}, i64 {})",
                    eh, kh, vh
                ));
                fb.emit(format!("{} = load i64, ptr {}", cur, acc_slot));
                fb.emit(format!("{} = add i64 {}, {}", nxt, cur, eh));
                fb.emit(format!("store i64 {}, ptr {}", nxt, acc_slot));
                fb.emit(format!("br label %{}", step_lbl));

                fb.start_block(&step_lbl);
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&done_lbl);
                let sum = fb.tmp();
                let fin = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", sum, acc_slot));
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_mix(i64 {}, i64 {})",
                    fin, sum, live_len
                ));
                fb.emit(format!("ret i64 {}", fin));
                fb.terminated = true;
            }
            IrType::Struct(sname) => {
                let mut acc = "1469598103934665603".to_string();
                if let Some(layout) = self.struct_layouts.get(sname).cloned() {
                    for (idx, (_, fty)) in layout.field_types.iter().enumerate() {
                        let fv = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} %src, {}", fv, lty, idx));
                        let fh = self.emit_hash_val(&mut fb, &fv, fty);
                        let nxt = fb.tmp();
                        fb.emit(format!(
                            "{} = call i64 @__minst_hash_mix(i64 {}, i64 {})",
                            nxt, acc, fh
                        ));
                        acc = nxt;
                    }
                }
                fb.emit(format!("ret i64 {}", acc));
                fb.terminated = true;
            }
            IrType::Enum(ename) => {
                let tag = fb.tmp();
                let tag64 = fb.tmp();
                let tag_h = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = sext i32 {} to i64", tag64, tag));
                fb.emit(format!(
                    "{} = call i64 @__minst_hash_u64(i64 {})",
                    tag_h, tag64
                ));
                if let Some(el) = self.enum_layouts.get(ename).cloned() {
                    let has_any_payload = el.variants.values().any(EnumVariantLayout::has_payload);
                    if has_any_payload {
                        let src_slot = fb.alloca("hash_enum", &lty);
                        fb.emit(format!("store {} %src, ptr {}", lty, src_slot));
                        let pay_ptr = fb.tmp();
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                            pay_ptr, lty, src_slot
                        ));
                        for vname in &el.variant_order {
                            if let Some(vl) = el.variants.get(vname)
                                && vl.has_payload()
                            {
                                let matched = fb.tmp();
                                fb.emit(format!("{} = icmp eq i32 {}, {}", matched, tag, vl.tag));
                                let hit_lbl = fb.label("hash.var");
                                let next_lbl = fb.label("hash.next");
                                fb.emit(format!(
                                    "br i1 {}, label %{}, label %{}",
                                    matched, hit_lbl, next_lbl
                                ));

                                fb.start_block(&hit_lbl);
                                let tup_lty = vl.payload_llvm_ty();
                                let mut acc = tag_h.clone();
                                for (fi, fty) in vl.field_types.iter().enumerate() {
                                    let fp = fb.tmp();
                                    let fv = fb.tmp();
                                    fb.emit(format!(
                                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                        fp, tup_lty, pay_ptr, fi
                                    ));
                                    fb.emit(format!(
                                        "{} = load {}, ptr {}",
                                        fv,
                                        fty.llvm_val_ty(),
                                        fp
                                    ));
                                    let fh = self.emit_hash_val(&mut fb, &fv, fty);
                                    let nxt = fb.tmp();
                                    fb.emit(format!(
                                        "{} = call i64 @__minst_hash_mix(i64 {}, i64 {})",
                                        nxt, acc, fh
                                    ));
                                    acc = nxt;
                                }
                                fb.emit(format!("ret i64 {}", acc));
                                fb.terminated = true;

                                fb.start_block(&next_lbl);
                            }
                        }
                    }
                }
                fb.emit(format!("ret i64 {}", tag_h));
                fb.terminated = true;
            }
            _ => {
                let h = self.emit_hash_val(&mut fb, "%src", ty);
                fb.emit(format!("ret i64 {}", h));
                fb.terminated = true;
            }
        }

        self.finish_function(format!("define i64 @{}({} %src) nounwind", sym, lty), &fb);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn map_hashing_uses_canonical_nan_and_per_process_seed() {
        let out = crate::compile_to_llvm_ir(
            "hash.ms",
            r#"fn main() {
    var ms = Map<str, i32>.new()
    ms.insert("a", 1)
    var mf = Map<f64, i32>.new()
    mf.insert(0.0 / 0.0, 2)
    var m32 = Map<f32, i32>.new()
    m32.insert((0.0 as f32) / (0.0 as f32), 3)
}"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        assert!(ir.contains("define internal i64 @__minst_get_hash_seed()"));
        assert!(ir.contains("call i64 @__minst_get_hash_seed()"));
        assert!(ir.contains("9221120237041090560"));
        assert!(ir.contains("2143289344"));
        assert!(ir.contains("fcmp uno double"));
        assert!(ir.contains("fcmp uno float"));
    }
}
