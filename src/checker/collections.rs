use super::*;
use crate::builtins::{Collection, Method, Output};

pub(super) fn collection(ty: &TypeExpr) -> Option<Collection<&TypeExpr>> {
    match ty {
        TypeExpr::List(t, _) => Some(Collection::List(t)),
        TypeExpr::Named { name, args, .. } if name == "Map" && args.len() == 2 => {
            Some(Collection::Map(&args[0], &args[1]))
        }
        t if named(t, "str") => Some(Collection::Str),
        _ => None,
    }
}

impl Checker<'_> {
    pub(super) fn check_query(
        &mut self,
        query: Query,
        name: &str,
        args: &[Option<TypeExpr>],
        call_args: Option<&[CallArg]>,
        type_args: &[TypeExpr],
        span: Span,
    ) -> Option<TypeExpr> {
        if !type_args.is_empty() {
            self.error("E212", span, format!("`{name}` takes no type arguments"));
        }
        if args.len() != query.arity() {
            self.error(
                "E204",
                span,
                format!(
                    "`{name}` expects {} argument(s), found {}",
                    query.arity(),
                    args.len()
                ),
            );
            return None;
        }
        let Some((ty, receiver)) = args[0].as_ref().and_then(|t| collection(t).map(|c| (t, c)))
        else {
            self.error(
                "E207",
                span,
                format!("`{name}` expects `str`, `[T]`, or `Map<K, V>`"),
            );
            return None;
        };
        let usize_ty = TypeExpr::Named {
            name: "usize".into(),
            args: vec![],
            span,
        };
        if let Some(call_args) = call_args {
            for arg in call_args {
                self.borrow_projection(&arg.expr);
            }
        }
        if query.arity() == 2 {
            let expected = match (query, receiver) {
                (Query::Get, Collection::Str) => {
                    self.error(
                        "E207",
                        span,
                        "`get` expects a list or map; use str.byte_at for a byte",
                    );
                    return None;
                }
                (Query::Get, Collection::List(_)) => &usize_ty,
                _ => receiver.needle(ty),
            };
            self.check_argument_type(
                name,
                expected,
                args[1].as_ref(),
                call_args.and_then(|a| a.get(1)),
                span,
            );
        }
        if query == Query::Get {
            let (Collection::List(t) | Collection::Map(_, t)) = receiver else {
                return None;
            };
            if self.type_has_custom_drop(t) {
                self.error(
                    "E215",
                    span,
                    "`get` cannot copy a move-only value; borrow through `for` instead",
                );
            }
            return Some(TypeExpr::Optional(Box::new(t.clone()), span));
        }
        if query == Query::Len {
            return Some(usize_ty);
        }
        Some(TypeExpr::Named {
            name: "bool".into(),
            args: vec![],
            span,
        })
    }

    pub(super) fn removed_query(&mut self, old: &str, replacement: &str, span: Span) {
        self.error_hint(
            "E224",
            span,
            format!("`{old}` is no longer a built-in operation"),
            if replacement == "get" {
                "use `get(collection, key)` or `collection |> get(key)` instead".into()
            } else if replacement == "contains" {
                "use `contains(x, value)` or `x |> contains(value)` instead".to_string()
            } else {
                format!("use `{replacement}(x)` or `x |> {replacement}` instead")
            },
        );
    }

    pub(super) fn removed_module_query(&mut self, module: &str, field: &str, span: Span) -> bool {
        let replacement = match (module, field) {
            ("std.list" | "std.str", "is_empty") => "is_empty",
            ("std.list" | "std.str", "contains") => "contains",
            ("std.list", "get") => "get",
            ("std.str", "byte_len") => "len",
            _ => return false,
        };
        self.removed_query(&format!("{module}.{field}"), replacement, span);
        true
    }

    pub(super) fn check_collection_method(
        &mut self,
        method: Method<&TypeExpr>,
        object: &Expr,
        field: &str,
        args: &[CallArg],
        arg_tys: &[Option<TypeExpr>],
        span: Span,
    ) -> TypeExpr {
        let sig = method.signature();
        if sig.mutable {
            self.check_mutable_receiver(object, span);
        } else {
            self.borrow_projection(object);
        }
        if matches!(method, Method::Remove(..))
            && let [key] = args
        {
            self.borrow_projection(&key.expr);
        }
        let params: Vec<_> = sig
            .params
            .iter()
            .map(|ty| (ParamMode::ReadOnly, (*ty).clone()))
            .collect();
        self.check_call_args(field, &params, args, span);
        for ((expected, actual), arg) in sig.params.iter().zip(arg_tys).zip(args) {
            self.check_argument_type(field, expected, actual.as_ref(), Some(arg), arg.span);
        }
        let access = if sig.mutable {
            AccessKind::Mut
        } else {
            AccessKind::Read
        };
        self.finish_call_borrows_and_moves(Some((object, access, span)), &params, args);
        match method {
            Method::Push(_) | Method::Insert(..) => self.store_arguments(args, arg_tys),
            Method::Keys(t, _) | Method::Values(_, t) if self.type_has_custom_drop(t) => {
                self.error(
                    "E215",
                    span,
                    "cannot copy move-only map entries; borrow them with `for k, v in m`",
                );
            }
            _ => {}
        }
        match sig.result {
            Output::Unit => TypeExpr::Unit(span),
            Output::Bool => TypeExpr::Named {
                name: "bool".into(),
                args: vec![],
                span,
            },
            Output::Optional(ty) => TypeExpr::Optional(Box::new(ty.clone()), span),
            Output::List(ty) => TypeExpr::List(Box::new(ty.clone()), span),
        }
    }
}
