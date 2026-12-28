//! Decode only the record appended by the test harness. Match the site ID
//! across trials so shrinking cannot turn one broken assertion into another.
use super::json_escape;
use crate::llvm::{AssertionSite, IrType};
use std::fmt::Write;

#[derive(Debug, Clone)]
pub struct AssertionFailure {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub comparison: Option<Comparison>,
    pub(super) site: usize,
}

#[derive(Debug, Clone)]
pub struct Comparison {
    pub operator: &'static str,
    pub ty: &'static str,
    pub left: String,
    pub right: String,
}

impl AssertionFailure {
    pub(super) fn take_record(stderr: &mut Vec<u8>, sites: &[AssertionSite]) -> Option<Self> {
        let (record, [id, left, right]) = super::find_record(stderr, b'A')?;
        let site = usize::try_from(id).ok()?;
        let info = sites.get(site)?;
        let comparison = info.comparison.as_ref().and_then(|(operator, ty)| {
            let name = match ty {
                IrType::Bool => "bool",
                IrType::Int(k) => k.mangle(),
                _ => return None,
            };
            let show = |word: u64| match ty {
                IrType::Bool => (word != 0).to_string(),
                IrType::Int(k) if k.is_signed() => {
                    let shift = 64 - k.bits();
                    (((word << shift) as i64) >> shift).to_string()
                }
                _ => word.to_string(),
            };
            Some(Comparison {
                operator,
                ty: name,
                left: show(left),
                right: show(right),
            })
        });
        stderr.drain(record);
        Some(Self {
            site,
            file: info.file.clone(),
            line: info.span.line,
            column: info.span.col,
            comparison,
        })
    }

    pub(super) fn write_json(&self, out: &mut String) {
        write!(
            out,
            ",\"assertion\":{{\"file\":{},\"line\":{},\"column\":{}",
            json_escape(&self.file),
            self.line,
            self.column
        )
        .unwrap();
        if let Some(c) = &self.comparison {
            write!(
                out,
                ",\"comparison\":{{\"type\":\"{}\",\"operator\":\"{}\",\"left\":{},\"right\":{}}}",
                c.ty, c.operator, c.left, c.right
            )
            .unwrap();
        }
        out.push('}');
    }

    pub(super) fn write_text(&self, out: &mut String) {
        write!(out, "    {}:{}:{}", self.file, self.line, self.column).unwrap();
        if let Some(c) = &self.comparison {
            write!(out, "  {} {} {} ({})", c.left, c.operator, c.right, c.ty).unwrap();
        }
        out.push('\n');
    }
}
