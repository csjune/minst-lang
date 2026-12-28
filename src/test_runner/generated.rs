use super::inputs::{self, Generator, Parameter};
use super::{Invocation, TestCaseResult, TestStats, json_escape};
use std::fmt::Write;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct GeneratedReport {
    pub seed: Option<u64>,
    pub cases: u32,
    pub replayed: bool,
    pub failure: Option<Counterexample>,
}

#[derive(Debug, Clone)]
pub struct Counterexample {
    pub line: usize,
    pub original: Vec<(String, String)>,
    pub inputs: Vec<(String, String)>,
    pub replay: String,
    pub shrink_attempts: u32,
    pub stable: bool,
}

pub(super) struct GeneratedTest {
    pub line: usize,
    pub params: Vec<Parameter>,
    pub prefix: String,
    pub replay: Option<Vec<i128>>,
}

impl GeneratedTest {
    pub fn run(self, invocation: &Invocation<'_>) -> TestCaseResult {
        let start = Instant::now();
        let replayed = self.replay.is_some();
        let count = if replayed {
            1
        } else {
            invocation.options.cases.unwrap_or(64)
        };
        let seed = invocation.options.seed.unwrap_or(0);
        let mut rng = Generator(seed);
        let mut generated = GeneratedReport {
            seed: (!replayed).then_some(seed),
            cases: 0,
            replayed,
            failure: None,
        };
        let mut result = None;
        for i in 0..count {
            let inputs = self
                .replay
                .clone()
                .unwrap_or_else(|| rng.draw(&self.params, i));
            let trial = invocation.execute(&inputs);
            generated.cases += 1;
            if !trial.passed {
                let (failed, example) = self.minimize(invocation, trial, inputs);
                result = Some(failed);
                generated.failure = Some(example);
                break;
            }
            if let Some(previous) = &mut result {
                previous.stdout.push_str(&trial.stdout);
                previous.stderr.push_str(&trial.stderr);
                if let (Some(a), Some(b)) = (&mut previous.stats, trial.stats) {
                    a.include_peak(b);
                }
            } else {
                result = Some(trial);
            }
        }
        let mut result = result.expect("positive trial count");
        result.duration_ms = start.elapsed().as_millis() as u64;
        result.generated = Some(generated);
        result
    }

    fn named(&self, inputs: &[i128]) -> Vec<(String, String)> {
        self.params
            .iter()
            .zip(inputs)
            .map(|(p, v)| (p.name.clone(), p.display(*v)))
            .collect()
    }

    fn minimize(
        &self,
        invocation: &Invocation<'_>,
        mut trial: TestCaseResult,
        original: Vec<i128>,
    ) -> (TestCaseResult, Counterexample) {
        let mut values = original.clone();
        let mut stable = true;
        let mut attempts = 0;
        if self.replay.is_none() && trial.exit_code.is_some() {
            stable = trial.same_failure(&invocation.execute(&original));
            if stable {
                attempts =
                    inputs::shrink(&mut values, |v| trial.same_failure(&invocation.execute(v)));
                if original != values {
                    let final_trial = invocation.execute(&values);
                    stable = trial.same_failure(&final_trial);
                    if stable {
                        trial = final_trial;
                    } else {
                        values.clone_from(&original);
                    }
                }
            }
        }
        let example = Counterexample {
            line: self.line,
            original: self.named(&original),
            inputs: self.named(&values),
            replay: inputs::token(&self.prefix, &values),
            shrink_attempts: attempts,
            stable,
        };
        (trial, example)
    }
}

impl TestCaseResult {
    fn same_failure(&self, other: &Self) -> bool {
        if other.passed || self.exit_code != other.exit_code {
            return false;
        }
        match (&self.assertion, &other.assertion) {
            (Some(a), Some(b)) => a.site == b.site,
            (None, None) if self.exit_code == Some(0) => self
                .exceeded
                .first()
                .is_some_and(|v| other.exceeded.iter().any(|w| v.metric == w.metric)),
            (None, None) => self.stderr == other.stderr,
            _ => false,
        }
    }
}

impl TestStats {
    fn include_peak(&mut self, other: Self) {
        self.allocations = self.allocations.max(other.allocations);
        self.allocated_bytes = self.allocated_bytes.max(other.allocated_bytes);
        self.copies = self.copies.max(other.copies);
        self.copied_bytes = self.copied_bytes.max(other.copied_bytes);
    }
}

fn values(values: &[(String, String)], json: bool) -> String {
    values
        .iter()
        .map(|(k, v)| {
            if json {
                format!("{}:{v}", json_escape(k))
            } else {
                format!("{k}={v}")
            }
        })
        .collect::<Vec<_>>()
        .join(if json { "," } else { ", " })
}

impl GeneratedReport {
    pub(super) fn write_json(&self, out: &mut String) {
        write!(
            out,
            ",\"generated\":{{\"cases\":{},\"replayed\":{}",
            self.cases, self.replayed
        )
        .unwrap();
        if let Some(seed) = self.seed {
            write!(out, ",\"seed\":{seed}").unwrap();
        }
        if let Some(f) = &self.failure {
            write!(out, ",\"line\":{},\"iteration\":{},\"original\":{{{}}},\"inputs\":{{{}}},\"shrink_attempts\":{},\"stable\":{},\"replay\":{}",
                f.line, self.cases, values(&f.original,true), values(&f.inputs,true), f.shrink_attempts, f.stable, json_escape(&f.replay)).unwrap();
        }
        out.push('}');
    }

    pub(super) fn write_text(&self, out: &mut String) {
        if let Some(seed) = self.seed {
            writeln!(out, "    cases {}  seed {seed}", self.cases).unwrap();
        } else {
            out.push_str("    replayed 1 case\n");
        }
        if let Some(f) = &self.failure {
            writeln!(
                out,
                "    test line {}  iteration {}  {}",
                f.line,
                self.cases,
                values(&f.original, false)
            )
            .unwrap();
            if f.original != f.inputs {
                writeln!(out, "    reduced to {}", values(&f.inputs, false)).unwrap();
            }
            if !f.stable {
                out.push_str("    inconsistent failure, kept the first input\n");
            }
            writeln!(out, "    --replay {}", f.replay).unwrap();
        }
    }
}
