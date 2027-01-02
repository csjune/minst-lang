use std::collections::HashSet;

use crate::ast::BinaryOp;

use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    pub(super) fn contains_float(&self, ty: &IrType) -> bool {
        let mut visited = HashSet::new();
        self.contains_float_rec(ty, &mut visited)
    }

    fn contains_float_rec(&self, ty: &IrType, visited: &mut HashSet<String>) -> bool {
        match ty {
            IrType::Float(_) => true,
            IrType::Unit | IrType::Bool | IrType::Char | IrType::Int(_) | IrType::Str => false,
            IrType::List(inner) | IrType::Option(inner) => self.contains_float_rec(inner, visited),
            IrType::Map(k, v) | IrType::Result(k, v) => {
                self.contains_float_rec(k, visited) || self.contains_float_rec(v, visited)
            }
            IrType::Struct(name) => {
                if !visited.insert(format!("S:{name}")) {
                    return false;
                }
                self.struct_layouts.get(name).is_some_and(|l| {
                    l.field_types
                        .iter()
                        .any(|(_, fty)| self.contains_float_rec(fty, visited))
                })
            }
            IrType::Enum(name) => {
                if !visited.insert(format!("E:{name}")) {
                    return false;
                }
                self.enum_layouts.get(name).is_some_and(|el| {
                    el.variants.values().any(|vl| {
                        vl.field_types
                            .iter()
                            .any(|fty| self.contains_float_rec(fty, visited))
                    })
                })
            }
        }
    }

    pub(super) fn request_eq(&mut self, ty: &IrType) -> String {
        let sym = format!("__minst_eq_{}", ty.mangle());
        if self.emitted_eqs.insert(sym.clone()) {
            self.eq_queue.push_back((sym.clone(), ty.clone(), false));
        }
        sym
    }

    pub(super) fn request_key_eq(&mut self, ty: &IrType) -> String {
        if !self.contains_float(ty) {
            return self.request_eq(ty);
        }
        let sym = format!("__minst_keq_{}", ty.mangle());
        if self.emitted_eqs.insert(sym.clone()) {
            self.eq_queue.push_back((sym.clone(), ty.clone(), true));
        }
        sym
    }

    /// Map-key equality: agrees with canonical float hashing (`-0.0 == +0.0`
    /// and `NaN == NaN`) while leaving ordinary `==` strictly IEEE 754.
    pub(super) fn emit_key_eq(
        &mut self,
        fb: &mut FnBuilder,
        lv: String,
        rv: String,
        ty: &IrType,
    ) -> String {
        if !self.contains_float(ty) {
            return self.emit_binary_op(fb, BinaryOp::Eq, lv, rv, ty).0;
        }
        match ty {
            IrType::Float(k) => {
                let lty = k.llvm_ty();
                let oeq = fb.tmp();
                let l_nan = fb.tmp();
                let r_nan = fb.tmp();
                let both_nan = fb.tmp();
                let eq = fb.tmp();
                fb.emit(format!("{oeq} = fcmp oeq {lty} {lv}, {rv}"));
                fb.emit(format!("{l_nan} = fcmp uno {lty} {lv}, {lv}"));
                fb.emit(format!("{r_nan} = fcmp uno {lty} {rv}, {rv}"));
                fb.emit(format!("{both_nan} = and i1 {l_nan}, {r_nan}"));
                fb.emit(format!("{eq} = or i1 {oeq}, {both_nan}"));
                eq
            }
            _ => {
                let helper = self.request_key_eq(ty);
                let lty = ty.llvm_val_ty();
                let eq = fb.tmp();
                fb.emit(format!("{eq} = call i1 @{helper}({lty} {lv}, {lty} {rv})"));
                eq
            }
        }
    }

    fn emit_eq_operand(
        &mut self,
        fb: &mut FnBuilder,
        lv: String,
        rv: String,
        ty: &IrType,
        key_mode: bool,
    ) -> String {
        if key_mode {
            self.emit_key_eq(fb, lv, rv, ty)
        } else {
            self.emit_binary_op(fb, BinaryOp::Eq, lv, rv, ty).0
        }
    }

    pub(super) fn emit_eq_fn(&mut self, sym: &str, ty: &IrType, key_mode: bool) {
        let lty = ty.llvm_val_ty();
        let mut fb = FnBuilder::new(IrType::Bool);

        match ty {
            IrType::List(elem_ty) => {
                let da = fb.tmp();
                let la = fb.tmp();
                let db = fb.tmp();
                let lb = fb.tmp();
                let len_eq = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstList %a, 0", da));
                fb.emit(format!("{} = extractvalue %MinstList %a, 1", la));
                fb.emit(format!("{} = extractvalue %MinstList %b, 0", db));
                fb.emit(format!("{} = extractvalue %MinstList %b, 1", lb));
                fb.emit(format!("{} = icmp eq i64 {}, {}", len_eq, la, lb));
                let loop_init = fb.label("eq.len_ok");
                let ret_false = fb.label("eq.false");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    len_eq, loop_init, ret_false
                ));

                fb.start_block(&loop_init);
                let idx_slot = fb.alloca("eq_i", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let cond_lbl = fb.label("eq.cond");
                let body_lbl = fb.label("eq.body");
                let step_lbl = fb.label("eq.step");
                let ret_true = fb.label("eq.true");
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&cond_lbl);
                let i = fb.tmp();
                let more = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
                fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, la));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    more, body_lbl, ret_true
                ));

                fb.start_block(&body_lbl);
                let elty = elem_ty.llvm_val_ty();
                let pa = fb.tmp();
                let pb = fb.tmp();
                let va = fb.tmp();
                let vb = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    pa, elty, da, i
                ));
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    pb, elty, db, i
                ));
                fb.emit(format!("{} = load {}, ptr {}", va, elty, pa));
                fb.emit(format!("{} = load {}, ptr {}", vb, elty, pb));
                let eeq = self.emit_eq_operand(&mut fb, va, vb, elem_ty, key_mode);
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    eeq, step_lbl, ret_false
                ));

                fb.start_block(&step_lbl);
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&ret_true);
                fb.emit("ret i1 true".to_string());
                fb.terminated = true;

                fb.start_block(&ret_false);
                fb.emit("ret i1 false".to_string());
                fb.terminated = true;
            }
            IrType::Map(k_ty, v_ty) => {
                let entries_a = fb.tmp();
                let live_a = fb.tmp();
                let ent_len_a = fb.tmp();
                let live_b = fb.tmp();
                let len_eq = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstMap %a, 0", entries_a));
                fb.emit(format!("{} = extractvalue %MinstMap %a, 1", live_a));
                fb.emit(format!("{} = extractvalue %MinstMap %a, 2", ent_len_a));
                fb.emit(format!("{} = extractvalue %MinstMap %b, 1", live_b));
                fb.emit(format!("{} = icmp eq i64 {}, {}", len_eq, live_a, live_b));
                let loop_init = fb.label("eq.len_ok");
                let ret_false = fb.label("eq.false");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    len_eq, loop_init, ret_false
                ));

                fb.start_block(&loop_init);
                let b_slot = fb.alloca("eq_map_b", "%MinstMap");
                fb.emit(format!("store %MinstMap %b, ptr {}", b_slot));
                let idx_slot = fb.alloca("eq_i", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let entry_lty = format!("{{ i8, {}, {} }}", k_ty.llvm_val_ty(), v_ty.llvm_val_ty());
                let cond_lbl = fb.label("eq.cond");
                let body_lbl = fb.label("eq.body");
                let live_lbl = fb.label("eq.live");
                let found_lbl = fb.label("eq.found");
                let step_lbl = fb.label("eq.step");
                let ret_true = fb.label("eq.true");
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&cond_lbl);
                let i = fb.tmp();
                let more = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
                fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, ent_len_a));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    more, body_lbl, ret_true
                ));

                fb.start_block(&body_lbl);
                let pa = fb.tmp();
                let ent = fb.tmp();
                let alive = fb.tmp();
                let is_alive = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    pa, entry_lty, entries_a, i
                ));
                fb.emit(format!("{} = load {}, ptr {}", ent, entry_lty, pa));
                fb.emit(format!("{} = extractvalue {} {}, 0", alive, entry_lty, ent));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_alive, alive));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_alive, live_lbl, step_lbl
                ));

                fb.start_block(&live_lbl);
                let ka = fb.tmp();
                let va = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 1", ka, entry_lty, ent));
                fb.emit(format!("{} = extractvalue {} {}, 2", va, entry_lty, ent));
                let (opt_vb, opt_ty) = self.emit_map_get(&mut fb, &b_slot, k_ty, v_ty, &ka);
                let otag = fb.tmp();
                let has_key = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 0",
                    otag,
                    opt_ty.llvm_val_ty(),
                    opt_vb
                ));
                fb.emit(format!("{} = icmp eq i8 {}, 1", has_key, otag));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    has_key, found_lbl, ret_false
                ));

                fb.start_block(&found_lbl);
                let vb = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 1",
                    vb,
                    opt_ty.llvm_val_ty(),
                    opt_vb
                ));
                let veq = self.emit_eq_operand(&mut fb, va, vb, v_ty, key_mode);
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    veq, step_lbl, ret_false
                ));

                fb.start_block(&step_lbl);
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&ret_true);
                fb.emit("ret i1 true".to_string());
                fb.terminated = true;

                fb.start_block(&ret_false);
                fb.emit("ret i1 false".to_string());
                fb.terminated = true;
            }
            IrType::Option(inner) => {
                let ta = fb.tmp();
                let tb = fb.tmp();
                let tag_eq = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %a, 0", ta, lty));
                fb.emit(format!("{} = extractvalue {} %b, 0", tb, lty));
                fb.emit(format!("{} = icmp eq i8 {}, {}", tag_eq, ta, tb));
                let same_tag = fb.label("eq.same");
                let ret_false = fb.label("eq.false");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    tag_eq, same_tag, ret_false
                ));

                fb.start_block(&same_tag);
                let is_some = fb.tmp();
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, ta));
                let some_lbl = fb.label("eq.some");
                let none_lbl = fb.label("eq.none");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, some_lbl, none_lbl
                ));

                fb.start_block(&some_lbl);
                let va = fb.tmp();
                let vb = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %a, 1", va, lty));
                fb.emit(format!("{} = extractvalue {} %b, 1", vb, lty));
                let eq = self.emit_eq_operand(&mut fb, va, vb, inner, key_mode);
                fb.emit(format!("ret i1 {}", eq));
                fb.terminated = true;

                fb.start_block(&none_lbl);
                fb.emit("ret i1 true".to_string());
                fb.terminated = true;

                fb.start_block(&ret_false);
                fb.emit("ret i1 false".to_string());
                fb.terminated = true;
            }
            IrType::Result(ok, err) => {
                let ta = fb.tmp();
                let tb = fb.tmp();
                let tag_eq = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %a, 0", ta, lty));
                fb.emit(format!("{} = extractvalue {} %b, 0", tb, lty));
                fb.emit(format!("{} = icmp eq i8 {}, {}", tag_eq, ta, tb));
                let same_tag = fb.label("eq.same");
                let ret_false = fb.label("eq.false");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    tag_eq, same_tag, ret_false
                ));

                fb.start_block(&same_tag);
                let is_ok = fb.tmp();
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, ta));
                let ok_lbl = fb.label("eq.ok");
                let err_lbl = fb.label("eq.err");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                let oa = fb.tmp();
                let ob = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %a, 1", oa, lty));
                fb.emit(format!("{} = extractvalue {} %b, 1", ob, lty));
                let oeq = self.emit_eq_operand(&mut fb, oa, ob, ok, key_mode);
                fb.emit(format!("ret i1 {}", oeq));
                fb.terminated = true;

                fb.start_block(&err_lbl);
                let ea = fb.tmp();
                let eb = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %a, 2", ea, lty));
                fb.emit(format!("{} = extractvalue {} %b, 2", eb, lty));
                let eeq = self.emit_eq_operand(&mut fb, ea, eb, err, key_mode);
                fb.emit(format!("ret i1 {}", eeq));
                fb.terminated = true;

                fb.start_block(&ret_false);
                fb.emit("ret i1 false".to_string());
                fb.terminated = true;
            }
            IrType::Struct(sname) => {
                let ret_false = fb.label("eq.false");
                let mut used_false = false;
                if let Some(layout) = self.struct_layouts.get(sname).cloned() {
                    for (idx, (_, fty)) in layout.field_types.iter().enumerate() {
                        let fa = fb.tmp();
                        let fbv = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} %a, {}", fa, lty, idx));
                        fb.emit(format!("{} = extractvalue {} %b, {}", fbv, lty, idx));
                        let feq = self.emit_eq_operand(&mut fb, fa, fbv, fty, key_mode);
                        let next_lbl = fb.label("eq.next");
                        fb.emit(format!(
                            "br i1 {}, label %{}, label %{}",
                            feq, next_lbl, ret_false
                        ));
                        used_false = true;
                        fb.start_block(&next_lbl);
                    }
                }
                fb.emit("ret i1 true".to_string());
                fb.terminated = true;
                if used_false {
                    fb.start_block(&ret_false);
                    fb.emit("ret i1 false".to_string());
                    fb.terminated = true;
                }
            }
            IrType::Enum(ename) => {
                let ta = fb.tmp();
                let tb = fb.tmp();
                let tag_eq = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %a, 0", ta, lty));
                fb.emit(format!("{} = extractvalue {} %b, 0", tb, lty));
                fb.emit(format!("{} = icmp eq i32 {}, {}", tag_eq, ta, tb));
                let same_tag = fb.label("eq.same");
                let ret_false = fb.label("eq.false");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    tag_eq, same_tag, ret_false
                ));

                fb.start_block(&same_tag);
                if let Some(el) = self.enum_layouts.get(ename).cloned() {
                    let has_any_payload = el.variants.values().any(EnumVariantLayout::has_payload);
                    if has_any_payload {
                        let a_slot = fb.alloca("eq_ea", &lty);
                        let b_slot = fb.alloca("eq_eb", &lty);
                        fb.emit(format!("store {} %a, ptr {}", lty, a_slot));
                        fb.emit(format!("store {} %b, ptr {}", lty, b_slot));
                        let pay_a = fb.tmp();
                        let pay_b = fb.tmp();
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                            pay_a, lty, a_slot
                        ));
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                            pay_b, lty, b_slot
                        ));
                        for vname in &el.variant_order {
                            if let Some(vl) = el.variants.get(vname)
                                && vl.has_payload()
                            {
                                let matched = fb.tmp();
                                fb.emit(format!("{} = icmp eq i32 {}, {}", matched, ta, vl.tag));
                                let hit_lbl = fb.label("eq.var");
                                let next_lbl = fb.label("eq.next");
                                fb.emit(format!(
                                    "br i1 {}, label %{}, label %{}",
                                    matched, hit_lbl, next_lbl
                                ));

                                fb.start_block(&hit_lbl);
                                let tup_lty = vl.payload_llvm_ty();
                                for (fi, fty) in vl.field_types.iter().enumerate() {
                                    let fpa = fb.tmp();
                                    let fpb = fb.tmp();
                                    let fa = fb.tmp();
                                    let fbv = fb.tmp();
                                    fb.emit(format!(
                                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                        fpa, tup_lty, pay_a, fi
                                    ));
                                    fb.emit(format!(
                                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                        fpb, tup_lty, pay_b, fi
                                    ));
                                    fb.emit(format!(
                                        "{} = load {}, ptr {}",
                                        fa,
                                        fty.llvm_val_ty(),
                                        fpa
                                    ));
                                    fb.emit(format!(
                                        "{} = load {}, ptr {}",
                                        fbv,
                                        fty.llvm_val_ty(),
                                        fpb
                                    ));
                                    let feq = self.emit_eq_operand(&mut fb, fa, fbv, fty, key_mode);
                                    let fnext = fb.label("eq.fnext");
                                    fb.emit(format!(
                                        "br i1 {}, label %{}, label %{}",
                                        feq, fnext, ret_false
                                    ));
                                    fb.start_block(&fnext);
                                }
                                fb.emit("ret i1 true".to_string());
                                fb.terminated = true;

                                fb.start_block(&next_lbl);
                            }
                        }
                    }
                }
                fb.emit("ret i1 true".to_string());
                fb.terminated = true;

                fb.start_block(&ret_false);
                fb.emit("ret i1 false".to_string());
                fb.terminated = true;
            }
            _ => {
                fb.emit("ret i1 true".to_string());
                fb.terminated = true;
            }
        }

        self.finish_function(
            format!("define i1 @{}({} %a, {} %b) nounwind", sym, lty, lty),
            &fb,
        );
    }
}
