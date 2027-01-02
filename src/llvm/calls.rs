use std::collections::{HashMap, HashSet};

use super::collections::collection_type;
use super::externs::ExternalInputs;
use crate::ast::*;
use crate::builtins::{Exchange, Method, Query};
use crate::diagnostic::Span;

use super::LlvmCodegen;
use super::types::*;

pub(super) struct CallTarget<'a> {
    pub module: &'a str,
    pub decl: &'a FnDecl,
    pub owner: Option<&'a str>,
    pub type_args: &'a [TypeExpr],
}

impl<'a> LlvmCodegen<'a> {
    fn checked_query(&self, ident: &Expr, name: &str) -> Option<Query> {
        match self.plan.get(&self.current_mod) {
            Some(plan) => plan.queries.get(&ident.id()).copied(),
            // Direct codegen clients may supply an AST without a typed plan.
            None => Query::lookup(name),
        }
    }

    fn unshadowed(&self, name: &str) -> bool {
        let key = (self.current_mod.clone(), name.to_owned());
        !self.mod_fn_decls.contains_key(&key) && !self.mod_extern_decls.contains_key(&key)
    }

    /// Read an argument by value while keeping any owning temporary in
    /// the caller's scope until all arguments and the operation are complete.
    pub(super) fn emit_read_value(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        expected: Option<&IrType>,
        cleanup: &mut Vec<(String, IrType)>,
    ) -> (String, IrType) {
        let mut owner = None;
        let (value, ty) = self.observe_value(fb, expr, expected, &mut owner);
        if let Some(slot) = owner {
            cleanup.push(slot);
        } else if !fb.is_place(expr) && self.needs_drop(&ty) {
            let ptr = fb.pin_temporary("pending", &value, &ty);
            cleanup.push((ptr, ty.clone()));
        }
        (value, ty)
    }

    pub(super) fn release_read_args(&mut self, fb: &mut FnBuilder, cleanup: Vec<(String, IrType)>) {
        for (ptr, ty) in cleanup.into_iter().rev() {
            self.emit_drop_slot(fb, &ptr, &ty);
        }
    }

    // A discarded tap or a single-argument read-only query observes a place
    // without materializing a new owner. Never carry the borrow past a sibling.
    pub(super) fn observe_place(
        &mut self,
        fb: &mut FnBuilder,
        e: &Expr,
    ) -> Option<(String, IrType)> {
        let Expr::Call { callee, args, span } = e else {
            return None;
        };
        if !matches!(callee.as_ref(),Expr::Ident(f,_) if f=="tap")
            || args.len() != 2
            || !fb.is_place(&args[0].expr)
        {
            return None;
        }
        let input = self.emit_expr(fb, &args[0].expr, None);
        self.eval_callable(
            fb,
            &args[1].expr,
            vec![input.clone()],
            Some(&IrType::Unit),
            span.source,
        );
        Some(input)
    }

    pub(super) fn emit_call(
        &mut self,
        fb: &mut FnBuilder,
        callee: &Expr,
        args: &[CallArg],
        expected: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let (base_callee, explicit_type_args): (&Expr, &[TypeExpr]) = match callee {
            Expr::TypeApp {
                expr, type_args, ..
            } => (expr.as_ref(), type_args.as_slice()),
            other => (other, &[]),
        };

        // Direct lambda call `((x) => x * 2)(10)` or `10 |> (x) => x * 2`
        if matches!(base_callee, Expr::Lambda { .. }) {
            let mut cleanup = Vec::new();
            let bound = args
                .iter()
                .map(|a| self.emit_read_value(fb, &a.expr, None, &mut cleanup))
                .collect();
            let out = self.eval_callable(fb, base_callee, bound, expected, span);
            self.release_read_args(fb, cleanup);
            return out;
        }

        // Direct builtins and top-level functions
        if let Expr::Ident(fname, _) = base_callee {
            if fname == "size_of" && args.is_empty() && explicit_type_args.len() == 1 {
                let target_ty = self.resolve_type(&explicit_type_args[0], &fb.subst);
                if target_ty == IrType::Unit {
                    return ("0".to_string(), IrType::Int(IntKind::Usize));
                }
                let layout = self.uninstrumented_layout(&target_ty);
                let sz = self.emit_sizeof(fb, &layout);
                return (sz, IrType::Int(IntKind::Usize));
            }
            if fname == "parse"
                && args.len() == 1
                && (!explicit_type_args.is_empty()
                    || !self
                        .mod_fn_decls
                        .contains_key(&(self.current_mod.clone(), "parse".to_string())))
            {
                return self.emit_parse(fb, explicit_type_args, &args[0].expr, expected, span);
            }
            if let Some(op) = Exchange::lookup(fname)
                && self.unshadowed(fname)
                && args.len() == 2
            {
                return self.emit_exchange(fb, op, &args[0].expr, &args[1].expr);
            }
            if fname == "clone" && self.unshadowed(fname) && args.len() == 1 {
                let arg = &args[0].expr;
                let (value, ty) = self.emit_expr(fb, arg, expected);
                let copy = self.emit_explicit_clone(fb, value.clone(), &ty, span);
                self.drop_if_temp(fb, arg, value, &ty);
                return (copy, ty);
            }
            if fname == "tap" && args.len() == 2 {
                let input = &args[0].expr;
                let mut owner = None;
                let (value, ty) = self.observe_value(fb, input, expected, &mut owner);
                let (_, out) = self.eval_callable(
                    fb,
                    &args[1].expr,
                    vec![(value.clone(), ty.clone())],
                    None,
                    span,
                );
                if out != IrType::Unit {
                    self.error("E304", span, "`tap` callback must return unit");
                }
                let result = if let Some((slot, root)) = owner {
                    let copy = self.emit_deep_copy(fb, value, &ty);
                    self.emit_drop_slot(fb, &slot, &root);
                    copy
                } else {
                    self.emit_owned_value(fb, input, value, &ty)
                };
                return (result, ty);
            }
            if matches!(fname.as_str(), "map" | "filter_map" | "try_map") && args.len() == 2 {
                return self.emit_list_map(fb, fname, &args[0].expr, &args[1].expr, expected, span);
            }
            if fname == "filter" && args.len() == 2 {
                return self.emit_list_filter(fb, &args[0].expr, &args[1].expr, span);
            }
            if fname == "fold" && args.len() == 3 {
                return self.emit_list_fold(
                    fb,
                    &args[0].expr,
                    &args[1].expr,
                    &args[2].expr,
                    expected,
                    span,
                );
            }
            if (fname == "any" || fname == "all") && args.len() == 2 {
                return self.emit_list_quantifier(
                    fb,
                    fname == "any",
                    &args[0].expr,
                    &args[1].expr,
                    span,
                );
            }
            if fname == "print" || fname == "eprint" {
                let sym = if fname == "print" {
                    "@__minst_print"
                } else {
                    "@__minst_eprint"
                };
                if args.is_empty() {
                    let empty = self.make_str_const(fb, "");
                    fb.emit(format!("call void {}(%MinstStr {})", sym, empty));
                } else if args.len() == 1 {
                    let (final_s, final_owned) = self.display_piece(fb, &args[0].expr, None, false);
                    fb.emit(format!("call void {}(%MinstStr {})", sym, final_s));
                    if final_owned {
                        self.emit_drop_val(fb, final_s, &IrType::Str);
                    }
                } else {
                    fb.push_scope();
                    let buf = fb.alloca("print_buf", "%struct.LmlByteBuf");
                    fb.emit(format!("call void @lml_buf_init(ptr {})", buf));
                    fb.register_owned_buf(buf.clone());
                    let (sp_sym, _) = self.intern_string(" ");
                    for (i, a) in args.iter().enumerate() {
                        if fb.terminated {
                            break;
                        }
                        if i > 0 {
                            fb.emit(format!(
                                "call void @__minst_buf_push_slice(ptr {}, ptr {}, i64 1)",
                                buf, sp_sym
                            ));
                        }
                        self.emit_append_expr_to_buf(fb, &buf, &a.expr);
                    }
                    fb.pop_scope();
                    let final_s = fb.tmp();
                    fb.emit(format!(
                        "{} = call %MinstStr @__minst_buf_to_str(ptr {})",
                        final_s, buf
                    ));
                    fb.emit(format!("call void {}(%MinstStr {})", sym, final_s));
                    self.emit_drop_val(fb, final_s, &IrType::Str);
                }
                return ("0".to_string(), IrType::Unit);
            }
            if let Some(query) = self.checked_query(base_callee, fname) {
                if args.len() != query.arity() {
                    self.error("E304", span, "wrong argument count for collection query");
                    return ("0".into(), IrType::Unit);
                }
                if args.len() == 1
                    && let Some(input) = self.observe_place(fb, &args[0].expr)
                {
                    return self.emit_collection_query(fb, query, &[input], span);
                }
                let mut cleanup = Vec::new();
                let mut bound = vec![self.emit_read_value(fb, &args[0].expr, None, &mut cleanup)];
                if query.arity() == 2 {
                    let expected = if query == Query::Get && matches!(bound[0].1, IrType::List(_)) {
                        Some(&IrType::Int(IntKind::Usize))
                    } else {
                        collection_type(&bound[0].1).map(|c| c.needle(&IrType::Str))
                    };
                    let needle = self.emit_read_value(fb, &args[1].expr, expected, &mut cleanup);
                    bound.push(needle);
                }
                let result = self.emit_collection_query(fb, query, &bound, span);
                self.release_read_args(fb, cleanup);
                return result;
            }

            if self.current_mod.starts_with("std.")
                && fname.starts_with("__minst_")
                && let Some(res) = self.emit_std_intrinsic(fb, fname, args, span)
            {
                return res;
            }

            if let Some(ef) = self
                .mod_extern_decls
                .get(&(self.current_mod.clone(), fname.clone()))
                .cloned()
            {
                return self.emit_extern_call(
                    fb,
                    &self.current_mod.clone(),
                    &ef,
                    ExternalInputs::Expressions(args),
                );
            }

            let cur_mod = self.current_mod.clone();
            if let Some(decl) = self
                .mod_fn_decls
                .get(&(cur_mod.clone(), fname.clone()))
                .cloned()
            {
                return self.emit_fn_call(
                    fb,
                    CallTarget {
                        module: &cur_mod,
                        decl: &decl,
                        owner: None,
                        type_args: explicit_type_args,
                    },
                    None,
                    args,
                    expected,
                    span,
                );
            }
        }

        // Member call: mod.fn(), mod.Enum.Variant(), mod.Type.static(), Enum.Variant(), Map.new(), Type.static(), or obj.method()
        if let Expr::Member { object, field, .. } = base_callee {
            // Explicit generic `Map<K, V>.new()`, `Either<A, B>.Left(...)`, `Box<i32>.new(...)`, or `mod.Type<T>.f(...)`
            if let Expr::TypeApp {
                expr: inner_obj,
                type_args: obj_type_args,
                ..
            } = object.as_ref()
            {
                if matches!(inner_obj.as_ref(), Expr::Ident(n, _) if n == "Map")
                    && field == "new"
                    && obj_type_args.len() == 2
                {
                    let k = self.resolve_type(&obj_type_args[0], &fb.subst);
                    let v = self.resolve_type(&obj_type_args[1], &fb.subst);
                    return (
                        "zeroinitializer".to_string(),
                        IrType::Map(Box::new(k), Box::new(v)),
                    );
                }
                if let Some(name) = inner_obj.type_path() {
                    let base_key = self.resolve_type_key(&name);
                    if let Some(res) =
                        self.try_emit_enum_ctor(fb, &base_key, field, args, expected, span)
                    {
                        return res;
                    }
                    if let Some(tdecl) = self.type_decls.get(&base_key).cloned()
                        && !tdecl.generic_params.is_empty()
                    {
                        let arg_tys: Vec<_> = obj_type_args
                            .iter()
                            .map(|ta| self.resolve_type(ta, &fb.subst))
                            .collect();
                        let mono_key = self.ensure_mono_struct(&base_key, &arg_tys);
                        if let Some(mdecl) =
                            tdecl.methods.iter().find(|m| m.name == *field).cloned()
                        {
                            let owner_mod = self
                                .type_owner_mod
                                .get(&base_key)
                                .cloned()
                                .unwrap_or_else(|| self.current_mod.clone());
                            return self.emit_fn_call(
                                fb,
                                CallTarget {
                                    module: &owner_mod,
                                    decl: &mdecl,
                                    owner: Some(&mono_key),
                                    type_args: explicit_type_args,
                                },
                                None,
                                args,
                                expected,
                                span,
                            );
                        }
                    }
                }
            }

            // 3-level module-qualified enum constructor or static method: `alias.Enum.Variant(...)` / `alias.Type.new(...)`
            if let Expr::Member {
                object: mod_obj,
                field: type_or_enum,
                ..
            } = object.as_ref()
                && let Expr::Ident(alias, _) = mod_obj.as_ref()
                && fb.lookup(alias).is_none()
                && let Some(target_mod) = self.resolve_import_mod(alias)
            {
                let key = mangle_type_name(&target_mod, type_or_enum);
                if let Some(res) = self.try_emit_enum_ctor(fb, &key, field, args, expected, span) {
                    return res;
                }
                if let Some(tdecl) = self.type_decls.get(&key).cloned()
                    && let Some(mdecl) = tdecl.methods.iter().find(|m| m.name == *field).cloned()
                {
                    return self.emit_fn_call(
                        fb,
                        CallTarget {
                            module: &target_mod,
                            decl: &mdecl,
                            owner: Some(&key),
                            type_args: explicit_type_args,
                        },
                        None,
                        args,
                        expected,
                        span,
                    );
                }
            }

            if let Expr::Ident(name, _) = object.as_ref()
                && fb.lookup(name).is_none()
            {
                // Module-qualified function or extern call `alias.func(...)`
                if let Some(target_mod) = self.resolve_import_mod(name) {
                    if target_mod == "std.thread"
                        && crate::builtins::is_parallel_list(field)
                        && args.len() == 2
                    {
                        return self.emit_parallel_list(
                            fb,
                            &args[0].expr,
                            &args[1].expr,
                            expected,
                            span,
                        );
                    }
                    if target_mod == "std.thread" && field == "parallel_for" && args.len() == 4 {
                        return self.emit_parallel_for(fb, args, span);
                    }
                    if target_mod == "std.thread" && field == "parallel_for_2d" && args.len() == 5 {
                        return self.emit_parallel_for_2d(fb, args, span);
                    }
                    if let Some(ef) = self
                        .mod_extern_decls
                        .get(&(target_mod.clone(), field.clone()))
                        .cloned()
                    {
                        return self.emit_extern_call(
                            fb,
                            &target_mod,
                            &ef,
                            ExternalInputs::Expressions(args),
                        );
                    }
                    if let Some(decl) = self
                        .mod_fn_decls
                        .get(&(target_mod.clone(), field.clone()))
                        .cloned()
                    {
                        return self.emit_fn_call(
                            fb,
                            CallTarget {
                                module: &target_mod,
                                decl: &decl,
                                owner: None,
                                type_args: explicit_type_args,
                            },
                            None,
                            args,
                            expected,
                            span,
                        );
                    }
                }

                if name == "Map" && field == "new" {
                    let map_ty = match expected {
                        Some(t @ IrType::Map(_, _)) => t.clone(),
                        _ => {
                            self.error(
                                    "E305",
                                    span,
                                    "cannot infer `Map<K, V>` type for `Map.new()`; add a type annotation or write `Map<K, V>.new()`",
                                );
                            IrType::Map(Box::new(IrType::Str), Box::new(IrType::Int(IntKind::I32)))
                        }
                    };
                    return ("zeroinitializer".to_string(), map_ty);
                }

                // Local Enum constructor `Op.Add(10, 5)` or inferred generic `Tree.Leaf(10)`
                let ekey = self.resolve_type_key(name);
                if let Some(res) = self.try_emit_enum_ctor(fb, &ekey, field, args, expected, span) {
                    return res;
                }

                // Local Static method `User.new(...)` or `Type.make<T>(...)`
                let tkey = self.resolve_type_key(name);
                if let Some(tdecl) = self.type_decls.get(&tkey).cloned()
                    && let Some(mdecl) = tdecl.methods.iter().find(|m| m.name == *field).cloned()
                {
                    let owner_mod = self
                        .type_owner_mod
                        .get(&tkey)
                        .cloned()
                        .unwrap_or_else(|| self.current_mod.clone());
                    return self.emit_fn_call(
                        fb,
                        CallTarget {
                            module: &owner_mod,
                            decl: &mdecl,
                            owner: Some(&tkey),
                            type_args: explicit_type_args,
                        },
                        None,
                        args,
                        expected,
                        span,
                    );
                }
            }

            // Instance method: obtain receiver pointer + type
            let mut receiver_owner = None;
            let (recv_ptr, recv_ty, recv_is_temp) =
                if let Some(pair) = self.emit_read_ptr(fb, object, &mut receiver_owner) {
                    (pair.0, pair.1, false)
                } else {
                    let (v, vt) = self.emit_expr(fb, object, None);
                    let tmp_slot = fb.alloca("recv", &vt.llvm_val_ty());
                    if vt != IrType::Unit {
                        fb.emit(format!(
                            "store {} {}, ptr {}",
                            vt.llvm_val_ty(),
                            v,
                            tmp_slot
                        ));
                    }
                    (tmp_slot, vt, !fb.is_place(object))
                };

            // Use the actual receiver slot so updates and custom Drop see the
            // same value. The enclosing call owns this pending cleanup.
            if recv_is_temp && self.needs_drop(&recv_ty) {
                fb.register_owned(recv_ptr.clone(), recv_ty.clone());
            }
            let collection = collection_type(&recv_ty);
            let method = collection.and_then(|c| c.method(field));
            if method.is_some_and(|m| m.signature().params.len() != args.len()) {
                self.error("E304", span, format!("wrong argument count for `{field}`"));
                return ("0".into(), IrType::Unit);
            }
            let mut consumed = false;
            let method_res: Option<(String, IrType)> = match method {
                Some(Method::Clear) => {
                    // Reuse the full drop path (including live map entries and custom Drop).
                    self.emit_drop_slot(fb, &recv_ptr, &recv_ty);
                    fb.emit(format!(
                        "store {} zeroinitializer, ptr {}",
                        recv_ty.llvm_val_ty(),
                        recv_ptr
                    ));
                    Some(("0".into(), IrType::Unit))
                }
                Some(Method::Pop(elem)) => Some(self.emit_list_pop(fb, &recv_ptr, elem)),
                Some(Method::Push(ety)) => {
                    let (v, vt) = self.emit_expr(fb, &args[0].expr, Some(ety));
                    let v = self.coerce_value(fb, v, &vt, ety);
                    let v = self.emit_owned_value(fb, &args[0].expr, v, ety);
                    self.emit_list_push(fb, &recv_ptr, ety, &v);
                    Some(("0".to_string(), IrType::Unit))
                }
                Some(Method::Insert(kty, vty)) => {
                    let (kv, kvt) = self.emit_expr(fb, &args[0].expr, Some(kty));
                    let kv = self.coerce_value(fb, kv, &kvt, kty);
                    let kv = self.emit_owned_value(fb, &args[0].expr, kv, kty);
                    self.protect_pending(fb, &kv, kty);
                    let (vv, vvt) = self.emit_expr(fb, &args[1].expr, Some(vty));
                    let vv = self.coerce_value(fb, vv, &vvt, vty);
                    let vv = self.emit_owned_value(fb, &args[1].expr, vv, vty);
                    self.emit_map_insert(fb, &recv_ptr, kty, vty, &kv, &vv);
                    Some(("0".to_string(), IrType::Unit))
                }
                Some(Method::Keys(kty, vty)) => {
                    Some(self.emit_map_proj_list(fb, &recv_ptr, kty, vty, 0))
                }
                Some(Method::Values(kty, vty)) => {
                    Some(self.emit_map_proj_list(fb, &recv_ptr, kty, vty, 1))
                }
                Some(Method::Remove(kty, vty)) => {
                    let mut cleanup = Vec::new();
                    let (kv, kvt) =
                        self.emit_read_value(fb, &args[0].expr, Some(kty), &mut cleanup);
                    let kv = self.coerce_value(fb, kv, &kvt, kty);
                    let removed = self.emit_map_remove(fb, &recv_ptr, kty, vty, &kv);
                    self.release_read_args(fb, cleanup);
                    Some((removed, IrType::Bool))
                }
                None => {
                    if let IrType::Struct(sname) = &recv_ty {
                        let base_key = self
                            .mono_type_base
                            .get(sname)
                            .cloned()
                            .unwrap_or_else(|| sname.clone());
                        if let Some(tdecl) = self.type_decls.get(&base_key).cloned() {
                            if let Some(mdecl) =
                                tdecl.methods.iter().find(|m| m.name == *field).cloned()
                            {
                                let owner_mod = self
                                    .type_owner_mod
                                    .get(&base_key)
                                    .cloned()
                                    .unwrap_or_else(|| self.current_mod.clone());
                                consumed = matches!(mdecl.receiver, Receiver::Take(_));
                                Some(self.emit_fn_call(
                                    fb,
                                    CallTarget {
                                        module: &owner_mod,
                                        decl: &mdecl,
                                        owner: Some(sname),
                                        type_args: explicit_type_args,
                                    },
                                    Some((object, &recv_ptr)),
                                    args,
                                    expected,
                                    span,
                                ))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };
            if recv_is_temp && !consumed {
                self.emit_drop_slot(fb, &recv_ptr, &recv_ty);
            }
            if let Some((ptr, ty)) = receiver_owner {
                self.emit_drop_slot(fb, &ptr, &ty);
            }
            if let Some(res) = method_res {
                return res;
            }
        }

        self.error("E306", span, "unsupported or unresolved function call");
        ("0".to_string(), IrType::Unit)
    }

    pub(super) fn try_emit_enum_ctor(
        &mut self,
        fb: &mut FnBuilder,
        ekey: &str,
        variant: &str,
        args: &[CallArg],
        expected: Option<&IrType>,
        span: Span,
    ) -> Option<(String, IrType)> {
        // Generic inference has already selected the fully substituted
        // variant layout. Never evaluate payloads speculatively to infer it.
        let actual_key = match expected {
            Some(IrType::Enum(key))
                if self
                    .mono_type_base
                    .get(key)
                    .is_some_and(|base| base == ekey) =>
            {
                key.as_str()
            }
            _ => ekey,
        };
        let vl = self
            .enum_layouts
            .get(actual_key)?
            .variants
            .get(variant)?
            .clone();
        if args.len() != vl.field_types.len() {
            self.error("E304", span, "unchecked enum constructor arity");
            return None;
        }
        let elty = format!("%enum.{}", actual_key);
        if !vl.has_payload() {
            let r0 = fb.tmp();
            fb.emit(format!(
                "{} = insertvalue {} zeroinitializer, i32 {}, 0",
                r0, elty, vl.tag
            ));
            return Some((r0, IrType::Enum(actual_key.to_string())));
        }
        let mut field_vals = Vec::with_capacity(args.len());
        for (arg, fty) in args.iter().zip(vl.field_types.iter()) {
            let (av, at) = self.emit_expr(fb, &arg.expr, Some(fty));
            let av = self.coerce_value(fb, av, &at, fty);
            let av = self.emit_owned_value(fb, &arg.expr, av, fty);
            self.protect_pending(fb, &av, fty);
            field_vals.push(av);
        }
        let slot = fb.alloca("enum_ctor", &elty);
        fb.emit(format!("store {} zeroinitializer, ptr {}", elty, slot));
        let tag_ptr = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            tag_ptr, elty, slot
        ));
        fb.emit(format!("store i32 {}, ptr {}", vl.tag, tag_ptr));
        let pay_ptr = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
            pay_ptr, elty, slot
        ));
        let tup_lty = vl.payload_llvm_ty();
        for (i, (av, fty)) in field_vals
            .into_iter()
            .zip(vl.field_types.iter())
            .enumerate()
        {
            let fp = fb.tmp();
            fb.emit(format!(
                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                fp, tup_lty, pay_ptr, i
            ));
            fb.store_value(fty, &av, &fp);
        }
        let res = fb.tmp();
        fb.emit(format!("{} = load {}, ptr {}", res, elty, slot));
        Some((res, IrType::Enum(actual_key.to_string())))
    }

    pub(super) fn emit_unit_result_from_cond(
        &mut self,
        fb: &mut FnBuilder,
        ok_cond: &str,
        err_msg: &str,
    ) -> (String, IrType) {
        let res_ty = IrType::Result(Box::new(IrType::Unit), Box::new(IrType::Str));
        let rlty = res_ty.llvm_val_ty();
        let err_str = self.make_str_const(fb, err_msg);
        let ok0 = fb.tmp();
        let er0 = fb.tmp();
        let er1 = fb.tmp();
        let out = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 0, 0",
            ok0, rlty
        ));
        fb.emit(format!(
            "{} = insertvalue {} zeroinitializer, i8 1, 0",
            er0, rlty
        ));
        fb.emit(format!(
            "{} = insertvalue {} {}, %MinstStr {}, 2",
            er1, rlty, er0, err_str
        ));
        fb.emit(format!(
            "{} = select i1 {}, {} {}, {} {}",
            out, ok_cond, rlty, ok0, rlty, er1
        ));
        (out, res_ty)
    }

    pub(super) fn resolve_type_in_mod(
        &mut self,
        mod_id: &str,
        ty: &TypeExpr,
        subst: &HashMap<String, IrType>,
    ) -> IrType {
        let prev = std::mem::replace(&mut self.current_mod, mod_id.to_string());
        let res = self.resolve_type(ty, subst);
        self.current_mod = prev;
        res
    }

    pub(super) fn emit_fn_call(
        &mut self,
        fb: &mut FnBuilder,
        target: CallTarget<'_>,
        receiver: Option<(&Expr, &str)>,
        args: &[CallArg],
        expected_ret: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let CallTarget {
            module: target_mod,
            decl,
            owner: owner_type,
            type_args: explicit_type_args,
        } = target;
        // Seed generic substitutions from owner generic struct (if any), explicit `<T, ...>` arguments, and expected return type
        let owner_subst = owner_type
            .and_then(|ot| self.mono_type_subst.get(ot))
            .cloned();
        let needs_mono = !decl.generic_params.is_empty() || owner_subst.is_some();
        let mut subst: HashMap<String, IrType> = owner_subst.unwrap_or_default();
        let mut eval_args: Vec<(Option<String>, Option<String>, IrType)> = Vec::new();
        // Each tuple: (lvalue_ptr_if_any, value_if_eval, arg_ty)

        let gp_names: HashSet<&str> = decl
            .generic_params
            .iter()
            .map(|gp| gp.name.as_str())
            .collect();

        for (gp, ta) in decl.generic_params.iter().zip(explicit_type_args.iter()) {
            let resolved = self.resolve_type(ta, &fb.subst);
            subst.insert(gp.name.clone(), resolved);
        }
        if let (Some(rty), Some(exp)) = (&decl.ret_ty, expected_ret) {
            self.unify_generic(target_mod, rty, exp, &mut subst, &gp_names);
        }

        // Owner slots established during evaluation and ordinary temporary
        // slots materialized for the ABI share one reverse argument order.
        let mut temps_to_drop = vec![None; args.len()];
        // Register earlier temporaries while evaluating later arguments: `?` can
        // return before the call. On success normal parameter cleanup takes over.
        fb.push_scope();
        for (idx, (p, arg)) in decl.params.iter().zip(args.iter()).enumerate() {
            let expected = if !needs_mono {
                Some(self.resolve_type_in_mod(target_mod, &p.ty, &subst))
            } else {
                let prev = std::mem::replace(&mut self.current_mod, target_mod.to_string());
                let res = self.try_resolve_concrete(&p.ty, &subst, &gp_names);
                self.current_mod = prev;
                res
            };

            if p.mode == ParamMode::Mut {
                if let Some((ptr, ty)) = self.emit_lvalue_ptr(fb, &arg.expr) {
                    self.unify_generic(target_mod, &p.ty, &ty, &mut subst, &gp_names);
                    eval_args.push((Some(ptr), None, ty));
                } else {
                    fb.pop_scope();
                    self.error(
                        "E304",
                        arg.span,
                        "mutable argument must be a variable or field",
                    );
                    return ("0".to_string(), IrType::Unit);
                }
            } else if p.mode == ParamMode::ReadOnly {
                if let Some((ptr, ty)) = self.emit_read_ptr(fb, &arg.expr, &mut temps_to_drop[idx])
                {
                    self.unify_generic(target_mod, &p.ty, &ty, &mut subst, &gp_names);
                    if !ty.is_copy() {
                        eval_args.push((Some(ptr), None, ty));
                    } else if ty == IrType::Unit {
                        eval_args.push((None, Some("0".to_string()), ty));
                    } else {
                        let v = fb.tmp();
                        fb.emit(format!("{} = load {}, ptr {}", v, ty.llvm_val_ty(), ptr));
                        eval_args.push((None, Some(v), ty));
                    }
                } else {
                    let (v, vt) = self.emit_expr(fb, &arg.expr, expected.as_ref());
                    self.unify_generic(target_mod, &p.ty, &vt, &mut subst, &gp_names);
                    eval_args.push((None, Some(v), vt));
                }
            } else {
                let (v, vt) = self.emit_expr(fb, &arg.expr, expected.as_ref());
                self.unify_generic(target_mod, &p.ty, &vt, &mut subst, &gp_names);
                eval_args.push((None, Some(v), vt));
            }
            if idx + 1 < args.len()
                && !fb.is_place(&arg.expr)
                && let Some((_, Some(v), ty)) = eval_args.last()
            {
                self.protect_pending(fb, v, ty);
            }
        }
        fb.pop_scope();

        let llvm_name = if !needs_mono {
            match owner_type {
                Some(t) => mangle_method(t, &decl.name),
                None => mangle_fn_name(target_mod, &decl.name),
            }
        } else {
            self.request_mono(target_mod, decl, owner_type, subst.clone())
        };

        let mut call_args = Vec::new();
        if let Some((expr, ptr)) = receiver {
            if matches!(decl.receiver, Receiver::Take(_)) {
                // Commit the transfer only after all arguments succeeded. A
                // preceding `?` still drops the original slot or pending rvalue.
                let ty = IrType::Struct(owner_type.expect("method owner").to_owned());
                let layout = ty.llvm_val_ty();
                let value = fb.tmp();
                fb.emit(format!("{value} = load {layout}, ptr {ptr}"));
                let value = self.transfer_value(fb, expr, value, &ty, &ty);
                call_args.push(format!("{layout} {value}"));
            } else {
                call_args.push(format!("ptr {ptr}"));
            }
        }

        for (idx, ((p, arg), (lptr, vopt, vty))) in decl
            .params
            .iter()
            .zip(args.iter())
            .zip(eval_args)
            .enumerate()
        {
            let pty = self.resolve_type_in_mod(target_mod, &p.ty, &subst);
            match p.mode {
                ParamMode::Mut => {
                    call_args.push(format!("ptr {}", lptr.unwrap()));
                }
                ParamMode::ReadOnly if !pty.is_copy() => {
                    if let Some(ptr) = lptr {
                        if vty == pty {
                            call_args.push(format!("ptr {}", ptr));
                        } else {
                            let loaded = fb.tmp();
                            fb.emit(format!(
                                "{} = load {}, ptr {}",
                                loaded,
                                vty.llvm_val_ty(),
                                ptr
                            ));
                            let val = self.coerce_value(fb, loaded, &vty, &pty);
                            let tmp_slot = fb.alloca("arg", &pty.llvm_val_ty());
                            fb.emit(format!(
                                "store {} {}, ptr {}",
                                pty.llvm_val_ty(),
                                val,
                                tmp_slot
                            ));
                            call_args.push(format!("ptr {}", tmp_slot));
                        }
                    } else {
                        let val = self.coerce_value(fb, vopt.unwrap(), &vty, &pty);
                        let tmp_slot = fb.alloca("arg", &pty.llvm_val_ty());
                        fb.emit(format!(
                            "store {} {}, ptr {}",
                            pty.llvm_val_ty(),
                            val,
                            tmp_slot
                        ));
                        if !fb.is_place(&arg.expr) && self.needs_drop(&pty) {
                            temps_to_drop[idx] = Some((tmp_slot.clone(), pty.clone()));
                        }
                        call_args.push(format!("ptr {}", tmp_slot));
                    }
                }
                ParamMode::ReadOnly | ParamMode::Take => {
                    let raw = if let Some(v) = vopt {
                        v
                    } else {
                        let loaded = fb.tmp();
                        fb.emit(format!(
                            "{} = load {}, ptr {}",
                            loaded,
                            vty.llvm_val_ty(),
                            lptr.unwrap()
                        ));
                        loaded
                    };
                    let mut val = self.coerce_value(fb, raw, &vty, &pty);
                    if p.mode == ParamMode::Take && self.needs_drop(&pty) {
                        val = self.transfer_value(fb, &arg.expr, val, &vty, &pty);
                    }
                    call_args.push(format!("{} {}", pty.llvm_val_ty(), val));
                }
            }
        }

        let ret_ty = decl
            .ret_ty
            .as_ref()
            .map(|t| self.resolve_type_in_mod(target_mod, t, &subst))
            .unwrap_or(IrType::Unit);

        let _ = span;
        let out = if ret_ty == IrType::Unit {
            fb.emit(format!(
                "call void @{}({})",
                llvm_name,
                call_args.join(", ")
            ));
            ("0".to_string(), IrType::Unit)
        } else {
            let res = fb.tmp();
            fb.emit(format!(
                "{} = call {} @{}({})",
                res,
                ret_ty.llvm_val_ty(),
                llvm_name,
                call_args.join(", ")
            ));
            (res, ret_ty)
        };
        for (tmp_slot, ty) in temps_to_drop.into_iter().rev().flatten() {
            self.emit_drop_slot(fb, &tmp_slot, &ty);
        }
        out
    }

    pub(super) fn try_resolve_concrete(
        &mut self,
        ty: &TypeExpr,
        subst: &HashMap<String, IrType>,
        gp_names: &HashSet<&str>,
    ) -> Option<IrType> {
        match ty {
            TypeExpr::Unit(_) => Some(IrType::Unit),
            TypeExpr::List(i, _) => Some(IrType::List(Box::new(
                self.try_resolve_concrete(i, subst, gp_names)?,
            ))),
            TypeExpr::Optional(i, _) => Some(IrType::Option(Box::new(
                self.try_resolve_concrete(i, subst, gp_names)?,
            ))),
            TypeExpr::Named { name, args, .. } => {
                if args.is_empty() {
                    if let Some(m) = subst.get(name) {
                        return Some(m.clone());
                    }
                    if gp_names.contains(name.as_str()) {
                        return None;
                    }
                }
                for a in args {
                    self.try_resolve_concrete(a, subst, gp_names)?;
                }
                Some(self.resolve_type(ty, subst))
            }
        }
    }

    pub(super) fn unify_generic(
        &self,
        owner: &str,
        param_ty: &TypeExpr,
        actual: &IrType,
        subst: &mut HashMap<String, IrType>,
        gp_names: &HashSet<&str>,
    ) {
        match (param_ty, actual) {
            (TypeExpr::Named { name, args, .. }, act) if args.is_empty() => {
                if gp_names.contains(name.as_str()) {
                    subst.entry(name.clone()).or_insert_with(|| act.clone());
                }
            }
            (TypeExpr::List(p_in, _), IrType::List(a_in)) => {
                self.unify_generic(owner, p_in, a_in, subst, gp_names);
            }
            (TypeExpr::Optional(p_in, _), IrType::Option(a_in)) => {
                self.unify_generic(owner, p_in, a_in, subst, gp_names);
            }
            (TypeExpr::Named { name, args, .. }, IrType::Result(ao, ae))
                if name == "Result" && args.len() == 2 =>
            {
                self.unify_generic(owner, &args[0], ao, subst, gp_names);
                self.unify_generic(owner, &args[1], ae, subst, gp_names);
            }
            (TypeExpr::Named { name, args, .. }, IrType::Map(ak, av))
                if name == "Map" && args.len() == 2 =>
            {
                self.unify_generic(owner, &args[0], ak, subst, gp_names);
                self.unify_generic(owner, &args[1], av, subst, gp_names);
            }
            (TypeExpr::Named { name, args, .. }, IrType::Struct(sname)) if !args.is_empty() => {
                if let (Some(base), Some(tsubst)) = (
                    self.mono_type_base.get(sname),
                    self.mono_type_subst.get(sname),
                ) && *base == self.resolve_type_key_in(owner, name)
                    && let Some(tdecl) = self.type_decls.get(base)
                {
                    for (arg_te, gp) in args.iter().zip(tdecl.generic_params.iter()) {
                        if let Some(actual_arg_ty) = tsubst.get(&gp.name) {
                            self.unify_generic(owner, arg_te, actual_arg_ty, subst, gp_names);
                        }
                    }
                }
            }
            (TypeExpr::Named { name, args, .. }, IrType::Enum(ename)) if !args.is_empty() => {
                if let (Some(base), Some(tsubst)) = (
                    self.mono_type_base.get(ename),
                    self.mono_type_subst.get(ename),
                ) && *base == self.resolve_type_key_in(owner, name)
                    && let Some(edecl) = self.enum_decls.get(base)
                {
                    for (arg_te, gp) in args.iter().zip(edecl.generic_params.iter()) {
                        if let Some(actual_arg_ty) = tsubst.get(&gp.name) {
                            self.unify_generic(owner, arg_te, actual_arg_ty, subst, gp_names);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn emit_callback_return(&mut self, fb: &mut FnBuilder, value: Option<&Expr>) {
        let target = fb.lambda_returns.last().cloned().expect("callback target");
        if let Some(expr) = value {
            let (v, ty) = self.emit_expr(fb, expr, target.ret_ty.as_ref());
            if let (Some(slot), Some(ret)) = (&target.res_slot, &target.ret_ty) {
                let v = self.coerce_value(fb, v, &ty, ret);
                let v = self.emit_owned_value(fb, expr, v, ret);
                fb.emit(format!("store {} {}, ptr {}", ret.llvm_val_ty(), v, slot));
            }
        }
        self.emit_drop_scopes_from(fb, target.scope_depth);
        fb.emit(format!("br label %{}", target.end_label));
        fb.terminated = true;
    }

    pub(super) fn eval_callable(
        &mut self,
        fb: &mut FnBuilder,
        cb: &Expr,
        bound_args: Vec<(String, IrType)>,
        expected_ret: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let (base_cb, explicit_type_args): (&Expr, &[TypeExpr]) = match cb {
            Expr::TypeApp {
                expr, type_args, ..
            } => (expr.as_ref(), type_args.as_slice()),
            other => (other, &[]),
        };
        match base_cb {
            Expr::Lambda { params, body, .. } => {
                let depth = fb.scopes.len();
                fb.push_scope();
                for (p, (val, ty)) in params.iter().zip(bound_args) {
                    let final_ty =
                        p.ty.as_ref()
                            .map(|t| self.resolve_type(t, &fb.subst))
                            .unwrap_or(ty.clone());
                    let val = self.coerce_value(fb, val, &ty, &final_ty);
                    let lty = final_ty.llvm_val_ty();
                    let slot = fb.alloca(&p.name, &lty);
                    if final_ty != IrType::Unit {
                        fb.emit(format!("store {} {}, ptr {}", lty, val, slot));
                    }
                    fb.define(
                        p.name.clone(),
                        VarSlot {
                            ptr: slot,
                            ty: final_ty,
                            owned: false,
                            drop_flag: None,
                        },
                    );
                }
                // Both spellings have the same local destination for `?`.
                // For expression bodies the final expression is an implicit return.
                let checked = self
                    .plan
                    .get(&self.current_mod)
                    .and_then(|m| m.callbacks.get(&base_cb.id()))
                    .cloned()
                    .map(|t| self.resolve_type(&t, &fb.subst));
                let ret = checked.as_ref().or(expected_ret);
                let end = fb.label("lambda.end");
                let res_slot = ret
                    .filter(|t| **t != IrType::Unit)
                    .map(|t| fb.alloca("lret", &t.llvm_val_ty()));
                fb.lambda_returns.push(LambdaReturnTarget {
                    end_label: end.clone(),
                    res_slot,
                    ret_ty: ret.cloned(),
                    scope_depth: depth,
                });
                match body {
                    LambdaBody::Expr(e) => self.emit_callback_return(fb, Some(e)),
                    LambdaBody::Block(b) => {
                        for s in &b.stmts {
                            if fb.terminated {
                                break;
                            }
                            self.emit_stmt(fb, s);
                        }
                        if !fb.terminated {
                            self.emit_callback_return(fb, None);
                        }
                    }
                }
                let target = fb.lambda_returns.pop().unwrap();
                fb.start_block(&end);
                let result = if let (Some(slot), Some(rty)) = (target.res_slot, target.ret_ty) {
                    let out = fb.tmp();
                    fb.emit(format!(
                        "{} = load {}, ptr {}",
                        out,
                        rty.llvm_val_ty(),
                        slot
                    ));
                    (out, rty)
                } else {
                    ("0".to_string(), IrType::Unit)
                };
                fb.pop_scope();
                result
            }
            Expr::Ident(fname, _) => {
                if let Some(query) = self.checked_query(base_cb, fname) {
                    return self.emit_collection_query(fb, query, &bound_args, span);
                }
                if fname == "clone" && self.unshadowed(fname) && bound_args.len() == 1 {
                    // A collection callback borrows its element from the input list.
                    let (value, ty) = &bound_args[0];
                    let copy = self.emit_explicit_clone(fb, value.clone(), ty, span);
                    return (copy, ty.clone());
                }
                if fname == "parse" && bound_args.len() == 1 {
                    let target_ty = if let Some(ta) = explicit_type_args.first() {
                        self.resolve_type(ta, &fb.subst)
                    } else if let Some(IrType::Result(ok_ty, _)) = expected_ret {
                        ok_ty.as_ref().clone()
                    } else {
                        self.error(
                            "E305",
                            span,
                            "cannot infer target type for `parse` callback; write `parse<i32>`",
                        );
                        return (
                            "zeroinitializer".to_string(),
                            IrType::Result(
                                Box::new(IrType::Int(IntKind::I32)),
                                Box::new(IrType::Str),
                            ),
                        );
                    };
                    return self.emit_parse_value(fb, bound_args[0].0.clone(), &target_ty, span);
                }
                let cur_mod = self.current_mod.clone();
                if let Some(ef) = self
                    .mod_extern_decls
                    .get(&(cur_mod.clone(), fname.clone()))
                    .cloned()
                {
                    return self.emit_extern_call(
                        fb,
                        &cur_mod,
                        &ef,
                        ExternalInputs::Callback(bound_args),
                    );
                }
                let Some(decl) = self
                    .mod_fn_decls
                    .get(&(cur_mod.clone(), fname.clone()))
                    .cloned()
                else {
                    self.error(
                        "E306",
                        span,
                        format!("unknown callback function `{}`", fname),
                    );
                    return ("0".to_string(), IrType::Unit);
                };
                self.emit_fn_call_pre_eval(
                    fb,
                    CallTarget {
                        module: &cur_mod,
                        decl: &decl,
                        owner: None,
                        type_args: explicit_type_args,
                    },
                    bound_args,
                    expected_ret,
                )
            }
            Expr::Member {
                object,
                field: fname,
                ..
            } => {
                if let Expr::Ident(alias, _) = object.as_ref()
                    && let Some(target_mod) = self.resolve_import_mod(alias)
                {
                    if let Some(ef) = self
                        .mod_extern_decls
                        .get(&(target_mod.clone(), fname.clone()))
                        .cloned()
                    {
                        return self.emit_extern_call(
                            fb,
                            &target_mod,
                            &ef,
                            ExternalInputs::Callback(bound_args),
                        );
                    }
                    if let Some(decl) = self
                        .mod_fn_decls
                        .get(&(target_mod.clone(), fname.clone()))
                        .cloned()
                    {
                        return self.emit_fn_call_pre_eval(
                            fb,
                            CallTarget {
                                module: &target_mod,
                                decl: &decl,
                                owner: None,
                                type_args: explicit_type_args,
                            },
                            bound_args,
                            expected_ret,
                        );
                    }
                }
                self.error(
                    "E306",
                    span,
                    format!("unknown callback function `{}`", fname),
                );
                ("0".to_string(), IrType::Unit)
            }
            _ => {
                self.error(
                    "E307",
                    span,
                    "callback must be a lambda `(x) => ...` or a function name",
                );
                ("0".to_string(), IrType::Unit)
            }
        }
    }

    pub(super) fn emit_fn_call_pre_eval(
        &mut self,
        fb: &mut FnBuilder,
        target: CallTarget<'_>,
        bound_args: Vec<(String, IrType)>,
        expected_ret: Option<&IrType>,
    ) -> (String, IrType) {
        let CallTarget {
            module: target_mod,
            decl,
            owner: owner_type,
            type_args: explicit_type_args,
        } = target;
        let gp_names: HashSet<&str> = decl
            .generic_params
            .iter()
            .map(|gp| gp.name.as_str())
            .collect();
        let mut subst: HashMap<String, IrType> = HashMap::new();
        for (gp, ta) in decl.generic_params.iter().zip(explicit_type_args.iter()) {
            let resolved = self.resolve_type(ta, &fb.subst);
            subst.insert(gp.name.clone(), resolved);
        }
        if let (Some(rty), Some(exp)) = (&decl.ret_ty, expected_ret) {
            self.unify_generic(target_mod, rty, exp, &mut subst, &gp_names);
        }
        for (p, (_, vt)) in decl.params.iter().zip(bound_args.iter()) {
            self.unify_generic(target_mod, &p.ty, vt, &mut subst, &gp_names);
        }
        let llvm_name = if decl.generic_params.is_empty() {
            match owner_type {
                Some(t) => mangle_method(t, &decl.name),
                None => mangle_fn_name(target_mod, &decl.name),
            }
        } else {
            self.request_mono(target_mod, decl, owner_type, subst.clone())
        };
        let mut call_args = Vec::new();
        for (p, (v, vty)) in decl.params.iter().zip(bound_args) {
            let pty = self.resolve_type_in_mod(target_mod, &p.ty, &subst);
            let val = self.coerce_value(fb, v, &vty, &pty);
            match p.mode {
                ParamMode::Mut | ParamMode::ReadOnly if !pty.is_copy() => {
                    let tmp_slot = fb.alloca("cbarg", &pty.llvm_val_ty());
                    fb.emit(format!(
                        "store {} {}, ptr {}",
                        pty.llvm_val_ty(),
                        val,
                        tmp_slot
                    ));
                    call_args.push(format!("ptr {}", tmp_slot));
                }
                ParamMode::Mut => {
                    let tmp_slot = fb.alloca("cbarg", &pty.llvm_val_ty());
                    fb.emit(format!(
                        "store {} {}, ptr {}",
                        pty.llvm_val_ty(),
                        val,
                        tmp_slot
                    ));
                    call_args.push(format!("ptr {}", tmp_slot));
                }
                ParamMode::Take => {
                    let owned_val = self.emit_deep_copy(fb, val, &pty);
                    call_args.push(format!("{} {}", pty.llvm_val_ty(), owned_val));
                }
                ParamMode::ReadOnly => {
                    call_args.push(format!("{} {}", pty.llvm_val_ty(), val));
                }
            }
        }
        let ret_ty = decl
            .ret_ty
            .as_ref()
            .map(|t| self.resolve_type_in_mod(target_mod, t, &subst))
            .unwrap_or(IrType::Unit);
        if ret_ty == IrType::Unit {
            fb.emit(format!(
                "call void @{}({})",
                llvm_name,
                call_args.join(", ")
            ));
            ("0".to_string(), IrType::Unit)
        } else {
            let res = fb.tmp();
            fb.emit(format!(
                "{} = call {} @{}({})",
                res,
                ret_ty.llvm_val_ty(),
                llvm_name,
                call_args.join(", ")
            ));
            (res, ret_ty)
        }
    }

    /// Transfer a whole owner on a consuming call or return. Borrowed values
    /// and projections into another owner still need independent storage.
    pub(super) fn transfer_value(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        value: String,
        source: &IrType,
        target: &IrType,
    ) -> String {
        if let Expr::Ident(name, _) = expr
            && let Some(slot) = fb.lookup(name).cloned()
            && slot.owned
            && source == target
        {
            if let Some(fp) = slot.drop_flag {
                self.transfer_flag(fb, &fp, &value, target);
            } else {
                fb.emit(format!(
                    "store {} zeroinitializer, ptr {}",
                    target.llvm_val_ty(),
                    slot.ptr
                ));
            }
            return value;
        }
        if fb.is_place(expr) {
            self.emit_deep_copy(fb, value, target)
        } else {
            value
        }
    }

    /// Evaluate both operands exactly once. Until they succeed (`?`, bounds),
    /// the original owners stay in their slots. No destructor runs at exchange.
    fn emit_exchange(
        &mut self,
        fb: &mut FnBuilder,
        op: Exchange,
        lhs: &Expr,
        rhs: &Expr,
    ) -> (String, IrType) {
        let Some((left, ty)) = self.emit_lvalue_ptr(fb, lhs) else {
            self.error("E304", lhs.span(), "invalid exchange target");
            return ("0".into(), IrType::Unit);
        };
        let layout = ty.llvm_val_ty();
        let (new, other) = if op == Exchange::Swap {
            let Some((right, rty)) = self.emit_lvalue_ptr(fb, rhs) else {
                self.error("E304", rhs.span(), "invalid swap target");
                return ("0".into(), IrType::Unit);
            };
            if rty != ty {
                self.error("E304", rhs.span(), "swap requires identical storage types");
                return ("0".into(), IrType::Unit);
            }
            if ty == IrType::Unit {
                return ("0".into(), ty);
            }
            let new = fb.tmp();
            fb.emit(format!("{new} = load {layout}, ptr {right}"));
            (new, Some(right))
        } else {
            let (value, source) = self.emit_expr(fb, rhs, Some(&ty));
            if ty == IrType::Unit {
                return ("0".into(), ty);
            }
            let mut value = self.coerce_value(fb, value, &source, &ty);
            if self.needs_drop(&ty) {
                value = self.transfer_value(fb, rhs, value, &source, &ty);
            }
            (value, None)
        };
        let old = fb.tmp();
        fb.emit(format!("{old} = load {layout}, ptr {left}"));
        self.check_value(fb, &old, &ty, true);
        self.check_value(fb, &new, &ty, true);
        fb.store_value(&ty, &new, &left);
        if let Some(right) = other {
            fb.store_value(&ty, &old, &right);
            ("0".into(), IrType::Unit)
        } else {
            (old, ty)
        }
    }

    pub(super) fn emit_owned_value(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        val: String,
        ty: &IrType,
    ) -> String {
        if matches!(expr, Expr::Ident(..))
            && (self.has_custom_drop(ty)
                || self
                    .plan
                    .get(&self.current_mod)
                    .is_some_and(|m| m.returned_payloads.contains(&expr.id())))
        {
            return self.transfer_value(fb, expr, val, ty, ty);
        }
        if fb.is_place(expr) {
            self.emit_deep_copy(fb, val, ty)
        } else {
            val
        }
    }
}
