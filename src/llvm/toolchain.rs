fn join_exe(dir: &std::path::Path, base: &str) -> std::path::PathBuf {
    dir.join(format!("{}{}", base, std::env::consts::EXE_SUFFIX))
}

/// Prefer the newest installed LLVM/Clang driver (`clang-23` down to `clang`), or `MINST_CLANG` / `LLVM_BIN`.
pub fn find_clang() -> String {
    if let Ok(custom) = std::env::var("MINST_CLANG")
        && !custom.trim().is_empty()
    {
        return custom;
    }
    if let Some(dir) = crate::lml::env_path("LLVM_BIN") {
        let p = join_exe(&dir, "clang");
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    if let Some(p) = crate::lml::local_llvm_bin()
        .map(|dir| join_exe(&dir, "clang"))
        .filter(|p| p.is_file())
        .or_else(|| crate::lml::path_llvm_tool("clang"))
    {
        return p.to_string_lossy().into_owned();
    }
    for candidate in ["clang-23", "clang-22", "clang-21", "clang-20", "clang"] {
        if command_exists(candidate) {
            return candidate.to_string();
        }
    }
    "clang".to_string()
}

/// Prefer the newest installed LLVM `opt` tool (`opt-23` down to `opt`) for IR verification.
pub fn find_opt() -> Option<String> {
    if let Some(dir) = crate::lml::env_path("LLVM_BIN") {
        let p = join_exe(&dir, "opt");
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    if let Some(p) = crate::lml::local_llvm_bin()
        .map(|dir| join_exe(&dir, "opt"))
        .filter(|p| p.is_file())
        .or_else(|| crate::lml::path_llvm_tool("opt"))
    {
        return Some(p.to_string_lossy().into_owned());
    }
    for candidate in ["opt-23", "opt-22", "opt-21", "opt-20", "opt"] {
        if command_exists(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Return `-fuse-ld=lld-23` / `-fuse-ld=lld` if LLD is available for faster linking.
pub fn find_lld_flag(clang: &str) -> Option<String> {
    if let Some(ver) = clang.strip_prefix("clang-") {
        let lld = format!("ld.lld-{}", ver);
        if command_exists(&lld) {
            return Some(format!("-fuse-ld=lld-{}", ver));
        }
    }
    if command_exists("ld.lld") {
        return Some("-fuse-ld=lld".to_string());
    }
    None
}

fn command_exists(cmd: &str) -> bool {
    std::process::Command::new(cmd)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
