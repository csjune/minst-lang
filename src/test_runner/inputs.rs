//! Deterministic scalar cases and a bounded, failure-preserving shrinker.
//! Values use i128 on the host so the entire signed and unsigned 64-bit
//! ranges can share comparison, formatting and minimization logic.
use crate::ast::{Param, TypeExpr};
use crate::numeric::int_bounds;
use std::fmt::Write;
use std::path::Path;

#[derive(Debug)]
pub(super) struct Parameter {
    pub name: String,
    pub ty: String,
    min: i128,
    max: i128,
}

impl Parameter {
    pub fn from_param(param: Param) -> Self {
        // Headers are collected before type checking. An unsupported header
        // can be selected for diagnostics but cannot reach execution.
        let ty = match param.ty {
            TypeExpr::Named { name, .. } => name,
            _ => String::new(),
        };
        let (min, max) = int_bounds(&ty).unwrap_or((0, 1));
        Self {
            name: param.name,
            ty,
            min,
            max,
        }
    }

    fn draw(&self, random: u64, iteration: u32, index: usize) -> i128 {
        let (lo, hi) = (self.min, self.max);
        let (low, high) = if index.is_multiple_of(2) {
            (lo, hi)
        } else {
            (hi, lo)
        };
        match iteration {
            1 => 0,
            2 => hi,
            3 => lo,
            4 => 1,
            5 if lo < 0 => -1,
            5 => hi - 1,
            6 => low,
            7 => high,
            n if n > 7 && n.is_multiple_of(2) => {
                let min = lo.max(-1024);
                min + i128::from(random) % (hi.min(1024) - min + 1)
            }
            _ => lo + i128::from(random) % (hi - lo + 1),
        }
    }

    pub fn display(&self, value: i128) -> String {
        if self.ty == "bool" {
            (value != 0).to_string()
        } else {
            value.to_string()
        }
    }
}

pub(super) struct Generator(pub u64);

impl Generator {
    pub fn draw(&mut self, params: &[Parameter], iteration: u32) -> Vec<i128> {
        // SplitMix64. A new stream per test makes filtering and file order
        // irrelevant. Draw even on boundary iterations for stable positions.
        params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
                let mut z = self.0;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
                p.draw(z ^ (z >> 31), iteration, i)
            })
            .collect()
    }
}

// Only consult discovered source files. Nothing in a replay token is used
// as a file path or command. Escaping keeps the token a single shell word.
fn encode(text: &str) -> String {
    let mut result = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() {
            result.push(b as char);
        } else {
            write!(result, "_{b:02x}").unwrap();
        }
    }
    result
}

pub(super) fn replay_prefix(
    root: &Path,
    file: &Path,
    name: &str,
    ordinal: usize,
    params: &[Parameter],
) -> String {
    let relative = if root == file {
        file.file_name().map(Path::new).unwrap_or(file)
    } else {
        file.strip_prefix(root).unwrap_or(file)
    };
    let location = relative
        .components()
        .map(|c| encode(&c.as_os_str().to_string_lossy()))
        .collect::<Vec<_>>()
        .join("-");
    let mut key = format!("v1.{location}.{}.{ordinal}", encode(name));
    for p in params {
        write!(key, ".{}-{}", encode(&p.name), encode(&p.ty)).unwrap();
    }
    key.push_str(".values.");
    key
}

pub(super) fn token(prefix: &str, values: &[i128]) -> String {
    format!(
        "{prefix}{}",
        values
            .iter()
            .map(i128::to_string)
            .collect::<Vec<_>>()
            .join(".")
    )
}

pub(super) fn decode(prefix: &str, params: &[Parameter], input: &str) -> Option<Vec<i128>> {
    let mut fields = input.strip_prefix(prefix)?.split('.');
    let values = params
        .iter()
        .map(|p| {
            let value = fields.next()?.parse::<i128>().ok()?;
            (p.min..=p.max).contains(&value).then_some(value)
        })
        .collect::<Option<Vec<_>>>()?;
    (fields.next().is_none() && token(prefix, &values) == input).then_some(values)
}

// Minimize magnitudes without crossing signed zero. Revisit earlier inputs
// after later ones change. Each accepted trial must reproduce the same failure.
pub(super) fn shrink(values: &mut [i128], mut fails: impl FnMut(&[i128]) -> bool) -> u32 {
    const LIMIT: u32 = 256;
    let mut attempts = 0;
    if values.iter().all(|v| *v == 0) {
        return 0;
    }
    let zeros = vec![0; values.len()];
    attempts += 1;
    if fails(&zeros) {
        values.fill(0);
        return attempts;
    }
    loop {
        let mut changed = false;
        for i in 0..values.len() {
            let current = values[i];
            if current == 0 {
                continue;
            }
            let sign = current.signum();
            let mut best = current.abs();
            let mut low = 0;
            while low < best && attempts < LIMIT {
                // Try zero and one first, then binary search for a boundary.
                let middle = if low <= 1 {
                    low
                } else {
                    low + (best - low) / 2
                };
                values[i] = sign * middle;
                attempts += 1;
                if fails(values) {
                    best = middle;
                } else {
                    low = middle + 1;
                }
            }
            values[i] = sign * best;
            changed |= values[i] != current;
            if attempts == LIMIT {
                return attempts;
            }
        }
        if !changed {
            return attempts;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_respects_signed_extremes_and_revisits_inputs() {
        let mut values = [i128::from(i64::MIN), i128::from(u64::MAX), 1];
        let attempts = shrink(&mut values, |v| v[0] <= -17 && v[1] >= 42 && v[2] > 0);
        assert_eq!(values, [-17, 42, 1]);
        assert!(attempts <= 256);
        let mut values = [9, 8];
        shrink(&mut values, |v| v[0] > v[1]);
        assert_eq!(values, [1, 0]);
        let mut values = [i128::from(u64::MAX); 12];
        assert_eq!(shrink(&mut values, |_| false), 256);
        assert_eq!(values, [i128::from(u64::MAX); 12]);
    }

    #[test]
    fn stable_scalar_streams_and_tokens_use_exact_values() {
        let names = [
            "i8", "u8", "i16", "u16", "i32", "u32", "isize", "usize", "i64", "u64", "bool",
        ];
        let params = names.map(|ty| {
            let (min, max) = int_bounds(ty).unwrap_or((0, 1));
            Parameter {
                name: format!("arg_{ty}"),
                ty: ty.into(),
                min,
                max,
            }
        });
        let prefix = replay_prefix(
            Path::new("src"),
            Path::new("src/tests/a.ms"),
            "unicode . 보통",
            0,
            &params,
        );
        let mut a = Generator(17);
        let mut b = Generator(17);
        for i in 0..500 {
            let inputs = a.draw(&params, i);
            assert_eq!(inputs, b.draw(&params, i));
            for (param, value) in params.iter().zip(&inputs) {
                assert!((param.min..=param.max).contains(value));
                if i == 2 {
                    assert_eq!(*value, param.max);
                }
                if i == 3 {
                    assert_eq!(*value, param.min);
                }
            }
            let replay = token(&prefix, &inputs);
            assert!(
                replay
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            );
            assert_eq!(decode(&prefix, &params, &replay), Some(inputs));
            assert!(decode(&prefix, &params, &format!("{replay}.0")).is_none());
        }
        for invalid in ["-129", "128", "0.0", "+0", "01", "-0", "abc"] {
            assert!(decode("v1.", &params[..1], &format!("v1.{invalid}")).is_none());
        }
    }
}
