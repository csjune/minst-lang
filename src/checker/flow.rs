//! Which paths can reach the next statement or the enclosing loop?
//! Returns and non-terminating paths reach none of these destinations.
use crate::ast::*;

/// Whether evaluation reaches the right operand after the left succeeds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Evaluation {
    Always,
    Conditional,
    Never,
}

impl Evaluation {
    pub(super) fn binary(op: BinaryOp, left: &Expr) -> Self {
        match (op, left) {
            (BinaryOp::And, Expr::Bool(true, _)) | (BinaryOp::Or, Expr::Bool(false, _)) => {
                Self::Always
            }
            (BinaryOp::And | BinaryOp::Or, Expr::Bool(..)) => Self::Never,
            (BinaryOp::And | BinaryOp::Or, _) => Self::Conditional,
            _ => Self::Always,
        }
    }

    pub(super) fn optional(input: &Expr, on_some: bool) -> Self {
        match input {
            Expr::SomeExpr(..) if on_some => Self::Always,
            Expr::NoneLit(_) if !on_some => Self::Always,
            Expr::SomeExpr(..) | Expr::NoneLit(_) => Self::Never,
            _ => Self::Conditional,
        }
    }

    fn flow(self, rhs: &Expr) -> Flow {
        match self {
            Self::Always => expression(rhs),
            Self::Conditional => Flow::NEXT.or(expression(rhs)),
            Self::Never => Flow::NEXT,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Flow {
    next: bool,
    breaks: bool,
    continues: bool,
}

impl Flow {
    const NEXT: Self = Self {
        next: true,
        breaks: false,
        continues: false,
    };

    fn or(self, other: Self) -> Self {
        Self {
            next: self.next || other.next,
            breaks: self.breaks || other.breaks,
            continues: self.continues || other.continues,
        }
    }

    fn then(self, other: Self) -> Self {
        if self.next {
            Self {
                next: false,
                ..self
            }
            .or(other)
        } else {
            self
        }
    }
}

pub(crate) fn block_always_diverges(body: &Block) -> bool {
    !block(body).next
}

pub(super) fn can_repeat(body: &Block) -> bool {
    let exits = block(body);
    exits.next || exits.continues
}

fn block(body: &Block) -> Flow {
    let mut flow = Flow::NEXT;
    for stmt in &body.stmts {
        if !flow.next {
            break;
        }
        flow = flow.then(statement(stmt));
    }
    flow
}

fn statement(stmt: &Stmt) -> Flow {
    match stmt {
        Stmt::Break(_) => Flow {
            breaks: true,
            ..Flow::default()
        },
        Stmt::Continue(_) => Flow {
            continues: true,
            ..Flow::default()
        },
        Stmt::Return { value, .. } => Flow {
            next: false,
            ..value.as_ref().map(expression).unwrap_or_default()
        },
        Stmt::Let { value, .. } | Stmt::Assert { cond: value, .. } | Stmt::Expr(value, _) => {
            expression(value)
        }
        Stmt::LetElse {
            value, otherwise, ..
        } => expression(value).then(Flow::NEXT.or(block(otherwise))),
        Stmt::Assign { target, value, .. } => expression(target).then(expression(value)),
        Stmt::If {
            cond,
            then_block,
            else_branch,
            ..
        } => {
            let other = match else_branch {
                Some(ElseBranch::Block(b)) => block(b),
                Some(ElseBranch::If(s)) => statement(s),
                None => Flow::NEXT,
            };
            expression(cond).then(block(then_block).or(other))
        }
        Stmt::Match { expr, arms, .. } => matching(expr, arms),
        // A nested loop consumes its own breaks and continues. Its header
        // runs before entering that loop and can still leave the outer loop.
        Stmt::Loop { body, .. }
        | Stmt::While {
            cond: Expr::Bool(true, _),
            body,
            ..
        } => Flow {
            next: block(body).breaks,
            ..Flow::default()
        },
        Stmt::While { cond, .. } | Stmt::For { iter: cond, .. } => expression(cond),
    }
}

fn matching(expr: &Expr, arms: &[MatchArm]) -> Flow {
    let mut arms_flow = if arms.is_empty() {
        Flow::NEXT
    } else {
        Flow::default()
    };
    for arm in arms {
        arms_flow = arms_flow.or(match &arm.body {
            MatchBody::Block(b) => block(b),
            MatchBody::Expr(e) => expression(e),
        });
    }
    expression(expr).then(arms_flow)
}

fn sequence<'a>(items: impl IntoIterator<Item = &'a Expr>) -> Flow {
    items
        .into_iter()
        .fold(Flow::NEXT, |flow, e| flow.then(expression(e)))
}

fn expression(expr: &Expr) -> Flow {
    match expr {
        Expr::MatchExpr { expr, arms, .. } => matching(expr, arms),
        Expr::Str(parts, _) => sequence(parts.iter().filter_map(|part| match part {
            StrPart::Expr(e) => Some(e),
            StrPart::Literal(_) => None,
        })),
        Expr::List(items, _) => sequence(items),
        Expr::StructLit { base, fields, .. } => sequence(
            base.as_deref()
                .into_iter()
                .chain(fields.iter().map(|(_, e, _)| e)),
        ),
        Expr::Call { callee, args, .. } => {
            sequence(std::iter::once(callee.as_ref()).chain(args.iter().map(|arg| &arg.expr)))
        }
        Expr::Member { object: e, .. }
        | Expr::Unary { expr: e, .. }
        | Expr::Cast { expr: e, .. }
        | Expr::TypeApp { expr: e, .. }
        | Expr::SomeExpr(e, _)
        | Expr::OkExpr(e, _)
        | Expr::ErrExpr(e, _)
        | Expr::Try(e, _) => expression(e),
        Expr::Binary {
            op, left, right, ..
        } => expression(left).then(Evaluation::binary(*op, left).flow(right)),
        Expr::Chain(input, access, _) => {
            expression(input).then(Evaluation::optional(input, true).flow(access))
        }
        Expr::Fallback { input, default, .. } => {
            expression(input).then(Evaluation::optional(input, false).flow(default))
        }
        Expr::Range {
            start: a, end: b, ..
        }
        | Expr::Index {
            object: a,
            index: b,
            ..
        } => expression(a).then(expression(b)),
        // A callback has its own control-flow targets.
        Expr::Lambda { .. }
        | Expr::Ident(..)
        | Expr::Int(..)
        | Expr::Float(..)
        | Expr::Bool(..)
        | Expr::Char(..)
        | Expr::NoneLit(..)
        | Expr::UnitLit(..) => Flow::NEXT,
    }
}
