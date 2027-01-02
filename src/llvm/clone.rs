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
                let (new_data, bytes) = self.allocate_list_buffer(&mut fb, &elem_lty, &len);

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

                let value = fb.full_list(&new_data, &len);
                fb.emit(format!("ret %MinstList {value}"));
                fb.terminated = true;
            }
            IrType::Map(k_ty, v_ty) => {
                let dst_slot = fb.alloca("clone_map", "%MinstMap");
                self.emit_map_clone_into(&mut fb, "%src", &dst_slot, k_ty, v_ty, None);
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
                if self.is_recursive_enum(ename) {
                    self.emit_recursive_enum_cloner(&mut fb, ename, &lty);
                } else {
                    self.emit_flat_enum_cloner(&mut fb, ename, &lty);
                }
            }
            _ => {
                fb.emit(format!("ret {} %src", lty));
                fb.terminated = true;
            }
        }

        self.finish_function(
            format!("define {} @{}({} %src) nounwind", lty, sym, lty),
            &fb,
        );
    }

    /// Preallocate a cloned map with exact `live_len` entries and `next_pow2(max(8, live_len * 2))`
    /// buckets (always 2 heap allocations for non-empty maps, zero tombstones, zero rehashes).
    fn emit_map_clone_into(
        &mut self,
        fb: &mut FnBuilder,
        src_val: &str,
        dst_slot: &str,
        k_ty: &IrType,
        v_ty: &IrType,
        mut worklist: Option<(&str, &str, &mut HashSet<String>)>,
    ) {
        let entries = fb.tmp();
        let live_len = fb.tmp();
        let ent_len = fb.tmp();
        let is_empty = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue %MinstMap {}, 0",
            entries, src_val
        ));
        fb.emit(format!(
            "{} = extractvalue %MinstMap {}, 1",
            live_len, src_val
        ));
        fb.emit(format!(
            "{} = extractvalue %MinstMap {}, 2",
            ent_len, src_val
        ));
        fb.emit(format!("{} = icmp eq i64 {}, 0", is_empty, live_len));
        let empty_lbl = fb.label("cm.empty");
        let build_lbl = fb.label("cm.build");
        let done_lbl = fb.label("cm.done");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_empty, empty_lbl, build_lbl
        ));

        fb.start_block(&empty_lbl);
        fb.emit(format!("store %MinstMap zeroinitializer, ptr {}", dst_slot));
        fb.emit(format!("br label %{}", done_lbl));

        fb.start_block(&build_lbl);
        let klty = k_ty.llvm_val_ty();
        let vlty = v_ty.llvm_val_ty();
        let entry_lty = format!("{{ i8, {}, {} }}", klty, vlty);

        // Compute bkt_cap = smallest power of 2 >= max(8, live_len * 2).
        let need_bcap = fb.tmp();
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 2)",
            need_bcap, live_len
        ));
        let bcap_pred = fb.current_block.clone();
        let bcap_loop = fb.label("cm.bcap.loop");
        let bcap_step = fb.label("cm.bcap.step");
        let bcap_done = fb.label("cm.bcap.done");
        fb.emit(format!("br label %{}", bcap_loop));

        fb.start_block(&bcap_loop);
        let bcap = fb.tmp();
        let bcap_next = fb.tmp();
        let bcap_small = fb.tmp();
        fb.emit(format!(
            "{} = phi i64 [ 8, %{} ], [ {}, %{} ]",
            bcap, bcap_pred, bcap_next, bcap_step
        ));
        fb.emit(format!(
            "{} = icmp slt i64 {}, {}",
            bcap_small, bcap, need_bcap
        ));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            bcap_small, bcap_step, bcap_done
        ));

        fb.start_block(&bcap_step);
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 2)",
            bcap_next, bcap
        ));
        fb.emit(format!("br label %{}", bcap_loop));

        fb.start_block(&bcap_done);
        let stride = self.emit_sizeof(fb, &entry_lty);
        let ebytes = fb.tmp();
        let new_entries = fb.tmp();
        let bbytes = fb.tmp();
        let new_buckets = fb.tmp();
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 {})",
            ebytes, live_len, stride
        ));
        fb.emit(format!(
            "{} = call ptr @__minst_alloc(i64 {})",
            new_entries, ebytes
        ));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 8)",
            bbytes, bcap
        ));
        fb.emit(format!(
            "{} = call ptr @__minst_alloc(i64 {})",
            new_buckets, bbytes
        ));
        fb.emit(format!(
            "call ptr @memset(ptr {}, i32 255, i64 {})",
            new_buckets, bbytes
        ));

        let mask = fb.tmp();
        fb.emit(format!("{} = sub i64 {}, 1", mask, bcap));
        let idx_slot = fb.alloca("cm_i", "i64");
        let w_slot = fb.alloca("cm_w", "i64");
        let s_slot = fb.alloca("cm_s", "i64");
        fb.emit(format!("store i64 0, ptr {}", idx_slot));
        fb.emit(format!("store i64 0, ptr {}", w_slot));

        let cond_lbl = fb.label("cm.cond");
        let body_lbl = fb.label("cm.body");
        let live_lbl = fb.label("cm.live");
        let probe_lbl = fb.label("cm.probe");
        let place_lbl = fb.label("cm.place");
        let nslot_lbl = fb.label("cm.nslot");
        let step_lbl = fb.label("cm.step");
        let finish_lbl = fb.label("cm.finish");
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&cond_lbl);
        let i = fb.tmp();
        let more = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", i, idx_slot));
        fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, ent_len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            more, body_lbl, finish_lbl
        ));

        fb.start_block(&body_lbl);
        let sp = fb.tmp();
        let alive_p = fb.tmp();
        let alive = fb.tmp();
        let is_alive = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            sp, entry_lty, entries, i
        ));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            alive_p, entry_lty, sp
        ));
        fb.emit(format!("{} = load i8, ptr {}", alive, alive_p));
        fb.emit(format!("{} = icmp eq i8 {}, 1", is_alive, alive));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_alive, live_lbl, step_lbl
        ));

        fb.start_block(&live_lbl);
        let w = fb.tmp();
        let dp = fb.tmp();
        let skp = fb.tmp();
        let kv = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", w, w_slot));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            dp, entry_lty, new_entries, w
        ));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
            skp, entry_lty, sp
        ));
        fb.emit(format!("{} = load {}, ptr {}", kv, klty, skp));
        let ckv = self.emit_deep_copy(fb, kv, k_ty);

        let d_alive = fb.tmp();
        let dkp = fb.tmp();
        let svp = fb.tmp();
        let dvp = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            d_alive, entry_lty, dp
        ));
        fb.emit(format!("store i8 1, ptr {}", d_alive));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
            dkp, entry_lty, dp
        ));
        fb.store_value(k_ty, &ckv, &dkp);
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 2",
            svp, entry_lty, sp
        ));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 2",
            dvp, entry_lty, dp
        ));
        if let Some((target_enum, wl_slot, inline_enums)) = worklist.as_mut()
            && self.contains_enum(v_ty, target_enum)
        {
            self.emit_clone_or_enqueue(fb, &svp, &dvp, v_ty, target_enum, wl_slot, inline_enums);
        } else {
            let vv = fb.tmp();
            fb.emit(format!("{} = load {}, ptr {}", vv, vlty, svp));
            let cvv = self.emit_deep_copy(fb, vv, v_ty);
            fb.store_value(v_ty, &cvv, &dvp);
        }

        let h = self.emit_hash_val(fb, &ckv, k_ty);
        let s0 = fb.tmp();
        fb.emit(format!("{} = and i64 {}, {}", s0, h, mask));
        fb.emit(format!("store i64 {}, ptr {}", s0, s_slot));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&probe_lbl);
        let s = fb.tmp();
        let bgep = fb.tmp();
        let bval = fb.tmp();
        let b_empty = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", s, s_slot));
        fb.emit(format!(
            "{} = getelementptr inbounds i64, ptr {}, i64 {}",
            bgep, new_buckets, s
        ));
        fb.emit(format!("{} = load i64, ptr {}", bval, bgep));
        fb.emit(format!("{} = icmp eq i64 {}, -1", b_empty, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            b_empty, place_lbl, nslot_lbl
        ));

        fb.start_block(&place_lbl);
        let nw = fb.tmp();
        fb.emit(format!("store i64 {}, ptr {}", w, bgep));
        fb.emit(format!("{} = add i64 {}, 1", nw, w));
        fb.emit(format!("store i64 {}, ptr {}", nw, w_slot));
        fb.emit(format!("br label %{}", step_lbl));

        fb.start_block(&nslot_lbl);
        let sp1 = fb.tmp();
        let sn = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", sp1, s));
        fb.emit(format!("{} = and i64 {}, {}", sn, sp1, mask));
        fb.emit(format!("store i64 {}, ptr {}", sn, s_slot));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&step_lbl);
        let ni = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", ni, i));
        fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&finish_lbl);
        let m0 = fb.tmp();
        let m1 = fb.tmp();
        let m2 = fb.tmp();
        let m3 = fb.tmp();
        let m4 = fb.tmp();
        let m5 = fb.tmp();
        let m6 = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue %MinstMap zeroinitializer, ptr {}, 0",
            m0, new_entries
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 1",
            m1, m0, live_len
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 2",
            m2, m1, live_len
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 3",
            m3, m2, live_len
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, ptr {}, 4",
            m4, m3, new_buckets
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 5",
            m5, m4, bcap
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 6",
            m6, m5, live_len
        ));
        fb.emit(format!("store %MinstMap {}, ptr {}", m6, dst_slot));
        fb.emit(format!("br label %{}", done_lbl));

        fb.start_block(&done_lbl);
    }

    fn emit_flat_enum_cloner(&mut self, fb: &mut FnBuilder, ename: &str, lty: &str) {
        let tag = fb.tmp();
        fb.emit(format!("{} = extractvalue {} %src, 0", tag, lty));
        if let Some(el) = self.enum_layouts.get(ename).cloned() {
            let clone_variants: Vec<_> = el
                .variant_order
                .iter()
                .filter_map(|vname| el.variants.get(vname))
                .filter(|vl| {
                    vl.has_payload() && vl.field_types.iter().any(|f| self.needs_deep_copy(f))
                })
                .cloned()
                .collect();
            if !clone_variants.is_empty() {
                let dst_slot = fb.alloca("clone_enum", lty);
                let done_lbl = fb.label("clone.passthrough");
                let mut cases = Vec::with_capacity(clone_variants.len());
                let mut var_labels = Vec::with_capacity(clone_variants.len());
                for vl in &clone_variants {
                    let lbl = fb.label("clone.var");
                    cases.push(format!("i32 {}, label %{}", vl.tag, lbl));
                    var_labels.push(lbl);
                }
                fb.emit(format!(
                    "switch i32 {}, label %{} [ {} ]",
                    tag,
                    done_lbl,
                    cases.join(" ")
                ));
                for (vl, hit_lbl) in clone_variants.iter().zip(var_labels) {
                    fb.start_block(&hit_lbl);
                    fb.emit(format!("store {} %src, ptr {}", lty, dst_slot));
                    let pay_ptr = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                        pay_ptr, lty, dst_slot
                    ));
                    let tup_lty = vl.payload_llvm_ty();
                    for (fi, fty) in vl.field_types.iter().enumerate() {
                        if self.needs_deep_copy(fty) {
                            let fp = fb.tmp();
                            let fv = fb.tmp();
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                fp, tup_lty, pay_ptr, fi
                            ));
                            fb.emit(format!("{} = load {}, ptr {}", fv, fty.llvm_val_ty(), fp));
                            let cv = self.emit_deep_copy(fb, fv, fty);
                            fb.store_value(fty, &cv, &fp);
                        }
                    }
                    let out = fb.tmp();
                    fb.emit(format!("{} = load {}, ptr {}", out, lty, dst_slot));
                    fb.emit(format!("ret {} {}", lty, out));
                    fb.terminated = true;
                }
                fb.start_block(&done_lbl);
            }
        }
        fb.emit(format!("ret {} %src", lty));
        fb.terminated = true;
    }

    fn ensure_clone_wl_push(&mut self) {
        self.ensure_helper(
            "__minst_clone_wl_push",
            r#"define internal void @__minst_clone_wl_push(ptr %wl_slot, ptr %src_p, ptr %dst_p) nounwind {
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
  %bytes = call i64 @__minst_size_mul(i64 %ncap, i64 16)
  %ndata = call ptr @lml_realloc(ptr %data, i64 %bytes)
  %valid = call ptr @__minst_require_memory(ptr %ndata)
  br label %store
store:
  %cur_data = phi ptr [ %data, %entry ], [ %valid, %grow ]
  %cur_cap = phi i64 [ %cap, %entry ], [ %ncap, %grow ]
  %dst = getelementptr inbounds { ptr, ptr }, ptr %cur_data, i64 %len
  %p0 = insertvalue { ptr, ptr } zeroinitializer, ptr %src_p, 0
  %p1 = insertvalue { ptr, ptr } %p0, ptr %dst_p, 1
  store { ptr, ptr } %p1, ptr %dst
  %nlen = add i64 %len, 1
  %u0 = insertvalue %MinstList zeroinitializer, ptr %cur_data, 0
  %u1 = insertvalue %MinstList %u0, i64 %nlen, 1
  %u2 = insertvalue %MinstList %u1, i64 %cur_cap, 2
  store %MinstList %u2, ptr %wl_slot
  ret void
}
"#,
        );
    }

    /// Iterative pointer-pair worklist cloner so deeply nested recursive enums
    /// clone in O(1) stack space.
    fn emit_recursive_enum_cloner(&mut self, fb: &mut FnBuilder, ename: &str, lty: &str) {
        self.ensure_clone_wl_push();
        let src_root = fb.alloca("cwl_src_root", lty);
        let dst_root = fb.alloca("cwl_dst_root", lty);
        let cur_src = fb.alloca("cwl_src", "ptr");
        let cur_dst = fb.alloca("cwl_dst", "ptr");
        let wl_slot = fb.alloca("cwl_buf", "%MinstList");
        fb.emit(format!("store {} %src, ptr {}", lty, src_root));
        fb.emit(format!("store ptr {}, ptr {}", src_root, cur_src));
        fb.emit(format!("store ptr {}, ptr {}", dst_root, cur_dst));
        fb.emit(format!("store %MinstList zeroinitializer, ptr {}", wl_slot));

        let loop_lbl = fb.label("cwl.loop");
        let pop_lbl = fb.label("cwl.pop");
        let next_lbl = fb.label("cwl.next");
        let free_wl_lbl = fb.label("cwl.free");
        let done_lbl = fb.label("cwl.done");

        fb.emit(format!("br label %{}", loop_lbl));
        fb.start_block(&loop_lbl);
        let sp = fb.tmp();
        let dp = fb.tmp();
        let sv = fb.tmp();
        let tag = fb.tmp();
        fb.emit(format!("{} = load ptr, ptr {}", sp, cur_src));
        fb.emit(format!("{} = load ptr, ptr {}", dp, cur_dst));
        fb.emit(format!("{} = load {}, ptr {}", sv, lty, sp));
        fb.emit(format!("store {} {}, ptr {}", lty, sv, dp));
        fb.emit(format!("{} = extractvalue {} {}, 0", tag, lty, sv));

        if let Some(el) = self.enum_layouts.get(ename).cloned() {
            let clone_variants: Vec<_> = el
                .variant_order
                .iter()
                .filter_map(|vname| el.variants.get(vname))
                .filter(|vl| {
                    vl.has_payload() && vl.field_types.iter().any(|f| self.needs_deep_copy(f))
                })
                .cloned()
                .collect();
            if !clone_variants.is_empty() {
                let src_pay = fb.tmp();
                let dst_pay = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    src_pay, lty, sp
                ));
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    dst_pay, lty, dp
                ));
                let mut cases = Vec::with_capacity(clone_variants.len());
                let mut var_labels = Vec::with_capacity(clone_variants.len());
                for vl in &clone_variants {
                    let lbl = fb.label("cwl.var");
                    cases.push(format!("i32 {}, label %{}", vl.tag, lbl));
                    var_labels.push(lbl);
                }
                fb.emit(format!(
                    "switch i32 {}, label %{} [ {} ]",
                    tag,
                    pop_lbl,
                    cases.join(" ")
                ));
                for (vl, hit_lbl) in clone_variants.iter().zip(var_labels) {
                    fb.start_block(&hit_lbl);
                    let tup_lty = vl.payload_llvm_ty();
                    for (fi, fty) in vl.field_types.iter().enumerate() {
                        if self.needs_deep_copy(fty) {
                            let fsp = fb.tmp();
                            let fdp = fb.tmp();
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                fsp, tup_lty, src_pay, fi
                            ));
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                fdp, tup_lty, dst_pay, fi
                            ));
                            let mut inline_enums = HashSet::from([ename.to_string()]);
                            self.emit_clone_or_enqueue(
                                fb,
                                &fsp,
                                &fdp,
                                fty,
                                ename,
                                &wl_slot,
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
        let pair = fb.tmp();
        let next_src = fb.tmp();
        let next_dst = fb.tmp();
        let wl_upd = fb.tmp();
        fb.emit(format!("{} = extractvalue %MinstList {}, 0", wl_data, wl));
        fb.emit(format!("{} = sub i64 {}, 1", new_len, wl_len));
        fb.emit(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i64 {}",
            top_ptr, wl_data, new_len
        ));
        fb.emit(format!("{} = load {{ ptr, ptr }}, ptr {}", pair, top_ptr));
        fb.emit(format!(
            "{} = extractvalue {{ ptr, ptr }} {}, 0",
            next_src, pair
        ));
        fb.emit(format!(
            "{} = extractvalue {{ ptr, ptr }} {}, 1",
            next_dst, pair
        ));
        fb.emit(format!("store ptr {}, ptr {}", next_src, cur_src));
        fb.emit(format!("store ptr {}, ptr {}", next_dst, cur_dst));
        fb.emit(format!(
            "{} = insertvalue %MinstList {}, i64 {}, 1",
            wl_upd, wl, new_len
        ));
        fb.emit(format!("store %MinstList {}, ptr {}", wl_upd, wl_slot));
        fb.emit(format!("br label %{}", loop_lbl));

        fb.start_block(&free_wl_lbl);
        let final_data = fb.tmp();
        let has_data = fb.tmp();
        let do_free_lbl = fb.label("cwl.dofree");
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
        let out = fb.tmp();
        fb.emit(format!("{} = load {}, ptr {}", out, lty, dst_root));
        fb.emit(format!("ret {} {}", lty, out));
        fb.terminated = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_clone_or_enqueue(
        &mut self,
        fb: &mut FnBuilder,
        src_ptr: &str,
        dst_ptr: &str,
        ty: &IrType,
        target_enum: &str,
        wl_slot: &str,
        inline_enums: &mut HashSet<String>,
    ) {
        if !self.contains_enum(ty, target_enum) {
            let v = fb.tmp();
            fb.emit(format!(
                "{} = load {}, ptr {}",
                v,
                ty.llvm_val_ty(),
                src_ptr
            ));
            let cv = self.emit_deep_copy(fb, v, ty);
            fb.store_value(ty, &cv, dst_ptr);
            return;
        }
        match ty {
            IrType::Enum(e) if e == target_enum => {
                fb.emit(format!(
                    "call void @__minst_clone_wl_push(ptr {}, ptr {}, ptr {})",
                    wl_slot, src_ptr, dst_ptr
                ));
            }
            IrType::List(elem_ty) => {
                let lv = fb.tmp();
                let data = fb.tmp();
                let len = fb.tmp();
                let is_empty = fb.tmp();
                fb.emit(format!("{} = load %MinstList, ptr {}", lv, src_ptr));
                fb.emit(format!("{} = extractvalue %MinstList {}, 0", data, lv));
                fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, lv));
                fb.emit(format!("{} = icmp eq i64 {}, 0", is_empty, len));
                let empty_lbl = fb.label("cwll.empty");
                let alloc_lbl = fb.label("cwll.alloc");
                let done_lbl = fb.label("cwll.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_empty, empty_lbl, alloc_lbl
                ));

                fb.start_block(&empty_lbl);
                fb.emit(format!("store %MinstList zeroinitializer, ptr {}", dst_ptr));
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&alloc_lbl);
                let elem_lty = elem_ty.llvm_val_ty();
                let (new_data, _) = self.allocate_list_buffer(fb, &elem_lty, &len);
                let full = fb.full_list(&new_data, &len);
                fb.emit(format!("store %MinstList {}, ptr {}", full, dst_ptr));
                let idx_slot = fb.alloca("cwll_i", "i64");
                fb.emit(format!("store i64 0, ptr {}", idx_slot));
                let cond_lbl = fb.label("cwll.cond");
                let body_lbl = fb.label("cwll.body");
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
                let dp = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    sp, elem_lty, data, i
                ));
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    dp, elem_lty, new_data, i
                ));
                self.emit_clone_or_enqueue(
                    fb,
                    &sp,
                    &dp,
                    elem_ty,
                    target_enum,
                    wl_slot,
                    inline_enums,
                );
                let ni = fb.tmp();
                fb.emit(format!("{} = add i64 {}, 1", ni, i));
                fb.emit(format!("store i64 {}, ptr {}", ni, idx_slot));
                fb.emit(format!("br label %{}", cond_lbl));

                fb.start_block(&done_lbl);
            }
            IrType::Map(k_ty, v_ty) => {
                let mv = fb.tmp();
                fb.emit(format!("{} = load %MinstMap, ptr {}", mv, src_ptr));
                self.emit_map_clone_into(
                    fb,
                    &mv,
                    dst_ptr,
                    k_ty,
                    v_ty,
                    Some((target_enum, wl_slot, inline_enums)),
                );
            }
            IrType::Option(inner) => {
                let olty = ty.llvm_val_ty();
                let ov = fb.tmp();
                let tag = fb.tmp();
                let is_some = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", ov, olty, src_ptr));
                fb.store_value(ty, &ov, dst_ptr);
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, olty, ov));
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                let some_lbl = fb.label("cwlo.some");
                let done_lbl = fb.label("cwlo.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, some_lbl, done_lbl
                ));

                fb.start_block(&some_lbl);
                let sp = fb.tmp();
                let dp = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    sp, olty, src_ptr
                ));
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    dp, olty, dst_ptr
                ));
                self.emit_clone_or_enqueue(fb, &sp, &dp, inner, target_enum, wl_slot, inline_enums);
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
            }
            IrType::Result(ok, err) => {
                let rlty = ty.llvm_val_ty();
                let rv = fb.tmp();
                let tag = fb.tmp();
                let is_ok = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", rv, rlty, src_ptr));
                fb.store_value(ty, &rv, dst_ptr);
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, rlty, rv));
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                let ok_lbl = fb.label("cwlr.ok");
                let err_lbl = fb.label("cwlr.err");
                let done_lbl = fb.label("cwlr.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, ok_lbl, err_lbl
                ));

                fb.start_block(&ok_lbl);
                if self.needs_deep_copy(ok) {
                    let sp = fb.tmp();
                    let dp = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                        sp, rlty, src_ptr
                    ));
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                        dp, rlty, dst_ptr
                    ));
                    self.emit_clone_or_enqueue(
                        fb,
                        &sp,
                        &dp,
                        ok,
                        target_enum,
                        wl_slot,
                        inline_enums,
                    );
                }
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&err_lbl);
                if self.needs_deep_copy(err) {
                    let sp = fb.tmp();
                    let dp = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 2",
                        sp, rlty, src_ptr
                    ));
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 2",
                        dp, rlty, dst_ptr
                    ));
                    self.emit_clone_or_enqueue(
                        fb,
                        &sp,
                        &dp,
                        err,
                        target_enum,
                        wl_slot,
                        inline_enums,
                    );
                }
                fb.emit(format!("br label %{}", done_lbl));

                fb.start_block(&done_lbl);
            }
            IrType::Struct(sname) => {
                let slty = ty.llvm_val_ty();
                let sv = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", sv, slty, src_ptr));
                fb.store_value(ty, &sv, dst_ptr);
                if let Some(layout) = self.struct_layouts.get(sname).cloned() {
                    for (idx, (_, fty)) in layout.field_types.iter().enumerate() {
                        if self.needs_deep_copy(fty) {
                            let sp = fb.tmp();
                            let dp = fb.tmp();
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                sp, slty, src_ptr, idx
                            ));
                            fb.emit(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                dp, slty, dst_ptr, idx
                            ));
                            self.emit_clone_or_enqueue(
                                fb,
                                &sp,
                                &dp,
                                fty,
                                target_enum,
                                wl_slot,
                                inline_enums,
                            );
                        }
                    }
                }
            }
            IrType::Enum(other) => {
                if !inline_enums.insert(other.clone()) {
                    let v = fb.tmp();
                    fb.emit(format!(
                        "{} = load {}, ptr {}",
                        v,
                        ty.llvm_val_ty(),
                        src_ptr
                    ));
                    let cv = self.emit_deep_copy(fb, v, ty);
                    fb.store_value(ty, &cv, dst_ptr);
                    return;
                }
                let elty = ty.llvm_val_ty();
                let sv = fb.tmp();
                let tag = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", sv, elty, src_ptr));
                fb.store_value(ty, &sv, dst_ptr);
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, elty, sv));
                if let Some(el) = self.enum_layouts.get(other).cloned() {
                    let clone_variants: Vec<_> = el
                        .variant_order
                        .iter()
                        .filter_map(|vname| el.variants.get(vname))
                        .filter(|vl| {
                            vl.has_payload()
                                && vl.field_types.iter().any(|f| self.needs_deep_copy(f))
                        })
                        .cloned()
                        .collect();
                    if !clone_variants.is_empty() {
                        let spay = fb.tmp();
                        let dpay = fb.tmp();
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                            spay, elty, src_ptr
                        ));
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                            dpay, elty, dst_ptr
                        ));
                        let done_lbl = fb.label("cwle.done");
                        let mut cases = Vec::with_capacity(clone_variants.len());
                        let mut var_labels = Vec::with_capacity(clone_variants.len());
                        for vl in &clone_variants {
                            let lbl = fb.label("cwle.var");
                            cases.push(format!("i32 {}, label %{}", vl.tag, lbl));
                            var_labels.push(lbl);
                        }
                        fb.emit(format!(
                            "switch i32 {}, label %{} [ {} ]",
                            tag,
                            done_lbl,
                            cases.join(" ")
                        ));
                        for (vl, hit_lbl) in clone_variants.iter().zip(var_labels) {
                            fb.start_block(&hit_lbl);
                            let tup_lty = vl.payload_llvm_ty();
                            for (fi, fty) in vl.field_types.iter().enumerate() {
                                if self.needs_deep_copy(fty) {
                                    let fsp = fb.tmp();
                                    let fdp = fb.tmp();
                                    fb.emit(format!(
                                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                        fsp, tup_lty, spay, fi
                                    ));
                                    fb.emit(format!(
                                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                        fdp, tup_lty, dpay, fi
                                    ));
                                    self.emit_clone_or_enqueue(
                                        fb,
                                        &fsp,
                                        &fdp,
                                        fty,
                                        target_enum,
                                        wl_slot,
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
            _ => {
                let v = fb.tmp();
                fb.emit(format!(
                    "{} = load {}, ptr {}",
                    v,
                    ty.llvm_val_ty(),
                    src_ptr
                ));
                let cv = self.emit_deep_copy(fb, v, ty);
                fb.store_value(ty, &cv, dst_ptr);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn recursive_enum_uses_iterative_worklists_and_map_clone_preallocates() {
        let out = crate::compile_to_llvm_ir(
            "rec.ms",
            r#"use std.json
fn main() {
    let v = json.Value.Array([json.Value.Null])
    let _ = clone(v)
    var m = Map<i32, i32>.new()
    m.insert(1, 2)
    let _ = clone(m)
}"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        assert!(ir.contains("define internal void @__minst_drop_wl_push_"));
        assert!(ir.contains("define internal void @__minst_clone_wl_push("));
        let map_clone = ir
            .split_once("define %MinstMap @__minst_clone_map_i32_i32(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(!map_clone.contains("@__minst_map_insert_"));
        assert!(map_clone.contains("call ptr @memset("));
    }
}
