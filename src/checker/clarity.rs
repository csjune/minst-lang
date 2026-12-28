//! Opt-in diagnostics for legal but easily misread expressions.
use super::*;
use crate::diagnostic::Severity;

// Be conservative: do not flag calls, index operations that may trap,
// propagation, or user-defined cleanup as unused arithmetic.
fn pure_scalar(expr: &Expr) -> bool {
    match expr {
        Expr::Int(..) | Expr::Float(..) | Expr::Bool(..) | Expr::Char(..) | Expr::Ident(..) => true,
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } => pure_scalar(expr),
        Expr::Binary { left, right, .. } => pure_scalar(left) && pure_scalar(right),
        _ => false,
    }
}
impl Checker<'_> {
    pub(super) fn lint_discarded_call(&mut self, expr: &Expr, ty: &TypeExpr) {
        // Pipelines, imported functions and methods are all checked calls here.
        // An explicit discard (`let _ = ...`) never reaches this statement path.
        let TypeExpr::Named { name, args, .. } = ty else {
            return;
        };
        if name != "Result" || args.len() != 2 || !matches!(expr, Expr::Call { .. }) {
            return;
        }
        let can_propagate = matches!(&self.current_ret_ty,
            Some(TypeExpr::Named { name, args: outer, .. })
                if name == "Result" && outer.len() == 2 && self.types_compatible(&args[1], &outer[1]));
        let hint = if can_propagate {
            "propagate with `?`, handle with `match`, or explicitly discard with `let _ = ...`"
        } else {
            "handle with `match` or explicitly discard with `let _ = ...`"
        };
        let mut d = Diagnostic::error(
            "W206",
            self.file,
            expr.span(),
            "discarded `Result` from a call can hide a failure",
        )
        .with_hint(hint);
        d.severity = Severity::Warning;
        self.diagnostics.push(d);
    }

    pub(super) fn warn_fallback_pipe(&mut self, at: Span) {
        let mut d = Diagnostic::error(
            "W204",
            self.file,
            at,
            "this pipeline runs only when the optional is absent",
        )
        .with_hint(
            "write `opt ?? (value |> f)` or `(opt ?? value) |> f` to make the grouping explicit",
        );
        d.severity = Severity::Warning;
        self.diagnostics.push(d);
    }
    pub(super) fn lint_unused_expression(&mut self, expr: &Expr) {
        if pure_scalar(expr) {
            let mut d = Diagnostic::error("W205",self.file,expr.span(),"unused result of a scalar expression")
                .with_hint("keep a binary operator on the preceding line or use `let _ = expr` to discard the result");
            d.severity = Severity::Warning;
            self.diagnostics.push(d);
        }
    }
}
