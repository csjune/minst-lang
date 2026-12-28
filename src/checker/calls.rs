//! Call dispatch keeps operand evaluation in source order. Resolution helpers
//! only consume the previously checked argument types; they do not replay moves.
use super::*;
use crate::builtins::Exchange;

#[derive(Clone, Copy)]
struct CallInputs<'a> {
    explicit_type_args: &'a [TypeExpr],
    args: &'a [CallArg],
    arg_tys: &'a [Option<TypeExpr>],
    span: Span,
}

impl Checker<'_> {
    pub(super) fn check_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        span: Span,
    ) -> Option<TypeExpr> {
        let depth = self.loans.len();
        let result = self.check_call_inner(callee, args, span);
        self.loans.truncate(depth);
        result
    }

    fn check_call_inner(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        span: Span,
    ) -> Option<TypeExpr> {
        let (base_callee, explicit_type_args): (&Expr, &[TypeExpr]) = match callee {
            Expr::TypeApp {
                expr, type_args, ..
            } => (expr.as_ref(), type_args.as_slice()),
            other => (other, &[]),
        };

        for ty in explicit_type_args {
            self.check_type_ref(ty);
        }
        if let Expr::Member { object, field, .. } = base_callee
            && let Expr::Ident(alias, _) = object.as_ref()
            && self.lookup_local(alias).is_none()
            && self.imports.get(alias).is_some_and(|id| id == "std.native")
            && super::native::requires_source(field)
        {
            self.check_native_address(field, args, span);
            if field == "function" {
                if !explicit_type_args.is_empty() {
                    self.error("E212", span, "native.function takes no type arguments");
                }
                return Some(TypeExpr::Named {
                    name: "usize".into(),
                    args: vec![],
                    span,
                });
            }
        }
        // Handle built-in collection higher-order functions first so lambda params get inferred types
        if let Expr::Ident(fname, _) = base_callee
            && let Some(callback_arity) = crate::builtins::callback_arity(fname)
        {
            return self.check_higher_order(fname, callback_arity, explicit_type_args, args, span);
        }

        // Only the imported module has worker semantics, including through aliases.
        if let Expr::Member { object, field, .. } = base_callee
            && let Expr::Ident(alias, _) = object.as_ref()
            && self.lookup_local(alias).is_none()
            && self.imports.get(alias).map(String::as_str) == Some("std.thread")
            && (crate::builtins::is_parallel_list(field)
                || matches!(field.as_str(), "parallel_for" | "parallel_for_2d"))
        {
            if crate::builtins::is_parallel_list(field) {
                return self.check_higher_order(field, 1, explicit_type_args, args, span);
            }
            let two_dim = field == "parallel_for_2d";
            let n = if two_dim { 4 } else { 3 };
            if !explicit_type_args.is_empty() {
                self.error(
                    "E212",
                    span,
                    format!("`thread.{field}` takes no type arguments"),
                );
            }
            if args.len() != n + 1 {
                self.error(
                    "E204",
                    span,
                    format!(
                        "`thread.{field}` expects {} arguments, found {}",
                        n + 1,
                        args.len()
                    ),
                );
                return Some(TypeExpr::Unit(span));
            }
            if args.iter().any(|a| a.mode != ArgMode::Normal) {
                self.error(
                    "E203",
                    span,
                    "parallel loops borrow all arguments read-only",
                );
            }
            let int = |name: &str| TypeExpr::Named {
                name: name.to_owned(),
                args: vec![],
                span,
            };
            let index = int(if two_dim { "i32" } else { "i64" });
            for a in &args[..n] {
                let ty = self.check_expr(&a.expr);
                self.check_argument_type(field, &index, ty.as_ref(), Some(a), span);
            }
            let mut params = vec![Some(index); if two_dim { 2 } else { 1 }];
            if matches!(&args[n].expr, Expr::Lambda { params: p, .. } if p.len() == params.len() + 1)
            {
                params.push(Some(int("i32")));
            }
            self.check_worker(&args[n], &params);
            return Some(TypeExpr::Unit(span));
        }

        // Direct lambda call `((x) => x + 1)(10)` or `10 |> (x) => x + 1`
        if let Expr::Lambda { params, body, .. } = base_callee {
            if !explicit_type_args.is_empty() {
                self.error("E212", span, "a lambda takes no type arguments");
            }
            let mut arg_tys = Vec::new();
            for a in args {
                if a.mode != ArgMode::Normal {
                    self.error("E203", a.span, "a lambda borrows its inputs read-only");
                }
                arg_tys.push(self.check_expr(&a.expr));
                self.borrow_projection(&a.expr);
                self.loan(&a.expr);
            }
            if params.len() != args.len() {
                self.error(
                    "E204",
                    span,
                    format!(
                        "lambda expects {} argument(s), found {}",
                        params.len(),
                        args.len()
                    ),
                );
            }
            return self.check_lambda(
                base_callee.id(),
                params,
                body,
                &arg_tys,
                Invocation::Once(args),
            );
        }

        let depth = self.loans.len();
        // Evaluate an instance once, before its arguments. Paths such as
        // m.Type, Enum<T> and module aliases do not denote runtime values.
        if let Expr::Member { object, .. } = base_callee
            && !self.is_call_path(object)
        {
            self.check_expr(object);
            self.loan(object);
        }
        let mut arg_tys = Vec::with_capacity(args.len());
        for a in args {
            arg_tys.push(self.check_expr(&a.expr));
            if a.mode != ArgMode::Normal || !self.expr_is_copy(&a.expr) {
                self.loan(&a.expr);
            }
        }
        self.loans.truncate(depth);
        for a in args {
            if a.mode == ArgMode::Mut {
                self.check_target_mutable(&a.expr, a.span);
            }
        }

        // Case 1: direct function call `foo(...)` or `foo<T>(...)`
        if let Expr::Ident(fname, _) = base_callee {
            return self.check_named_call(
                fname,
                base_callee,
                explicit_type_args,
                args,
                &arg_tys,
                span,
            );
        }

        // Case 2: member call (`mod.fn(...)`, `Enum.Variant(...)`, `Type.static(...)`, `mod.Enum.Variant(...)`, `mod.Type.static(...)`, `Map<K, V>.new()`, `obj.method(...)`)
        if let Expr::Member {
            object,
            field,
            span: mspan,
        } = base_callee
        {
            return self.check_member_call(
                object,
                field,
                mspan.source,
                CallInputs {
                    explicit_type_args,
                    args,
                    arg_tys: &arg_tys,
                    span,
                },
            );
        }

        self.check_expr(callee);
        self.error_hint(
            "E207",
            callee.span(),
            "this expression is not callable",
            "call a named function, method, constructor or lambda",
        );
        self.finish_call_borrows_and_moves(None, &[], args);
        None
    }

    fn check_higher_order(
        &mut self,
        fname: &str,
        callback_arity: usize,
        explicit_type_args: &[TypeExpr],
        args: &[CallArg],
        span: Span,
    ) -> Option<TypeExpr> {
        let arity = callback_arity + 1;
        if args.len() != arity {
            self.error(
                "E204",
                span,
                format!("`{fname}` expects {arity} arguments, found {}", args.len()),
            );
            return None;
        }
        if !explicit_type_args.is_empty() {
            self.error("E212", span, format!("`{fname}` takes no type arguments"));
        }
        if args.iter().any(|a| a.mode != ArgMode::Normal) {
            self.error(
                "E203",
                span,
                format!("`{fname}` borrows its arguments read-only"),
            );
        }
        let input = self.check_expr(&args[0].expr);
        if fname == "parallel_generate" {
            let count = TypeExpr::Named {
                name: "usize".into(),
                args: vec![],
                span: args[0].span,
            };
            self.check_argument_type(fname, &count, input.as_ref(), Some(&args[0]), span);
            return self.check_parallel_list(fname, count, &args[1], span);
        }
        let mut list_ty = input;
        self.loan(&args[0].expr);
        let projected = self.borrow_projection(&args[0].expr);
        if fname == "tap" {
            let result = self.check_callback_arg(
                &args[1].expr,
                &[list_ty.clone()],
                Invocation::Once(&args[..1]),
                args[1].span,
            );
            if result.is_some_and(|t| !matches!(t, TypeExpr::Unit(_))) {
                self.error("E207", args[1].span, "`tap` callback must return unit");
            }
            let list_ty = self
                .plan
                .values
                .get(&args[0].expr.id())
                .cloned()
                .or(list_ty);
            if (projected || self.is_place(&args[0].expr))
                && list_ty
                    .as_ref()
                    .is_some_and(|t| self.type_has_custom_drop(t))
            {
                self.error(
                    "E215",
                    span,
                    "cannot copy a borrowed move-only value through `tap`",
                );
            }
            return list_ty;
        }
        let elem_ty = match &list_ty {
            Some(TypeExpr::List(inner, _)) => *inner.clone(),
            Some(_) => {
                self.error("E207", args[0].span, format!("`{fname}` expects a list"));
                return None;
            }
            None => {
                // A declared callback parameter can fix an empty input's layout.
                let param = if fname == "fold" { 1 } else { 0 };
                if let Expr::Lambda { params, .. } = &args[arity - 1].expr
                    && let Some(elem) = params.get(param).and_then(|p| p.ty.clone())
                {
                    let list = TypeExpr::List(Box::new(elem.clone()), args[0].span);
                    self.check_value_context(&args[0].expr, Some(&list));
                    list_ty = Some(list);
                    elem
                } else {
                    self.error("E207", args[0].span, "cannot infer the collection input type; annotate the list or callback parameter");
                    return None;
                }
            }
        };
        if fname == "fold" {
            let init_ty = self.check_expr(&args[1].expr);
            self.store_resource(&args[1].expr, init_ty.as_ref());
            let cb_ret = self.check_callback_arg(
                &args[2].expr,
                &[init_ty.clone(), Some(elem_ty)],
                Invocation::Fold(&args[1]),
                args[2].span,
            );
            // A declared reducer parameter can complete a partial seed or
            // constrain the width of a literal before the result is checked.
            let init_ty = self
                .plan
                .values
                .get(&args[1].expr.id())
                .cloned()
                .or(init_ty);
            if let (Some(init), Some(ret)) = (&init_ty, &cb_ret)
                && !self.types_compatible(init, ret)
            {
                self.error(
                    "E207",
                    args[2].span,
                    "`fold` callback must return the accumulator type",
                );
            }
            if init_ty.is_none() {
                self.check_value_context(&args[1].expr, cb_ret.as_ref());
            }
            return cb_ret.or(init_ty);
        }
        if fname == "parallel_map" {
            self.check_parallel_input(&elem_ty, args[0].span);
            return self.check_parallel_list(fname, elem_ty, &args[1], span);
        }
        let cb_ret = self.check_callback_arg(
            &args[1].expr,
            &[Some(elem_ty)],
            Invocation::Repeated,
            args[1].span,
        )?;
        if fname == "try_map" {
            if let TypeExpr::Named { name, mut args, .. } = cb_ret
                && name == "Result"
                && args.len() == 2
            {
                args[0] = TypeExpr::List(Box::new(args[0].clone()), span);
                return Some(TypeExpr::Named { name, args, span });
            }
            self.error(
                "E207",
                span,
                "`try_map` requires a callback returning `Result<U, E>`",
            );
            return None;
        }
        if fname == "filter_map" {
            if let TypeExpr::Optional(inner, _) = cb_ret {
                return Some(TypeExpr::List(inner, span));
            }
            self.error(
                "E207",
                span,
                "`filter_map` requires a callback returning `U?`",
            );
            return None;
        }
        if fname != "map" && !named(&cb_ret, "bool") {
            self.error(
                "E207",
                args[1].span,
                format!("`{fname}` requires a `bool` predicate"),
            );
        }
        match fname {
            "map" => Some(TypeExpr::List(Box::new(cb_ret), span)),
            "filter" => {
                // The input is borrowed even when it is a temporary. Kept
                // elements are copied into a separate, independently owned list.
                if list_ty
                    .as_ref()
                    .is_some_and(|t| self.type_has_custom_drop(t))
                {
                    self.error_hint(
                        "E215",
                        args[0].span,
                        "`filter` cannot copy move-only elements",
                        "borrow elements in a `for` loop or use `filter_map` to produce new values",
                    );
                }
                list_ty
            }
            _ => Some(TypeExpr::Named {
                name: "bool".into(),
                args: vec![],
                span,
            }),
        }
    }

    fn check_named_call(
        &mut self,
        fname: &str,
        base_callee: &Expr,
        explicit_type_args: &[TypeExpr],
        args: &[CallArg],
        arg_tys: &[Option<TypeExpr>],
        span: Span,
    ) -> Option<TypeExpr> {
        if fname == "size_of" {
            if explicit_type_args.len() != 1 {
                self.error_hint(
                    "E212",
                    span,
                    format!(
                        "`size_of` expects 1 generic type argument, found {}",
                        explicit_type_args.len()
                    ),
                    "example: `size_of<u64>()`",
                );
            }
            if !args.is_empty() {
                self.error(
                    "E204",
                    span,
                    format!("`size_of` expects 0 arguments, found {}", args.len()),
                );
            }
            return Some(TypeExpr::Named {
                name: "usize".to_string(),
                args: Vec::new(),
                span,
            });
        }
        if fname == "parse"
            && (!explicit_type_args.is_empty() || !self.symbols.functions.contains_key("parse"))
        {
            if args.len() != 1 {
                self.error(
                    "E204",
                    span,
                    format!("`parse` expects 1 argument (str), found {}", args.len()),
                );
            } else if args[0].mode != ArgMode::Normal {
                self.error("E203", args[0].span, "`parse` borrows its input read-only");
            } else if !arg_tys[0].as_ref().is_some_and(|t| named(t, "str")) {
                self.error("E207", args[0].span, "`parse` requires a `str` input");
            }
            self.finish_call_borrows_and_moves(None, &[], args);
            return self.check_parse_type_args(explicit_type_args, span);
        }
        if let Some(op) = Exchange::lookup(fname)
            && !self.symbols.functions.contains_key(fname)
        {
            if !explicit_type_args.is_empty() {
                self.error(
                    "E212",
                    span,
                    format!("`{fname}` infers its type from the first argument"),
                );
            }
            if args.len() != 2 {
                self.error(
                    "E204",
                    span,
                    format!("`{fname}` expects 2 arguments, found {}", args.len()),
                );
                return None;
            }
            let Some(ty) = arg_tys[0].as_ref() else {
                self.error(
                    "E207",
                    args[0].span,
                    "exchange requires a known storage type",
                );
                return None;
            };
            let second = if op == Exchange::Swap {
                ParamMode::Mut
            } else {
                ParamMode::Take
            };
            let params = [(ParamMode::Mut, ty.clone()), (second, ty.clone())];
            self.check_call_args(fname, &params, args, span);
            self.check_argument_type(fname, ty, arg_tys[1].as_ref(), Some(&args[1]), span);
            self.finish_call_borrows_and_moves(None, &params, args);
            return Some(if op == Exchange::Swap {
                TypeExpr::Unit(span)
            } else {
                ty.clone()
            });
        }
        if self.is_builtin_clone(fname) {
            let ty = self.check_clone(arg_tys, explicit_type_args, span);
            if let [arg] = args {
                if arg.mode != ArgMode::Normal {
                    self.error_hint(
                        "E203",
                        arg.span,
                        "`clone` borrows its argument read-only",
                        "use `clone(x)`",
                    );
                } else if self.lint && (self.is_copy_type(ty.as_ref()) || !self.is_place(&arg.expr))
                {
                    self.warn_clone(span, "the argument is already a copy or a fresh value");
                }
            }
            return ty;
        }
        if let Some(query) = Query::lookup(fname) {
            self.plan.queries.insert(base_callee.id(), query);
            if args.iter().any(|a| a.mode != ArgMode::Normal) {
                self.error(
                    "E203",
                    span,
                    format!("`{fname}` borrows its argument read-only"),
                );
            }
            return self.check_query(query, fname, arg_tys, Some(args), explicit_type_args, span);
        }
        if matches!(fname, "print" | "eprint") {
            for (arg, actual) in args.iter().zip(arg_tys) {
                self.borrow_projection(&arg.expr);
                if actual.is_none() {
                    self.error(
                        "E207",
                        arg.span,
                        "cannot display a value of unresolved type",
                    );
                }
                self.check_value_context(&arg.expr, actual.as_ref());
                if arg.mode != ArgMode::Normal {
                    self.error(
                        "E203",
                        arg.span,
                        format!("`{fname}` borrows its arguments read-only"),
                    );
                }
            }
            if !explicit_type_args.is_empty() {
                self.error(
                    "E212",
                    span,
                    format!("`{}` does not take generic type arguments", fname),
                );
            }
            self.finish_call_borrows_and_moves(None, &[], args);
            return Some(TypeExpr::Unit(span));
        }
        if self.module_id.starts_with("std.")
            && fname.starts_with("__minst_")
            && let Some(ret) = self.check_std_intrinsic(fname, arg_tys, span)
        {
            self.finish_call_borrows_and_moves(None, &[], args);
            return ret;
        }
        if let Some(sig) = self.symbols.functions.get(fname).cloned() {
            if let Some(index) = &mut self.index {
                index.value(fname, base_callee.span());
            }
            self.check_call_args(fname, &sig.params, args, span);
            self.finish_call_borrows_and_moves(None, &sig.params, args);
            return self.check_generic_instantiation(
                Some(args),
                fname,
                &sig,
                explicit_type_args,
                arg_tys,
                span,
            );
        }
        self.finish_call_borrows_and_moves(None, &[], args);
        if let Some(sugg) = self.suggest_fn(fname) {
            self.error_hint(
                "E206",
                span,
                format!("unknown function `{}`", fname),
                format!("did you mean `{}`?", sugg),
            );
        } else {
            self.error("E206", span, format!("unknown function `{}`", fname));
        }
        None
    }

    fn is_call_path(&self, object: &Expr) -> bool {
        match object {
            Expr::TypeApp { .. } => true,
            Expr::Ident(name, _) if self.lookup_local(name).is_none() => {
                self.imports.contains_key(name)
                    || self.symbols.types.contains_key(name)
                    || self.symbols.enums.contains_key(name)
                    || name == "Map"
                    || is_known_std_short_name(name)
            }
            Expr::Member { object, field, .. } => {
                matches!(object.as_ref(), Expr::Ident(alias, _)
                    if self.lookup_local(alias).is_none()
                    && self.imports.get(alias).and_then(|id| self.registry.get(id))
                        .is_some_and(|m| m.types.contains_key(field) || m.enums.contains_key(field)))
            }
            _ => false,
        }
    }

    fn check_static_method(&mut self, owner: &str, field: &str, sig: &FnSig, span: Span) {
        self.check_method_visibility(owner, field, sig, span);
        if sig.receiver != Receiver::None {
            self.error(
                "E203",
                span,
                format!("`{owner}.{field}` requires an instance receiver"),
            );
        }
    }

    fn check_bare_owner(&mut self, name: &str, info: &TypeInfo, span: Span) {
        if !info.generic_params.is_empty() {
            self.error_hint(
                "E212",
                span,
                format!("missing type arguments for `{name}`"),
                "supply the owner type arguments before the method name",
            );
        }
    }

    fn check_constructor_type_args(&mut self, inputs: CallInputs<'_>) {
        if let Some(t) = inputs.explicit_type_args.first() {
            self.error_hint(
                "E212",
                t.span(),
                "this constructor takes no method type arguments",
                "place generic arguments on the owner type before the dot",
            );
        }
    }

    fn check_member_call(
        &mut self,
        object: &Expr,
        field: &str,
        member_span: Span,
        inputs: CallInputs<'_>,
    ) -> Option<TypeExpr> {
        let CallInputs {
            explicit_type_args,
            args,
            arg_tys,
            span,
        } = inputs;
        // Explicit generic `Map<K, V>.new()`
        if let Expr::TypeApp {
            expr: inner_obj,
            type_args: map_type_args,
            ..
        } = object
        {
            for t in map_type_args {
                self.check_type_ref(t);
            }
            if matches!(inner_obj.as_ref(), Expr::Ident(n, _) if n == "Map") && field == "new" {
                self.check_constructor_type_args(inputs);
                if map_type_args.len() != 2 {
                    self.error_hint(
                        "E212",
                        span,
                        format!(
                            "`Map` expects 2 generic type arguments (`K, V`), found {}",
                            map_type_args.len()
                        ),
                        "example: `Map<str, i32>.new()`",
                    );
                    return None;
                }
                if !args.is_empty() {
                    self.error(
                        "E204",
                        span,
                        format!("`Map.new` expects 0 arguments, found {}", args.len()),
                    );
                }
                return Some(TypeExpr::Named {
                    name: "Map".to_string(),
                    args: map_type_args.clone(),
                    span,
                });
            }

            // Generic enum constructor `Either<i32, str>.Left(10)` or generic static method `Box<i32>.new(1)`
            if let Some(tname) = inner_obj.type_path() {
                if let Some(einfo) = self.resolve_enum_info(&tname, member_span) {
                    self.check_constructor_type_args(inputs);
                    return self.check_variant(
                        (&tname, &einfo),
                        field,
                        map_type_args,
                        args,
                        arg_tys,
                        span,
                    );
                }
                if let Some(tinfo) = self.resolve_type_info(&tname, member_span) {
                    if map_type_args.len() != tinfo.generic_params.len() {
                        self.error(
                            "E212",
                            span,
                            format!(
                                "type `{}` expects {} generic type argument(s), found {}",
                                tname,
                                tinfo.generic_params.len(),
                                map_type_args.len()
                            ),
                        );
                    }
                    self.check_nominal_bounds(
                        &tname,
                        &tinfo.generic_params,
                        map_type_args,
                        member_span,
                    );
                    if let Some(sig) = tinfo.methods.get(field) {
                        self.check_static_method(&tname, field, sig, member_span);
                        let sub_sig =
                            self.specialize_method(sig, &tinfo.generic_params, map_type_args);
                        let full = format!("{}.{}", tname, field);
                        self.check_call_args(&full, &sub_sig.params, args, span);
                        self.finish_call_borrows_and_moves(None, &sub_sig.params, args);
                        return self.check_generic_instantiation(
                            Some(args),
                            &full,
                            &sub_sig,
                            explicit_type_args,
                            arg_tys,
                            span,
                        );
                    } else {
                        self.error(
                            "E206",
                            member_span,
                            format!("type `{}` has no method `{}`", tname, field),
                        );
                        return None;
                    }
                }
            }
        }

        // 3-level module-qualified enum constructor or static method: `alias.Enum.Variant(...)` / `alias.Type.new(...)`
        if let Expr::Member {
            object: mod_obj,
            field: type_or_enum,
            ..
        } = object
            && let Expr::Ident(alias, _) = mod_obj.as_ref()
            && self.lookup_local(alias).is_none()
            && self.imports.contains_key(alias)
        {
            let qualified = format!("{}.{}", alias, type_or_enum);
            if let Some(einfo) = self.resolve_enum_info(&qualified, member_span) {
                self.check_constructor_type_args(inputs);
                return self.check_variant((&qualified, &einfo), field, &[], args, arg_tys, span);
            }
            if let Some(tinfo) = self.resolve_type_info(&qualified, member_span) {
                if let Some(sig) = tinfo.methods.get(field) {
                    self.check_bare_owner(&qualified, &tinfo, member_span);
                    self.check_static_method(&qualified, field, sig, member_span);
                    let full = format!("{}.{}", qualified, field);
                    self.check_call_args(&full, &sig.params, args, span);
                    self.finish_call_borrows_and_moves(None, &sig.params, args);
                    return self.check_generic_instantiation(
                        Some(args),
                        &full,
                        sig,
                        explicit_type_args,
                        arg_tys,
                        span,
                    );
                } else if let Some(sugg) = crate::diagnostic::suggest_closest(
                    field,
                    tinfo.methods.keys().map(String::as_str),
                ) {
                    self.error_hint(
                        "E206",
                        member_span,
                        format!("type `{}` has no method `{}`", qualified, field),
                        format!("did you mean `{}.{}`?", qualified, sugg),
                    );
                    return None;
                } else {
                    self.error(
                        "E206",
                        member_span,
                        format!("type `{}` has no method `{}`", qualified, field),
                    );
                    return None;
                }
            }
        }

        if let Expr::Ident(name, _) = object
            && self.lookup_local(name).is_none()
        {
            // Imported module function call `alias.func(...)` or `alias.func<T>(...)`
            if let Some(target_mod) = self.imports.get(name).cloned() {
                if self.removed_module_query(&target_mod, field, member_span) {
                    return None;
                }
                if let Some(sig) = self
                    .registry
                    .get(&target_mod)
                    .and_then(|st| st.functions.get(field))
                    .cloned()
                {
                    if !sig.is_pub && target_mod != self.module_id {
                        self.error_hint(
                            "E216",
                            member_span,
                            format!("function `{}.{}` is private", target_mod, field),
                            format!("mark `fn {}` as `pub fn` to export it", field),
                        );
                    }
                    let full = format!("{}.{}", name, field);
                    self.check_call_args(&full, &sig.params, args, span);
                    self.finish_call_borrows_and_moves(None, &sig.params, args);
                    return self.check_generic_instantiation(
                        Some(args),
                        &full,
                        &sig,
                        explicit_type_args,
                        arg_tys,
                        span,
                    );
                } else {
                    self.finish_call_borrows_and_moves(None, &[], args);
                    if let Some(sugg) = self.suggest_module_fn(&target_mod, field) {
                        self.error_hint(
                            "E206",
                            member_span,
                            format!("module `{}` has no function `{}`", target_mod, field),
                            format!("did you mean `{}.{}`?", name, sugg),
                        );
                    } else {
                        self.error(
                            "E206",
                            member_span,
                            format!("module `{}` has no function `{}`", target_mod, field),
                        );
                    }
                    return None;
                }
            }

            // Enum constructor `Status.Running(42)`
            if let Some(einfo) = self.symbols.enums.get(name).cloned() {
                self.check_constructor_type_args(inputs);
                return self.check_variant((name, &einfo), field, &[], args, arg_tys, span);
            }
            // Static method `User.new(...)`
            if let Some(tinfo) = self.symbols.types.get(name).cloned() {
                if let Some(sig) = tinfo.methods.get(field) {
                    self.check_bare_owner(name, &tinfo, member_span);
                    self.check_static_method(name, field, sig, member_span);
                    let full = format!("{}.{}", name, field);
                    self.check_call_args(&full, &sig.params, args, span);
                    self.finish_call_borrows_and_moves(None, &sig.params, args);
                    return self.check_generic_instantiation(
                        Some(args),
                        &full,
                        sig,
                        explicit_type_args,
                        arg_tys,
                        span,
                    );
                } else if let Some(sugg) = crate::diagnostic::suggest_closest(
                    field,
                    tinfo.methods.keys().map(String::as_str),
                ) {
                    self.error_hint(
                        "E206",
                        member_span,
                        format!("type `{}` has no method `{}`", name, field),
                        format!("did you mean `{}.{}`?", name, sugg),
                    );
                    return None;
                } else {
                    self.error(
                        "E206",
                        member_span,
                        format!("type `{}` has no method `{}`", name, field),
                    );
                    return None;
                }
            }
            if name == "Map" {
                self.check_constructor_type_args(inputs);
                if field != "new" {
                    self.error(
                        "E206",
                        member_span,
                        format!("unknown Map constructor `{field}`"),
                    );
                } else if !args.is_empty() {
                    self.error("E204", span, "`Map.new` expects 0 arguments");
                }
                return None;
            }
            // Unimported std module call hint (`str.trim`, `fs.read_text`, etc.)
            if is_known_std_short_name(name) {
                self.error_hint(
                    "E217",
                    span,
                    format!("module `std.{}` is not imported", name),
                    format!("add `use std.{}` at the top of this file", name),
                );
                self.finish_call_borrows_and_moves(None, &[], args);
                return None;
            }
        }

        self.check_instance_call(object, field, member_span, inputs)
    }

    fn check_instance_call(
        &mut self,
        object: &Expr,
        field: &str,
        member_span: Span,
        inputs: CallInputs<'_>,
    ) -> Option<TypeExpr> {
        let CallInputs {
            explicit_type_args,
            args,
            arg_tys,
            ..
        } = inputs;
        let obj_ty = self.checked.get(&object.id()).cloned();
        self.index_receiver(member_span, obj_ty.as_ref());
        if let Some(receiver) = obj_ty.as_ref().and_then(collections::collection) {
            if let Some(query) = Query::lookup(field) {
                if args.len() + 1 == query.arity() {
                    self.removed_query(&format!(".{field}()"), field, member_span);
                } else {
                    self.error_hint(
                        "E204",
                        member_span,
                        format!(
                            "`{field}` expects {} argument(s) including the collection",
                            query.arity()
                        ),
                        if query.arity() == 2 {
                            format!("use `{field}(x, key)`")
                        } else {
                            format!("use `{field}(x)`")
                        },
                    );
                }
                return None;
            }
            if let Some(method) = receiver.method(field) {
                if !explicit_type_args.is_empty() {
                    self.error(
                        "E212",
                        member_span,
                        format!("`{field}` takes no type arguments"),
                    );
                }
                return Some(self.check_collection_method(
                    method,
                    object,
                    field,
                    args,
                    arg_tys,
                    member_span,
                ));
            }
        }
        if let Some(TypeExpr::Named {
            name, args: targs, ..
        }) = obj_ty
        {
            // Receiver is a generic type parameter `T`: look up method in `T`'s trait bounds
            if targs.is_empty()
                && let Some(bounds) = self.current_generics.get(&name).cloned()
            {
                let mut found_sig: Option<FnSig> = None;
                for b in &bounds {
                    if let Some(tr_info) = self.symbols.traits.get(b)
                        && let Some(sig) = tr_info.methods.get(field)
                    {
                        // The binder already diagnosed an unapplied trait.
                        if tr_info.arity != 0 {
                            return None;
                        }
                        if let Some(index) = &mut self.index {
                            index.method_owners.insert(member_span, b.clone());
                        }
                        found_sig = Some(sig.clone());
                        break;
                    }
                }
                if let Some(mut sig) = found_sig {
                    // Use the bound for type checking and the selected
                    // implementation for generic ownership checking.
                    sig.instance = self.specialized_method(&name, field);
                    return self.check_instance_signature(
                        object,
                        &name,
                        field,
                        &sig,
                        member_span,
                        inputs,
                    );
                } else {
                    if field == "clone" {
                        self.removed_clone_method(member_span);
                        return None;
                    }
                    let suggestion = self
                        .symbols
                        .traits
                        .iter()
                        .find(|(_, ti)| ti.methods.contains_key(field))
                        .map(|(tr_name, _)| {
                            format!("add `: {}` to generic parameter `{}`", tr_name, name)
                        })
                        .unwrap_or_else(|| {
                            format!(
                                "add a trait bound providing `{}` to generic parameter `{}`",
                                field, name
                            )
                        });
                    self.error_hint(
                        "E211",
                        member_span,
                        format!(
                            "type parameter `{}` has no method `{}` in its trait bounds",
                            name, field
                        ),
                        suggestion,
                    );
                    return None;
                }
            }

            if let Some(tinfo) = self.resolve_type_info(&name, member_span)
                && let Some(sig) = tinfo.methods.get(field)
            {
                if is_destructor(&tinfo.traits, field) {
                    self.error_hint(
                        "E215",
                        member_span,
                        "the Drop destructor runs automatically and cannot be called directly",
                        "let the owner leave scope or call a dedicated close or stop method if available",
                    );
                    return None;
                }
                self.check_method_visibility(&name, field, sig, member_span);
                let sub_sig = if !tinfo.generic_params.is_empty() && !targs.is_empty() {
                    self.specialize_method(sig, &tinfo.generic_params, &targs)
                } else {
                    sig.clone()
                };
                return self.check_instance_signature(
                    object,
                    &name,
                    field,
                    &sub_sig,
                    member_span,
                    inputs,
                );
            }
        }
        if field == "clone" {
            self.removed_clone_method(member_span);
        } else {
            self.error("E206", member_span, format!("unknown method `{field}`"));
        }
        None
    }

    fn check_instance_signature(
        &mut self,
        object: &Expr,
        owner: &str,
        field: &str,
        sig: &FnSig,
        member_span: Span,
        inputs: CallInputs<'_>,
    ) -> Option<TypeExpr> {
        let CallInputs {
            explicit_type_args,
            args,
            arg_tys,
            span,
        } = inputs;
        let full = format!("{owner}.{field}");
        let access = match sig.receiver {
            Receiver::None => {
                self.error(
                    "E203",
                    member_span,
                    format!("call static method `{full}` on its type"),
                );
                return None;
            }
            Receiver::ReadOnly(_) => {
                self.borrow_projection(object);
                AccessKind::Read
            }
            Receiver::Mut(_) => {
                self.check_mutable_receiver(object, member_span);
                AccessKind::Mut
            }
            Receiver::Take(_) => AccessKind::Take,
        };
        self.check_call_args(&full, &sig.params, args, span);
        self.finish_call_borrows_and_moves(Some((object, access, member_span)), &sig.params, args);
        self.check_generic_instantiation(Some(args), &full, sig, explicit_type_args, arg_tys, span)
    }
}
