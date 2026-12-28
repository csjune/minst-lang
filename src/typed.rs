//! Typed lowering plan over the immutable AST. Keep source identity local to
//! each module; cloned generic bodies retain these keys through specialization.
use crate::{ast::*, diagnostic::Span};
use std::collections::{HashMap, HashSet};

pub(crate) type ProgramPlan = HashMap<String, ModulePlan>;

#[derive(Clone)]
pub(crate) enum NativeAddress {
    Stack {
        size: u64,
        align: u64,
    },
    Zero {
        size: u64,
        align: u64,
    },
    Literal(String),
    Embed {
        path: std::path::PathBuf,
        align: u64,
    },
    Function {
        module: String,
        name: String,
    },
}

#[derive(Default)]
pub(crate) struct ModulePlan {
    pub native_addresses: HashMap<ExprId, NativeAddress>,
    /// Checked collection query targets, including unqualified named callbacks.
    pub queries: HashMap<ExprId, crate::builtins::Query>,
    /// Resolved value nodes. Type variables here are rigid parameters of the
    /// defining body, specialized by the caller, never inference holes.
    pub values: HashMap<ExprId, TypeExpr>,
    /// Only resolved outer bindings cross the synchronous worker boundary.
    pub worker_captures: HashMap<ExprId, HashSet<String>>,
    pub callbacks: HashMap<ExprId, TypeExpr>,
    pub operands: HashMap<ExprId, TypeExpr>,
    pub bindings: HashMap<Span, Binding>,
    /// An identifier wrapped only in single-payload constructors at function exit.
    /// Lowering must still distinguish borrowed bindings from owned slots.
    pub returned_payloads: HashSet<ExprId>,
    /// Field paths through an rvalue whose own destructor must observe all
    /// of its fields intact. Read-only calls can borrow the projected slot.
    pub projections: HashMap<ExprId, Projection>,
}

#[derive(Clone, Copy)]
pub(crate) struct Projection {
    pub owner: ExprId,
    pub borrow: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Binding {
    pub ty: TypeExpr,
    pub mode: Ownership,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ownership {
    Owned,
    Borrowed,
    LastUse,
}

// Shared source-order walk. Visit a parent before its children so a resolved
// outer context reaches nested constructors before final validation.
fn visit_expr<'a>(expr: &'a Expr, visit: &mut impl FnMut(&'a Expr)) {
    visit(expr);
    match expr {
        Expr::Ident(..) => {}
        Expr::Str(parts, _) => {
            for p in parts {
                if let StrPart::Expr(e) = p {
                    visit_expr(e, visit);
                }
            }
        }
        Expr::List(es, _) => {
            for e in es {
                visit_expr(e, visit);
            }
        }
        Expr::StructLit { base, fields, .. } => {
            if let Some(e) = base {
                visit_expr(e, visit);
            }
            for (_, e, _) in fields {
                visit_expr(e, visit);
            }
        }
        Expr::Member { object: e, .. }
        | Expr::Unary { expr: e, .. }
        | Expr::Cast { expr: e, .. }
        | Expr::TypeApp { expr: e, .. }
        | Expr::SomeExpr(e, _)
        | Expr::OkExpr(e, _)
        | Expr::ErrExpr(e, _)
        | Expr::Try(e, _) => visit_expr(e, visit),
        Expr::Binary {
            left: a, right: b, ..
        }
        | Expr::Chain(a, b, _)
        | Expr::Fallback {
            input: a,
            default: b,
            ..
        }
        | Expr::Range {
            start: a, end: b, ..
        }
        | Expr::Index {
            object: a,
            index: b,
            ..
        } => {
            visit_expr(a, visit);
            visit_expr(b, visit);
        }
        Expr::Call { callee, args, .. } => {
            visit_expr(callee, visit);
            for arg in args {
                visit_expr(&arg.expr, visit);
            }
        }
        Expr::Lambda { body, .. } => match body {
            LambdaBody::Expr(e) => visit_expr(e, visit),
            LambdaBody::Block(b) => visit_block(b, visit),
        },
        Expr::MatchExpr { expr, arms, .. } => visit_match(expr, arms, visit),
        Expr::Int(..)
        | Expr::Float(..)
        | Expr::Bool(..)
        | Expr::Char(..)
        | Expr::NoneLit(..)
        | Expr::UnitLit(..) => {}
    }
}
fn visit_match<'a>(e: &'a Expr, arms: &'a [MatchArm], visit: &mut impl FnMut(&'a Expr)) {
    visit_expr(e, visit);
    for arm in arms {
        match &arm.body {
            MatchBody::Expr(e) => visit_expr(e, visit),
            MatchBody::Block(b) => visit_block(b, visit),
        }
    }
}
pub(crate) fn visit_block<'a>(block: &'a Block, visit: &mut impl FnMut(&'a Expr)) {
    for s in &block.stmts {
        visit_stmt(s, visit);
    }
}
fn visit_stmt<'a>(s: &'a Stmt, visit: &mut impl FnMut(&'a Expr)) {
    match s {
        Stmt::Let { value, .. }
        | Stmt::Return {
            value: Some(value), ..
        }
        | Stmt::Expr(value, _)
        | Stmt::Assert { cond: value, .. } => visit_expr(value, visit),
        Stmt::LetElse {
            value, otherwise, ..
        } => {
            visit_expr(value, visit);
            visit_block(otherwise, visit);
        }
        Stmt::Assign { target, value, .. } => {
            visit_expr(target, visit);
            visit_expr(value, visit);
        }
        Stmt::If {
            cond,
            then_block,
            else_branch,
            ..
        } => {
            visit_expr(cond, visit);
            visit_block(then_block, visit);
            match else_branch {
                Some(ElseBranch::Block(b)) => visit_block(b, visit),
                Some(ElseBranch::If(s)) => visit_stmt(s, visit),
                None => {}
            }
        }
        Stmt::While { cond, body, .. }
        | Stmt::For {
            iter: cond, body, ..
        } => {
            visit_expr(cond, visit);
            visit_block(body, visit);
        }
        Stmt::Loop { body, .. } => visit_block(body, visit),
        Stmt::Match { expr, arms, .. } => visit_match(expr, arms, visit),
        Stmt::Return { value: None, .. } | Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

impl ModulePlan {
    pub fn record_return_payload(&mut self, value: &Expr) {
        let mut expr = value;
        while let Expr::SomeExpr(inner, _) | Expr::OkExpr(inner, _) | Expr::ErrExpr(inner, _) = expr
        {
            expr = inner;
            if matches!(expr, Expr::Ident(..)) {
                self.returned_payloads.insert(expr.id());
            }
        }
    }

    // A pattern may share a stable input only until the enclosing scope exits.
    // A possible later read (including through a loop or closure) conservatively
    // prevents this optimization, as does every write to the original.
    pub fn finish_function(&mut self, body: &Block) {
        let mut later = HashSet::new();
        for stmt in body.stmts.iter().rev() {
            let candidate = match stmt {
                Stmt::Let {
                    value: Expr::Ident(source, _),
                    span,
                    ..
                } => Some((source, span, Ownership::LastUse)),
                Stmt::LetElse {
                    value: Expr::Ident(source, _),
                    span,
                    ..
                } => Some((source, span, Ownership::Borrowed)),
                _ => None,
            };
            if let Some((source, span, mode)) = candidate
                && !later.contains(source)
                && let Some(binding) = self.bindings.get_mut(span)
            {
                binding.mode = mode;
            }
            visit_stmt(stmt, &mut |expr| {
                if let Expr::Ident(name, _) = expr {
                    later.insert(name.clone());
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unary_constructor_chains_can_forward_a_returned_binding() {
        let source = r#"
            fn either(take x: str, flag: bool) -> Result<str?, str> {
                let _ = map([1, 2], (i) => { return some(x) })
                if flag { return ok(some(x)) }
                return err(x)
            }
            fn explicit(x: str) -> str? { return some(clone(x)) }
            fn duplicate(x: str) -> [str]? { return some([x, x]) }
            fn item(xs: [str]) -> str? { return some(xs[0]) }
            fn bare(take x: str) -> str { return x }
        "#;
        let (module, errors) = crate::module::load_program("returns.ms", source);
        assert!(errors.is_empty(), "{errors:?}");
        let (_, errors, plan) = crate::checker::analyze(&module, false);
        assert!(errors.is_empty(), "{errors:?}");
        let returns = &plan[&module.modules[0].id].returned_payloads;
        let mut marked = Vec::new();
        for item in &module.modules[0].program.items {
            if let Item::Fn(f) = item {
                visit_block(f.body.as_ref().unwrap(), &mut |expr| {
                    if returns.contains(&expr.id()) {
                        marked.push(expr.span().line);
                    }
                });
            }
        }
        assert_eq!(marked, [4, 5]);
    }

    #[test]
    fn expression_identity_is_not_a_source_location() {
        let source = r#"fn f<T>(x: T) {
            let items = [none, some(x)]
            let sizes = [1, 2] |> map(_ + 1)
            print("{len(items)}:{get(sizes, 0) ?? 0}")
        }"#;
        let (module, errors) = crate::module::load_program("identity.ms", source);
        assert!(errors.is_empty(), "{errors:?}");
        let Item::Fn(f) = &module.modules[0].program.items[0] else {
            panic!("expected f");
        };
        let sites = |b: &Block| {
            let mut out = Vec::new();
            visit_block(b, &mut |e| out.push(e.site()));
            out
        };
        let body = f.body.as_ref().unwrap();
        let original = sites(body);
        assert_eq!(original, sites(&body.clone()));
        let mut ids = HashSet::new();
        let mut spans = HashSet::new();
        for s in &original {
            assert!(ids.insert(s.id));
            spans.insert(s.source);
        }
        assert!(
            ids.len() > spans.len(),
            "include synthesized nodes at a shared token"
        );
    }
}
