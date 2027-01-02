use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use minst::diagnostic::{
    Diagnostic, Span, format_diagnostics_json, format_diagnostics_text_with_sources,
};
use minst::{AI_SPEC, CompileOptions, STD_SPEC, check_source};

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Json,
}

const OPT_FLAGS: &[&str] = &["-O0", "-O1", "-O2", "-O3", "-Oz"];

// A consumer can finish early (for example, `minst emit | head`). Keep the
// command status in that case. A failed write to a file is a real failure.
fn write_stdout(status: ExitCode, text: impl std::fmt::Display) -> ExitCode {
    let mut out = io::stdout().lock();
    match write!(out, "{text}").and_then(|()| out.flush()) {
        Ok(()) => status,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => status,
        Err(e) => {
            message(format_args!("error: failed to write stdout: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn message(text: impl std::fmt::Display) {
    // Failure of the diagnostic stream must not hide the original exit code.
    let _ = writeln!(io::stderr().lock(), "{text}");
}

fn parse_format(value: Option<&String>) -> Option<OutputFormat> {
    match value.map(String::as_str) {
        Some("json") => Some(OutputFormat::Json),
        Some("text") => Some(OutputFormat::Text),
        _ => {
            message("error: expected `text` or `json` after `--format`");
            None
        }
    }
}

fn help() -> ExitCode {
    print_usage();
    ExitCode::SUCCESS
}

fn print_usage() {
    message(format_args!(
        "minst v{version} — minimal, safe, AI-agent-friendly native language (LLVM 23 + lml Zero-CRT)\n\n\
         Usage:\n\
         \x20 minst init  <name> [dir]\n\
         \x20 minst check [file.ms] [--format text|json]\n\
         \x20 minst lint  [file.ms] [--format text|json]\n\
         \x20 minst emit  [file.ms] [-o out.ll] [--memory-check] [--format text|json]\n\
         \x20 minst build [file.ms] [-o bin] [--memory-check] [-O0|-O1|-O2|-O3|-Oz] [--target <t>] [--format text|json]\n\
         \x20 minst run   [file.ms] [--memory-check] [-O0|-O1|-O2|-O3|-Oz] [--target <t>] [--format text|json] [-- args...]\n\
         \x20 minst test  [path] [--filter <substr>] [--memory-check] [-O0|-O1|-O2|-O3|-Oz] [--format text|json]\n\
         \x20             [--seed N] [--cases N] or [--replay TOKEN]\n\
         \x20             [--stats] [--max-allocations N] [--max-allocated-bytes N] [--max-copies N] [--max-copied-bytes N]\n\
         \x20 minst fmt   [path...] [--check] [--format text|json]\n\
         \x20 minst lsp\n\
         \x20 minst spec  [std]",
        version = env!("CARGO_PKG_VERSION")
    ));
}

fn main() -> ExitCode {
    let mut program_args = env::args_os().skip(1);
    let mut args = Vec::<String>::new();
    for arg in program_args.by_ref() {
        // Let the native program decode its own arguments, including non-UTF-8.
        if arg == "--" && args.first().is_some_and(|cmd| cmd == "run") {
            break;
        }
        let Ok(arg) = arg.into_string() else {
            message("error: compiler arguments must be valid UTF-8");
            return ExitCode::from(2);
        };
        args.push(arg);
    }
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        return help();
    }

    let cmd = args[0].as_str();
    if matches!(cmd, "init" | "spec" | "lsp")
        && args[1..]
            .iter()
            .any(|s| matches!(s.as_str(), "--help" | "-h"))
    {
        return help();
    }
    if (matches!(cmd, "--version" | "-V" | "lsp") && args.len() > 1)
        || (cmd == "spec" && args.len() > 2)
    {
        message(format_args!("error: unexpected argument for `minst {cmd}`"));
        return ExitCode::from(2);
    }
    if matches!(cmd, "--version" | "-V") {
        return write_stdout(
            ExitCode::SUCCESS,
            concat!("minst ", env!("CARGO_PKG_VERSION"), "\n"),
        );
    }
    if cmd == "lsp" {
        return match minst::lsp::run_stdio_server() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                message(format_args!("error: lsp server failed: {}", e));
                ExitCode::FAILURE
            }
        };
    }

    if cmd == "spec" {
        let spec = match args.get(1).map(String::as_str) {
            None => AI_SPEC,
            Some("std") => STD_SPEC,
            Some(other) => {
                message(format_args!(
                    "error: unknown spec topic `{}` (expected none or `std`)",
                    other
                ));
                return ExitCode::from(2);
            }
        };
        return write_stdout(ExitCode::SUCCESS, spec);
    }

    if cmd == "init" {
        let Some(name) = args.get(1) else {
            message("error: expected project name after `minst init`");
            return ExitCode::from(2);
        };
        if args.len() > 3 {
            message(
                "error: expected only a project name and optional directory after `minst init`",
            );
            return ExitCode::from(2);
        }
        let dir = args
            .get(2)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(name));
        return match minst::lml::init_project(&dir, name) {
            Ok(()) => write_stdout(
                ExitCode::SUCCESS,
                format_args!(
                    "Initialized minst + lml Zero-CRT project `{name}` in `{}`\n",
                    dir.display()
                ),
            ),
            Err(e) => {
                message(format_args!("error: {}", e));
                ExitCode::FAILURE
            }
        };
    }

    if cmd == "test" {
        return handle_test_cmd(&args[1..]);
    }

    if cmd == "fmt" {
        return handle_fmt_cmd(&args[1..]);
    }

    if !matches!(cmd, "check" | "lint" | "emit" | "build" | "run") {
        message(format_args!("error: unknown command `{cmd}`"));
        print_usage();
        return ExitCode::from(2);
    }

    let mut file: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut target: Option<String> = None;
    let mut format = OutputFormat::Text;
    let mut options = CompileOptions::default();
    let mut explicit_opt = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--memory-check" if matches!(cmd, "emit" | "build" | "run") => {
                options.memory_check = true
            }
            "-h" | "--help" => return help(),
            "--format" => {
                i += 1;
                let Some(value) = parse_format(args.get(i)) else {
                    return ExitCode::from(2);
                };
                format = value;
            }
            "-o" | "--output" if matches!(cmd, "emit" | "build") => {
                i += 1;
                if let Some(p) = args.get(i) {
                    out_path = Some(p.clone());
                } else {
                    message("error: expected output path after `-o`");
                    return ExitCode::from(2);
                }
            }
            "--target" if matches!(cmd, "build" | "run") => {
                i += 1;
                if let Some(t) = args.get(i) {
                    target = Some(t.clone());
                } else {
                    message("error: expected target triple/tag after `--target`");
                    return ExitCode::from(2);
                }
            }
            flag if matches!(cmd, "build" | "run") && OPT_FLAGS.contains(&flag) => {
                explicit_opt = Some(&flag[1..])
            }
            other if !other.starts_with('-') && file.is_none() => {
                file = Some(other.to_string());
            }
            other => {
                message(format_args!("error: unknown argument `{}`", other));
                print_usage();
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let project = if file.is_none() {
        minst::lml::detect_project_for_target(&cwd, target.as_deref())
    } else {
        None
    };

    let file_path = if let Some(f) = file {
        f
    } else if let Some(ref proj) = project {
        proj.entry_file.to_string_lossy().into_owned()
    } else if matches!(cmd, "check" | "lint" | "emit") && cwd.join("src/main.ms").is_file() {
        "src/main.ms".to_string()
    } else {
        message(
            "error: missing input `.ms` file (and no `lml.json` + `src/main.ms` project found)",
        );
        print_usage();
        return ExitCode::from(2);
    };

    if cmd == "run"
        && let Some(ref t) = target
        && !minst::lml::target_matches_host(t)
    {
        return emit_diagnostics(
            &[Diagnostic::error(
                "E302",
                &file_path,
                Span::new(1, 1, 0, 0),
                format!(
                    "cannot execute non-host target `{t}` with `minst run` (host is `{}-{}`; use `minst build --target {t}` instead)",
                    env::consts::OS,
                    env::consts::ARCH
                ),
            )],
            format,
        );
    }

    let opt_level: &str = if let Some(o) = explicit_opt {
        o
    } else if cmd == "build" {
        project
            .as_ref()
            .and_then(|p| p.default_opt.as_deref())
            .map(minst::lml::normalize_lml_opt)
            .unwrap_or("O2")
    } else {
        "O0"
    };

    // Both inferred and explicit output names must pass the same checks.
    if cmd == "build" && out_path.is_none() {
        let mut name = if let Some(proj) = &project {
            format!("build/{}", proj.name)
        } else {
            Path::new(&file_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("a.out")
                .to_owned()
        };
        if minst::lml::target_is_windows(target.as_deref()) {
            name.push_str(".exe");
        }
        out_path = Some(name);
    }
    if matches!(cmd, "build" | "emit")
        && let Some(output) = out_path.as_deref()
        && let Some(input) = minst::lml::project_output_conflict_for_entry(
            &cwd,
            Path::new(&file_path),
            Path::new(output),
            cmd == "emit",
        )
    {
        return emit_diagnostics(
            &[Diagnostic::error(
                "E300",
                input.to_string_lossy(),
                Span::new(1, 1, 0, 0),
                format!(
                    "output {output} would overwrite project input {}",
                    input.display()
                ),
            )],
            format,
        );
    }

    let source = match fs::read_to_string(&file_path) {
        Ok(s) => s,
        Err(e) => {
            let d = vec![Diagnostic::error(
                "E300",
                &file_path,
                Span::new(1, 1, 0, 0),
                format!("failed to read file: {}", e),
            )];
            return emit_diagnostics(&d, format);
        }
    };

    // Both project commands publish src/app.ll before invoking the linker.
    // A standalone invocation stages its module outside the source tree.
    let compile_native = |output: Option<&Path>| {
        let module = project.as_ref().map(|p| p.root_dir.join("src/app.ll"));
        options.compile_for_outputs(
            &file_path,
            &source,
            output.into_iter().chain(module.as_deref()),
        )
    };

    match cmd {
        "check" | "lint" => {
            let diags = if cmd == "lint" {
                minst::lint_source(&file_path, &source)
            } else {
                check_source(&file_path, &source)
            };
            emit_diagnostics(&diags, format)
        }
        "emit" => {
            let res =
                options.compile_for_output(&file_path, &source, out_path.as_deref().map(Path::new));
            if res.has_errors() {
                return emit_diagnostics(&res.diagnostics, format);
            }
            let ir = res.llvm_ir.unwrap_or_default();
            if let Some(out) = out_path {
                if let Err(e) = minst::lml::write_llvm_ir(Path::new(&out), &ir) {
                    return emit_diagnostics(
                        &[Diagnostic::error(
                            "E300",
                            &out,
                            Span::new(1, 1, 0, 0),
                            format!("failed to write `{}`: {}", out, e),
                        )],
                        format,
                    );
                }
                emit_diagnostics(&[], format)
            } else {
                write_stdout(ExitCode::SUCCESS, ir)
            }
        }
        "build" => {
            let bin_out = out_path.as_deref().expect("build output selected above");
            match build_binary(
                &file_path,
                compile_native(Some(Path::new(bin_out))),
                Path::new(bin_out),
                opt_level,
                target.as_deref(),
                format,
                project.as_ref().map(|p| p.root_dir.as_path()),
            ) {
                Ok(()) => emit_diagnostics(&[], format),
                Err(status) => status,
            }
        }
        "run" => {
            let tmp = match minst::lml::reserve_temp_binary("minst_bin") {
                Ok(path) => path,
                Err(msg) => {
                    return emit_diagnostics(
                        &[Diagnostic::error(
                            "E302",
                            &file_path,
                            Span::new(1, 1, 0, 0),
                            msg,
                        )],
                        format,
                    );
                }
            };
            if let Err(status) = build_binary(
                &file_path,
                compile_native(None),
                &tmp,
                opt_level,
                target.as_deref(),
                format,
                project.as_ref().map(|p| p.root_dir.as_path()),
            ) {
                let _ = fs::remove_file(&tmp);
                return status;
            }
            let status = Command::new(&tmp).args(program_args).status();
            let _ = fs::remove_file(&tmp);
            match status {
                Ok(st) if st.success() => ExitCode::SUCCESS,
                Ok(st) => ExitCode::from(
                    st.code()
                        .and_then(|code| u8::try_from(code).ok())
                        .unwrap_or(1),
                ),
                Err(e) => emit_diagnostics(
                    &[Diagnostic::error(
                        "E302",
                        &file_path,
                        Span::new(1, 1, 0, 0),
                        format!("failed to execute compiled binary: {}", e),
                    )],
                    format,
                ),
            }
        }
        _ => unreachable!("command already dispatched"),
    }
}

fn emit_diagnostics(diags: &[Diagnostic], format: OutputFormat) -> ExitCode {
    let status = if diags
        .iter()
        .any(|d| d.severity == minst::diagnostic::Severity::Error)
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    };
    match format {
        OutputFormat::Json => {
            write_stdout(status, format_args!("{}\n", format_diagnostics_json(diags)))
        }
        OutputFormat::Text => {
            if !diags.is_empty() {
                let mut sources = std::collections::HashMap::new();
                for d in diags {
                    if !d.file.starts_with('<')
                        && !sources.contains_key(&d.file)
                        && let Ok(src) = fs::read_to_string(&d.file)
                    {
                        sources.insert(d.file.clone(), src);
                    }
                }
                message(format_diagnostics_text_with_sources(diags, &sources));
            }
            status
        }
    }
}

fn build_binary(
    file_path: &str,
    res: minst::CompileOutput,
    bin_out: &Path,
    opt_level: &str,
    target: Option<&str>,
    format: OutputFormat,
    project_dir: Option<&Path>,
) -> Result<(), ExitCode> {
    if res.has_errors() {
        return Err(emit_diagnostics(&res.diagnostics, format));
    }
    let ir = res.llvm_ir.unwrap_or_default();

    let build_res = if let Some(proj_dir) = project_dir {
        minst::lml::build_project_with_lml(proj_dir, &ir, bin_out, opt_level, target)
    } else {
        minst::lml::build_binary_with_lml(&ir, bin_out, opt_level, target)
    };

    match build_res {
        Ok(()) => Ok(()),
        Err(msg) => {
            let d = vec![Diagnostic::error(
                "E302",
                file_path,
                Span::new(1, 1, 0, 0),
                format!("lml backend error: {}", msg),
            )];
            Err(emit_diagnostics(&d, format))
        }
    }
}

fn handle_test_cmd(args: &[String]) -> ExitCode {
    let mut path: Option<PathBuf> = None;
    let mut filter: Option<String> = None;
    let mut format = OutputFormat::Text;
    let mut opt_level = "O0";
    let mut options = minst::test_runner::TestOptions::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--memory-check" => options.compile.memory_check = true,
            "--stats" => options.stats = true,
            "--cases" => {
                i += 1;
                let Some(count) = args.get(i).and_then(|v| v.parse::<u32>().ok()) else {
                    message("error: expected a positive integer after `--cases`");
                    return ExitCode::from(2);
                };
                if options.cases.replace(count).is_some() {
                    message("error: duplicate `--cases`");
                    return ExitCode::from(2);
                }
            }
            "--replay" => {
                i += 1;
                let Some(token) = args.get(i).filter(|s| s.starts_with("v1.")) else {
                    message("error: expected a v1 replay token after `--replay`");
                    return ExitCode::from(2);
                };
                if options.replay.replace(token.clone()).is_some() {
                    message("error: duplicate `--replay`");
                    return ExitCode::from(2);
                }
            }
            flag @ ("--seed"
            | "--max-allocations"
            | "--max-allocated-bytes"
            | "--max-copies"
            | "--max-copied-bytes") => {
                let slot = match flag {
                    "--seed" => &mut options.seed,
                    "--max-allocations" => &mut options.limits.allocations,
                    "--max-allocated-bytes" => &mut options.limits.allocated_bytes,
                    "--max-copies" => &mut options.limits.copies,
                    _ => &mut options.limits.copied_bytes,
                };
                if slot.is_some() {
                    message(format_args!("error: duplicate `{flag}`"));
                    return ExitCode::from(2);
                }
                i += 1;
                let Some(n) = args.get(i).and_then(|arg| arg.parse::<u64>().ok()) else {
                    message(format_args!(
                        "error: expected a nonnegative integer after `{flag}`"
                    ));
                    return ExitCode::from(2);
                };
                *slot = Some(n);
            }
            "--filter" | "-f" => {
                i += 1;
                if let Some(f) = args.get(i) {
                    filter = Some(f.clone());
                } else {
                    message("error: expected pattern after `--filter`");
                    return ExitCode::from(2);
                }
            }
            "-h" | "--help" => return help(),
            "--format" => {
                i += 1;
                let Some(value) = parse_format(args.get(i)) else {
                    return ExitCode::from(2);
                };
                format = value;
            }
            flag if OPT_FLAGS.contains(&flag) => opt_level = &flag[1..],
            other if !other.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(other));
            }
            other => {
                message(format_args!(
                    "error: unknown argument `{}` for `minst test`",
                    other
                ));
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    if let Err(error) = options.validate() {
        message(format_args!("error: {error}"));
        return ExitCode::from(2);
    }
    let target_path = path.unwrap_or_else(|| PathBuf::from("."));
    let report = minst::test_runner::run_tests_configured(
        &target_path,
        filter.as_deref(),
        opt_level,
        options,
    );
    let status = if report.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
    match format {
        OutputFormat::Json => write_stdout(
            status,
            format_args!("{}\n", minst::test_runner::format_report_json(&report)),
        ),
        OutputFormat::Text => {
            if !report.compile_errors.is_empty() {
                let _ = emit_diagnostics(&report.compile_errors, OutputFormat::Text);
            }
            write_stdout(status, minst::test_runner::format_report_text(&report))
        }
    }
}

fn handle_fmt_cmd(args: &[String]) -> ExitCode {
    let mut paths = Vec::new();
    let mut check_only = false;
    let mut format = OutputFormat::Text;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => check_only = true,
            "-h" | "--help" => return help(),
            "--format" => {
                i += 1;
                let Some(value) = parse_format(args.get(i)) else {
                    return ExitCode::from(2);
                };
                format = value;
            }
            other if !other.starts_with('-') => {
                paths.push(PathBuf::from(other));
            }
            other => {
                message(format_args!(
                    "error: unknown argument `{}` for `minst fmt`",
                    other
                ));
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    if paths.is_empty() {
        paths.push(PathBuf::from("."));
    }
    match minst::fmt::format_paths(&paths, check_only) {
        Ok(report) => {
            let ok = !check_only || report.changed_files.is_empty();
            let mut status = if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
            if format == OutputFormat::Json {
                return write_stdout(
                    status,
                    format_args!(
                        "{{\"ok\":{},\"checked\":{},\"changed\":{}}}\n",
                        ok,
                        report.checked_files,
                        report.changed_files.len()
                    ),
                );
            }
            for f in &report.changed_files {
                if check_only {
                    message(format_args!("needs formatting: {}", f.display()));
                } else {
                    status = write_stdout(status, format_args!("formatted {}\n", f.display()));
                }
            }
            status
        }
        Err(diags) => emit_diagnostics(&diags, format),
    }
}
