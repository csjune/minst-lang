use std::collections::HashSet;

use crate::ast::Expr;

use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    pub(super) fn has_custom_drop_struct(&self, sname: &str) -> bool {
        let base = self
            .mono_type_base
            .get(sname)
            .map(String::as_str)
            .unwrap_or(sname);
        self.type_decls.get(base).is_some_and(|td| {
            td.traits.iter().any(|t| t == "Drop") && td.methods.iter().any(|m| m.name == "drop")
        })
    }

    pub(super) fn has_custom_drop(&self, ty: &IrType) -> bool {
        let mut visited = HashSet::new();
        self.has_custom_drop_rec(ty, &mut visited)
    }

    fn has_custom_drop_rec(&self, ty: &IrType, visited: &mut HashSet<String>) -> bool {
        match ty {
            IrType::Unit
            | IrType::Bool
            | IrType::Char
            | IrType::Int(_)
            | IrType::Float(_)
            | IrType::Str => false,
            IrType::List(inner) | IrType::Option(inner) => self.has_custom_drop_rec(inner, visited),
            IrType::Map(k, v) | IrType::Result(k, v) => {
                self.has_custom_drop_rec(k, visited) || self.has_custom_drop_rec(v, visited)
            }
            IrType::Struct(name) => {
                if !visited.insert(format!("S:{}", name)) {
                    return false;
                }
                if self.has_custom_drop_struct(name) {
                    return true;
                }
                self.struct_layouts.get(name).is_some_and(|l| {
                    l.field_types
                        .iter()
                        .any(|(_, fty)| self.has_custom_drop_rec(fty, visited))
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
                            .any(|fty| self.has_custom_drop_rec(fty, visited))
                    })
                })
            }
        }
    }

    pub(super) fn needs_drop(&self, ty: &IrType) -> bool {
        self.needs_deep_copy(ty) || self.has_custom_drop(ty)
    }

    pub(super) fn request_dropper(&mut self, ty: &IrType) -> String {
        let sym = format!("__minst_drop_{}", ty.mangle());
        if self.emitted_droppers.insert(sym.clone()) {
            self.drop_queue.push_back((sym.clone(), ty.clone()));
        }
        sym
    }

    pub(super) fn emit_drop_val(&mut self, fb: &mut FnBuilder, val: String, ty: &IrType) {
        if fb.terminated || !self.needs_drop(ty) {
            return;
        }
        if *ty == IrType::Str {
            fb.emit(format!("call void @__minst_str_drop(%MinstStr {})", val));
            return;
        }
        let helper = self.request_dropper(ty);
        fb.emit(format!(
            "call void @{}({} {})",
            helper,
            ty.llvm_val_ty(),
            val
        ));
    }

    pub(super) fn emit_drop_slot(&mut self, fb: &mut FnBuilder, slot_ptr: &str, ty: &IrType) {
        self.emit_drop_slot_flagged(fb, slot_ptr, ty, None);
    }

    pub(super) fn emit_drop_slot_flagged(
        &mut self,
        fb: &mut FnBuilder,
        slot_ptr: &str,
        ty: &IrType,
        drop_flag: Option<&str>,
    ) {
        if fb.terminated || !self.needs_drop(ty) {
            return;
        }
        if let Some(fp) = drop_flag {
            let live = fb.tmp();
            fb.emit(format!("{} = load i1, ptr {}", live, fp));
            let run_lbl = fb.label("drop.live");
            let skip_lbl = fb.label("drop.skip");
            fb.emit(format!(
                "br i1 {}, label %{}, label %{}",
                live, run_lbl, skip_lbl
            ));
            fb.start_block(&run_lbl);
            fb.emit(format!("store i1 false, ptr {}", fp));
            let v = fb.tmp();
            fb.emit(format!(
                "{} = load {}, ptr {}",
                v,
                ty.llvm_val_ty(),
                slot_ptr
            ));
            self.emit_drop_val(fb, v, ty);
            fb.emit(format!("br label %{}", skip_lbl));
            fb.start_block(&skip_lbl);
            return;
        }
        let v = fb.tmp();
        fb.emit(format!(
            "{} = load {}, ptr {}",
            v,
            ty.llvm_val_ty(),
            slot_ptr
        ));
        self.emit_drop_val(fb, v, ty);
    }

    pub(super) fn emit_drop_top_scope(&mut self, fb: &mut FnBuilder) {
        if fb.terminated {
            return;
        }
        if let Some(owned) = fb.scope_owned.last().cloned() {
            for (ptr, ty, flag) in owned.into_iter().rev() {
                self.emit_drop_slot_flagged(fb, &ptr, &ty, flag.as_deref());
            }
        }
    }

    pub(super) fn emit_drop_scopes_from(&mut self, fb: &mut FnBuilder, min_depth: usize) {
        if fb.terminated {
            return;
        }
        let scopes_to_drop: Vec<Vec<(String, IrType, Option<String>)>> =
            if min_depth < fb.scope_owned.len() {
                fb.scope_owned[min_depth..].to_vec()
            } else {
                Vec::new()
            };
        for scope in scopes_to_drop.into_iter().rev() {
            for (ptr, ty, flag) in scope.into_iter().rev() {
                self.emit_drop_slot_flagged(fb, &ptr, &ty, flag.as_deref());
            }
        }
    }

    pub(super) fn drop_if_temp(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        val: String,
        ty: &IrType,
    ) {
        if !fb.is_place(expr) && self.needs_drop(ty) {
            self.emit_drop_val(fb, val, ty);
        }
    }

    // Temporary projections own one field or element. Preserve the normal
    // destruction order for everything else without cloning the selection.
    pub(super) fn drop_fields(
        &mut self,
        fb: &mut FnBuilder,
        owner: &str,
        value: &str,
        selected: Option<usize>,
    ) {
        let fields = self.struct_layouts[owner].field_types.clone();
        for (i, (_, ty)) in fields.iter().enumerate().rev() {
            if selected != Some(i) && self.needs_drop(ty) {
                let field = fb.tmp();
                fb.emit(format!("{field} = extractvalue %type.{owner} {value}, {i}"));
                self.emit_drop_val(fb, field, ty);
            }
        }
    }

    pub(super) fn drop_list_elements(
        &mut self,
        fb: &mut FnBuilder,
        element: &IrType,
        data: &str,
        len: &str,
        selected: Option<&str>,
    ) {
        if !self.needs_drop(element) {
            return;
        }
        let ty = element.llvm_val_ty();
        let slot = fb.alloca("di", "i64");
        let check = fb.label("drop.cond");
        let body = fb.label("drop.body");
        let done = fb.label("drop.done");
        fb.emit(format!("store i64 0, ptr {slot}"));
        fb.emit(format!("br label %{check}"));
        fb.start_block(&check);
        let i = fb.tmp();
        let more = fb.tmp();
        fb.emit(format!("{i} = load i64, ptr {slot}"));
        fb.emit(format!("{more} = icmp slt i64 {i}, {len}"));
        fb.emit(format!("br i1 {more}, label %{body}, label %{done}"));
        fb.start_block(&body);
        let next = fb.tmp();
        fb.emit(format!("{next} = add i64 {i}, 1"));
        fb.emit(format!("store i64 {next}, ptr {slot}"));
        if let Some(selected) = selected {
            let skip = fb.tmp();
            let drop_item = fb.label("drop.item");
            fb.emit(format!("{skip} = icmp eq i64 {i}, {selected}"));
            fb.emit(format!("br i1 {skip}, label %{check}, label %{drop_item}"));
            fb.start_block(&drop_item);
        }
        let ptr = fb.tmp();
        let item = fb.tmp();
        fb.emit(format!(
            "{ptr} = getelementptr inbounds {ty}, ptr {data}, i64 {i}"
        ));
        fb.emit(format!("{item} = load {ty}, ptr {ptr}"));
        self.emit_drop_val(fb, item, element);
        fb.emit(format!("br label %{check}"));
        fb.start_block(&done);
    }

    pub(super) fn emit_dropper_fn(&mut self, sym: &str, ty: &IrType) {
        let lty = ty.llvm_val_ty();
        let mut fb = FnBuilder::new(IrType::Unit);

        match ty {
            IrType::Str => {
                fb.emit("call void @__minst_str_drop(%MinstStr %src)".to_string());
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
            IrType::List(elem_ty) => {
                let data = fb.tmp();
                let len = fb.tmp();
                let is_null = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstList %src, 0", data));
                fb.emit(format!("{} = extractvalue %MinstList %src, 1", len));
                fb.emit(format!("{} = icmp eq ptr {}, null", is_null, data));
                let done_lbl = fb.label("drop.done");
                let free_lbl = fb.label("drop.free");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_null, done_lbl, free_lbl
                ));

                fb.start_block(&free_lbl);
                self.drop_list_elements(&mut fb, elem_ty, &data, &len, None);
                fb.emit(format!("call void @__minst_free(ptr {})", data));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
            IrType::Map(k_ty, v_ty) => {
                let entries = fb.tmp();
                let ent_len = fb.tmp();
                let buckets = fb.tmp();
                let ent_is_null = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstMap %src, 0", entries));
                fb.emit(format!("{} = extractvalue %MinstMap %src, 2", ent_len));
                fb.emit(format!("{} = extractvalue %MinstMap %src, 4", buckets));
                fb.emit(format!("{} = icmp eq ptr {}, null", ent_is_null, entries));
                let free_bkts_lbl = fb.label("drop.bkts");
                let free_ent_lbl = fb.label("drop.ent");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    ent_is_null, free_bkts_lbl, free_ent_lbl
                ));

                fb.start_block(&free_ent_lbl);
                if self.needs_drop(k_ty) || self.needs_drop(v_ty) {
                    let entry_lty =
                        format!("{{ i8, {}, {} }}", k_ty.llvm_val_ty(), v_ty.llvm_val_ty());
                    let idx_slot = fb.alloca("di", "i64");
                    fb.emit(format!("store i64 0, ptr {}", idx_slot));
                    let cond_lbl = fb.label("drop.cond");
                    let body_lbl = fb.label("drop.body");
                    let live_lbl = fb.label("drop.live");
                    let step_lbl = fb.label("drop.step");
                    let end_loop = fb.label("drop.end_loop");
                    fb.emit(format!("br label %{}", cond_lbl));

                    fb.start_block(&cond_lbl);
                    let i = fb.tmp();
                    let more = fb.tmp();
                    fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
                    fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, ent_len));
                    fb.emit(format!(
                        "br i1 {}, label %{}, label %{}",
                        more, body_lbl, end_loop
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
                    if self.needs_drop(k_ty) {
                        let kv = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 1", kv, entry_lty, ent));
                        self.emit_drop_val(&mut fb, kv, k_ty);
                    }
                    if self.needs_drop(v_ty) {
                        let vv = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 2", vv, entry_lty, ent));
                        self.emit_drop_val(&mut fb, vv, v_ty);
                    }
                    fb.emit(format!("br label %{}", step_lbl));

                    fb.start_block(&step_lbl);
                    let ni = fb.tmp();
                    fb.emit(format!("{} = add i64 {}, 1", ni, i));
                    fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                    fb.emit(format!("br label %{}", cond_lbl));

                    fb.start_block(&end_loop);
                }
                fb.emit(format!("call void @__minst_free(ptr {})", entries));
                fb.emit(format!("br label %{}", free_bkts_lbl));

                fb.start_block(&free_bkts_lbl);
                fb.emit(format!("call void @__minst_free(ptr {})", buckets));
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
            IrType::Option(inner) => {
                let tag = fb.tmp();
                let is_some = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                let some_lbl = fb.label("drop.some");
                let done_lbl = fb.label("drop.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, some_lbl, done_lbl
                ));

                fb.start_block(&some_lbl);
                let iv = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 1", iv, lty));
                self.emit_drop_val(&mut fb, iv, inner);
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
            IrType::Result(ok, err) => {
                let tag = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                let ok_lbl = fb.label("drop.ok");
                let err_lbl = fb.label("drop.err");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                if self.needs_drop(ok) {
                    let ov = fb.tmp();
                    fb.emit(format!("{} = extractvalue {} %src, 1", ov, lty));
                    self.emit_drop_val(&mut fb, ov, ok);
                }
                fb.emit("ret void".to_string());
                fb.terminated = true;

                fb.start_block(&err_lbl);
                if self.needs_drop(err) {
                    let ev = fb.tmp();
                    fb.emit(format!("{} = extractvalue {} %src, 2", ev, lty));
                    self.emit_drop_val(&mut fb, ev, err);
                }
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
            IrType::Struct(sname) => {
                let mut cur_val = "%src".to_string();
                if self.has_custom_drop_struct(sname) {
                    let base = self
                        .mono_type_base
                        .get(sname)
                        .cloned()
                        .unwrap_or_else(|| sname.clone());
                    let target_mod = self.type_owner_mod.get(&base).cloned().unwrap_or_default();
                    let drop_decl = self
                        .type_decls
                        .get(&base)
                        .and_then(|td| td.methods.iter().find(|m| m.name == "drop"))
                        .cloned();
                    if let Some(decl) = drop_decl {
                        let drop_sym = if let Some(subst) = self.mono_type_subst.get(sname).cloned()
                        {
                            self.request_mono(&target_mod, &decl, Some(sname), subst)
                        } else {
                            mangle_method(sname, "drop")
                        };
                        let self_slot = fb.alloca("drop_self", &lty);
                        fb.emit(format!("store {} %src, ptr {}", lty, self_slot));
                        fb.emit(format!("call void @{}(ptr {})", drop_sym, self_slot));
                        let reloaded = fb.tmp();
                        fb.emit(format!("{} = load {}, ptr {}", reloaded, lty, self_slot));
                        cur_val = reloaded;
                    }
                }
                self.drop_fields(&mut fb, sname, &cur_val, None);
                fb.emit("ret void".to_string());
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
                            if !vl.field_types.iter().any(|f| self.needs_drop(f)) {
                                continue;
                            }
                            let matched = fb.tmp();
                            fb.emit(format!("{} = icmp eq i32 {}, {}", matched, tag, vl.tag));
                            let hit_lbl = fb.label("drop.var");
                            let next_lbl = fb.label("drop.next");
                            fb.emit(format!(
                                "br i1 {}, label %{}, label %{}",
                                matched, hit_lbl, next_lbl
                            ));

                            fb.start_block(&hit_lbl);
                            let inner_tys: Vec<String> =
                                vl.field_types.iter().map(IrType::llvm_val_ty).collect();
                            let tup_lty = format!("{{ {} }}", inner_tys.join(", "));
                            let tup = fb.tmp();
                            fb.emit(format!("{} = extractvalue {} %src, {}", tup, lty, slot_idx));
                            for (fi, fty) in vl.field_types.iter().enumerate().rev() {
                                if self.needs_drop(fty) {
                                    let fv = fb.tmp();
                                    fb.emit(format!(
                                        "{} = extractvalue {} {}, {}",
                                        fv, tup_lty, tup, fi
                                    ));
                                    self.emit_drop_val(&mut fb, fv, fty);
                                }
                            }
                            fb.emit("ret void".to_string());
                            fb.terminated = true;

                            fb.start_block(&next_lbl);
                        }
                    }
                }
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
            _ => {
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
        }

        self.finish_function(format!("define void @{}({} %src) nounwind", sym, lty), &fb);
    }
}
