//! A method call through a bound is checked against the trait but lowered
//! against the implementation. They must agree before any call is emitted.
use super::*;

impl Checker<'_> {
    // Bounds and implementation headers currently name a trait with no
    // arguments. Never resolve a free trait parameter in the caller's scope.
    pub(super) fn check_trait_ref(&mut self, name: &str, span: Span) -> bool {
        if is_builtin_trait(name) {
            return true;
        }
        let Some(info) = self.symbols.traits.get(name) else {
            self.error("E207", span, format!("unknown trait `{name}`"));
            return false;
        };
        if info.arity == 0 {
            return true;
        }
        self.error_hint(
            "E212",
            span,
            format!(
                "trait `{name}` expects {} type argument(s), found 0",
                info.arity
            ),
            "trait references take a bare name. Declare per-call generic parameters on the method",
        );
        false
    }

    pub(super) fn check_trait_impls(&mut self, program: &Program) {
        for item in &program.items {
            let Item::Type(t) = item else { continue };
            let mut seen = HashSet::new();
            for name in &t.traits {
                if !seen.insert(name) {
                    self.error(
                        "E200",
                        t.span,
                        format!("duplicate trait `{name}` on type `{}`", t.name),
                    );
                    continue;
                }
                if !self.check_trait_ref(name, t.span) {
                    continue;
                }
                if name == "Drop" {
                    self.check_drop_impl(t);
                } else if is_inferred_bound(name) {
                    self.error(
                        "E207",
                        t.span,
                        format!("builtin bound `{name}` cannot be implemented by a record"),
                    );
                } else if let Some(info) = self.symbols.traits.get(name).cloned() {
                    for (method, signature) in &info.methods {
                        let Some(f) = t.methods.iter().find(|m| m.name == *method) else {
                            self.missing_method(t, name, method);
                            continue;
                        };
                        if is_destructor(&t.traits, method) {
                            self.error("E207", f.name_span, format!("the automatic Drop destructor cannot implement a callable method of `{name}`"));
                        } else if !self.matches_signature(f, signature) {
                            self.error("E207", f.name_span, format!("method `{}.{method}` does not match the signature required by trait `{name}`", t.name));
                        }
                    }
                }
            }
        }
    }

    fn missing_method(&mut self, t: &TypeDecl, name: &str, method: &str) {
        let signature = if name == "Drop" {
            "fn drop(mut self)".into()
        } else {
            format!("fn {method}(...)")
        };
        self.error_hint(
            "E207",
            t.span,
            format!(
                "type `{}` implements `{name}` but is missing method `{method}`",
                t.name
            ),
            format!("add `{signature} {{ ... }}` inside `type {}`", t.name),
        );
    }

    fn check_drop_impl(&mut self, t: &TypeDecl) {
        let Some(f) = t.methods.iter().find(|f| f.name == "drop") else {
            self.missing_method(t, "Drop", "drop");
            return;
        };
        if !matches!(f.receiver, Receiver::Mut(_))
            || !f.generic_params.is_empty()
            || !f.params.is_empty()
            || !matches!(f.ret_ty, None | Some(TypeExpr::Unit(_)))
        {
            self.error(
                "E207",
                f.name_span,
                format!("`{}.drop` must have signature `fn drop(mut self)`", t.name),
            );
        }
    }

    fn matches_signature(&self, f: &FnDecl, required: &FnSig) -> bool {
        if f.receiver.mode() != required.receiver.mode()
            || f.params.len() != required.params.len()
            || f.generic_params.len() != required.generic_params.len()
            || !f
                .generic_params
                .iter()
                .zip(&required.generic_params)
                .all(|(a, b)| {
                    a.bounds.iter().collect::<HashSet<_>>()
                        == b.bounds.iter().collect::<HashSet<_>>()
                })
        {
            return false;
        }
        // Alpha-rename method parameters on both sides, avoiding collisions
        // with nominal types or the enclosing record's generic parameters.
        let rename = |params: &[GenericParam]| {
            params
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    (
                        p.name.clone(),
                        TypeExpr::Named {
                            name: format!("$method{i}"),
                            args: vec![],
                            span: p.span,
                        },
                    )
                })
                .collect()
        };
        let lhs = rename(&f.generic_params);
        let rhs = rename(&required.generic_params);
        let same = |a, b| {
            self.types_compatible(
                &substitute_type_expr(a, &lhs),
                &substitute_type_expr(b, &rhs),
            )
        };
        let unit = TypeExpr::Unit(f.span);
        f.params
            .iter()
            .zip(&required.params)
            .all(|(param, (mode, ty))| param.mode == *mode && same(&param.ty, ty))
            && same(
                f.ret_ty.as_ref().unwrap_or(&unit),
                required.ret_ty.as_ref().unwrap_or(&unit),
            )
    }
}
