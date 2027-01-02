mod assertion;
mod generated;
mod inputs;
mod stats;

use crate::llvm::AssertionSite;
pub use assertion::{AssertionFailure, Comparison};
use generated::GeneratedTest;
pub use generated::{Counterexample, GeneratedReport};
pub use stats::{BudgetViolation, TestLimits, TestStats};

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::CompileOptions;
use crate::ast::{Item, TestDecl};
use crate::diagnostic::{Diagnostic, Span, json_escape};
use crate::lexer::{Lexer, TokenKind};
use crate::lml::TestContext;
use crate::parser::Parser;

#[derive(Clone, Debug, Default)]
pub struct TestOptions {
    pub compile: CompileOptions,
    pub stats: bool,
    pub limits: TestLimits,
    pub seed: Option<u64>,
    pub cases: Option<u32>,
    pub replay: Option<String>,
}

impl TestOptions {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.cases == Some(0) {
            return Err("`--cases` must be positive");
        }
        if self.replay.is_some() && (self.seed.is_some() || self.cases.is_some()) {
            return Err("`--replay` cannot be combined with `--seed` or `--cases`");
        }
        Ok(())
    }

    fn measure(&self) -> bool {
        self.stats || self.limits != TestLimits::default()
    }
}

#[derive(Debug, Clone)]
pub struct TestCaseResult {
    pub file: String,
    pub name: String,
    pub passed: bool,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub stats: Option<TestStats>,
    pub exceeded: Vec<BudgetViolation>,
    pub assertion: Option<AssertionFailure>,
    pub generated: Option<GeneratedReport>,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct TestRunReport {
    pub passed: usize,
    pub failed: usize,
    pub duration_ms: u64,
    pub results: Vec<TestCaseResult>,
    pub compile_errors: Vec<Diagnostic>,
}

impl TestRunReport {
    pub fn is_ok(&self) -> bool {
        self.failed == 0 && self.compile_errors.is_empty()
    }
}

pub fn discover_ms_files(path: &Path) -> Result<Vec<PathBuf>, String> {
    discover_ms_paths(&[path]).map_err(|(_, message)| message)
}

pub(crate) fn discover_ms_paths(
    paths: &[impl AsRef<Path>],
) -> Result<Vec<PathBuf>, (PathBuf, String)> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for path in paths {
        let root = path.as_ref();
        visit_ms_path(root, &mut seen, &mut files).map_err(|e| {
            (
                root.to_owned(),
                format!("failed to discover files in `{}`: {}", root.display(), e),
            )
        })?;
    }
    files.sort();
    Ok(files)
}

fn is_broken_symlink_error(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::NotFound {
        return true;
    }
    #[cfg(target_os = "linux")]
    if e.raw_os_error() == Some(40) {
        return true;
    }
    #[cfg(target_os = "macos")]
    if e.raw_os_error() == Some(62) {
        return true;
    }
    false
}

fn visit_ms_path(
    path: &Path,
    seen: &mut HashSet<PathBuf>,
    files: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    // Follow aliases once, keeping the first spelling for diagnostics and imports.
    let real = path.canonicalize()?;
    if !seen.insert(real) {
        return Ok(());
    }
    if path.is_file() {
        files.push(path.to_owned());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_cached_key(|e| e.file_name());
    for entry in entries {
        let p = entry.path();
        let kind = entry.file_type()?;
        let is_dir = if kind.is_symlink() {
            match fs::metadata(&p) {
                Ok(meta) => meta.is_dir(),
                // Skip dangling or cyclic symlinks discovered during directory traversal.
                Err(e) if is_broken_symlink_error(&e) => continue,
                Err(e) => return Err(e),
            }
        } else {
            kind.is_dir()
        };
        if is_dir {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(name, "target" | "build" | "node_modules" | "private")
                || name.starts_with('.')
            {
                continue;
            }
        } else if p.extension().is_none_or(|s| s != "ms") {
            continue;
        }
        visit_ms_path(&p, seen, files)?;
    }
    Ok(())
}

fn extract_tests(file: &str, src: &str, explicit: bool) -> Result<Vec<TestDecl>, Vec<Diagnostic>> {
    // Safe negative filter: `test` is a literal identifier in every valid header.
    if !explicit && !src.contains("test") {
        return Ok(Vec::new());
    }
    let (tokens, lex_diags) = Lexer::new(file, src).tokenize();
    if !explicit
        && !tokens
            .iter()
            .any(|t| matches!(&t.kind, TokenKind::Ident(s) if s == "test"))
    {
        return Ok(Vec::new());
    }
    if !lex_diags.is_empty() {
        return Err(lex_diags);
    }
    let (program, parse_diags) = Parser::new(file, tokens).parse_program();
    if !parse_diags.is_empty() {
        return Err(parse_diags);
    }
    let mut tests = Vec::new();
    for item in program.items {
        if let Item::Test(td) = item {
            tests.push(td);
        }
    }
    Ok(tests)
}

struct TestBinGuard(PathBuf);

impl Drop for TestBinGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn run_tests(path: &Path, filter: Option<&str>, opt_level: &str) -> TestRunReport {
    run_tests_with_options(path, filter, opt_level, CompileOptions::default())
}

pub fn run_tests_with_options(
    path: &Path,
    filter: Option<&str>,
    opt_level: &str,
    options: CompileOptions,
) -> TestRunReport {
    run_tests_configured(
        path,
        filter,
        opt_level,
        TestOptions {
            compile: options,
            ..Default::default()
        },
    )
}

pub fn run_tests_configured(
    path: &Path,
    filter: Option<&str>,
    opt_level: &str,
    options: TestOptions,
) -> TestRunReport {
    let total_start = Instant::now();
    let explicit_file = path.is_file();
    let files = match discover_ms_files(path) {
        Ok(f) => f,
        Err(msg) => {
            return TestRunReport {
                passed: 0,
                failed: 0,
                duration_ms: 0,
                results: Vec::new(),
                compile_errors: vec![Diagnostic::error(
                    "E300",
                    path.to_string_lossy(),
                    Span::new(1, 1, 0, 0),
                    msg,
                )],
            };
        }
    };

    let mut report = TestRunReport {
        passed: 0,
        failed: 0,
        duration_ms: 0,
        results: Vec::new(),
        compile_errors: Vec::new(),
    };

    if let Err(message) = options.validate() {
        report.compile_errors.push(Diagnostic::error(
            "E300",
            path.to_string_lossy(),
            Span::new(1, 1, 0, 0),
            message,
        ));
        return report;
    }

    for file_path in &files {
        let file_str = file_path.to_string_lossy().into_owned();
        let src = match fs::read_to_string(file_path) {
            Ok(s) => s,
            Err(e) => {
                report.compile_errors.push(Diagnostic::error(
                    "E300",
                    &file_str,
                    Span::new(1, 1, 0, 0),
                    format!("failed to read `{}`: {}", file_str, e),
                ));
                continue;
            }
        };

        let tests = match extract_tests(&file_str, &src, explicit_file) {
            Ok(tests) => tests,
            Err(diags) => {
                report.compile_errors.extend(diags);
                continue;
            }
        };

        let mut seen = HashMap::new();
        let mut selected_indices = Vec::new();
        for (index, test) in tests.into_iter().enumerate() {
            if filter.is_some_and(|f| !test.name.contains(f)) {
                continue;
            }
            let count = seen.entry(test.name.clone()).or_insert(0usize);
            let ordinal = *count;
            *count += 1;
            let generated = if test.params.is_empty() {
                if options.replay.is_some() {
                    continue;
                }
                None
            } else {
                let params = test
                    .params
                    .into_iter()
                    .map(inputs::Parameter::from_param)
                    .collect::<Vec<_>>();
                let prefix = inputs::replay_prefix(path, file_path, &test.name, ordinal, &params);
                let replay = if let Some(token) = &options.replay {
                    let Some(values) = inputs::decode(&prefix, &params, token) else {
                        continue;
                    };
                    Some(values)
                } else {
                    None
                };
                Some(GeneratedTest {
                    line: test.span.line,
                    params,
                    prefix,
                    replay,
                })
            };
            selected_indices.push((index, test.name, generated));
        }
        if selected_indices.is_empty() {
            continue;
        }

        let context = match TestContext::discover(file_path) {
            Ok(context) => context,
            Err(e) => {
                report.compile_errors.push(Diagnostic::error(
                    "E300",
                    &file_str,
                    Span::new(1, 1, 0, 0),
                    format!("failed to resolve file path: {e}"),
                ));
                continue;
            }
        };
        let mut sites = Vec::new();
        let (out, compiled_names) = options.compile.compile_tests_in(
            &file_str,
            &src,
            &context,
            options.measure(),
            Some(&mut sites),
        );
        if out.has_errors() {
            report.compile_errors.extend(out.diagnostics);
            continue;
        }
        let ir = out.llvm_ir.unwrap_or_default();
        let bin = match crate::lml::reserve_temp_binary("minst_test_bin") {
            Ok(path) => TestBinGuard(path),
            Err(msg) => {
                report.compile_errors.push(Diagnostic::error(
                    "E302",
                    &file_str,
                    Span::new(1, 1, 0, 0),
                    msg,
                ));
                continue;
            }
        };
        if let Err(msg) = context.build(&ir, &bin.0, opt_level) {
            report.compile_errors.push(Diagnostic::error(
                "E302",
                &file_str,
                Span::new(1, 1, 0, 0),
                format!("lml backend error: {}", msg),
            ));
            continue;
        }

        for (test_idx, name, generated) in selected_indices {
            let test_name = compiled_names.get(test_idx).cloned().unwrap_or(name);
            let invocation = Invocation {
                bin: &bin.0,
                index: test_idx,
                file: &file_str,
                name: &test_name,
                options: &options,
                sites: &sites,
            };
            let result = match generated {
                Some(generated) => generated.run(&invocation),
                None => invocation.execute(&[]),
            };
            if result.passed {
                report.passed += 1;
            } else {
                report.failed += 1;
            }
            report.results.push(result);
        }

        drop(bin);
    }

    if (options.limits != TestLimits::default() || options.replay.is_some())
        && report.results.is_empty()
        && report.compile_errors.is_empty()
    {
        report.compile_errors.push(Diagnostic::error(
            "E300",
            path.to_string_lossy(),
            Span::new(1, 1, 0, 0),
            if options.replay.is_some() {
                "invalid replay token or no matching generated test at this path"
            } else {
                "no tests matched the requested budget"
            },
        ));
    }
    report.duration_ms = total_start.elapsed().as_millis() as u64;
    report
}

// Each record is a single small pipe write. A worker can still write user
// output before, between or after the records while the process exits.
fn find_record<const N: usize>(
    bytes: &[u8],
    tag: u8,
) -> Option<(std::ops::Range<usize>, [u64; N])> {
    let mut begin = *b"\0minst: ";
    begin[7] = tag;
    let mut end = begin;
    end[7] = tag.to_ascii_lowercase();
    let size = (N + 2) * 8;
    let index = bytes
        .windows(size)
        .rposition(|b| b.starts_with(&begin) && b.ends_with(&end))?;
    let data = bytes[index + 8..index + size - 8].as_chunks::<8>().0;
    Some((
        index..index + size,
        std::array::from_fn(|i| u64::from_ne_bytes(data[i])),
    ))
}

struct Invocation<'a> {
    bin: &'a Path,
    index: usize,
    file: &'a str,
    name: &'a str,
    options: &'a TestOptions,
    sites: &'a [AssertionSite],
}

impl Invocation<'_> {
    fn execute(&self, inputs: &[i128]) -> TestCaseResult {
        let start = Instant::now();
        let options = self.options;
        let exec = Command::new(self.bin)
            .arg(self.index.to_string())
            .args(inputs.iter().map(|v| (*v as i64).to_string()))
            .output();
        let mut result = TestCaseResult {
            file: self.file.to_owned(),
            name: self.name.to_owned(),
            duration_ms: start.elapsed().as_millis() as u64,
            passed: false,
            stdout: String::new(),
            stderr: String::new(),
            stats: None,
            exceeded: Vec::new(),
            assertion: None,
            generated: None,
            exit_code: None,
        };
        match exec {
            Ok(mut output) => {
                if options.measure() {
                    result.stats = TestStats::take_record(&mut output.stderr);
                    if let Some(stats) = result.stats {
                        result.exceeded = stats.violations(options.limits);
                    } else if output.status.success() {
                        // An early exit must never silently satisfy a budget.
                        output
                            .stderr
                            .extend_from_slice(b"\nmissing test statistics\n");
                    }
                }
                result.exit_code = output.status.code();
                if result.exit_code == Some(1) {
                    result.assertion =
                        AssertionFailure::take_record(&mut output.stderr, self.sites);
                }
                result.passed = output.status.success()
                    && (!options.measure() || result.stats.is_some())
                    && result.exceeded.is_empty();
                result.stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                result.stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            }
            Err(e) => result.stderr = format!("failed to execute test binary: {e}"),
        }
        result
    }
}

pub fn format_report_text(report: &TestRunReport) -> String {
    let mut out = String::new();
    let total = report.results.len();
    out.push_str(&format!(
        "running {} test{}\n",
        total,
        if total == 1 { "" } else { "s" }
    ));
    for r in &report.results {
        let status = if r.passed { "ok" } else { "FAIL" };
        out.push_str(&format!(
            "test {} :: {} ... {} ({}ms)\n",
            r.file, r.name, status, r.duration_ms
        ));
        if let Some(generated) = &r.generated {
            generated.write_text(&mut out);
        }
        if let Some(assertion) = &r.assertion {
            assertion.write_text(&mut out);
        }
        if let Some(stats) = r.stats {
            stats.write_text(&mut out, &r.exceeded);
        }
        if !r.passed {
            for line in r.stderr.lines() {
                out.push_str("    ");
                out.push_str(line);
                out.push('\n');
            }
            if r.stderr.trim().is_empty() && !r.stdout.trim().is_empty() {
                for line in r.stdout.lines() {
                    out.push_str("    ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }
    let verdict = if report.is_ok() { "ok" } else { "FAILED" };
    out.push_str(&format!(
        "\ntest result: {}. {} passed; {} failed (total {}ms)\n",
        verdict, report.passed, report.failed, report.duration_ms
    ));
    out
}

pub fn format_report_json(report: &TestRunReport) -> String {
    let mut out = String::new();
    out.push_str("{\"ok\":");
    out.push_str(if report.is_ok() { "true" } else { "false" });
    out.push_str(&format!(
        ",\"passed\":{},\"failed\":{},\"duration_ms\":{},\"tests\":[",
        report.passed, report.failed, report.duration_ms
    ));
    for (i, r) in report.results.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"file\":{},\"name\":{},\"status\":{},\"duration_ms\":{},\"stdout\":{},\"stderr\":{}",
            json_escape(&r.file),
            json_escape(&r.name),
            if r.passed { "\"ok\"" } else { "\"fail\"" },
            r.duration_ms,
            json_escape(&r.stdout),
            json_escape(&r.stderr),
        ));
        if let Some(generated) = &r.generated {
            generated.write_json(&mut out);
        }
        if let Some(assertion) = &r.assertion {
            assertion.write_json(&mut out);
        }
        if let Some(stats) = r.stats {
            stats.write_json(&mut out, &r.exceeded);
        }
        out.push('}');
    }
    out.push_str("],\"diagnostics\":[");
    for (i, d) in report.compile_errors.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&d.to_json());
    }
    out.push_str("]}");
    out
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn discover_ms_files_skips_broken_symlinks_in_directory() {
        let dir =
            crate::output::create_temp_dir(&std::env::temp_dir(), "minst_broken_sym").unwrap();
        let good = dir.join("ok.ms");
        fs::write(&good, "fn main() {}\n").unwrap();
        let broken = dir.join("dangling.ms");
        std::os::unix::fs::symlink(dir.join("does_not_exist.ms"), &broken).unwrap();

        let files = discover_ms_files(&dir).expect("directory scan must tolerate broken symlink");
        assert_eq!(files, vec![good]);

        // Explicitly passing the broken symlink as the root path still reports an error.
        assert!(discover_ms_files(&broken).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
