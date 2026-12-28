//! Module-local typed IR: the immutable AST supplies structure and stable IDs;
//! only resolved types, call metadata and ownership decisions cross into LLVM.
use super::*;

impl<'a> Checker<'a> {
    pub(super) fn index_values(&mut self, program: &'a Program) {
        let mut index = |block| {
            crate::typed::visit_block(block, &mut |e| {
                let previous = self.nodes.insert(e.id(), e);
                debug_assert!(previous.is_none(), "duplicate expression ID");
            })
        };
        for item in &program.items {
            match item {
                Item::Fn(f) => {
                    if let Some(body) = &f.body {
                        index(body);
                    }
                }
                Item::Type(t) => {
                    for method in &t.methods {
                        if let Some(body) = &method.body {
                            index(body);
                        }
                    }
                }
                Item::Test(test) => index(&test.body),
                _ => {}
            }
        }
    }

    pub(super) fn finalize_values(&mut self, body: &Block) {
        // Contextual types take precedence over initial literal defaults. Do
        // not re-evaluate any expression: that would replay moves and loans.
        if self
            .diagnostics
            .iter()
            .any(|d| d.severity == crate::diagnostic::Severity::Error)
        {
            return;
        }
        // Resolve parents before children while this body's generic bindings
        // and any specialization are still active.
        let mut values = Vec::new();
        crate::typed::visit_block(body, &mut |e| values.push(e));
        let mut magnitudes = HashSet::new();
        for &e in &values {
            match e {
                Expr::Unary {
                    op: UnaryOp::Neg,
                    expr,
                    ..
                } if matches!(**expr, Expr::Int(..)) => {
                    magnitudes.insert(expr.id());
                }
                _ => {}
            }
            if self.plan.values.contains_key(&e.id()) {
                continue;
            }
            if let Some(t) = self.checked.get(&e.id()).cloned() {
                if matches!(
                    e,
                    Expr::MatchExpr { .. }
                        | Expr::List(..)
                        | Expr::SomeExpr(..)
                        | Expr::Fallback { .. }
                ) {
                    self.check_value_context(e, Some(&t));
                } else {
                    self.plan.values.insert(e.id(), t);
                }
            }
        }
        for e in values {
            let ty = self.plan.values.get(&e.id());
            // A literal subtree can acquire a different width from its parent.
            // Only fold a divisor after that final representation is known.
            if let Expr::Binary {
                op: BinaryOp::Div | BinaryOp::Mod,
                right,
                ..
            } = e
                && let Some(ty) = ty
                && crate::constant::integer_zero(ty, right)
            {
                self.error(
                    "E225",
                    right.span(),
                    "integer division or remainder by zero",
                );
            } else if ty.is_none() && self.pending.contains(&e.id()) {
                self.error_hint(
                    "E207",
                    e.span(),
                    "value requires a complete type",
                    "supply a type annotation or a concrete value for every payload",
                );
            } else if ty.is_some()
                && !magnitudes.contains(&e.id())
                && let Some(msg) = crate::numeric::literal_range_error(e, ty)
            {
                self.error("E225", e.span(), msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn final_context_checks_use_the_current_body_and_specialization() {
        let source = r#"fn inspect<T>(r: Result<T,str>) {
    let _ = len([r, parse("1")])
}
fn main() { inspect<ARG>(err("x")) }"#;
        for (arg, code) in [("i32", None), ("bool", None), ("str", Some("E207"))] {
            let diagnostics = crate::check_source("context.ms", &source.replace("ARG", arg));
            assert_eq!(diagnostics.first().map(|d| d.code.as_str()), code, "{arg}");
        }
    }

    #[test]
    fn a_resolved_new_method_stays_resolved_after_scope_exit() {
        let source = r#"type Factory { fn new(self) -> i32 { return 42 } }
fn main() {
    if true {
        let Map = Factory {}
        for n in [Map.new()] { print(n) }
        let some(n) = some(Map.new()) else { return }
        print(n)
    }
    let m: Map<i32,str> = Map.new()
}"#;
        let ds = crate::check_source("shadow.ms", source);
        assert!(ds.is_empty(), "{ds:?}");
    }

    #[test]
    fn cloning_checks_an_inferred_resource_once() {
        for value in ["clone(none)", "none |> clone", "clone(some(D {}))"] {
            let src =
                format!("type D:Drop {{fn drop(mut self){{}}}}\nfn main(){{let d:D?={value}}}");
            let ds = crate::check_source("clone.ms", &src);
            assert_eq!(ds.iter().filter(|d| d.code == "E215").count(), 1, "{ds:?}");
        }
    }
}
