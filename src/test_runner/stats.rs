//! Per-process totals. The child writes a fixed-size record after the user's
//! stderr. Decode bytes before converting any output to UTF-8.
use std::fmt::Write;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Metrics<T> {
    pub allocations: T,
    pub allocated_bytes: T,
    pub copies: T,
    pub copied_bytes: T,
}

pub type TestStats = Metrics<u64>;
pub type TestLimits = Metrics<Option<u64>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetViolation {
    pub metric: &'static str,
    pub actual: u64,
    pub limit: u64,
}

impl TestStats {
    pub(super) fn take_record(stderr: &mut Vec<u8>) -> Option<Self> {
        let (record, [allocations, allocated_bytes, copies, copied_bytes]) =
            super::find_record(stderr, b'C')?;
        stderr.drain(record);
        Some(Self {
            allocations,
            allocated_bytes,
            copies,
            copied_bytes,
        })
    }

    pub(super) fn violations(self, limits: TestLimits) -> Vec<BudgetViolation> {
        [
            ("allocations", self.allocations, limits.allocations),
            (
                "allocated_bytes",
                self.allocated_bytes,
                limits.allocated_bytes,
            ),
            ("copies", self.copies, limits.copies),
            ("copied_bytes", self.copied_bytes, limits.copied_bytes),
        ]
        .into_iter()
        .filter_map(|(metric, actual, limit)| {
            let limit = limit?;
            (actual > limit).then_some(BudgetViolation {
                metric,
                actual,
                limit,
            })
        })
        .collect()
    }

    pub(super) fn write_json(self, out: &mut String, violations: &[BudgetViolation]) {
        write!(out, ",\"stats\":{{\"allocations\":{},\"allocated_bytes\":{},\"copies\":{},\"copied_bytes\":{}}},\"exceeded\":[",
            self.allocations, self.allocated_bytes, self.copies, self.copied_bytes).unwrap();
        for (i, v) in violations.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write!(
                out,
                "{{\"metric\":\"{}\",\"actual\":{},\"limit\":{}}}",
                v.metric, v.actual, v.limit
            )
            .unwrap();
        }
        out.push(']');
    }

    pub(super) fn write_text(self, out: &mut String, violations: &[BudgetViolation]) {
        writeln!(
            out,
            "    allocations {} ({} bytes), copies {} ({} bytes)",
            self.allocations, self.allocated_bytes, self.copies, self.copied_bytes
        )
        .unwrap();
        for v in violations {
            writeln!(
                out,
                "    {} exceeded limit ({} > {})",
                v.metric, v.actual, v.limit
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consume_complete_records_and_keep_interleaved_user_output() {
        let user = b"hello\xff\0minst:C";
        let mut bytes = user.to_vec();
        bytes.extend_from_slice(b"\0minst:C");
        for n in [10u64, 40, 0, u64::MAX] {
            bytes.extend_from_slice(&n.to_ne_bytes());
        }
        bytes.extend_from_slice(b"\0minst:c");
        let mut truncated = bytes[..bytes.len() - 1].to_vec();
        assert_eq!(TestStats::take_record(&mut truncated), None);
        assert_eq!(truncated, bytes[..bytes.len() - 1]);
        bytes.extend_from_slice(b"more output");
        let stats = TestStats::take_record(&mut bytes).unwrap();
        assert_eq!(bytes, [user.as_slice(), b"more output"].concat());
        assert_eq!(stats.allocated_bytes, 40);
        assert_eq!(stats.copied_bytes, u64::MAX);
        let limits = TestLimits {
            allocations: Some(10),
            allocated_bytes: Some(39),
            copies: Some(0),
            copied_bytes: None,
        };
        assert_eq!(
            stats.violations(limits),
            [BudgetViolation {
                metric: "allocated_bytes",
                actual: 40,
                limit: 39
            }]
        );
    }
}
