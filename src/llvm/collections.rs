use std::collections::HashMap;

use crate::ast::*;
use crate::builtins::{Collection, Query};
use crate::diagnostic::Span;

use super::LlvmCodegen;
use super::types::*;

pub(super) fn collection_type(ty: &IrType) -> Option<Collection<&IrType>> {
    match ty {
        IrType::List(t) => Some(Collection::List(t)),
        IrType::Map(k, v) => Some(Collection::Map(k, v)),
        IrType::Str => Some(Collection::Str),
        _ => None,
    }
}

/// A fixed-size transform skips the entire loop on empty input. Only publish
/// its descriptor after every element has been initialized.
pub(super) struct ListOutput {
    pub(super) data: String,
    join: String,
}

impl ListOutput {
    pub(super) fn finish(self, fb: &mut FnBuilder, slot: &str, len: &str) {
        let value = fb.full_list(&self.data, len);
        fb.emit(format!("store %MinstList {value}, ptr {slot}"));
        fb.emit(format!("br label %{}", self.join));
        fb.start_block(&self.join);
    }
}

impl FnBuilder {
    pub(super) fn full_list(&mut self, data: &str, len: &str) -> String {
        let a = self.tmp();
        let b = self.tmp();
        let c = self.tmp();
        self.emit(format!(
            "{a} = insertvalue %MinstList zeroinitializer, ptr {data}, 0"
        ));
        self.emit(format!("{b} = insertvalue %MinstList {a}, i64 {len}, 1"));
        self.emit(format!("{c} = insertvalue %MinstList {b}, i64 {len}, 2"));
        c
    }
}

impl<'a> LlvmCodegen<'a> {
    /// Allocate nonempty list storage and return its pointer and byte count.
    pub(super) fn allocate_list_buffer(
        &self,
        fb: &mut FnBuilder,
        layout: &str,
        len: &str,
    ) -> (String, String) {
        let stride = self.emit_sizeof(fb, layout);
        let bytes = fb.tmp();
        let data = fb.tmp();
        fb.emit(format!(
            "{bytes} = call i64 @__minst_size_mul(i64 {len}, i64 {stride})"
        ));
        fb.emit(format!("{data} = call ptr @__minst_alloc(i64 {bytes})"));
        (data, bytes)
    }

    pub(super) fn begin_list_output(
        &self,
        fb: &mut FnBuilder,
        layout: &str,
        len: &str,
    ) -> ListOutput {
        let empty = fb.tmp();
        let run = fb.label("list.fill");
        let join = fb.label("list.join");
        fb.emit(format!("{empty} = icmp eq i64 {len}, 0"));
        fb.emit(format!("br i1 {empty}, label %{join}, label %{run}"));
        fb.start_block(&run);
        let (data, _) = self.allocate_list_buffer(fb, layout, len);
        ListOutput { data, join }
    }

    pub(super) fn emit_collection_query(
        &mut self,
        fb: &mut FnBuilder,
        query: Query,
        args: &[(String, IrType)],
        span: Span,
    ) -> (String, IrType) {
        if args.len() != query.arity() {
            self.error("E304", span, "wrong argument count for collection query");
            return ("0".into(), IrType::Unit);
        }
        let (value, ty) = &args[0];
        let Some(collection) = collection_type(ty) else {
            self.error("E304", span, "expected a string, list or map");
            return ("0".into(), IrType::Unit);
        };
        if query == Query::Get {
            match collection {
                Collection::Map(k, v) => {
                    let key = self.coerce_value(fb, args[1].0.clone(), &args[1].1, k);
                    let slot = fb.alloca("get_map", "%MinstMap");
                    fb.emit(format!("store %MinstMap {value}, ptr {slot}"));
                    let (option, opt) = self.emit_map_get(fb, &slot, k, v, &key);
                    return (self.emit_deep_copy(fb, option, &opt), opt);
                }
                Collection::List(t) => {
                    let index = self.coerce_value(
                        fb,
                        args[1].0.clone(),
                        &args[1].1,
                        &IrType::Int(IntKind::Usize),
                    );
                    let ty = IrType::Option(Box::new(t.clone()));
                    let opt = ty.llvm_val_ty();
                    let item = t.llvm_val_ty();
                    let slot = fb.alloca("get_list", &opt);
                    let len = fb.tmp();
                    let found = fb.tmp();
                    let yes = fb.label("get.present");
                    let done = fb.label("get.end");
                    fb.emit(format!("store {opt} zeroinitializer, ptr {slot}"));
                    fb.emit(format!("{len} = extractvalue %MinstList {value}, 1"));
                    fb.emit(format!("{found} = icmp ult i64 {index}, {len}"));
                    fb.emit(format!("br i1 {found}, label %{yes}, label %{done}"));
                    fb.start_block(&yes);
                    let data = fb.tmp();
                    let ptr = fb.tmp();
                    let element = fb.tmp();
                    fb.emit(format!("{data} = extractvalue %MinstList {value}, 0"));
                    fb.emit(format!(
                        "{ptr} = getelementptr inbounds {item}, ptr {data}, i64 {index}"
                    ));
                    fb.emit(format!("{element} = load {item}, ptr {ptr}"));
                    let element = self.emit_deep_copy(fb, element, t);
                    let tag = fb.tmp();
                    let full = fb.tmp();
                    fb.emit(format!(
                        "{tag} = insertvalue {opt} zeroinitializer, i8 1, 0"
                    ));
                    fb.emit(format!(
                        "{full} = insertvalue {opt} {tag}, {item} {element}, 1"
                    ));
                    fb.emit(format!("store {opt} {full}, ptr {slot}"));
                    fb.emit(format!("br label %{done}"));
                    fb.start_block(&done);
                    let out = fb.tmp();
                    fb.emit(format!("{out} = load {opt}, ptr {slot}"));
                    return (out, ty);
                }
                Collection::Str => {
                    self.error("E304", span, "`get` requires a list or map");
                    return ("0".into(), IrType::Unit);
                }
            }
        }
        if query == Query::Contains {
            let needle_ty = collection.needle(&IrType::Str);
            let needle = self.coerce_value(fb, args[1].0.clone(), &args[1].1, needle_ty);
            // The search result is borrowed: only inspect the option tag. In
            // particular, never copy or drop a map's (possibly move-only) value.
            let (option, opt_ty) = match collection {
                Collection::Map(key, val) => {
                    let slot = fb.alloca("contains_map", "%MinstMap");
                    fb.emit(format!("store %MinstMap {value}, ptr {slot}"));
                    self.emit_map_get(fb, &slot, key, val, &needle)
                }
                Collection::Str | Collection::List(_) => {
                    let mut params = vec![args[0].clone(), (needle, needle_ty.clone())];
                    let (module, name) = if matches!(collection, Collection::Str) {
                        params.push(("0".into(), IrType::Int(IntKind::Usize)));
                        ("std.str", "find_from")
                    } else {
                        ("std.list", "index_of")
                    };
                    let Some(decl) = self.search_helper(module, name, span) else {
                        return ("false".into(), IrType::Bool);
                    };
                    self.emit_fn_call_pre_eval(
                        fb,
                        super::calls::CallTarget {
                            module,
                            decl: &decl,
                            owner: None,
                            type_args: &[],
                        },
                        params,
                        None,
                    )
                }
            };
            let tag = fb.tmp();
            let found = fb.tmp();
            fb.emit(format!(
                "{tag} = extractvalue {} {option}, 0",
                opt_ty.llvm_val_ty()
            ));
            fb.emit(format!("{found} = icmp eq i8 {tag}, 1"));
            return (found, IrType::Bool);
        }
        // All three layouts store the byte/element/live entry count in slot 1.
        let len = fb.tmp();
        fb.emit(format!(
            "{len} = extractvalue {} {value}, 1",
            ty.llvm_val_ty()
        ));
        if query == Query::Len {
            return (len, IrType::Int(IntKind::Usize));
        }
        let empty = fb.tmp();
        fb.emit(format!("{empty} = icmp eq i64 {len}, 0"));
        (empty, IrType::Bool)
    }

    // These two leaf functions only use built-ins. Reuse a loaded declaration
    // or register just the needed implementation, without importing a namespace.
    fn search_helper(&mut self, module: &str, name: &str, span: Span) -> Option<FnDecl> {
        let key = (module.to_owned(), name.to_owned());
        if let Some(decl) = self.mod_fn_decls.get(&key) {
            return Some(decl.clone());
        }
        let source = crate::module::lookup_std_source(module).expect("embedded search module");
        let (tokens, mut errors) = crate::lexer::Lexer::new(module, source).tokenize();
        let (program, parse_errors) = crate::parser::Parser::new(module, tokens).parse_program();
        errors.extend(parse_errors);
        if !errors.is_empty() {
            self.diagnostics.extend(errors);
            return None;
        }
        let Some(decl) = program.items.into_iter().find_map(|item| match item {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        }) else {
            self.error(
                "E306",
                span,
                format!("missing search helper `{module}.{name}`"),
            );
            return None;
        };
        // Generic functions are queued by emit_fn_call_pre_eval at specialization.
        if decl.generic_params.is_empty() {
            self.mono_queue.push_back(super::MonoRequest {
                module_id: module.to_owned(),
                llvm_name: mangle_fn_name(module, name),
                decl: decl.clone(),
                owner_type: None,
                subst: HashMap::new(),
            });
        }
        self.mod_fn_decls.insert(key, decl.clone());
        Some(decl)
    }

    pub(super) fn emit_list_pop(
        &mut self,
        fb: &mut FnBuilder,
        ptr: &str,
        elem: &IrType,
    ) -> (String, IrType) {
        let ty = IrType::Option(Box::new(elem.clone()));
        let opt = ty.llvm_val_ty();
        let item_ty = elem.llvm_val_ty();
        let list = fb.tmp();
        let len = fb.tmp();
        let empty = fb.tmp();
        let none = fb.label("pop.none");
        let some = fb.label("pop.some");
        let end = fb.label("pop.end");
        fb.emit(format!("{list} = load %MinstList, ptr {ptr}"));
        fb.emit(format!("{len} = extractvalue %MinstList {list}, 1"));
        fb.emit(format!("{empty} = icmp eq i64 {len}, 0"));
        fb.emit(format!("br i1 {empty}, label %{none}, label %{some}"));
        fb.start_block(&none);
        fb.emit(format!("br label %{end}"));
        fb.start_block(&some);
        // Move the item; only the prefix below the new length participates in drop.
        let last = fb.tmp();
        let data = fb.tmp();
        let slot = fb.tmp();
        let item = fb.tmp();
        let shorter = fb.tmp();
        let tag = fb.tmp();
        let value = fb.tmp();
        fb.emit(format!("{last} = sub i64 {len}, 1"));
        fb.emit(format!("{data} = extractvalue %MinstList {list}, 0"));
        fb.emit(format!(
            "{slot} = getelementptr inbounds {item_ty}, ptr {data}, i64 {last}"
        ));
        fb.emit(format!("{item} = load {item_ty}, ptr {slot}"));
        fb.emit(format!(
            "{shorter} = insertvalue %MinstList {list}, i64 {last}, 1"
        ));
        fb.emit(format!("store %MinstList {shorter}, ptr {ptr}"));
        fb.emit(format!(
            "{tag} = insertvalue {opt} zeroinitializer, i8 1, 0"
        ));
        fb.emit(format!(
            "{value} = insertvalue {opt} {tag}, {item_ty} {item}, 1"
        ));
        fb.emit(format!("br label %{end}"));
        fb.start_block(&end);
        let result = fb.tmp();
        fb.emit(format!(
            "{result} = phi {opt} [ zeroinitializer, %{none} ], [ {value}, %{some} ]"
        ));
        (result, ty)
    }

    pub(super) fn emit_list_push(
        &mut self,
        fb: &mut FnBuilder,
        list_ptr: &str,
        element: &IrType,
        val: &str,
    ) {
        let lv = fb.tmp();
        let data = fb.tmp();
        let len = fb.tmp();
        let cap = fb.tmp();
        fb.emit(format!("{} = load %MinstList, ptr {}", lv, list_ptr));
        fb.emit(format!("{} = extractvalue %MinstList {}, 0", data, lv));
        fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, lv));
        fb.emit(format!("{} = extractvalue %MinstList {}, 2", cap, lv));

        let data_slot = fb.alloca("push_data", "ptr");
        let cap_slot = fb.alloca("push_cap", "i64");
        fb.emit(format!("store ptr {}, ptr {}", data, data_slot));
        fb.emit(format!("store i64 {}, ptr {}", cap, cap_slot));

        let need_grow = fb.tmp();
        fb.emit(format!("{} = icmp sge i64 {}, {}", need_grow, len, cap));
        let grow_lbl = fb.label("list.grow");
        let store_lbl = fb.label("list.store");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            need_grow, grow_lbl, store_lbl
        ));

        fb.start_block(&grow_lbl);
        let is_zero = fb.tmp();
        let doubled = fb.tmp();
        let new_cap = fb.tmp();
        fb.emit(format!("{} = icmp eq i64 {}, 0", is_zero, cap));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 2)",
            doubled, cap
        ));
        fb.emit(format!(
            "{} = select i1 {}, i64 4, i64 {}",
            new_cap, is_zero, doubled
        ));
        let elem_lty = element.llvm_val_ty();
        let stride = self.emit_sizeof(fb, &elem_lty);
        let bytes = fb.tmp();
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 {})",
            bytes, stride, new_cap
        ));
        let new_data = fb.tmp();
        fb.emit(format!(
            "{} = call ptr @__minst_realloc(ptr {}, i64 {})",
            new_data, data, bytes
        ));
        fb.emit(format!("store ptr {}, ptr {}", new_data, data_slot));
        fb.emit(format!("store i64 {}, ptr {}", new_cap, cap_slot));
        fb.emit(format!("br label %{}", store_lbl));

        fb.start_block(&store_lbl);
        let cur_data = fb.tmp();
        let cur_cap = fb.tmp();
        fb.emit(format!("{} = load ptr, ptr {}", cur_data, data_slot));
        fb.emit(format!("{} = load i64, ptr {}", cur_cap, cap_slot));
        let gep = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, elem_lty, cur_data, len
        ));
        fb.store_value(element, val, &gep);
        let new_len = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", new_len, len));
        let u0 = fb.tmp();
        let u1 = fb.tmp();
        let u2 = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue %MinstList zeroinitializer, ptr {}, 0",
            u0, cur_data
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstList {}, i64 {}, 1",
            u1, u0, new_len
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstList {}, i64 {}, 2",
            u2, u1, cur_cap
        ));
        fb.emit(format!("store %MinstList {}, ptr {}", u2, list_ptr));
    }

    fn request_map_op(&mut self, kind: &str, kty: &IrType, vty: &IrType) -> String {
        let sym = format!("__minst_map_{}_{}_{}", kind, kty.mangle(), vty.mangle());
        if self.emitted_map_ops.insert(sym.clone()) {
            self.map_op_queue
                .push_back((kind.to_string(), sym.clone(), kty.clone(), vty.clone()));
        }
        sym
    }

    pub(super) fn emit_map_insert(
        &mut self,
        fb: &mut FnBuilder,
        map_ptr: &str,
        kty: &IrType,
        vty: &IrType,
        kv: &str,
        vv: &str,
    ) {
        let sym = self.request_map_op("insert", kty, vty);
        fb.emit(format!(
            "call void @{}(ptr {}, {} {}, {} {})",
            sym,
            map_ptr,
            kty.llvm_val_ty(),
            kv,
            vty.llvm_val_ty(),
            vv
        ));
    }

    pub(super) fn emit_map_get(
        &mut self,
        fb: &mut FnBuilder,
        map_ptr: &str,
        kty: &IrType,
        vty: &IrType,
        kv: &str,
    ) -> (String, IrType) {
        let opt_ty = IrType::Option(Box::new(vty.clone()));
        let sym = self.request_map_op("get", kty, vty);
        let out = fb.tmp();
        fb.emit(format!(
            "{} = call {} @{}(ptr {}, {} {})",
            out,
            opt_ty.llvm_val_ty(),
            sym,
            map_ptr,
            kty.llvm_val_ty(),
            kv
        ));
        (out, opt_ty)
    }

    pub(super) fn emit_map_remove(
        &mut self,
        fb: &mut FnBuilder,
        map_ptr: &str,
        kty: &IrType,
        vty: &IrType,
        kv: &str,
    ) -> String {
        let sym = self.request_map_op("remove", kty, vty);
        let out = fb.tmp();
        fb.emit(format!(
            "{} = call i1 @{}(ptr {}, {} {})",
            out,
            sym,
            map_ptr,
            kty.llvm_val_ty(),
            kv
        ));
        out
    }

    pub(super) fn emit_map_proj_list(
        &mut self,
        fb: &mut FnBuilder,
        map_ptr: &str,
        kty: &IrType,
        vty: &IrType,
        field_idx: usize,
    ) -> (String, IrType) {
        let entry_lty = format!("{{ i8, {}, {} }}", kty.llvm_val_ty(), vty.llvm_val_ty());
        let elem_ty = if field_idx == 0 {
            kty.clone()
        } else {
            vty.clone()
        };
        let entry_field = field_idx + 1;

        let out_slot = fb.alloca("map_proj", "%MinstList");
        fb.emit(format!(
            "store %MinstList zeroinitializer, ptr {}",
            out_slot
        ));

        let mv = fb.tmp();
        let entries = fb.tmp();
        let live_len = fb.tmp();
        let ent_len = fb.tmp();
        fb.emit(format!("{} = load %MinstMap, ptr {}", mv, map_ptr));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 0", entries, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 1", live_len, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 2", ent_len, mv));

        let elem_lty = elem_ty.llvm_val_ty();
        let output = self.begin_list_output(fb, &elem_lty, &live_len);
        let idx_ptr = fb.alloca("map_pidx", "i64");
        let write_ptr = fb.alloca("map_pw", "i64");
        fb.emit(format!("store i64 0, ptr {}", idx_ptr));
        fb.emit(format!("store i64 0, ptr {}", write_ptr));

        let cond_lbl = fb.label("map.proj.cond");
        let body_lbl = fb.label("map.proj.body");
        let live_lbl = fb.label("map.proj.live");
        let step_lbl = fb.label("map.proj.step");
        let done_lbl = fb.label("map.proj.done");
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&cond_lbl);
        let idx = fb.tmp();
        let cont = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", idx, idx_ptr));
        fb.emit(format!("{} = icmp slt i64 {}, {}", cont, idx, ent_len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            cont, body_lbl, done_lbl
        ));

        fb.start_block(&body_lbl);
        let gep = fb.tmp();
        let cur_entry = fb.tmp();
        let alive = fb.tmp();
        let is_alive = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, entry_lty, entries, idx
        ));
        fb.emit(format!("{} = load {}, ptr {}", cur_entry, entry_lty, gep));
        fb.emit(format!(
            "{} = extractvalue {} {}, 0",
            alive, entry_lty, cur_entry
        ));
        fb.emit(format!("{} = icmp eq i8 {}, 1", is_alive, alive));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_alive, live_lbl, step_lbl
        ));

        fb.start_block(&live_lbl);
        let extracted = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue {} {}, {}",
            extracted, entry_lty, cur_entry, entry_field
        ));
        let owned = self.emit_deep_copy(fb, extracted, &elem_ty);
        let w = fb.tmp();
        let dst = fb.tmp();
        let nw = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", w, write_ptr));
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            dst, elem_lty, output.data, w
        ));
        fb.store_value(&elem_ty, &owned, &dst);
        fb.emit(format!("{} = add i64 {}, 1", nw, w));
        fb.emit(format!("store i64 {}, ptr {}", nw, write_ptr));
        fb.emit(format!("br label %{}", step_lbl));

        fb.start_block(&step_lbl);
        let next = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", next, idx));
        fb.emit(format!("store i64 {}, ptr {}", next, idx_ptr));
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&done_lbl);
        output.finish(fb, &out_slot, &live_len);
        let out = fb.tmp();
        fb.emit(format!("{} = load %MinstList, ptr {}", out, out_slot));
        (out, IrType::List(Box::new(elem_ty)))
    }

    pub(super) fn emit_map_op_fn(&mut self, kind: &str, sym: &str, kty: &IrType, vty: &IrType) {
        match kind {
            "rehash" => self.emit_map_rehash_fn(sym, kty, vty),
            "insert" => self.emit_map_insert_fn(sym, kty, vty),
            "get" => self.emit_map_get_fn(sym, kty, vty),
            "remove" => self.emit_map_remove_fn(sym, kty, vty),
            _ => {}
        }
    }

    fn emit_map_rehash_fn(&mut self, sym: &str, kty: &IrType, vty: &IrType) {
        let entry_lty = format!("{{ i8, {}, {} }}", kty.llvm_val_ty(), vty.llvm_val_ty());
        let mut fb = FnBuilder::new(IrType::Unit);

        let mv = fb.tmp();
        let entries = fb.tmp();
        let live_len = fb.tmp();
        let ent_len = fb.tmp();
        let ent_cap = fb.tmp();
        let old_bkts = fb.tmp();
        fb.emit(format!("{} = load %MinstMap, ptr %mp", mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 0", entries, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 1", live_len, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 2", ent_len, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 3", ent_cap, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 4", old_bkts, mv));

        // Reusing the bucket array makes a same-capacity rebuild allocation-free.
        let old_cap = fb.tmp();
        let reuse = fb.tmp();
        let bbytes = fb.tmp();
        let fresh = fb.tmp();
        let new_bkts = fb.tmp();
        let alloc = fb.label("rh.alloc");
        let reset = fb.label("rh.reset");
        fb.emit(format!("{old_cap} = extractvalue %MinstMap {mv}, 5"));
        fb.emit(format!("{reuse} = icmp eq i64 {old_cap}, %new_cap"));
        fb.emit(format!(
            "{bbytes} = call i64 @__minst_size_mul(i64 %new_cap, i64 8)"
        ));
        fb.emit(format!("br i1 {reuse}, label %{reset}, label %{alloc}"));
        fb.start_block(&alloc);
        fb.emit(format!("{fresh} = call ptr @__minst_alloc(i64 {bbytes})"));
        fb.emit(format!("call void @__minst_free(ptr {old_bkts})"));
        fb.emit(format!("br label %{reset}"));
        fb.start_block(&reset);
        fb.emit(format!(
            "{new_bkts} = phi ptr [ {old_bkts}, %entry ], [ {fresh}, %{alloc} ]"
        ));
        fb.emit(format!(
            "call ptr @memset(ptr {new_bkts}, i32 255, i64 {bbytes})"
        ));

        // Densify in insertion order while rebuilding indices. The write
        // cursor never passes the read cursor. Moved slots beyond live_len
        // cease to own their contents and must not be dropped.
        let write_slot = fb.alloca("rh_write", "i64");
        fb.emit(format!("store i64 0, ptr {write_slot}"));
        let mask = fb.tmp();
        fb.emit(format!("{} = sub i64 %new_cap, 1", mask));
        let i_slot = fb.alloca("rh_i", "i64");
        let s_slot = fb.alloca("rh_s", "i64");
        fb.emit(format!("store i64 0, ptr {}", i_slot));

        let re_cond = fb.label("rh.re.cond");
        let re_body = fb.label("rh.re.body");
        let re_live = fb.label("rh.re.live");
        let re_probe = fb.label("rh.re.probe");
        let re_place = fb.label("rh.re.place");
        let re_next_slot = fb.label("rh.re.nslot");
        let re_step = fb.label("rh.re.step");
        let re_done = fb.label("rh.re.done");
        fb.emit(format!("br label %{}", re_cond));

        fb.start_block(&re_cond);
        let i = fb.tmp();
        let more = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", i, i_slot));
        fb.emit(format!("{} = icmp slt i64 {}, {}", more, i, ent_len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            more, re_body, re_done
        ));

        fb.start_block(&re_body);
        let egep = fb.tmp();
        let ent = fb.tmp();
        let alive = fb.tmp();
        let is_alive = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            egep, entry_lty, entries, i
        ));
        fb.emit(format!("{} = load {}, ptr {}", ent, entry_lty, egep));
        fb.emit(format!("{} = extractvalue {} {}, 0", alive, entry_lty, ent));
        fb.emit(format!("{} = icmp eq i8 {}, 1", is_alive, alive));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_alive, re_live, re_step
        ));

        fb.start_block(&re_live);
        let dest = fb.tmp();
        let moved = fb.tmp();
        let move_entry = fb.label("rh.move");
        let hash = fb.label("rh.hash");
        fb.emit(format!("{dest} = load i64, ptr {write_slot}"));
        fb.emit(format!("{moved} = icmp ne i64 {dest}, {i}"));
        fb.emit(format!("br i1 {moved}, label %{move_entry}, label %{hash}"));
        fb.start_block(&move_entry);
        let dest_ptr = fb.tmp();
        fb.emit(format!(
            "{dest_ptr} = getelementptr inbounds {entry_lty}, ptr {entries}, i64 {dest}"
        ));
        fb.emit(format!("store {entry_lty} {ent}, ptr {dest_ptr}"));
        fb.emit(format!("br label %{hash}"));

        fb.start_block(&hash);
        let ek = fb.tmp();
        fb.emit(format!("{} = extractvalue {} {}, 1", ek, entry_lty, ent));
        let h = self.emit_hash_val(&mut fb, &ek, kty);
        let s0 = fb.tmp();
        fb.emit(format!("{} = and i64 {}, {}", s0, h, mask));
        fb.emit(format!("store i64 {}, ptr {}", s0, s_slot));
        fb.emit(format!("br label %{}", re_probe));

        fb.start_block(&re_probe);
        let s = fb.tmp();
        let bgep = fb.tmp();
        let bval = fb.tmp();
        let is_empty = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", s, s_slot));
        fb.emit(format!(
            "{} = getelementptr inbounds i64, ptr {}, i64 {}",
            bgep, new_bkts, s
        ));
        fb.emit(format!("{} = load i64, ptr {}", bval, bgep));
        fb.emit(format!("{} = icmp eq i64 {}, -1", is_empty, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_empty, re_place, re_next_slot
        ));

        fb.start_block(&re_place);
        let next_dest = fb.tmp();
        fb.emit(format!("store i64 {dest}, ptr {bgep}"));
        fb.emit(format!("{next_dest} = add i64 {dest}, 1"));
        fb.emit(format!("store i64 {next_dest}, ptr {write_slot}"));
        fb.emit(format!("br label %{}", re_step));

        fb.start_block(&re_next_slot);
        let sp1 = fb.tmp();
        let sn = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", sp1, s));
        fb.emit(format!("{} = and i64 {}, {}", sn, sp1, mask));
        fb.emit(format!("store i64 {}, ptr {}", sn, s_slot));
        fb.emit(format!("br label %{}", re_probe));

        fb.start_block(&re_step);
        let ni = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", ni, i));
        fb.emit(format!("store i64 {}, ptr {}", ni, i_slot));
        fb.emit(format!("br label %{}", re_cond));

        fb.start_block(&re_done);
        let u0 = fb.tmp();
        let u1 = fb.tmp();
        let u2 = fb.tmp();
        let u3 = fb.tmp();
        let u4 = fb.tmp();
        let u5 = fb.tmp();
        let u6 = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue %MinstMap zeroinitializer, ptr {}, 0",
            u0, entries
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 1",
            u1, u0, live_len
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 2",
            u2, u1, live_len
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 3",
            u3, u2, ent_cap
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, ptr {}, 4",
            u4, u3, new_bkts
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 %new_cap, 5",
            u5, u4
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 6",
            u6, u5, live_len
        ));
        fb.emit(format!("store %MinstMap {}, ptr %mp", u6));
        fb.emit("ret void".to_string());
        fb.terminated = true;

        self.finish_function(
            format!("define void @{}(ptr %mp, i64 %new_cap) nounwind", sym),
            &fb,
        );
    }

    fn emit_map_insert_fn(&mut self, sym: &str, kty: &IrType, vty: &IrType) {
        let klty = kty.llvm_val_ty();
        let vlty = vty.llvm_val_ty();
        let entry_lty = format!("{{ i8, {}, {} }}", klty, vlty);
        let rehash_sym = self.request_map_op("rehash", kty, vty);
        let mut fb = FnBuilder::new(IrType::Unit);

        // Reusing a tombstone consumes an ordered entry but no new bucket.
        // At most 70% of buckets are live, so rebuilding at one entry per
        // bucket leaves room for a linear number of subsequent insertions.
        let slots = fb.tmp();
        let full = fb.tmp();
        let mv0 = fb.tmp();
        let live0 = fb.tmp();
        let bcap0 = fb.tmp();
        let bused0 = fb.tmp();
        fb.emit(format!("{} = load %MinstMap, ptr %mp", mv0));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 1", live0, mv0));
        fb.emit(format!("{slots} = extractvalue %MinstMap {mv0}, 2"));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 5", bcap0, mv0));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 6", bused0, mv0));

        let cap_zero = fb.tmp();
        let up1 = fb.tmp();
        let lhs = fb.tmp();
        let rhs = fb.tmp();
        let overloaded = fb.tmp();
        let need_rehash = fb.tmp();
        fb.emit(format!("{} = icmp eq i64 {}, 0", cap_zero, bcap0));
        fb.emit(format!("{} = add i64 {}, 1", up1, bused0));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 10)",
            lhs, up1
        ));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 7)",
            rhs, bcap0
        ));
        fb.emit(format!("{} = icmp sge i64 {}, {}", overloaded, lhs, rhs));
        fb.emit(format!("{full} = icmp uge i64 {slots}, {bcap0}"));
        fb.emit(format!("{need_rehash} = or i1 {full}, {overloaded}"));

        let do_rehash_lbl = fb.label("ins.rehash");
        let probe_init_lbl = fb.label("ins.probe_init");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            need_rehash, do_rehash_lbl, probe_init_lbl
        ));

        fb.start_block(&do_rehash_lbl);
        let lp1 = fb.tmp();
        let two_lp1 = fb.tmp();
        let can_keep = fb.tmp();
        let dbl_cap = fb.tmp();
        let grown = fb.tmp();
        let new_bcap = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", lp1, live0));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 2)",
            two_lp1, lp1
        ));
        fb.emit(format!(
            "{} = icmp sle i64 {}, {}",
            can_keep, two_lp1, bcap0
        ));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 2)",
            dbl_cap, bcap0
        ));
        fb.emit(format!(
            "{} = select i1 {}, i64 {}, i64 {}",
            grown, can_keep, bcap0, dbl_cap
        ));
        fb.emit(format!(
            "{} = select i1 {}, i64 8, i64 {}",
            new_bcap, cap_zero, grown
        ));
        fb.emit(format!(
            "call void @{}(ptr %mp, i64 {})",
            rehash_sym, new_bcap
        ));
        fb.emit(format!("br label %{}", probe_init_lbl));

        fb.start_block(&probe_init_lbl);
        let mv = fb.tmp();
        let entries = fb.tmp();
        let live_len = fb.tmp();
        let ent_len = fb.tmp();
        let ent_cap = fb.tmp();
        let buckets = fb.tmp();
        let bkt_cap = fb.tmp();
        let bkt_used = fb.tmp();
        fb.emit(format!("{} = load %MinstMap, ptr %mp", mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 0", entries, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 1", live_len, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 2", ent_len, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 3", ent_cap, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 4", buckets, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 5", bkt_cap, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 6", bkt_used, mv));

        let h = self.emit_hash_val(&mut fb, "%k", kty);
        let mask = fb.tmp();
        let s0 = fb.tmp();
        fb.emit(format!("{} = sub i64 {}, 1", mask, bkt_cap));
        fb.emit(format!("{} = and i64 {}, {}", s0, h, mask));

        let slot_ptr = fb.alloca("ins_slot", "i64");
        let tomb_ptr = fb.alloca("ins_tomb", "i64");
        fb.emit(format!("store i64 {}, ptr {}", s0, slot_ptr));
        fb.emit(format!("store i64 -1, ptr {}", tomb_ptr));

        let probe_lbl = fb.label("ins.probe");
        let check_tomb_lbl = fb.label("ins.chk_tomb");
        let rec_tomb_lbl = fb.label("ins.rec_tomb");
        let check_occ_lbl = fb.label("ins.chk_occ");
        let update_lbl = fb.label("ins.update");
        let next_lbl = fb.label("ins.next");
        let insert_new_lbl = fb.label("ins.new");
        let grow_ent_lbl = fb.label("ins.grow_ent");
        let store_ent_lbl = fb.label("ins.store_ent");
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&probe_lbl);
        let s = fb.tmp();
        let bgep = fb.tmp();
        let bval = fb.tmp();
        let is_empty = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", s, slot_ptr));
        fb.emit(format!(
            "{} = getelementptr inbounds i64, ptr {}, i64 {}",
            bgep, buckets, s
        ));
        fb.emit(format!("{} = load i64, ptr {}", bval, bgep));
        fb.emit(format!("{} = icmp eq i64 {}, -1", is_empty, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_empty, insert_new_lbl, check_tomb_lbl
        ));

        fb.start_block(&check_tomb_lbl);
        let is_tomb = fb.tmp();
        fb.emit(format!("{} = icmp eq i64 {}, -2", is_tomb, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_tomb, rec_tomb_lbl, check_occ_lbl
        ));

        fb.start_block(&rec_tomb_lbl);
        let prev_t = fb.tmp();
        let no_t = fb.tmp();
        let upd_t = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", prev_t, tomb_ptr));
        fb.emit(format!("{} = icmp slt i64 {}, 0", no_t, prev_t));
        fb.emit(format!(
            "{} = select i1 {}, i64 {}, i64 {}",
            upd_t, no_t, s, prev_t
        ));
        fb.emit(format!("store i64 {}, ptr {}", upd_t, tomb_ptr));
        fb.emit(format!("br label %{}", next_lbl));

        fb.start_block(&check_occ_lbl);
        let egep = fb.tmp();
        let cur_ent = fb.tmp();
        let cur_k = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            egep, entry_lty, entries, bval
        ));
        fb.emit(format!("{} = load {}, ptr {}", cur_ent, entry_lty, egep));
        fb.emit(format!(
            "{} = extractvalue {} {}, 1",
            cur_k, entry_lty, cur_ent
        ));
        let eq = self.emit_key_eq(&mut fb, cur_k, "%k".to_string(), kty);
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            eq, update_lbl, next_lbl
        ));

        fb.start_block(&update_lbl);
        if self.needs_drop(vty) {
            let old_v = fb.tmp();
            fb.emit(format!(
                "{} = extractvalue {} {}, 2",
                old_v, entry_lty, cur_ent
            ));
            self.emit_drop_val(&mut fb, old_v, vty);
        }
        if self.needs_drop(kty) {
            self.emit_drop_val(&mut fb, "%k".to_string(), kty);
        }
        let upd = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue {} {}, {} %v, 2",
            upd, entry_lty, cur_ent, vlty
        ));
        fb.emit(format!("store {} {}, ptr {}", entry_lty, upd, egep));
        fb.emit("ret void".to_string());
        fb.terminated = true;

        fb.start_block(&next_lbl);
        let sp1 = fb.tmp();
        let sn = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", sp1, s));
        fb.emit(format!("{} = and i64 {}, {}", sn, sp1, mask));
        fb.emit(format!("store i64 {}, ptr {}", sn, slot_ptr));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&insert_new_lbl);
        let ent_ptr_slot = fb.alloca("ins_eptr", "ptr");
        let ent_cap_slot = fb.alloca("ins_ecap", "i64");
        fb.emit(format!("store ptr {}, ptr {}", entries, ent_ptr_slot));
        fb.emit(format!("store i64 {}, ptr {}", ent_cap, ent_cap_slot));
        let need_egrow = fb.tmp();
        fb.emit(format!(
            "{} = icmp sge i64 {}, {}",
            need_egrow, ent_len, ent_cap
        ));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            need_egrow, grow_ent_lbl, store_ent_lbl
        ));

        fb.start_block(&grow_ent_lbl);
        let ec_zero = fb.tmp();
        let ec_dbl = fb.tmp();
        let new_ecap = fb.tmp();
        let stride = self.emit_sizeof(&mut fb, &entry_lty);
        let ebytes = fb.tmp();
        let new_eptr = fb.tmp();
        fb.emit(format!("{} = icmp eq i64 {}, 0", ec_zero, ent_cap));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 2)",
            ec_dbl, ent_cap
        ));
        fb.emit(format!(
            "{} = select i1 {}, i64 8, i64 {}",
            new_ecap, ec_zero, ec_dbl
        ));
        fb.emit(format!(
            "{} = call i64 @__minst_size_mul(i64 {}, i64 {})",
            ebytes, new_ecap, stride
        ));
        fb.emit(format!(
            "{} = call ptr @__minst_realloc(ptr {}, i64 {})",
            new_eptr, entries, ebytes
        ));
        fb.emit(format!("store ptr {}, ptr {}", new_eptr, ent_ptr_slot));
        fb.emit(format!("store i64 {}, ptr {}", new_ecap, ent_cap_slot));
        fb.emit(format!("br label %{}", store_ent_lbl));

        fb.start_block(&store_ent_lbl);
        let fin_eptr = fb.tmp();
        let fin_ecap = fb.tmp();
        fb.emit(format!("{} = load ptr, ptr {}", fin_eptr, ent_ptr_slot));
        fb.emit(format!("{} = load i64, ptr {}", fin_ecap, ent_cap_slot));
        let ngep = fb.tmp();
        let e0 = fb.tmp();
        let e1 = fb.tmp();
        let e2 = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            ngep, entry_lty, fin_eptr, ent_len
        ));
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 1, 0",
            e0, entry_lty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, {} %k, 1",
            e1, entry_lty, e0, klty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, {} %v, 2",
            e2, entry_lty, e1, vlty
        ));
        fb.emit(format!("store {} {}, ptr {}", entry_lty, e2, ngep));

        let tomb = fb.tmp();
        let use_tomb = fb.tmp();
        let target_s = fb.tmp();
        let tbgep = fb.tmp();
        let new_live = fb.tmp();
        let new_elen = fb.tmp();
        let bused_p1 = fb.tmp();
        let new_bused = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", tomb, tomb_ptr));
        fb.emit(format!("{} = icmp sge i64 {}, 0", use_tomb, tomb));
        fb.emit(format!(
            "{} = select i1 {}, i64 {}, i64 {}",
            target_s, use_tomb, tomb, s
        ));
        fb.emit(format!(
            "{} = getelementptr inbounds i64, ptr {}, i64 {}",
            tbgep, buckets, target_s
        ));
        fb.emit(format!("store i64 {}, ptr {}", ent_len, tbgep));
        fb.emit(format!("{} = add i64 {}, 1", new_live, live_len));
        fb.emit(format!("{} = add i64 {}, 1", new_elen, ent_len));
        fb.emit(format!("{} = add i64 {}, 1", bused_p1, bkt_used));
        fb.emit(format!(
            "{} = select i1 {}, i64 {}, i64 {}",
            new_bused, use_tomb, bkt_used, bused_p1
        ));

        let m0 = fb.tmp();
        let m1 = fb.tmp();
        let m2 = fb.tmp();
        let m3 = fb.tmp();
        let m4 = fb.tmp();
        let m5 = fb.tmp();
        let m6 = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue %MinstMap zeroinitializer, ptr {}, 0",
            m0, fin_eptr
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 1",
            m1, m0, new_live
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 2",
            m2, m1, new_elen
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 3",
            m3, m2, fin_ecap
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, ptr {}, 4",
            m4, m3, buckets
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 5",
            m5, m4, bkt_cap
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 6",
            m6, m5, new_bused
        ));
        fb.emit(format!("store %MinstMap {}, ptr %mp", m6));
        fb.emit("ret void".to_string());
        fb.terminated = true;

        self.finish_function(
            format!(
                "define void @{}(ptr %mp, {} %k, {} %v) nounwind",
                sym, klty, vlty
            ),
            &fb,
        );
    }

    fn emit_map_get_fn(&mut self, sym: &str, kty: &IrType, vty: &IrType) {
        let klty = kty.llvm_val_ty();
        let vlty = vty.llvm_val_ty();
        let entry_lty = format!("{{ i8, {}, {} }}", klty, vlty);
        let opt_ty = IrType::Option(Box::new(vty.clone()));
        let opt_lty = opt_ty.llvm_val_ty();
        let mut fb = FnBuilder::new(opt_ty);

        let mv = fb.tmp();
        let entries = fb.tmp();
        let buckets = fb.tmp();
        let bkt_cap = fb.tmp();
        let is_zero = fb.tmp();
        fb.emit(format!("{} = load %MinstMap, ptr %mp", mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 0", entries, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 4", buckets, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 5", bkt_cap, mv));
        fb.emit(format!("{} = icmp eq i64 {}, 0", is_zero, bkt_cap));

        let miss_lbl = fb.label("get.miss");
        let start_lbl = fb.label("get.start");
        let probe_lbl = fb.label("get.probe");
        let chk_occ_lbl = fb.label("get.occ");
        let hit_lbl = fb.label("get.hit");
        let next_lbl = fb.label("get.next");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_zero, miss_lbl, start_lbl
        ));

        fb.start_block(&start_lbl);
        let h = self.emit_hash_val(&mut fb, "%k", kty);
        let mask = fb.tmp();
        let s0 = fb.tmp();
        let slot_ptr = fb.alloca("get_slot", "i64");
        fb.emit(format!("{} = sub i64 {}, 1", mask, bkt_cap));
        fb.emit(format!("{} = and i64 {}, {}", s0, h, mask));
        fb.emit(format!("store i64 {}, ptr {}", s0, slot_ptr));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&probe_lbl);
        let s = fb.tmp();
        let bgep = fb.tmp();
        let bval = fb.tmp();
        let is_empty = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", s, slot_ptr));
        fb.emit(format!(
            "{} = getelementptr inbounds i64, ptr {}, i64 {}",
            bgep, buckets, s
        ));
        fb.emit(format!("{} = load i64, ptr {}", bval, bgep));
        fb.emit(format!("{} = icmp eq i64 {}, -1", is_empty, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_empty, miss_lbl, chk_occ_lbl
        ));

        fb.start_block(&chk_occ_lbl);
        let is_tomb = fb.tmp();
        let cmp_lbl = fb.label("get.cmp");
        fb.emit(format!("{} = icmp eq i64 {}, -2", is_tomb, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_tomb, next_lbl, cmp_lbl
        ));

        fb.start_block(&cmp_lbl);
        let egep = fb.tmp();
        let cur_ent = fb.tmp();
        let cur_k = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            egep, entry_lty, entries, bval
        ));
        fb.emit(format!("{} = load {}, ptr {}", cur_ent, entry_lty, egep));
        fb.emit(format!(
            "{} = extractvalue {} {}, 1",
            cur_k, entry_lty, cur_ent
        ));
        let eq = self.emit_key_eq(&mut fb, cur_k, "%k".to_string(), kty);
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            eq, hit_lbl, next_lbl
        ));

        fb.start_block(&hit_lbl);
        let val = fb.tmp();
        let r0 = fb.tmp();
        let r1 = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue {} {}, 2",
            val, entry_lty, cur_ent
        ));
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 1, 0",
            r0, opt_lty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, {} {}, 1",
            r1, opt_lty, r0, vlty, val
        ));
        fb.emit(format!("ret {} {}", opt_lty, r1));
        fb.terminated = true;

        fb.start_block(&next_lbl);
        let sp1 = fb.tmp();
        let sn = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", sp1, s));
        fb.emit(format!("{} = and i64 {}, {}", sn, sp1, mask));
        fb.emit(format!("store i64 {}, ptr {}", sn, slot_ptr));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&miss_lbl);
        fb.emit(format!("ret {} zeroinitializer", opt_lty));
        fb.terminated = true;

        self.finish_function(
            format!("define {} @{}(ptr %mp, {} %k) nounwind", opt_lty, sym, klty),
            &fb,
        );
    }

    fn emit_map_remove_fn(&mut self, sym: &str, kty: &IrType, vty: &IrType) {
        let klty = kty.llvm_val_ty();
        let vlty = vty.llvm_val_ty();
        let entry_lty = format!("{{ i8, {}, {} }}", klty, vlty);
        let mut fb = FnBuilder::new(IrType::Bool);

        let mv = fb.tmp();
        let entries = fb.tmp();
        let live_len = fb.tmp();
        let buckets = fb.tmp();
        let bkt_cap = fb.tmp();
        let is_zero = fb.tmp();
        fb.emit(format!("{} = load %MinstMap, ptr %mp", mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 0", entries, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 1", live_len, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 4", buckets, mv));
        fb.emit(format!("{} = extractvalue %MinstMap {}, 5", bkt_cap, mv));
        fb.emit(format!("{} = icmp eq i64 {}, 0", is_zero, bkt_cap));

        let miss_lbl = fb.label("rm.miss");
        let start_lbl = fb.label("rm.start");
        let probe_lbl = fb.label("rm.probe");
        let chk_occ_lbl = fb.label("rm.occ");
        let cmp_lbl = fb.label("rm.cmp");
        let hit_lbl = fb.label("rm.hit");
        let next_lbl = fb.label("rm.next");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_zero, miss_lbl, start_lbl
        ));

        fb.start_block(&start_lbl);
        let h = self.emit_hash_val(&mut fb, "%k", kty);
        let mask = fb.tmp();
        let s0 = fb.tmp();
        let slot_ptr = fb.alloca("rm_slot", "i64");
        fb.emit(format!("{} = sub i64 {}, 1", mask, bkt_cap));
        fb.emit(format!("{} = and i64 {}, {}", s0, h, mask));
        fb.emit(format!("store i64 {}, ptr {}", s0, slot_ptr));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&probe_lbl);
        let s = fb.tmp();
        let bgep = fb.tmp();
        let bval = fb.tmp();
        let is_empty = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", s, slot_ptr));
        fb.emit(format!(
            "{} = getelementptr inbounds i64, ptr {}, i64 {}",
            bgep, buckets, s
        ));
        fb.emit(format!("{} = load i64, ptr {}", bval, bgep));
        fb.emit(format!("{} = icmp eq i64 {}, -1", is_empty, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_empty, miss_lbl, chk_occ_lbl
        ));

        fb.start_block(&chk_occ_lbl);
        let is_tomb = fb.tmp();
        fb.emit(format!("{} = icmp eq i64 {}, -2", is_tomb, bval));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            is_tomb, next_lbl, cmp_lbl
        ));

        fb.start_block(&cmp_lbl);
        let egep = fb.tmp();
        let cur_ent = fb.tmp();
        let cur_k = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            egep, entry_lty, entries, bval
        ));
        fb.emit(format!("{} = load {}, ptr {}", cur_ent, entry_lty, egep));
        fb.emit(format!(
            "{} = extractvalue {} {}, 1",
            cur_k, entry_lty, cur_ent
        ));
        let eq = self.emit_key_eq(&mut fb, cur_k.clone(), "%k".to_string(), kty);
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            eq, hit_lbl, next_lbl
        ));

        fb.start_block(&hit_lbl);
        if self.needs_drop(kty) {
            self.emit_drop_val(&mut fb, cur_k, kty);
        }
        if self.needs_drop(vty) {
            let cur_v = fb.tmp();
            fb.emit(format!(
                "{} = extractvalue {} {}, 2",
                cur_v, entry_lty, cur_ent
            ));
            self.emit_drop_val(&mut fb, cur_v, vty);
        }
        fb.emit(format!("store {} zeroinitializer, ptr {}", entry_lty, egep));
        fb.emit(format!("store i64 -2, ptr {}", bgep));
        let new_live = fb.tmp();
        let upd_map = fb.tmp();
        fb.emit(format!("{} = sub i64 {}, 1", new_live, live_len));
        fb.emit(format!(
            "{} = insertvalue %MinstMap {}, i64 {}, 1",
            upd_map, mv, new_live
        ));
        fb.emit(format!("store %MinstMap {}, ptr %mp", upd_map));
        fb.emit("ret i1 true".to_string());
        fb.terminated = true;

        fb.start_block(&next_lbl);
        let sp1 = fb.tmp();
        let sn = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", sp1, s));
        fb.emit(format!("{} = and i64 {}, {}", sn, sp1, mask));
        fb.emit(format!("store i64 {}, ptr {}", sn, slot_ptr));
        fb.emit(format!("br label %{}", probe_lbl));

        fb.start_block(&miss_lbl);
        fb.emit("ret i1 false".to_string());
        fb.terminated = true;

        self.finish_function(
            format!("define i1 @{}(ptr %mp, {} %k) nounwind", sym, klty),
            &fb,
        );
    }

    pub(super) fn emit_list_map(
        &mut self,
        fb: &mut FnBuilder,
        op: &str,
        list_expr: &Expr,
        cb_expr: &Expr,
        expected: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let mut first = None;
        let mut list_expr = list_expr;
        if op == "map"
            && super::optimize::pure_scalar_callback(cb_expr)
            && let Expr::Call { callee, args, .. } = list_expr
            && matches!(callee.as_ref(), Expr::Ident(n, _) if n == "map")
            && args.len() == 2
            && super::optimize::pure_scalar_callback(&args[1].expr)
            && matches!(args[0].expr, Expr::List(ref items, _) if items.iter().all(|x| matches!(x, Expr::Int(..) | Expr::Float(..))))
        {
            first = Some(&args[1].expr);
            list_expr = &args[0].expr;
        }
        let mut cleanup = Vec::new();
        let (list_val, list_ty) = self.emit_read_value(fb, list_expr, None, &mut cleanup);
        let IrType::List(elem_ty) = list_ty else {
            self.error(
                "E304",
                span,
                format!("`{op}` expects a list `[T]` as its first argument"),
            );
            return (
                "zeroinitializer".to_string(),
                IrType::List(Box::new(IrType::Unit)),
            );
        };
        let out_elem_exp = match (op, expected) {
            ("map", Some(IrType::List(u))) => Some(u.as_ref().clone()),
            ("filter_map", Some(IrType::List(u))) => Some(IrType::Option(u.clone())),
            ("try_map", Some(IrType::Result(ok, err))) => match ok.as_ref() {
                IrType::List(u) => Some(IrType::Result(u.clone(), err.clone())),
                _ => None,
            },
            _ => None,
        };

        let data = fb.tmp();
        let len = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue %MinstList {}, 0",
            data, list_val
        ));
        fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, list_val));

        let out_slot = fb.alloca("map_out", "%MinstList");
        fb.emit(format!(
            "store %MinstList zeroinitializer, ptr {}",
            out_slot
        ));
        // A fresh primitive list can be reused only when its representation
        // stays unchanged. Other maps produce exactly one output per input.
        // Keep incremental growth for filtering and short-circuiting results.
        let reuse = op == "map"
            && !fb.is_place(list_expr)
            && self.projection(list_expr).is_none()
            && elem_ty.is_copy()
            && out_elem_exp.as_ref() == Some(elem_ty.as_ref());
        let output = if op == "map"
            && !reuse
            && let Some(ty) = &out_elem_exp
        {
            Some(self.begin_list_output(fb, &ty.llvm_val_ty(), &len))
        } else {
            None
        };
        let idx_slot = fb.alloca("map_idx", "i64");
        fb.emit(format!("store i64 0, ptr {}", idx_slot));

        let cond_lbl = fb.label("map.cond");
        let body_lbl = fb.label("map.body");
        let end_lbl = fb.label("map.end");

        fb.emit(format!("br label %{}", cond_lbl));
        fb.start_block(&cond_lbl);
        let idx = fb.tmp();
        let cont = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", idx, idx_slot));
        fb.emit(format!("{} = icmp slt i64 {}, {}", cont, idx, len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            cont, body_lbl, end_lbl
        ));

        fb.start_block(&body_lbl);
        let in_lty = elem_ty.llvm_val_ty();
        let gep = fb.tmp();
        let item = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, in_lty, data, idx
        ));
        fb.emit(format!("{} = load {}, ptr {}", item, in_lty, gep));

        let input = (item, (*elem_ty).clone());
        let input = if let Some(cb) = first {
            self.eval_callable(fb, cb, vec![input], None, span)
        } else {
            input
        };
        let (raw, callback_ty) =
            self.eval_callable(fb, cb_expr, vec![input], out_elem_exp.as_ref(), span);
        let step = fb.label("map.step");
        let mut failure = None;
        let (mapped_val, out_elem_ty) = if op == "map" {
            (raw, callback_ty)
        } else {
            let lty = callback_ty.llvm_val_ty();
            let tag = fb.tmp();
            let keep = fb.tmp();
            let push = fb.label("map.push");
            fb.emit(format!("{tag} = extractvalue {lty} {raw}, 0"));
            let ty = match callback_ty {
                IrType::Option(u) if op == "filter_map" => {
                    fb.emit(format!("{keep} = icmp eq i8 {tag}, 1"));
                    fb.emit(format!("br i1 {keep}, label %{push}, label %{step}"));
                    *u
                }
                IrType::Result(u, e) if op == "try_map" => {
                    let fail = fb.label("map.fail");
                    let err_ty = e.llvm_val_ty();
                    fb.emit(format!("{keep} = icmp eq i8 {tag}, 0"));
                    fb.emit(format!("br i1 {keep}, label %{push}, label %{fail}"));
                    fb.start_block(&fail);
                    let err = fb.tmp();
                    fb.emit(format!("{err} = extractvalue {lty} {raw}, 2"));
                    self.emit_drop_slot(fb, &out_slot, &IrType::List(u.clone()));
                    // Build the error here, then join the normal exit after the loop.
                    let result = IrType::Result(Box::new(IrType::List(u.clone())), e);
                    let result_lty = result.llvm_val_ty();
                    let result_slot = fb.alloca("map_result", &result_lty);
                    let tagged = fb.tmp();
                    let failed = fb.tmp();
                    fb.emit(format!(
                        "{tagged} = insertvalue {result_lty} zeroinitializer, i8 1, 0"
                    ));
                    fb.emit(format!(
                        "{failed} = insertvalue {result_lty} {tagged}, {} {err}, 2",
                        err_ty
                    ));
                    fb.emit(format!("store {result_lty} {failed}, ptr {result_slot}"));
                    let done = fb.label("map.done");
                    fb.emit(format!("br label %{done}"));
                    failure = Some((result, result_slot, done));
                    *u
                }
                _ => {
                    self.error("E304", span, format!("invalid callback result for `{op}`"));
                    return ("0".into(), IrType::Unit);
                }
            };
            fb.start_block(&push);
            let payload = fb.tmp();
            fb.emit(format!("{payload} = extractvalue {lty} {raw}, 1"));
            (payload, ty)
        };
        if reuse {
            fb.emit(format!("store {in_lty} {mapped_val}, ptr {gep}"));
        } else if let Some(out) = &output {
            let dst = fb.tmp();
            fb.emit(format!(
                "{dst} = getelementptr inbounds {}, ptr {}, i64 {idx}",
                out_elem_ty.llvm_val_ty(),
                out.data
            ));
            fb.store_value(&out_elem_ty, &mapped_val, &dst);
        } else {
            self.emit_list_push(fb, &out_slot, &out_elem_ty, &mapped_val);
        }
        fb.emit(format!("br label %{step}"));
        fb.start_block(&step);
        let next = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", next, idx));
        fb.emit(format!("store i64 {}, ptr {}", next, idx_slot));
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&end_lbl);
        if reuse {
            return (list_val, IrType::List(elem_ty));
        }
        if let Some(out) = output {
            out.finish(fb, &out_slot, &len);
        }
        let out_val = fb.tmp();
        fb.emit(format!("{out_val} = load %MinstList, ptr {out_slot}"));
        let result = if let Some((ty, slot, done)) = failure {
            let lty = ty.llvm_val_ty();
            let ok = fb.tmp();
            fb.emit(format!(
                "{ok} = insertvalue {lty} zeroinitializer, %MinstList {out_val}, 1"
            ));
            fb.emit(format!("store {lty} {ok}, ptr {slot}"));
            fb.emit(format!("br label %{done}"));
            fb.start_block(&done);
            let value = fb.tmp();
            fb.emit(format!("{value} = load {lty}, ptr {slot}"));
            (value, ty)
        } else {
            (out_val, IrType::List(Box::new(out_elem_ty)))
        };
        self.release_read_args(fb, cleanup);
        result
    }

    pub(super) fn emit_list_filter(
        &mut self,
        fb: &mut FnBuilder,
        list_expr: &Expr,
        pred_expr: &Expr,
        span: Span,
    ) -> (String, IrType) {
        let mut cleanup = Vec::new();
        let (list_val, list_ty) = self.emit_read_value(fb, list_expr, None, &mut cleanup);
        let IrType::List(elem_ty) = list_ty else {
            self.error(
                "E304",
                span,
                "`filter` expects a list `[T]` as its first argument",
            );
            return (
                "zeroinitializer".to_string(),
                IrType::List(Box::new(IrType::Unit)),
            );
        };

        let data = fb.tmp();
        let len = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue %MinstList {}, 0",
            data, list_val
        ));
        fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, list_val));

        let out_slot = fb.alloca("flt_out", "%MinstList");
        fb.emit(format!(
            "store %MinstList zeroinitializer, ptr {}",
            out_slot
        ));
        let idx_slot = fb.alloca("flt_idx", "i64");
        fb.emit(format!("store i64 0, ptr {}", idx_slot));

        let cond_lbl = fb.label("flt.cond");
        let body_lbl = fb.label("flt.body");
        let keep_lbl = fb.label("flt.keep");
        let step_lbl = fb.label("flt.step");
        let end_lbl = fb.label("flt.end");

        fb.emit(format!("br label %{}", cond_lbl));
        fb.start_block(&cond_lbl);
        let idx = fb.tmp();
        let cont = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", idx, idx_slot));
        fb.emit(format!("{} = icmp slt i64 {}, {}", cont, idx, len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            cont, body_lbl, end_lbl
        ));

        fb.start_block(&body_lbl);
        let elty = elem_ty.llvm_val_ty();
        let gep = fb.tmp();
        let item = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, elty, data, idx
        ));
        fb.emit(format!("{} = load {}, ptr {}", item, elty, gep));

        let (keep, _) = self.eval_callable(
            fb,
            pred_expr,
            vec![(item.clone(), (*elem_ty).clone())],
            Some(&IrType::Bool),
            span,
        );
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            keep, keep_lbl, step_lbl
        ));

        fb.start_block(&keep_lbl);
        let kept = self.emit_deep_copy(fb, item, &elem_ty);
        self.emit_list_push(fb, &out_slot, &elem_ty, &kept);
        fb.emit(format!("br label %{}", step_lbl));

        fb.start_block(&step_lbl);
        let next = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", next, idx));
        fb.emit(format!("store i64 {}, ptr {}", next, idx_slot));
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&end_lbl);
        self.release_read_args(fb, cleanup);
        let out_val = fb.tmp();
        fb.emit(format!("{} = load %MinstList, ptr {}", out_val, out_slot));
        (out_val, IrType::List(elem_ty))
    }

    pub(super) fn emit_list_fold(
        &mut self,
        fb: &mut FnBuilder,
        list_expr: &Expr,
        init_expr: &Expr,
        cb_expr: &Expr,
        expected: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let mut cleanup = Vec::new();
        let (list_val, list_ty) = self.emit_read_value(fb, list_expr, None, &mut cleanup);
        let IrType::List(elem_ty) = list_ty else {
            self.error(
                "E304",
                span,
                "`fold` expects a list `[T]` as its first argument",
            );
            return ("0".to_string(), IrType::Unit);
        };
        let (init_val, acc_ty) = self.emit_expr(fb, init_expr, expected);
        let init_val = self.emit_owned_value(fb, init_expr, init_val, &acc_ty);
        let acc_lty = acc_ty.llvm_val_ty();

        let data = fb.tmp();
        let len = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue %MinstList {}, 0",
            data, list_val
        ));
        fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, list_val));

        let acc_slot = fb.alloca("fold_acc", &acc_lty);
        fb.emit(format!("store {} {}, ptr {}", acc_lty, init_val, acc_slot));
        let idx_slot = fb.alloca("fold_idx", "i64");
        fb.emit(format!("store i64 0, ptr {}", idx_slot));

        let cond_lbl = fb.label("fold.cond");
        let body_lbl = fb.label("fold.body");
        let end_lbl = fb.label("fold.end");

        fb.emit(format!("br label %{}", cond_lbl));
        fb.start_block(&cond_lbl);
        let idx = fb.tmp();
        let cont = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", idx, idx_slot));
        fb.emit(format!("{} = icmp slt i64 {}, {}", cont, idx, len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            cont, body_lbl, end_lbl
        ));

        fb.start_block(&body_lbl);
        let cur_acc = fb.tmp();
        fb.emit(format!("{} = load {}, ptr {}", cur_acc, acc_lty, acc_slot));
        let elty = elem_ty.llvm_val_ty();
        let gep = fb.tmp();
        let item = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, elty, data, idx
        ));
        fb.emit(format!("{} = load {}, ptr {}", item, elty, gep));

        let (new_acc, new_ty) = self.eval_callable(
            fb,
            cb_expr,
            vec![
                (cur_acc.clone(), acc_ty.clone()),
                (item, (*elem_ty).clone()),
            ],
            Some(&acc_ty),
            span,
        );
        let new_acc = self.coerce_value(fb, new_acc, &new_ty, &acc_ty);
        fb.emit(format!("store {} {}, ptr {}", acc_lty, new_acc, acc_slot));
        self.emit_drop_val(fb, cur_acc, &acc_ty);

        let next = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", next, idx));
        fb.emit(format!("store i64 {}, ptr {}", next, idx_slot));
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&end_lbl);
        self.release_read_args(fb, cleanup);
        let out_val = fb.tmp();
        fb.emit(format!("{} = load {}, ptr {}", out_val, acc_lty, acc_slot));
        (out_val, acc_ty)
    }

    pub(super) fn emit_list_quantifier(
        &mut self,
        fb: &mut FnBuilder,
        is_any: bool,
        list_expr: &Expr,
        pred_expr: &Expr,
        span: Span,
    ) -> (String, IrType) {
        let mut cleanup = Vec::new();
        let (list_val, list_ty) = self.emit_read_value(fb, list_expr, None, &mut cleanup);
        let IrType::List(elem_ty) = list_ty else {
            self.error(
                "E304",
                span,
                format!(
                    "`{}` expects a list `[T]` as its first argument",
                    if is_any { "any" } else { "all" }
                ),
            );
            return ("false".to_string(), IrType::Bool);
        };

        let data = fb.tmp();
        let len = fb.tmp();
        fb.emit(format!(
            "{} = extractvalue %MinstList {}, 0",
            data, list_val
        ));
        fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, list_val));

        let res_slot = fb.alloca("q_res", "i1");
        let default_res = if is_any { "false" } else { "true" };
        let short_res = if is_any { "true" } else { "false" };
        fb.emit(format!("store i1 {}, ptr {}", default_res, res_slot));
        let idx_slot = fb.alloca("q_idx", "i64");
        fb.emit(format!("store i64 0, ptr {}", idx_slot));

        let cond_lbl = fb.label("q.cond");
        let body_lbl = fb.label("q.body");
        let hit_lbl = fb.label("q.hit");
        let step_lbl = fb.label("q.step");
        let end_lbl = fb.label("q.end");

        fb.emit(format!("br label %{}", cond_lbl));
        fb.start_block(&cond_lbl);
        let idx = fb.tmp();
        let cont = fb.tmp();
        fb.emit(format!("{} = load i64, ptr {}", idx, idx_slot));
        fb.emit(format!("{} = icmp slt i64 {}, {}", cont, idx, len));
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            cont, body_lbl, end_lbl
        ));

        fb.start_block(&body_lbl);
        let elty = elem_ty.llvm_val_ty();
        let gep = fb.tmp();
        let item = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, elty, data, idx
        ));
        fb.emit(format!("{} = load {}, ptr {}", item, elty, gep));

        let (matched, _) = self.eval_callable(
            fb,
            pred_expr,
            vec![(item, (*elem_ty).clone())],
            Some(&IrType::Bool),
            span,
        );
        if is_any {
            fb.emit(format!(
                "br i1 {}, label %{}, label %{}",
                matched, hit_lbl, step_lbl
            ));
        } else {
            fb.emit(format!(
                "br i1 {}, label %{}, label %{}",
                matched, step_lbl, hit_lbl
            ));
        }

        fb.start_block(&hit_lbl);
        fb.emit(format!("store i1 {}, ptr {}", short_res, res_slot));
        fb.emit(format!("br label %{}", end_lbl));

        fb.start_block(&step_lbl);
        let next = fb.tmp();
        fb.emit(format!("{} = add i64 {}, 1", next, idx));
        fb.emit(format!("store i64 {}, ptr {}", next, idx_slot));
        fb.emit(format!("br label %{}", cond_lbl));

        fb.start_block(&end_lbl);
        self.release_read_args(fb, cleanup);
        let out_val = fb.tmp();
        fb.emit(format!("{} = load i1, ptr {}", out_val, res_slot));
        (out_val, IrType::Bool)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn map_rebuild_reuses_buckets_and_moves_owned_entries() {
        let out = crate::compile_to_llvm_ir(
            "rebuild.ms",
            r#"fn main() {
                var m = Map<str, [str]>.new()
                m.insert("key", ["value"])
            }"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        let body = ir
            .split_once("define void @__minst_map_rehash_")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(body.contains("phi ptr"));
        assert_eq!(body.matches("call ptr @__minst_alloc(").count(), 1);
        assert!(!body.contains("@__minst_clone_"));
        assert!(!body.contains("@__minst_drop_"));
    }
}
