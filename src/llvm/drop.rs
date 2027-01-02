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

    pub(super) fn contains_enum(&self, ty: &IrType, target: &str) -> bool {
        let mut visited = HashSet::new();
        self.contains_enum_rec(ty, target, &mut visited)
    }

    fn contains_enum_rec(&self, ty: &IrType, target: &str, visited: &mut HashSet<String>) -> bool {
        match ty {
            IrType::Enum(name) if name == target => true,
            IrType::Unit
            | IrType::Bool
            | IrType::Char
            | IrType::Int(_)
            | IrType::Float(_)
            | IrType::Str => false,
            IrType::List(inner) | IrType::Option(inner) => {
                self.contains_enum_rec(inner, target, visited)
            }
            IrType::Map(k, v) | IrType::Result(k, v) => {
                self.contains_enum_rec(k, target, visited)
                    || self.contains_enum_rec(v, target, visited)
            }
            IrType::Struct(name) => {
                if !visited.insert(format!("S:{name}")) {
                    return false;
                }
                self.struct_layouts.get(name).is_some_and(|l| {
                    l.field_types
                        .iter()
                        .any(|(_, fty)| self.contains_enum_rec(fty, target, visited))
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
                            .any(|fty| self.contains_enum_rec(fty, target, visited))
                    })
                })
            }
        }
    }

    pub(super) fn is_recursive_enum(&self, ename: &str) -> bool {
        self.enum_layouts.get(ename).is_some_and(|el| {
            el.variants.values().any(|vl| {
                vl.field_types
                    .iter()
                    .any(|fty| self.contains_enum(fty, ename))
            })
        })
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

    fn emit_drop_owned_entry(&mut self, fb: &mut FnBuilder, entry: ScopeOwned) {
        match entry {
            ScopeOwned::Slot(ptr, ty, flag) => {
                self.emit_drop_slot_flagged(fb, &ptr, &ty, flag.as_deref());
            }
            ScopeOwned::ByteBuf(ptr) => {
                fb.emit(format!("call void @lml_buf_free(ptr {})", ptr));
            }
        }
    }

    pub(super) fn emit_drop_top_scope(&mut self, fb: &mut FnBuilder) {
        if fb.terminated {
            return;
        }
        if let Some(owned) = fb.scope_owned.last().cloned() {
            for entry in owned.into_iter().rev() {
                self.emit_drop_owned_entry(fb, entry);
            }
        }
    }

    pub(super) fn emit_drop_scopes_from(&mut self, fb: &mut FnBuilder, min_depth: usize) {
        if fb.terminated {
            return;
        }
        let scopes_to_drop: Vec<Vec<ScopeOwned>> = if min_depth < fb.scope_owned.len() {
            fb.scope_owned[min_depth..].to_vec()
        } else {
            Vec::new()
        };
        for scope in scopes_to_drop.into_iter().rev() {
            for entry in scope.into_iter().rev() {
                self.emit_drop_owned_entry(fb, entry);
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
                if self.is_recursive_enum(ename) {
                    self.emit_recursive_enum_dropper(&mut fb, ename, &lty);
                } else {
                    self.emit_flat_enum_dropper(&mut fb, ename, &lty);
                }
            }
            _ => {
                fb.emit("ret void".to_string());
                fb.terminated = true;
            }
        }

        self.finish_function(format!("define void @{}({} %src) nounwind", sym, lty), &fb);
    }

    fn emit_flat_enum_dropper(&mut self, fb: &mut FnBuilder, ename: &str, lty: &str) {
        let tag = fb.tmp();
        fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
        if let Some(el) = self.enum_layouts.get(ename).cloned() {
            let drop_variants: Vec<_> = el
                .variant_order
                .iter()
                .filter_map(|vname| el.variants.get(vname))
                .filter(|vl| vl.has_payload() && vl.field_types.iter().any(|f| self.needs_drop(f)))
                .cloned()
                .collect();
            if !drop_variants.is_empty() {
                let src_slot = fb.alloca("drop_enum", lty);
                fb.emit(format!("store {} %src, ptr {}", lty, src_slot));
                let pay_ptr = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    pay_ptr, lty, src_slot
                ));
                let done_lbl = fb.label("drop.done");
                let mut cases = Vec::with_capacity(drop_variants.len());
                let mut var_labels = Vec::with_capacity(drop_variants.len());
                for vl in &drop_variants {
                    let lbl = fb.label("drop.var");
                    cases.push(format!("i32 {}, label %{}", vl.tag, lbl));
                    var_labels.push(lbl);
                }
                fb.emit(format!(
                    "switch i32 {}, label %{} [ {} ]",
                    tag,
                    done_lbl,
                    cases.join(" ")
                ));
                for (vl, hit_lbl) in drop_variants.iter().zip(var_labels) {
                    fb.start_block(&hit_lbl);
                    let tup_lty = vl.payload_llvm_ty();
                    for (fi, fty) in vl.field_types.iter().enumerate().rev() {
                        if self.needs_drop(fty) {
                            let fp = fb.tmp();
                            let fv = fb.tmp();
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                fp, tup_lty, pay_ptr, fi
                            ));
                            fb.emit(format!("{} = load {}, ptr {}", fv, fty.llvm_val_ty(), fp));
                            self.emit_drop_val(fb, fv, fty);
                        }
                    }
                    fb.emit("ret void".to_string());
                    fb.terminated = true;
                }
                fb.start_block(&done_lbl);
            }
        }
        fb.emit("ret void".to_string());
        fb.terminated = true;
    }

    fn ensure_drop_wl_push(&mut self, ename: &str, lty: &str) -> String {
        let mangle = IrType::Enum(ename.to_string()).mangle();
        let push_sym = format!("__minst_drop_wl_push_{}", mangle);
        let ir = format!(
            r#"define internal void @{push_sym}(ptr %wl_slot, ptr %item_ptr) nounwind {{
entry:
  %wl = load %MinstList, ptr %wl_slot
  %data = extractvalue %MinstList %wl, 0
  %len = extractvalue %MinstList %wl, 1
  %cap = extractvalue %MinstList %wl, 2
  %need_grow = icmp sge i64 %len, %cap
  br i1 %need_grow, label %grow, label %store
grow:
  %is_zero = icmp eq i64 %cap, 0
  %dbl = call i64 @__minst_size_mul(i64 %cap, i64 2)
  %ncap = select i1 %is_zero, i64 16, i64 %dbl
  %szp = getelementptr {lty}, ptr null, i32 1
  %stride = ptrtoint ptr %szp to i64
  %bytes = call i64 @__minst_size_mul(i64 %ncap, i64 %stride)
  %ndata = call ptr @lml_realloc(ptr %data, i64 %bytes)
  %valid = call ptr @__minst_require_memory(ptr %ndata)
  br label %store
store:
  %cur_data = phi ptr [ %data, %entry ], [ %valid, %grow ]
  %cur_cap = phi i64 [ %cap, %entry ], [ %ncap, %grow ]
  %dst = getelementptr inbounds {lty}, ptr %cur_data, i64 %len
  %val = load {lty}, ptr %item_ptr
  store {lty} %val, ptr %dst
  %nlen = add i64 %len, 1
  %u0 = insertvalue %MinstList zeroinitializer, ptr %cur_data, 0
  %u1 = insertvalue %MinstList %u0, i64 %nlen, 1
  %u2 = insertvalue %MinstList %u1, i64 %cur_cap, 2
  store %MinstList %u2, ptr %wl_slot
  ret void
}}
"#
        );
        self.ensure_helper(&push_sym, &ir);
        push_sym
    }

    /// Iterative heap-worklist dropper so deeply nested recursive enums never
    /// overflow the call stack.
    fn emit_recursive_enum_dropper(&mut self, fb: &mut FnBuilder, ename: &str, lty: &str) {
        let push_sym = self.ensure_drop_wl_push(ename, lty);
        let cur_slot = fb.alloca("wl_cur", lty);
        let tmp_slot = fb.alloca("wl_tmp", lty);
        let wl_slot = fb.alloca("wl_buf", "%MinstList");
        fb.emit(format!("store {} %src, ptr {}", lty, cur_slot));
        fb.emit(format!("store %MinstList zeroinitializer, ptr {}", wl_slot));

        let loop_lbl = fb.label("wl.loop");
        let pop_lbl = fb.label("wl.pop");
        let next_lbl = fb.label("wl.next");
        let free_wl_lbl = fb.label("wl.free");
        let done_lbl = fb.label("wl.done");

        fb.emit(format!("br label %{}", loop_lbl));
        fb.start_block(&loop_lbl);
        let tag_ptr = fb.tmp();
        let tag = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            tag_ptr, lty, cur_slot
        ));
        fb.emit(format!("{} = load i32, ptr {}", tag, tag_ptr));

        if let Some(el) = self.enum_layouts.get(ename).cloned() {
            let drop_variants: Vec<_> = el
                .variant_order
                .iter()
                .filter_map(|vname| el.variants.get(vname))
                .filter(|vl| vl.has_payload() && vl.field_types.iter().any(|f| self.needs_drop(f)))
                .cloned()
                .collect();
            if !drop_variants.is_empty() {
                let pay_ptr = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    pay_ptr, lty, cur_slot
                ));
                let mut cases = Vec::with_capacity(drop_variants.len());
                let mut var_labels = Vec::with_capacity(drop_variants.len());
                for vl in &drop_variants {
                    let lbl = fb.label("wl.var");
                    cases.push(format!("i32 {}, label %{}", vl.tag, lbl));
                    var_labels.push(lbl);
                }
                fb.emit(format!(
                    "switch i32 {}, label %{} [ {} ]",
                    tag,
                    pop_lbl,
                    cases.join(" ")
                ));

                for (vl, hit_lbl) in drop_variants.iter().zip(var_labels) {
                    fb.start_block(&hit_lbl);
                    let tup_lty = vl.payload_llvm_ty();
                    for (fi, fty) in vl.field_types.iter().enumerate().rev() {
                        if self.needs_drop(fty) {
                            let fp = fb.tmp();
                            let fv = fb.tmp();
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                fp, tup_lty, pay_ptr, fi
                            ));
                            fb.emit(format!("{} = load {}, ptr {}", fv, fty.llvm_val_ty(), fp));
                            let mut inline_enums = HashSet::from([ename.to_string()]);
                            self.emit_drop_or_enqueue(
                                fb,
                                fv,
                                fty,
                                ename,
                                &push_sym,
                                &wl_slot,
                                &tmp_slot,
                                &mut inline_enums,
                            );
                        }
                    }
                    fb.emit(format!("br label %{}", pop_lbl));
                }
            } else {
                fb.emit(format!("br label %{}", pop_lbl));
            }
        } else {
            fb.emit(format!("br label %{}", pop_lbl));
        }

        fb.start_block(&pop_lbl);
        let wl = fb.tmp();
        let wl_len = fb.tmp();
        let wl_empty = fb.tmp();
        fb.emit(format!("{} = load %MinstList, ptr {}", wl, wl_slot));
        fb.emit(format!("{} = extractvalue %MinstList {}, 1", wl_len, wl));
        fb.emit(format!("{} = icmp eq i64 {}, 0", wl_empty, wl_len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            wl_empty, free_wl_lbl, next_lbl
        ));

        fb.start_block(&next_lbl);
        let wl_data = fb.tmp();
        let new_len = fb.tmp();
        let top_ptr = fb.tmp();
        let top_val = fb.tmp();
        let wl_upd = fb.tmp();
        fb.emit(format!("{} = extractvalue %MinstList {}, 0", wl_data, wl));
        fb.emit(format!("{} = sub i64 {}, 1", new_len, wl_len));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            top_ptr, lty, wl_data, new_len
        ));
        fb.emit(format!("{} = load {}, ptr {}", top_val, lty, top_ptr));
        fb.emit(format!("store {} {}, ptr {}", lty, top_val, cur_slot));
        fb.emit(format!(
            "{} = insertvalue %MinstList {}, i64 {}, 1",
            wl_upd, wl, new_len
        ));
        fb.emit(format!("store %MinstList {}, ptr {}", wl_upd, wl_slot));
        fb.emit(format!("br label %{}", loop_lbl));

        fb.start_block(&free_wl_lbl);
        let final_data = fb.tmp();
        let has_data = fb.tmp();
        let do_free_lbl = fb.label("wl.dofree");
        fb.emit(format!(
            "{} = extractvalue %MinstList {}, 0",
            final_data, wl
        ));
        fb.emit(format!("{} = icmp ne ptr {}, null", has_data, final_data));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            has_data, do_free_lbl, done_lbl
        ));

        fb.start_block(&do_free_lbl);
        fb.emit(format!("call void @lml_free(ptr {})", final_data));
        fb.emit(format!("br label %{}", done_lbl));

        fb.start_block(&done_lbl);
        fb.emit("ret void".to_string());
        fb.terminated = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_drop_or_enqueue(
        &mut self,
        fb: &mut FnBuilder,
        val: String,
        ty: &IrType,
        target_enum: &str,
        push_sym: &str,
        wl_slot: &str,
        tmp_slot: &str,
        inline_enums: &mut HashSet<String>,
    ) {
        if !self.needs_drop(ty) {
            return;
        }
        if !self.contains_enum(ty, target_enum) {
            self.emit_drop_val(fb, val, ty);
            return;
        }
        match ty {
            IrType::Enum(e) if e == target_enum => {
                fb.emit(format!(
                    "store {} {}, ptr {}",
                    ty.llvm_val_ty(),
                    val,
                    tmp_slot
                ));
                fb.emit(format!(
                    "call void @{}(ptr {}, ptr {})",
                    push_sym, wl_slot, tmp_slot
                ));
            }
            IrType::List(elem_ty) => {
                let data = fb.tmp();
                let len = fb.tmp();
                let is_null = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstList {}, 0", data, val));
                fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, val));
                fb.emit(format!("{} = icmp eq ptr {}, null", is_null, data));
                let done_lbl = fb.label("wll.done");
                let free_lbl = fb.label("wll.free");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_null, done_lbl, free_lbl
                ));

                fb.start_block(&free_lbl);
                let idx_slot = fb.alloca("wll_i", "i64");
                fb.emit(format!("store i64 {}, ptr {}", len, idx_slot));
                let cond_lbl = fb.label("wll.cond");
                let body_lbl = fb.label("wll.body");
                let end_loop = fb.label("wll.end");
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&cond_lbl);
                let cur = fb.tmp();
                let more = fb.tmp();
                fb.emit(format!("{} = load i64, ptr {}", cur, idx_slot));
                fb.emit(format!("{} = icmp sgt i64 {}, 0", more, cur));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    more, body_lbl, end_loop
                ));

                // Push in reverse order so LIFO worklist pops in 0..len order.
                fb.start_block(&body_lbl);
                let idx = fb.tmp();
                let elty = elem_ty.llvm_val_ty();
                let gep = fb.tmp();
                fb.emit(format!("{} = sub i64 {}, 1", idx, cur));
                fb.emit(format!("store i64 {}, ptr {}", idx, idx_slot));
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    gep, elty, data, idx
                ));
                if matches!(elem_ty.as_ref(), IrType::Enum(e) if e == target_enum) {
                    fb.emit(format!(
                        "call void @{}(ptr {}, ptr {})",
                        push_sym, wl_slot, gep
                    ));
                } else {
                    let item = fb.tmp();
                    fb.emit(format!("{} = load {}, ptr {}", item, elty, gep));
                    self.emit_drop_or_enqueue(
                        fb,
                        item,
                        elem_ty,
                        target_enum,
                        push_sym,
                        wl_slot,
                        tmp_slot,
                        inline_enums,
                    );
                }
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&end_loop);
                fb.emit(format!("call void @__minst_free(ptr {})", data));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
            }
            IrType::Map(k_ty, v_ty) => {
                let entries = fb.tmp();
                let ent_len = fb.tmp();
                let buckets = fb.tmp();
                let ent_is_null = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstMap {}, 0", entries, val));
                fb.emit(format!("{} = extractvalue %MinstMap {}, 2", ent_len, val));
                fb.emit(format!("{} = extractvalue %MinstMap {}, 4", buckets, val));
                fb.emit(format!("{} = icmp eq ptr {}, null", ent_is_null, entries));
                let free_bkts_lbl = fb.label("wlm.bkts");
                let free_ent_lbl = fb.label("wlm.ent");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    ent_is_null, free_bkts_lbl, free_ent_lbl
                ));

                fb.start_block(&free_ent_lbl);
                let entry_lty = format!("{{ i8, {}, {} }}", k_ty.llvm_val_ty(), v_ty.llvm_val_ty());
                let idx_slot = fb.alloca("wlm_i", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let cond_lbl = fb.label("wlm.cond");
                let body_lbl = fb.label("wlm.body");
                let live_lbl = fb.label("wlm.live");
                let step_lbl = fb.label("wlm.step");
                let end_loop = fb.label("wlm.end");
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
                let alive_p = fb.tmp();
                let alive = fb.tmp();
                let is_alive = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    gep, entry_lty, entries, i
                ));
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
                    alive_p, entry_lty, gep
                ));
                fb.emit(format!("{} = load i8, ptr {}", alive, alive_p));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_alive, alive));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_alive, live_lbl, step_lbl
                ));

                fb.start_block(&live_lbl);
                if self.needs_drop(k_ty) {
                    let kp = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                        kp, entry_lty, gep
                    ));
                    if matches!(k_ty.as_ref(), IrType::Enum(e) if e == target_enum) {
                        fb.emit(format!(
                            "call void @{}(ptr {}, ptr {})",
                            push_sym, wl_slot, kp
                        ));
                    } else {
                        let kv = fb.tmp();
                        fb.emit(format!("{} = load {}, ptr {}", kv, k_ty.llvm_val_ty(), kp));
                        self.emit_drop_or_enqueue(
                            fb,
                            kv,
                            k_ty,
                            target_enum,
                            push_sym,
                            wl_slot,
                            tmp_slot,
                            inline_enums,
                        );
                    }
                }
                if self.needs_drop(v_ty) {
                    let vp = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 2",
                        vp, entry_lty, gep
                    ));
                    if matches!(v_ty.as_ref(), IrType::Enum(e) if e == target_enum) {
                        fb.emit(format!(
                            "call void @{}(ptr {}, ptr {})",
                            push_sym, wl_slot, vp
                        ));
                    } else {
                        let vv = fb.tmp();
                        fb.emit(format!("{} = load {}, ptr {}", vv, v_ty.llvm_val_ty(), vp));
                        self.emit_drop_or_enqueue(
                            fb,
                            vv,
                            v_ty,
                            target_enum,
                            push_sym,
                            wl_slot,
                            tmp_slot,
                            inline_enums,
                        );
                    }
                }
                fb.emit(format!("br label %{}", step_lbl));

                fb.start_block(&step_lbl);
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&end_loop);
                fb.emit(format!("call void @__minst_free(ptr {})", entries));
                fb.emit(format!("br label %{}", free_bkts_lbl));

                fb.start_block(&free_bkts_lbl);
                fb.emit(format!("call void @__minst_free(ptr {})", buckets));
            }
            IrType::Option(inner) => {
                let olty = ty.llvm_val_ty();
                let tag = fb.tmp();
                let is_some = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, olty, val));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                let some_lbl = fb.label("wlo.some");
                let done_lbl = fb.label("wlo.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, some_lbl, done_lbl
                ));

                fb.start_block(&some_lbl);
                let iv = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 1", iv, olty, val));
                self.emit_drop_or_enqueue(
                    fb,
                    iv,
                    inner,
                    target_enum,
                    push_sym,
                    wl_slot,
                    tmp_slot,
                    inline_enums,
                );
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
            }
            IrType::Result(ok, err) => {
                let rlty = ty.llvm_val_ty();
                let tag = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, rlty, val));
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                let ok_lbl = fb.label("wlr.ok");
                let err_lbl = fb.label("wlr.err");
                let done_lbl = fb.label("wlr.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                if self.needs_drop(ok) {
                    let ov = fb.tmp();
                    fb.emit(format!("{} = extractvalue {} {}, 1", ov, rlty, val));
                    self.emit_drop_or_enqueue(
                        fb,
                        ov,
                        ok,
                        target_enum,
                        push_sym,
                        wl_slot,
                        tmp_slot,
                        inline_enums,
                    );
                }
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&err_lbl);
                if self.needs_drop(err) {
                    let ev = fb.tmp();
                    fb.emit(format!("{} = extractvalue {} {}, 2", ev, rlty, val));
                    self.emit_drop_or_enqueue(
                        fb,
                        ev,
                        err,
                        target_enum,
                        push_sym,
                        wl_slot,
                        tmp_slot,
                        inline_enums,
                    );
                }
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
            }
            IrType::Struct(sname) => {
                let slty = ty.llvm_val_ty();
                let mut cur_val = val;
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
                        let self_slot = fb.alloca("wls_self", &slty);
                        fb.emit(format!("store {} {}, ptr {}", slty, cur_val, self_slot));
                        fb.emit(format!("call void @{}(ptr {})", drop_sym, self_slot));
                        let reloaded = fb.tmp();
                        fb.emit(format!("{} = load {}, ptr {}", reloaded, slty, self_slot));
                        cur_val = reloaded;
                    }
                }
                let fields = self.struct_layouts[sname].field_types.clone();
                for (i, (_, fty)) in fields.iter().enumerate().rev() {
                    if self.needs_drop(fty) {
                        let fv = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, {}", fv, slty, cur_val, i));
                        self.emit_drop_or_enqueue(
                            fb,
                            fv,
                            fty,
                            target_enum,
                            push_sym,
                            wl_slot,
                            tmp_slot,
                            inline_enums,
                        );
                    }
                }
            }
            IrType::Enum(other) => {
                if !inline_enums.insert(other.clone()) {
                    self.emit_drop_val(fb, val, ty);
                    return;
                }
                let elty = ty.llvm_val_ty();
                let tag = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, elty, val));
                if let Some(el) = self.enum_layouts.get(other).cloned() {
                    let drop_variants: Vec<_> = el
                        .variant_order
                        .iter()
                        .filter_map(|vname| el.variants.get(vname))
                        .filter(|vl| {
                            vl.has_payload() && vl.field_types.iter().any(|f| self.needs_drop(f))
                        })
                        .cloned()
                        .collect();
                    if !drop_variants.is_empty() {
                        let slot = fb.alloca("wle_sub", &elty);
                        fb.emit(format!("store {} {}, ptr {}", elty, val, slot));
                        let pay_ptr = fb.tmp();
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                            pay_ptr, elty, slot
                        ));
                        let done_lbl = fb.label("wle.done");
                        let mut cases = Vec::with_capacity(drop_variants.len());
                        let mut var_labels = Vec::with_capacity(drop_variants.len());
                        for vl in &drop_variants {
                            let lbl = fb.label("wle.var");
                            cases.push(format!("i32 {}, label %{}", vl.tag, lbl));
                            var_labels.push(lbl);
                        }
                        fb.emit(format!(
                            "switch i32 {}, label %{} [ {} ]",
                            tag,
                            done_lbl,
                            cases.join(" ")
                        ));
                        for (vl, hit_lbl) in drop_variants.iter().zip(var_labels) {
                            fb.start_block(&hit_lbl);
                            let tup_lty = vl.payload_llvm_ty();
                            for (fi, fty) in vl.field_types.iter().enumerate().rev() {
                                if self.needs_drop(fty) {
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
                                    self.emit_drop_or_enqueue(
                                        fb,
                                        fv,
                                        fty,
                                        target_enum,
                                        push_sym,
                                        wl_slot,
                                        tmp_slot,
                                        inline_enums,
                                    );
                                }
                            }
                            fb.emit(format!("br label %{}", done_lbl));
                        }
                        fb.start_block(&done_lbl);
                    }
                }
                inline_enums.remove(other);
            }
            _ => self.emit_drop_val(fb, val, ty),
        }
    }
}
