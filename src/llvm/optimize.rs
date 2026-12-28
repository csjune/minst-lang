//! Conservative source-level optimizations. No transformation introduces a
//! user-visible reference or changes the order of effectful callbacks.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::*;
use crate::typed::Ownership;

impl LlvmCodegen<'_> {
    pub(super) fn emit_function_body(&mut self, fb: &mut FnBuilder, body: &Block) {
        for stmt in &body.stmts {
            if fb.terminated {
                break;
            }
            if let Stmt::Let {
                name,
                value: Expr::Ident(source, _),
                span,
                ..
            } = stmt
                && let Some(binding) = self
                    .plan
                    .get(&self.current_mod)
                    .and_then(|m| m.bindings.get(span))
                    .cloned()
                && binding.mode == Ownership::LastUse
                && let Some(slot) = fb.lookup(source).cloned()
            {
                // Specialization must agree before storage is reused.
                if slot.owned
                    && !self.has_custom_drop(&slot.ty)
                    && self.resolve_type(&binding.ty, &fb.subst) == slot.ty
                {
                    fb.define(name.clone(), slot);
                    continue;
                }
            }
            self.emit_stmt(fb, stmt);
        }
    }
}

// The first stage must be a total, capture-free scalar expression; no calls,
// division, indexing, shifts, conversions or observable side effects.
pub(super) fn pure_scalar_callback(cb: &Expr) -> bool {
    fn pure(e: &Expr, param: &str) -> bool {
        match e {
            Expr::Int(..) | Expr::Float(..) => true,
            Expr::Ident(x, _) => x == param,
            Expr::Binary {
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                left,
                right,
                ..
            } => pure(left, param) && pure(right, param),
            _ => false,
        }
    }
    matches!(cb, Expr::Lambda{params,body:LambdaBody::Expr(e),..} if params.len()==1 && params[0].ty.is_none() && pure(e,&params[0].name))
}
