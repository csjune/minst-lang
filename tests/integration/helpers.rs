use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use minst::llvm::find_opt;
use minst::lml::build_binary_with_lml;
use minst::{check_source, compile_to_llvm_ir};

pub static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub fn ir_body<'a>(ir: &'a str, symbol_suffix: &str) -> &'a str {
    // A generic specialization adds a length-prefixed owner before the name.
    let needle = format!("{symbol_suffix}(");
    ir.split("\ndefine ")
        .find(|f| f.lines().next().is_some_and(|line| line.contains(&needle)))
        .and_then(|f| f.split_once("\n}"))
        .map(|(body, _)| body)
        .expect(symbol_suffix)
}

pub fn compile_and_run(name: &str, source: &str) -> (String, String) {
    let out = compile_to_llvm_ir(name, source);
    assert!(
        !out.has_errors(),
        "minst compile failed for {}:\n{:?}",
        name,
        out.diagnostics
    );
    let ir = out.llvm_ir.expect("expected generated LLVM IR");

    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let ll_path = dir.join(format!("minst_test_{}_{}.ll", pid, id));
    let bin_path = dir.join(format!(
        "minst_test_{}_{}_bin{}",
        pid,
        id,
        std::env::consts::EXE_SUFFIX
    ));

    fs::write(&ll_path, &ir).expect("write temp .ll");

    // Verify IR strictly with LLVM opt (e.g. opt-23 -passes=verify) when available
    if let Some(opt_bin) = find_opt() {
        let verify = Command::new(&opt_bin)
            .arg("-passes=verify")
            .arg("-disable-output")
            .arg(&ll_path)
            .output()
            .expect("run LLVM opt verifier");
        assert!(
            verify.status.success(),
            "{} IR verification failed for {}:\n{}\n--- generated LLVM IR ---\n{}",
            opt_bin,
            name,
            String::from_utf8_lossy(&verify.stderr),
            ir
        );
    }
    let _ = fs::remove_file(&ll_path);

    // Verify the selected platform and standard-library link with lml.
    build_binary_with_lml(&ir, &bin_path, "O0", None).unwrap_or_else(|err| {
        panic!(
            "lml build failed for {}:\n{}\n--- generated LLVM IR ---\n{}",
            name, err, ir
        );
    });

    let run = Command::new(&bin_path)
        .output()
        .expect("run compiled binary");
    let _ = fs::remove_file(&bin_path);
    assert!(
        run.status.success(),
        "binary failed for {}:\n{}",
        name,
        String::from_utf8_lossy(&run.stderr)
    );
    (String::from_utf8_lossy(&run.stdout).into_owned(), ir)
}

pub fn expect_syntax_diagnostic(code: &str, source: &str) {
    let diagnostics = check_source("review.ms", source);
    assert!(
        diagnostics.iter().any(|d| d.code == code),
        "expected {code}: {source}\n{diagnostics:?}"
    );
    assert!(compile_to_llvm_ir("review.ms", source).llvm_ir.is_none());
}

pub fn run_verified_ir(ir: &str, level: &str) -> std::process::Output {
    with_verified_binary(ir, level, |bin| Command::new(bin).output().unwrap())
}

pub fn with_verified_binary<T>(
    ir: &str,
    level: &str,
    run: impl FnOnce(&std::path::Path) -> T,
) -> T {
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let base = std::env::temp_dir().join(format!("minst_audit_{}_{}", std::process::id(), id));
    let ll = base.with_extension("ll");
    let bin = base.with_extension(std::env::consts::EXE_EXTENSION);
    if let Some(opt) = find_opt() {
        fs::write(&ll, ir).unwrap();
        let check = Command::new(opt)
            .args(["-passes=verify", "-disable-output"])
            .arg(&ll)
            .output()
            .unwrap();
        let _ = fs::remove_file(ll);
        assert!(
            check.status.success(),
            "{}",
            String::from_utf8_lossy(&check.stderr)
        );
    }
    build_binary_with_lml(ir, &bin, level, None).unwrap();
    let result = run(&bin);
    let _ = fs::remove_file(bin);
    result
}

// Differential checks: LLVM's verifier alone cannot detect a valid but wrong
// calculation, a skipped destructor, or an exit into the wrong function.
pub fn assert_native_pair(name: &str, source: &str, expected: &str) {
    let (out, ir) = compile_and_run(name, source);
    assert_eq!(out, expected, "O0: {name}");
    let opt = run_verified_ir(&ir, "O2");
    assert!(opt.status.success(), "O2: {name}: {:?}", opt.stderr);
    assert_eq!(opt.stdout, expected.as_bytes(), "O2: {name}");
}

pub fn assert_rejected(source: &str, code: &str) {
    let diags = check_source("reject.ms", source);
    assert!(diags.iter().any(|d| d.code == code), "{source}: {diags:?}");
    assert!(
        compile_to_llvm_ir("reject.ms", source).llvm_ir.is_none(),
        "{source}"
    );
}

pub fn checked_roundtrip(source: &str, expected: &str) {
    let formatted = minst::fmt::format_source("roundtrip.ms", source).unwrap();
    assert_eq!(
        minst::fmt::format_source("roundtrip.ms", &formatted).unwrap(),
        formatted
    );
    assert_native_pair("roundtrip.ms", &formatted, expected);
}

pub fn instrumented(name: &str, source: &str) -> String {
    let result = minst::CompileOptions { memory_check: true }.compile(name, source);
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    result.llvm_ir.unwrap()
}

pub fn assert_ownership_modes(name: &str, source: &str, stdout: &str) {
    let formatted = minst::fmt::format_source(name, source).unwrap();
    assert_eq!(
        minst::fmt::format_source(name, &formatted).unwrap(),
        formatted
    );
    assert_native_pair(name, &formatted, stdout);
    let checked = instrumented(name, &formatted);
    for level in ["O0", "O2"] {
        let run = run_verified_ir(&checked, level);
        assert!(
            run.status.success(),
            "{name} {level}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, stdout.as_bytes());
    }
}
