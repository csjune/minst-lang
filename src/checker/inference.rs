//! Join values by identity, not by the order in which their statements were
//! visited. Only inspect recorded facts: never replay moves, loans or effects.
use super::*;

pub(super) enum Evidence {
    Return(ExprId),
    Unit,
    None,
    Err(TypeExpr),
}

// Only literal operands are width-polymorphic. A named value fixes the type,
// even inside a partial constructor or an inner branch.
#[derive(Default)]
struct Candidates<'a> {
    rigid: Option<TypeExpr>,
    literal: Option<TypeExpr>,
    ok: Vec<&'a Expr>,
    err: Vec<&'a Expr>,
    some: Vec<&'a Expr>,
    items: Vec<&'a Expr>,
}

impl Checker<'_> {
    fn collect_candidate<'e>(&self, e: &'e Expr, out: &mut Candidates<'e>) {
        match e {
            // A branch can fit its own provisional type without being a
            // literal. Follow width-preserving operations to the actual leaves
            // so a named operand constrains all siblings, in either order.
            Expr::Unary { expr, .. } => self.collect_candidate(expr, out),
            Expr::Binary {
                op, left, right, ..
            } if op.propagates_width() => {
                self.collect_candidate(left, out);
                self.collect_candidate(right, out);
            }
            Expr::MatchExpr { arms, .. } => {
                for arm in arms {
                    match &arm.body {
                        MatchBody::Expr(child) => self.collect_candidate(child, out),
                        MatchBody::Block(b) if !block_always_diverges(b) => {
                            out.rigid = Some(TypeExpr::Unit(arm.span));
                        }
                        _ => {}
                    }
                }
            }
            Expr::Fallback { input, default, .. } if matches!(**input, Expr::NoneLit(_)) => {
                self.collect_candidate(default, out);
            }
            Expr::OkExpr(v, _) => out.ok.push(v),
            Expr::ErrExpr(v, _) => out.err.push(v),
            Expr::SomeExpr(v, _) => out.some.push(v),
            Expr::List(v, _) => out.items.extend(v),
            Expr::NoneLit(_) => (),
            _ => {
                if let Some(t) = self.checked.get(&e.id()) {
                    let slot = if self.contextual(e, t) {
                        &mut out.literal
                    } else {
                        &mut out.rigid
                    };
                    slot.get_or_insert_with(|| t.clone());
                }
            }
        }
    }

    /// Resolve sibling values, recursively joining independent constructor
    /// payloads. An enclosing type can still complete an underconstrained join.
    fn common_type<'e>(
        &self,
        values: impl IntoIterator<Item = &'e Expr>,
        propagated: Option<&TypeExpr>,
        span: Span,
    ) -> Option<TypeExpr> {
        let mut c = Candidates::default();
        for e in values {
            self.collect_candidate(e, &mut c);
        }
        if let Some(t) = c.rigid.or(c.literal) {
            return Some(t);
        }
        if !c.ok.is_empty() || !c.err.is_empty() {
            let ok = self.common_type(c.ok, None, span)?;
            let err = propagated
                .cloned()
                .or_else(|| self.common_type(c.err, None, span))?;
            return Some(TypeExpr::Named {
                name: "Result".into(),
                args: vec![ok, err],
                span,
            });
        }
        if !c.some.is_empty() {
            return Some(TypeExpr::Optional(
                Box::new(self.common_type(c.some, None, span)?),
                span,
            ));
        }
        if !c.items.is_empty() {
            return Some(TypeExpr::List(
                Box::new(self.common_type(c.items, None, span)?),
                span,
            ));
        }
        None
    }

    /// Bind fixed types from variables and explicit arguments first. Collect
    /// literal-bearing constructor payloads by type parameter, even across
    /// different wrappers (e.g. T and [T]). Never re-check argument expressions.
    pub(super) fn infer_parameters<'e>(
        &self,
        args: impl Iterator<Item = (&'e TypeExpr, Option<&'e TypeExpr>, Option<&'e Expr>)>,
        names: &HashSet<&str>,
        subst: &mut HashMap<String, TypeExpr>,
        span: Span,
    ) {
        if names.is_empty() {
            return;
        }
        let mut candidates = HashMap::new();
        for (param, actual, expr) in args {
            if let Some(e) = expr {
                self.project_parameter(param, e, names, subst, &mut candidates);
            } else if let Some(ty) = actual {
                self.unify_type_expr(param, ty, subst, names);
            }
        }
        for (name, exprs) in candidates {
            if !subst.contains_key(&name)
                && let Some(t) = self.common_type(exprs, None, span)
            {
                subst.insert(name, t);
            }
        }
    }

    fn project_parameter<'e>(
        &self,
        param: &TypeExpr,
        e: &'e Expr,
        names: &HashSet<&str>,
        subst: &mut HashMap<String, TypeExpr>,
        candidates: &mut HashMap<String, Vec<&'e Expr>>,
    ) {
        match (param, e) {
            (TypeExpr::Named { name, args, .. }, _)
                if args.is_empty() && names.contains(name.as_str()) =>
            {
                candidates.entry(name.clone()).or_default().push(e);
            }
            // Preserve literal flexibility through wrapper-producing joins.
            // Unifying their provisional type here would bind e.g. T? to i32?
            // before seeing a sibling u8. Blocks do not supply payloads.
            (_, Expr::MatchExpr { arms, .. }) => {
                for arm in arms {
                    if let MatchBody::Expr(value) = &arm.body {
                        self.project_parameter(param, value, names, subst, candidates);
                    }
                }
            }
            (_, Expr::Fallback { input, default, .. }) if matches!(**input, Expr::NoneLit(_)) => {
                self.project_parameter(param, default, names, subst, candidates);
            }
            (TypeExpr::List(inner, _), Expr::List(items, _)) => {
                for v in items {
                    self.project_parameter(inner, v, names, subst, candidates);
                }
            }
            (TypeExpr::Optional(inner, _), Expr::SomeExpr(v, _)) => {
                self.project_parameter(inner, v, names, subst, candidates);
            }
            (TypeExpr::Named { name, args, .. }, Expr::OkExpr(v, _) | Expr::ErrExpr(v, _))
                if name == "Result" && args.len() == 2 =>
            {
                let i = usize::from(matches!(e, Expr::ErrExpr(..)));
                self.project_parameter(&args[i], v, names, subst, candidates);
            }
            _ => {
                if let Some(ty) = self.checked.get(&e.id()) {
                    self.unify_type_expr(param, ty, subst, names);
                }
            }
        }
    }

    pub(super) fn join_items(&mut self, items: &[Expr], span: Span) -> Option<TypeExpr> {
        let ty = self.common_type(items, None, span)?;
        for e in items {
            if !self.fits(e, &ty) {
                self.error("E207", e.span(), "list items must have the same type");
            }
        }
        Some(TypeExpr::List(Box::new(ty), span))
    }

    pub(super) fn join_arms(&mut self, arms: &[MatchArm], span: Span) -> Option<TypeExpr> {
        let values = arms.iter().filter_map(|arm| match &arm.body {
            MatchBody::Expr(e) => Some(e),
            MatchBody::Block(_) => None,
        });
        // A fallthrough block supplies unit; a genuine exit does not join.
        if let Some(arm) = arms
            .iter()
            .find(|arm| matches!(&arm.body, MatchBody::Block(b) if !block_always_diverges(b)))
        {
            let unit = TypeExpr::Unit(arm.span);
            if values.clone().any(|e| !self.fits(e, &unit)) {
                self.error_hint(
                    "E207",
                    arm.span,
                    "match arm reaches the end without providing a value",
                    "supply a value or leave this path with return, break or continue",
                );
            }
            return Some(unit);
        }
        let inferred = self.common_type(values.clone(), None, span)?;
        for e in values {
            if !self.fits(e, &inferred) {
                self.error(
                    "E207",
                    e.span(),
                    format!(
                        "match arm type mismatch: expected `{}`",
                        format_type_expr(&inferred)
                    ),
                );
            }
        }
        Some(inferred)
    }

    pub(super) fn callback_return(&mut self, value: Option<&Expr>, span: Span) {
        let fact = if let Some(e) = value {
            let ty = self.check_expr(e);
            self.store_resource(e, ty.as_ref());
            Evidence::Return(e.id())
        } else {
            Evidence::Unit
        };
        self.record_callback_exit(fact, span);
    }

    pub(super) fn record_callback_exit(&mut self, fact: Evidence, span: Span) {
        self.callback_returns.as_mut().unwrap().push((fact, span));
        if !self.reachable {
            return;
        }
        let moves = self.snapshot_moves();
        if let Some(exits) = &mut self.callback_exit_moves {
            Self::merge_moves_into(exits, &moves);
        } else {
            self.callback_exit_moves = Some(moves);
        }
    }

    pub(super) fn callback_result(
        &mut self,
        span: Span,
        all_paths_return: bool,
        expected: Option<&TypeExpr>,
    ) -> TypeExpr {
        let exits = self.callback_returns.take().unwrap();
        let values = exits.iter().filter_map(|(fact, _)| match fact {
            Evidence::Return(id) => Some(self.nodes[id]),
            _ => None,
        });
        let propagated = exits.iter().find_map(|(fact, _)| match fact {
            Evidence::Err(t) => Some(t),
            _ => None,
        });
        let inferred = expected
            .cloned()
            .or_else(|| self.common_type(values, propagated, span))
            .unwrap_or(TypeExpr::Unit(span));
        for (fact, at) in exits {
            let compatible = match fact {
                Evidence::Return(id) => {
                    let e = self.nodes[&id];
                    let fits = self.fits(e, &inferred);
                    if fits {
                        self.check_value_context(e, Some(&inferred));
                    }
                    fits
                }
                Evidence::None => matches!(inferred, TypeExpr::Optional(..)),
                Evidence::Unit => matches!(inferred, TypeExpr::Unit(..)),
                Evidence::Err(t) => {
                    matches!(&inferred, TypeExpr::Named { name,args,.. } if name=="Result" && args.len()==2 && self.types_compatible(&args[1], &t))
                }
            };
            if !compatible {
                self.error(
                    "E207",
                    at,
                    "inconsistent or unresolved callback return type",
                );
            }
        }
        if !matches!(inferred, TypeExpr::Unit(_)) && !all_paths_return {
            self.error(
                "E221",
                span,
                "not all paths of this callback return a value",
            );
        }
        inferred
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn arithmetic_uses_fixed_branch_widths_but_stops_at_casts_and_comparisons() {
        for (expr, code) in [
            ("[1, (if true { n } else { 2 }) + 0]", None),
            ("[1, !(none ?? n)]", None),
            ("[(none ?? n) + 0, 256]", Some("E225")),
            ("[256, (none ?? n) + 0]", Some("E225")),
            ("[v, (none ?? n) + 0]", Some("E207")),
            ("[v, (none ?? n) as i32 + 0]", None),
            ("[true, !(n < 2)]", None),
        ] {
            let source = format!("fn main() {{ let n:u8=1\nlet v:i32=2\nlet a={expr} }}");
            let ds = crate::check_source("widths.ms", &source);
            assert_eq!(ds.first().map(|d| d.code.as_str()), code, "{expr}: {ds:?}");
        }
    }
}
