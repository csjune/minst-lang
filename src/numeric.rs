//! Source spelling is kept by the formatter; integer tokens use decimal values
//! so patterns, constant evaluation and LLVM all see the same number.
use crate::ast::{Expr, TypeExpr, UnaryOp};

pub(crate) fn number_len(src: &[u8]) -> usize {
    let prefixed = matches!(src, [b'0', b'x' | b'X' | b'b' | b'B', ..]);
    let mut i = 0;
    if !prefixed {
        let digits = |i: &mut usize| {
            while matches!(src.get(*i), Some(b'0'..=b'9' | b'_')) {
                *i += 1;
            }
        };
        digits(&mut i);
        if src.get(i) == Some(&b'.') && src.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            digits(&mut i);
        }
        if matches!(src.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(src.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
        }
    }
    while src
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        i += 1;
    }
    i
}

pub(crate) fn parse_number(raw: &str) -> Option<(bool, String)> {
    let (base, digits) = match raw.as_bytes() {
        [b'0', b'x' | b'X', ..] => (16, &raw[2..]),
        [b'0', b'b' | b'B', ..] => (2, &raw[2..]),
        _ => (10, raw),
    };
    let bytes = digits.as_bytes();
    let digit = |b: &u8| (*b as char).is_digit(base);
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'_' && (i == 0 || !digit(&bytes[i - 1]) || !bytes.get(i + 1).is_some_and(digit)) {
            return None;
        }
    }
    let clean = digits.replace('_', "");
    if base == 10 && clean.contains(['.', 'e', 'E']) {
        let value = clean.parse::<f64>().ok()?;
        return value.is_finite().then_some((true, clean));
    }
    u64::from_str_radix(&clean, base)
        .ok()
        .map(|v| (false, v.to_string()))
}

pub(crate) fn int_bounds(name: &str) -> Option<(i128, i128)> {
    let bits = match name {
        "i8" | "u8" => 8,
        "i16" | "u16" => 16,
        "i32" | "u32" => 32,
        "i64" | "u64" | "isize" | "usize" => 64,
        _ => return None,
    };
    let signed = name.starts_with('i');
    let end = 1i128 << (bits - i32::from(signed));
    Some((if signed { -end } else { 0 }, end - 1))
}

pub(crate) fn integer_literal(e: &Expr) -> bool {
    matches!(e, Expr::Int(..))
        || matches!(e, Expr::Unary { op: UnaryOp::Neg, expr, .. } if matches!(**expr, Expr::Int(..)))
}

// After checking an integer expression, a non-concrete type is an Integer
// parameter. Its literals must fit all possible specializations, i8 and u8
// included. An explicit cast remains the way to request truncation.
pub(crate) fn contextual_int_bounds(name: &str) -> (i128, i128) {
    int_bounds(name).unwrap_or((0, i128::from(i8::MAX)))
}

pub(crate) fn integer_range_error(s: &str, neg: bool, name: &str) -> Option<String> {
    let (lo, hi) = contextual_int_bounds(name);
    let v = s.parse::<i128>().ok()? * if neg { -1 } else { 1 };
    (!(lo..=hi).contains(&v)).then(|| format!("integer literal `{v}` is out of range for `{name}`"))
}

pub(crate) fn literal_range_error(expr: &Expr, ty: Option<&TypeExpr>) -> Option<String> {
    let (value, neg) = match expr {
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => (expr.as_ref(), true),
        _ => (expr, false),
    };
    let name = match ty {
        Some(TypeExpr::Named { name, .. }) => name.as_str(),
        _ => "i32",
    };
    match value {
        Expr::Int(s, _) => return integer_range_error(s, neg, name),
        Expr::Float(s, _) if name == "f32" && !s.parse::<f32>().ok()?.is_finite() => {
            return Some("float literal is out of range for `f32`".into());
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_parameters_use_the_intersection_of_all_widths() {
        for (value, neg, valid) in [
            ("0", true, true),
            ("1", true, false),
            ("127", false, true),
            ("128", false, false),
        ] {
            assert_eq!(integer_range_error(value, neg, "T").is_none(), valid);
        }
        assert!(integer_range_error("128", false, "u8").is_none());
        assert!(integer_range_error("128", true, "i8").is_none());
    }

    #[test]
    fn spellings_and_boundaries() {
        for raw in [
            "0x",
            "0b12",
            "0x_1",
            "3__0",
            "1_",
            "1e-",
            "1e_2",
            "1e999",
            "18446744073709551616",
        ] {
            assert!(parse_number(raw).is_none(), "{raw}");
        }
        for raw in ["0xff", "0B1111_1111", "2_55"] {
            assert_eq!(parse_number(raw), Some((false, "255".into())));
        }
        assert_eq!(number_len(b"1.25e-3+4"), 7);
        assert_eq!(number_len(b"0xfe-2"), 4);
        assert_eq!(number_len(b"1..3"), 1);
        assert_eq!(int_bounds("i8"), Some((-128, 127)));
    }
}
