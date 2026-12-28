use std::collections::HashSet;

use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    pub(super) fn needs_deep_copy(&self, ty: &IrType) -> bool {
        let mut visited = HashSet::new();
        self.needs_deep_copy_rec(ty, &mut visited)
    }

    pub(super) fn needs_deep_copy_rec(&self, ty: &IrType, visited: &mut HashSet<String>) -> bool {
        match ty {
            IrType::Unit | IrType::Bool | IrType::Char | IrType::Int(_) | IrType::Float(_) => false,
            IrType::Str | IrType::List(_) | IrType::Map(_, _) => true,
            IrType::Option(inner) => self.needs_deep_copy_rec(inner, visited),
            IrType::Result(ok, err) => {
                self.needs_deep_copy_rec(ok, visited) || self.needs_deep_copy_rec(err, visited)
            }
            IrType::Struct(name) => {
                if !visited.insert(format!("S:{}", name)) {
                    return false;
                }
                self.struct_layouts.get(name).is_some_and(|l| {
                    l.field_types
                        .iter()
                        .any(|(_, fty)| self.needs_deep_copy_rec(fty, visited))
                })
            }
            IrType::Enum(name) => {
                if !visited.insert(format!("E:{}", name)) {
                    return false;
                }
                self.enum_layouts.get(name).is_some_and(|el| {
                    el.variants.values().any(|vl| {
                        vl.field_types
                            .iter()
                            .any(|fty| self.needs_deep_copy_rec(fty, visited))
                    })
                })
            }
        }
    }

    pub(super) fn request_cloner(&mut self, ty: &IrType) -> String {
        let sym = format!("__minst_clone_{}", ty.mangle());
        if self.emitted_cloners.insert(sym.clone()) {
            self.clone_queue.push_back((sym.clone(), ty.clone()));
        }
        sym
    }

    pub(super) fn emit_deep_copy(
        &mut self,
        fb: &mut FnBuilder,
        val: String,
        ty: &IrType,
    ) -> String {
        // Specialization can reveal move-only fields hidden behind a generic.
        if self.has_custom_drop(ty) {
            self.error(
                "E215",
                crate::diagnostic::Span::new(1, 1, 0, 1),
                "cannot implicitly copy a move-only resource",
            );
            return val;
        }
        if !self.needs_deep_copy(ty) {
            return val;
        }
        if *ty == IrType::Str {
            let out = fb.tmp();
            fb.emit(format!(
                "{} = call %MinstStr @__minst_str_clone_if_owned(%MinstStr {})",
                out, val
            ));
            return out;
        }
        let helper = self.request_cloner(ty);
        let lty = ty.llvm_val_ty();
        let out = fb.tmp();
        fb.emit(format!(
            "{} = call {} @{}({} {})",
            out, lty, helper, lty, val
        ));
        out
    }

    pub(super) fn emit_explicit_clone(
        &mut self,
        fb: &mut FnBuilder,
        val: String,
        ty: &IrType,
        span: crate::diagnostic::Span,
    ) -> String {
        // The checker cannot see through an unconstrained T until specialization.
        if self.has_custom_drop(ty) {
            self.error("E215", span, "cannot clone a move-only `Drop` resource");
            return val;
        }
        if *ty == IrType::Str {
            let out = fb.tmp();
            fb.emit(format!(
                "{} = call %MinstStr @__minst_str_clone(%MinstStr {})",
                out, val
            ));
            return out;
        }
        self.emit_deep_copy(fb, val, ty)
    }

    pub(super) fn emit_cloner_fn(&mut self, sym: &str, ty: &IrType) {
        let lty = ty.llvm_val_ty();
        let mut fb = FnBuilder::new(ty.clone());

        match ty {
            IrType::List(elem_ty) => {
                let data = fb.tmp();
                let len = fb.tmp();
                let is_empty = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstList %src, 0", data));
                fb.emit(format!("{} = extractvalue %MinstList %src, 1", len));
                fb.emit(format!("{} = icmp eq i64 {}, 0", is_empty, len));
                let empty_lbl = fb.label("clone.empty");
                let alloc_lbl = fb.label("clone.alloc");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_empty, empty_lbl, alloc_lbl
                ));

                fb.start_block(&empty_lbl);
                fb.emit("ret %MinstList zeroinitializer".to_string());
                fb.terminated = true;

                fb.start_block(&alloc_lbl);
                let elem_lty = elem_ty.llvm_val_ty();
                let stride = self.emit_sizeof(&mut fb, &elem_lty);
                let bytes = fb.tmp();
                let new_data = fb.tmp();
                fb.emit(format!(
                    "{} = call i64 @__minst_size_mul(i64 {}, i64 {})",
                    bytes, len, stride
                ));
                fb.emit(format!(
                    "{} = call ptr @__minst_alloc(i64 {})",
                    new_data, bytes
                ));

                if !self.needs_deep_copy(elem_ty) {
                    fb.emit(format!(
                        "call ptr @minst.copy(ptr {}, ptr {}, i64 {})",
                        new_data, data, bytes
                    ));
                } else {
                    let idx_slot = fb.alloca("ci", "i64");
                    fb.emit(format!("store i64 0, ptr {}", idx_slot));
                    let cond_lbl = fb.label("clone.cond");
                    let body_lbl = fb.label("clone.body");
                    let done_lbl = fb.label("clone.done");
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
                    let sp = fb.tmp();
                    let ev = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr {}, ptr {}, i64 {}",
                        sp, elem_lty, data, i
                    ));
                    fb.emit(format!("{} = load {}, ptr {}", ev, elem_lty, sp));
                    let cv = self.emit_deep_copy(&mut fb, ev, elem_ty);
                    let dp = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr {}, ptr {}, i64 {}",
                        dp, elem_lty, new_data, i
                    ));
                    fb.emit(format!("store {} {}, ptr {}", elem_lty, cv, dp));
                    let ni = fb.tmp();
                    fb.emit(format!("{} = add i64 {}, 1", ni, i));
                    fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                    fb.emit(format!("br label %{}", cond_lbl));

                    fb.start_block(&done_lbl);
                }

                let r0 = fb.tmp();
                let r1 = fb.tmp();
                let r2 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue %MinstList zeroinitializer, ptr {}, 0",
                    r0, new_data
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstList {}, i64 {}, 1",
                    r1, r0, len
                ));
                fb.emit(format!(
                    "{} = insertvalue %MinstList {}, i64 {}, 2",
                    r2, r1, len
                ));
                fb.emit(format!("ret %MinstList {}", r2));
                fb.terminated = true;
            }
            IrType::Map(k_ty, v_ty) => {
                let entries = fb.tmp();
                let live_len = fb.tmp();
                let ent_len = fb.tmp();
                let is_empty = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstMap %src, 0", entries));
                fb.emit(format!("{} = extractvalue %MinstMap %src, 1", live_len));
                fb.emit(format!("{} = extractvalue %MinstMap %src, 2", ent_len));
                fb.emit(format!("{} = icmp eq i64 {}, 0", is_empty, live_len));
                let empty_lbl = fb.label("clone.empty");
                let build_lbl = fb.label("clone.build");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_empty, empty_lbl, build_lbl
                ));

                fb.start_block(&empty_lbl);
                fb.emit("ret %MinstMap zeroinitializer".to_string());
                fb.terminated = true;

                fb.start_block(&build_lbl);
                let klty = k_ty.llvm_val_ty();
                let vlty = v_ty.llvm_val_ty();
                let entry_lty = format!("{{ i8, {}, {} }}", klty, vlty);
                let dst_slot = fb.alloca("clone_map", "%MinstMap");
                fb.emit(format!("store %MinstMap zeroinitializer, ptr {}", dst_slot));
                let idx_slot = fb.alloca("ci", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let cond_lbl = fb.label("clone.cond");
                let body_lbl = fb.label("clone.body");
                let live_lbl = fb.label("clone.live");
                let step_lbl = fb.label("clone.step");
                let done_lbl = fb.label("clone.done");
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
                let sp = fb.tmp();
                let ent = fb.tmp();
                let alive = fb.tmp();
                let is_alive = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    sp, entry_lty, entries, i
                ));
                fb.emit(format!("{} = load {}, ptr {}", ent, entry_lty, sp));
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
                let ckv = self.emit_deep_copy(&mut fb, kv, k_ty);
                let cvv = self.emit_deep_copy(&mut fb, vv, v_ty);
                self.emit_map_insert(&mut fb, &dst_slot, k_ty, v_ty, &ckv, &cvv);
                fb.emit(format!("br label %{}", step_lbl));

                fb.start_block(&step_lbl);
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&done_lbl);
                let res = fb.tmp();
                fb.emit(format!("{} = load %MinstMap, ptr {}", res, dst_slot));
                fb.emit(format!("ret %MinstMap {}", res));
                fb.terminated = true;
            }
            IrType::Struct(sname) => {
                let mut cur = "%src".to_string();
                if let Some(layout) = self.struct_layouts.get(sname).cloned() {
                    for (idx, (_, fty)) in layout.field_types.iter().enumerate() {
                        if self.needs_deep_copy(fty) {
                            let fv = fb.tmp();
                            fb.emit(format!("{} = extractvalue {} {}, {}", fv, lty, cur, idx));
                            let cv = self.emit_deep_copy(&mut fb, fv, fty);
                            let next = fb.tmp();
                            fb.emit(format!(
                                "{} = insertvalue {} {}, {} {}, {}",
                                next,
                                lty,
                                cur,
                                fty.llvm_val_ty(),
                                cv,
                                idx
                            ));
                            cur = next;
                        }
                    }
                }
                fb.emit(format!("ret {} {}", lty, cur));
                fb.terminated = true;
            }
            IrType::Option(inner) => {
                let tag = fb.tmp();
                let is_some = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                let some_lbl = fb.label("clone.some");
                let none_lbl = fb.label("clone.none");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, some_lbl, none_lbl
                ));

                fb.start_block(&some_lbl);
                let iv = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 1", iv, lty));
                let cv = self.emit_deep_copy(&mut fb, iv, inner);
                let out = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} %src, {} {}, 1",
                    out,
                    lty,
                    inner.llvm_val_ty(),
                    cv
                ));
                fb.emit(format!("ret {} {}", lty, out));
                fb.terminated = true;

                fb.start_block(&none_lbl);
                fb.emit(format!("ret {} zeroinitializer", lty));
                fb.terminated = true;
            }
            IrType::Result(ok, err) => {
                let tag = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                let ok_lbl = fb.label("clone.ok");
                let err_lbl = fb.label("clone.err");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                if self.needs_deep_copy(ok) {
                    let ov = fb.tmp();
                    fb.emit(format!("{} = extractvalue {} %src, 1", ov, lty));
                    let cov = self.emit_deep_copy(&mut fb, ov, ok);
                    let out = fb.tmp();
                    fb.emit(format!(
                        "{} = insertvalue {} %src, {} {}, 1",
                        out,
                        lty,
                        ok.llvm_val_ty(),
                        cov
                    ));
                    fb.emit(format!("ret {} {}", lty, out));
                } else {
                    fb.emit(format!("ret {} %src", lty));
                }
                fb.terminated = true;

                fb.start_block(&err_lbl);
                if self.needs_deep_copy(err) {
                    let ev = fb.tmp();
                    fb.emit(format!("{} = extractvalue {} %src, 2", ev, lty));
                    let cev = self.emit_deep_copy(&mut fb, ev, err);
                    let out = fb.tmp();
                    fb.emit(format!(
                        "{} = insertvalue {} %src, {} {}, 2",
                        out,
                        lty,
                        err.llvm_val_ty(),
                        cev
                    ));
                    fb.emit(format!("ret {} {}", lty, out));
                } else {
                    fb.emit(format!("ret {} %src", lty));
                }
                fb.terminated = true;
            }
            IrType::Enum(ename) => {
                let tag = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                if let Some(el) = self.enum_layouts.get(ename).cloned() {
                    for vname in &el.variant_order {
                        if let Some(vl) = el.variants.get(vname) {
                            let Some(slot_idx) = vl.tuple_slot else {
                                continue;
                            };
                            if !vl.field_types.iter().any(|f| self.needs_deep_copy(f)) {
                                continue;
                            }
                            let matched = fb.tmp();
                            fb.emit(format!("{} = icmp eq i32 {}, {}", matched, tag, vl.tag));
                            let hit_lbl = fb.label("clone.var");
                            let next_lbl = fb.label("clone.next");
                            fb.emit(format!(
                                "br i1 {}, label %{}, label %{}",
                                matched, hit_lbl, next_lbl
                            ));

                            fb.start_block(&hit_lbl);
                            let inner_tys: Vec<String> =
                                vl.field_types.iter().map(IrType::llvm_val_ty).collect();
                            let tup_lty = format!("{{ {} }}", inner_tys.join(", "));
                            let mut tup = fb.tmp();
                            fb.emit(format!("{} = extractvalue {} %src, {}", tup, lty, slot_idx));
                            for (fi, fty) in vl.field_types.iter().enumerate() {
                                if self.needs_deep_copy(fty) {
                                    let fv = fb.tmp();
                                    fb.emit(format!(
                                        "{} = extractvalue {} {}, {}",
                                        fv, tup_lty, tup, fi
                                    ));
                                    let cv = self.emit_deep_copy(&mut fb, fv, fty);
                                    let nt = fb.tmp();
                                    fb.emit(format!(
                                        "{} = insertvalue {} {}, {} {}, {}",
                                        nt,
                                        tup_lty,
                                        tup,
                                        fty.llvm_val_ty(),
                                        cv,
                                        fi
                                    ));
                                    tup = nt;
                                }
                            }
                            let out = fb.tmp();
                            fb.emit(format!(
                                "{} = insertvalue {} %src, {} {}, {}",
                                out, lty, tup_lty, tup, slot_idx
                            ));
                            fb.emit(format!("ret {} {}", lty, out));
                            fb.terminated = true;

                            fb.start_block(&next_lbl);
                        }
                    }
                }
                fb.emit(format!("ret {} %src", lty));
                fb.terminated = true;
            }
            _ => {
                fb.emit(format!("ret {} %src", lty));
                fb.terminated = true;
            }
        }

        self.finish_function(format!("define {} @{}({} %src)", lty, sym, lty), &fb);
    }
}
