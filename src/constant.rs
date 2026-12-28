//! Fold the restricted grammar of module constants to typed literal AST nodes.
//! No general expressions or source-level names reach codegen as initializers.
use crate::ast::*;
use crate::numeric::int_bounds;

pub(crate) fn fold(ty: &TypeExpr, expr: &Expr) -> Result<Expr, &'static str> {
    let TypeExpr::Named { name, args, .. } = ty else {
        return Err("expected a scalar or str constant");
    };
    if !args.is_empty() {
        return Err("constants cannot have generic types");
    }
    let span = expr.site();
    match (name.as_str(), expr) {
        ("bool", Expr::Bool(..)) | ("char", Expr::Char(..)) => Ok(expr.clone()),
        ("str", Expr::Str(parts, _)) if parts.iter().all(|p| matches!(p, StrPart::Literal(_))) => {
            Ok(expr.clone())
        }
        ("f32" | "f64", _) => Ok(Expr::Float(float(expr, name == "f32")?.to_string(), span)),
        _ if int_bounds(name).is_some() => Ok(Expr::Int(
            integer(expr, int_bounds(name).unwrap())?.to_string(),
            span,
        )),
        _ => Err("expected a literal matching the declared scalar or str type"),
    }
}

// Evaluate only side-effect-free literal arithmetic. Values outside that
// grammar, including names and casts, use the runtime divisor check.
pub(crate) fn integer_zero(ty: &TypeExpr, expr: &Expr) -> bool {
    matches!(ty, TypeExpr::Named { name, .. }
        if !matches!(name.as_str(), "f32" | "f64")
            && integer(expr, crate::numeric::contextual_int_bounds(name)) == Ok(0))
}

pub(crate) fn size(expr: &Expr) -> Option<u64> {
    integer(expr, (0, u64::MAX as i128)).ok().map(|n| n as u64)
}

fn integer(expr: &Expr, bounds: (i128, i128)) -> Result<i128, &'static str> {
    use BinaryOp::*;
    let eval = |e| integer(e, bounds);
    let value = match expr {
        Expr::Int(s, _) => s.parse().ok(),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => match expr.as_ref() {
            // The magnitude of the signed minimum need not fit its type.
            Expr::Int(s, _) => s.parse::<i128>().ok().and_then(i128::checked_neg),
            e => eval(e)?.checked_neg(),
        },
        Expr::Binary {
            left, op, right, ..
        } => {
            let (a, b) = (eval(left)?, eval(right)?);
            match op {
                Add => a.checked_add(b),
                Sub => a.checked_sub(b),
                Mul => a.checked_mul(b),
                Div | Mod if b == 0 => return Err("division by zero in constant"),
                Div => a.checked_div(b),
                Mod => a.checked_rem(b),
                _ => return Err("expected arithmetic (+, -, *, /, %) in integer constant"),
            }
        }
        _ => return Err("expected integer literals and arithmetic in constant"),
    };
    value
        .filter(|v| (bounds.0..=bounds.1).contains(v))
        .ok_or("integer overflow in constant")
}

fn float(expr: &Expr, single: bool) -> Result<f64, &'static str> {
    use BinaryOp::*;
    let eval = |e| float(e, single);
    let value = match expr {
        Expr::Float(s, _) if single => s.parse::<f32>().map_err(|_| "invalid f32")? as f64,
        Expr::Float(s, _) => s.parse::<f64>().map_err(|_| "invalid f64")?,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => -eval(expr)?,
        Expr::Binary {
            op, left, right, ..
        } => {
            let (a, b) = (eval(left)?, eval(right)?);
            match op {
                Add => a + b,
                Sub => a - b,
                Mul => a * b,
                Div => a / b,
                Mod => a % b,
                _ => return Err("expected arithmetic in float constant"),
            }
        }
        _ => return Err("expected float literals and arithmetic in constant"),
    };
    let rounded = if single { (value as f32) as f64 } else { value };
    rounded
        .is_finite()
        .then_some(rounded)
        .ok_or("non-finite float constant")
}
