use crate::json::{JsonVal, parse_json, parse_json_result};
use crate::output::{
    StagedOutput, output_parent, replace_output, reserve_output, reserve_temp_path, write_temp_file,
};
use std::collections::{HashSet, VecDeque};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const DEFAULT_CACHE: &str = "lml_workspace_v2";
const HTTP_CACHE: &str = "lml_workspace_http_v2";

pub const ENTRY_LINUX_X64_LL: &str = r#"; minst Zero-CRT entry point for linux-x86_64
declare void @lml_linux_save_startup(i64, ptr, ptr)
declare i32 @minst_main()
declare void @lml_exit(i32)

module asm ".text"
module asm ".globl _start"
module asm "_start:"
module asm "  xorq %rbp, %rbp"
module asm "  movq (%rsp), %rdi"
module asm "  leaq 8(%rsp), %rsi"
module asm "  leaq 16(%rsp,%rdi,8), %rdx"
module asm "  andq $-16, %rsp"
module asm "  call __minst_linux_start"
module asm "  ud2"

define dso_local void @__minst_linux_start(i64 %argc, ptr %argv, ptr %envp) nounwind {
entry:
  call void @lml_linux_save_startup(i64 %argc, ptr %argv, ptr %envp)
  %rc = call i32 @minst_main()
  call void @lml_exit(i32 %rc)
  unreachable
}
"#;

pub const ENTRY_LINUX_ARM64_LL: &str = r#"; minst Zero-CRT entry point for linux-aarch64
declare void @lml_linux_save_startup(i64, ptr, ptr)
declare i32 @minst_main()
declare void @lml_exit(i32)

module asm ".text"
module asm ".globl _start"
module asm "_start:"
module asm "  mov x29, #0"
module asm "  mov x30, #0"
module asm "  ldr x0, [sp]"
module asm "  add x1, sp, #8"
module asm "  add x2, x1, x0, lsl #3"
module asm "  add x2, x2, #8"
module asm "  bl __minst_linux_start"
module asm "  brk #0"

define dso_local void @__minst_linux_start(i64 %argc, ptr %argv, ptr %envp) nounwind {
entry:
  call void @lml_linux_save_startup(i64 %argc, ptr %argv, ptr %envp)
  %rc = call i32 @minst_main()
  call void @lml_exit(i32 %rc)
  unreachable
}
"#;

/// Linux entry shim used only when a CRT-backed dependency (such as `lml/http` / OpenSSL) is linked.
pub const ENTRY_LINUX_CRT_LL: &str = r#"; minst CRT-compatible entry point for Linux (used with allowCrt packages like lml/http)
declare void @lml_linux_save_startup(i64, ptr, ptr)
declare i32 @minst_main()

define dso_local i32 @main(i32 %argc, ptr %argv, ptr %envp) nounwind {
entry:
  %argc64 = sext i32 %argc to i64
  call void @lml_linux_save_startup(i64 %argc64, ptr %argv, ptr %envp)
  %rc = call i32 @minst_main()
  ret i32 %rc
}
"#;

pub const ENTRY_MACOS_ARM64_LL: &str = r#"; minst Zero-CRT entry point for macos-aarch64
declare void @lml_macos_save_startup(i32, ptr, ptr)
declare i32 @minst_main()
declare void @lml_exit(i32)

define dso_local i32 @main(i32 %argc, ptr %argv, ptr %envp) nounwind {
entry:
  call void @lml_macos_save_startup(i32 %argc, ptr %argv, ptr %envp)
  %rc = call i32 @minst_main()
  call void @lml_exit(i32 %rc)
  unreachable
}
"#;

pub const ENTRY_WINDOWS_LL: &str = r#"; minst Zero-CRT entry point for windows-x86_64 / windows-aarch64
%struct.LmlByteBuf = type { ptr, i32, i32 }

declare dllimport i32 @SetConsoleOutputCP(i32)
declare dllimport ptr @GetCommandLineW()
declare ptr @lml_utf16_to_utf8_alloc(ptr, ptr)
declare i32 @lml_str_len(ptr)
declare ptr @lml_realloc(ptr, i64)
declare void @lml_free(ptr)
declare void @lml_buf_init(ptr)
declare void @lml_buf_free(ptr)
declare i32 @lml_buf_push_u8(ptr, i8)
declare ptr @lml_buf_take_cstr(ptr)
declare void @lml_win_save_startup(i32, ptr)
declare i32 @minst_main()
declare void @lml_exit(i32)

define internal i32 @__minst_win_push_rep(ptr %buf, i8 %ch, i32 %n) nounwind {
entry:
  %pos = icmp sgt i32 %n, 0
  br i1 %pos, label %loop, label %ok
loop:
  %i = phi i32 [ 0, %entry ], [ %i1, %step ]
  %r = call i32 @lml_buf_push_u8(ptr %buf, i8 %ch)
  %bad = icmp eq i32 %r, 0
  br i1 %bad, label %fail, label %step
step:
  %i1 = add i32 %i, 1
  %more = icmp slt i32 %i1, %n
  br i1 %more, label %loop, label %ok
ok:
  ret i32 1
fail:
  ret i32 0
}

define internal void @__minst_win_init_argv() nounwind {
entry:
  %tok = alloca %struct.LmlByteBuf, align 8
  %argv_slot = alloca ptr, align 8
  %argc_slot = alloca i32, align 4
  %cap_slot = alloca i32, align 4
  call void @lml_buf_init(ptr %tok)
  store ptr null, ptr %argv_slot, align 8
  store i32 0, ptr %argc_slot, align 4
  store i32 0, ptr %cap_slot, align 4
  %wcmd = call ptr @GetCommandLineW()
  %u8 = call ptr @lml_utf16_to_utf8_alloc(ptr %wcmd, ptr null)
  %u8_null = icmp eq ptr %u8, null
  br i1 %u8_null, label %save_empty, label %prep
prep:
  %len = call i32 @lml_str_len(ptr %u8)
  %valid = icmp sgt i32 %len, 0
  br i1 %valid, label %loop, label %finish
loop:
  %i = phi i32 [ 0, %prep ], [ %j, %after_push ]
  br label %skip_ws
skip_ws:
  %p = phi i32 [ %i, %loop ], [ %p1, %sw_step ]
  %eof = icmp sge i32 %p, %len
  br i1 %eof, label %finish, label %sw_rd
sw_rd:
  %p64 = zext i32 %p to i64
  %cp = getelementptr i8, ptr %u8, i64 %p64
  %c = load i8, ptr %cp, align 1
  %s1 = icmp eq i8 %c, 32
  %s2 = icmp eq i8 %c, 9
  %ws = or i1 %s1, %s2
  br i1 %ws, label %sw_step, label %read_tok
sw_step:
  %p1 = add i32 %p, 1
  br label %skip_ws
read_tok:
  call void @lml_buf_init(ptr %tok)
  %cur_argc = load i32, ptr %argc_slot, align 4
  %not_argv0 = icmp ne i32 %cur_argc, 0
  br label %tloop
tloop:
  %j = phi i32 [ %p, %read_tok ], [ %j_n, %tstep ]
  %inq = phi i32 [ 0, %read_tok ], [ %inq_n, %tstep ]
  %teof = icmp sge i32 %j, %len
  br i1 %teof, label %push_tok, label %trd
trd:
  %j64 = zext i32 %j to i64
  %jp = getelementptr i8, ptr %u8, i64 %j64
  %jc = load i8, ptr %jp, align 1
  %is_bs = icmp eq i8 %jc, 92
  %do_bs = and i1 %is_bs, %not_argv0
  br i1 %do_bs, label %cnt_bs, label %chk_q
cnt_bs:
  %bj = phi i32 [ %j, %trd ], [ %bj1, %cnt_bs_step ]
  %beof = icmp sge i32 %bj, %len
  br i1 %beof, label %bs_done, label %cnt_bs_rd
cnt_bs_rd:
  %bj64 = zext i32 %bj to i64
  %bjp = getelementptr i8, ptr %u8, i64 %bj64
  %bjc = load i8, ptr %bjp, align 1
  %still_bs = icmp eq i8 %bjc, 92
  br i1 %still_bs, label %cnt_bs_step, label %bs_done
cnt_bs_step:
  %bj1 = add i32 %bj, 1
  br label %cnt_bs
bs_done:
  %nb = sub i32 %bj, %j
  %has_next = icmp slt i32 %bj, %len
  br i1 %has_next, label %bs_chk_qt, label %bs_plain
bs_chk_qt:
  %bq64 = zext i32 %bj to i64
  %bqp = getelementptr i8, ptr %u8, i64 %bq64
  %bqc = load i8, ptr %bqp, align 1
  %next_qt = icmp eq i8 %bqc, 34
  br i1 %next_qt, label %bs_before_qt, label %bs_plain
bs_before_qt:
  %half = lshr i32 %nb, 1
  %pr_h = call i32 @__minst_win_push_rep(ptr %tok, i8 92, i32 %half)
  %pr_h_ok = icmp ne i32 %pr_h, 0
  br i1 %pr_h_ok, label %bs_after_rep, label %finish
bs_after_rep:
  %odd = and i32 %nb, 1
  %is_odd = icmp ne i32 %odd, 0
  %bj_p1 = add i32 %bj, 1
  br i1 %is_odd, label %bs_lit_qt, label %handle_quote
bs_lit_qt:
  %plq = call i32 @lml_buf_push_u8(ptr %tok, i8 34)
  %plq_ok = icmp ne i32 %plq, 0
  br i1 %plq_ok, label %tstep, label %finish
bs_plain:
  %pr_p = call i32 @__minst_win_push_rep(ptr %tok, i8 92, i32 %nb)
  %pr_p_ok = icmp ne i32 %pr_p, 0
  br i1 %pr_p_ok, label %tstep, label %finish
chk_q:
  %is_q = icmp eq i8 %jc, 34
  br i1 %is_q, label %handle_quote, label %chk_sp
handle_quote:
  %qpos = phi i32 [ %bj, %bs_after_rep ], [ %j, %chk_q ]
  %qnext = add i32 %qpos, 1
  %in_q_now = icmp ne i32 %inq, 0
  %has_qnext = icmp slt i32 %qnext, %len
  %chk_dbl0 = and i1 %in_q_now, %has_qnext
  %chk_dbl = and i1 %chk_dbl0, %not_argv0
  br i1 %chk_dbl, label %chk_dbl_rd, label %tog_q
chk_dbl_rd:
  %qn64 = zext i32 %qnext to i64
  %qnp = getelementptr i8, ptr %u8, i64 %qn64
  %qnc = load i8, ptr %qnp, align 1
  %is_dbl_q = icmp eq i8 %qnc, 34
  br i1 %is_dbl_q, label %emit_dbl_q, label %tog_q
emit_dbl_q:
  %pdq = call i32 @lml_buf_push_u8(ptr %tok, i8 34)
  %pdq_ok = icmp ne i32 %pdq, 0
  %qnext2 = add i32 %qpos, 2
  br i1 %pdq_ok, label %tstep, label %finish
tog_q:
  %inv = xor i32 %inq, 1
  br label %tstep
chk_sp:
  %not_q = icmp eq i32 %inq, 0
  %sp1 = icmp eq i8 %jc, 32
  %sp2 = icmp eq i8 %jc, 9
  %is_sp = or i1 %sp1, %sp2
  %stop = and i1 %not_q, %is_sp
  br i1 %stop, label %push_tok, label %push_ch
push_ch:
  %pb = call i32 @lml_buf_push_u8(ptr %tok, i8 %jc)
  %pb_ok = icmp ne i32 %pb, 0
  %jc_n = add i32 %j, 1
  br i1 %pb_ok, label %tstep, label %finish
tstep:
  %j_n = phi i32 [ %bj_p1, %bs_lit_qt ], [ %bj, %bs_plain ], [ %qnext2, %emit_dbl_q ], [ %qnext, %tog_q ], [ %jc_n, %push_ch ]
  %inq_n = phi i32 [ %inq, %bs_lit_qt ], [ %inq, %bs_plain ], [ 1, %emit_dbl_q ], [ %inv, %tog_q ], [ %inq, %push_ch ]
  br label %tloop
push_tok:
  %arg = call ptr @lml_buf_take_cstr(ptr %tok)
  %arg_null = icmp eq ptr %arg, null
  br i1 %arg_null, label %finish, label %append_arg
append_arg:
  %argc = load i32, ptr %argc_slot, align 4
  %cap = load i32, ptr %cap_slot, align 4
  %need = add i32 %argc, 2
  %grow = icmp sgt i32 %need, %cap
  br i1 %grow, label %do_grow, label %store_arg
do_grow:
  %cap_z = icmp eq i32 %cap, 0
  %dbl = shl i32 %cap, 1
  %ncap = select i1 %cap_z, i32 8, i32 %dbl
  %ncap64 = zext i32 %ncap to i64
  %nbytes = shl i64 %ncap64, 3
  %old_av = load ptr, ptr %argv_slot, align 8
  %new_av = call ptr @lml_realloc(ptr %old_av, i64 %nbytes)
  %av_null = icmp eq ptr %new_av, null
  br i1 %av_null, label %drop_arg, label %set_av
drop_arg:
  call void @lml_free(ptr %arg)
  br label %finish
set_av:
  store ptr %new_av, ptr %argv_slot, align 8
  store i32 %ncap, ptr %cap_slot, align 4
  br label %store_arg
store_arg:
  %av = load ptr, ptr %argv_slot, align 8
  %argc64 = zext i32 %argc to i64
  %slot = getelementptr ptr, ptr %av, i64 %argc64
  store ptr %arg, ptr %slot, align 8
  %nargc = add i32 %argc, 1
  %nargc64 = zext i32 %nargc to i64
  %end_slot = getelementptr ptr, ptr %av, i64 %nargc64
  store ptr null, ptr %end_slot, align 8
  store i32 %nargc, ptr %argc_slot, align 4
  br label %after_push
after_push:
  br label %loop
finish:
  call void @lml_buf_free(ptr %tok)
  call void @lml_free(ptr %u8)
  %final_ac = load i32, ptr %argc_slot, align 4
  %final_av = load ptr, ptr %argv_slot, align 8
  call void @lml_win_save_startup(i32 %final_ac, ptr %final_av)
  ret void
save_empty:
  call void @lml_buf_free(ptr %tok)
  call void @lml_win_save_startup(i32 0, ptr null)
  ret void
}

define dso_local void @mainCRTStartup() nounwind {
entry:
  %cp = call i32 @SetConsoleOutputCP(i32 65001)
  call void @__minst_win_init_argv()
  %rc = call i32 @minst_main()
  call void @lml_exit(i32 %rc)
  unreachable
}
"#;

const RUNTIME_FILES: [(&str, &str); 5] = [
    ("runtime/entry_linux_crt.ll", ENTRY_LINUX_CRT_LL),
    ("runtime/entry_linux_x64.ll", ENTRY_LINUX_X64_LL),
    ("runtime/entry_linux_arm64.ll", ENTRY_LINUX_ARM64_LL),
    ("runtime/entry_macos_arm64.ll", ENTRY_MACOS_ARM64_LL),
    ("runtime/entry_win.ll", ENTRY_WINDOWS_LL),
];

pub fn target_is_windows(target: Option<&str>) -> bool {
    match target {
        Some(t) => t.starts_with("windows"),
        None => cfg!(windows),
    }
}

fn canonical_os(s: &str) -> Option<&'static str> {
    match s {
        "linux" => Some("linux"),
        "windows" | "win" => Some("windows"),
        "macos" | "darwin" => Some("macos"),
        _ => None,
    }
}

fn canonical_arch(s: &str) -> Option<&'static str> {
    match s {
        "x86_64" | "x64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

/// Returns whether a `--target` tag or triple targets the current host OS and architecture.
pub fn target_matches_host(target: &str) -> bool {
    target_matches_platform(target, env::consts::OS, env::consts::ARCH)
}

fn target_matches_platform(target: &str, host_os: &str, host_arch: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('-').collect();
    if parts.len() == 2
        && let (Some(os), Some(arch)) = (canonical_os(parts[0]), canonical_arch(parts[1]))
    {
        return os == host_os && arch == host_arch;
    }
    if parts.len() >= 3
        && let Some(arch) = canonical_arch(parts[0])
    {
        let os_part = parts[2];
        let os = if os_part.starts_with("linux") {
            Some("linux")
        } else if os_part.starts_with("windows") || os_part.starts_with("win32") {
            Some("windows")
        } else if os_part.starts_with("darwin") || os_part.starts_with("macos") {
            Some("macos")
        } else {
            None
        };
        if let Some(os) = os {
            return os == host_os && arch == host_arch;
        }
    }
    false
}

#[cfg(unix)]
fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: POSIX `geteuid` has no preconditions and cannot fail.
    unsafe { geteuid() }
}

fn resolve_cache_root_from(
    xdg_cache: Option<OsString>,
    local_app_data: Option<PathBuf>,
    home: Option<PathBuf>,
    temp_dir: PathBuf,
    uid: Option<u32>,
) -> PathBuf {
    #[cfg(unix)]
    {
        let _ = local_app_data;
        if let Some(xdg) = xdg_cache {
            let p = PathBuf::from(xdg);
            if !p.as_os_str().is_empty() && p.is_absolute() {
                return p.join("minst");
            }
        }
        if let Some(home) = home {
            return home.join(".cache").join("minst");
        }
        temp_dir.join(format!("minst-uid-{}", uid.unwrap_or(0)))
    }
    #[cfg(windows)]
    {
        let _ = (xdg_cache, uid);
        if let Some(local) = local_app_data {
            return local.join("minst");
        }
        if let Some(home) = home {
            return home.join(".cache").join("minst");
        }
        temp_dir.join("minst-cache")
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (xdg_cache, local_app_data, home, uid);
        temp_dir.join("minst-cache")
    }
}

fn select_cache_root() -> PathBuf {
    #[cfg(unix)]
    let uid = Some(current_euid());
    #[cfg(not(unix))]
    let uid = None;
    resolve_cache_root_from(
        env::var_os("XDG_CACHE_HOME"),
        env_path("LOCALAPPDATA"),
        user_home_dir(),
        env::temp_dir(),
        uid,
    )
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create cache parent `{}`: {e}", parent.display()))?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(format!(
                "failed to create private cache directory `{}`: {e}",
                dir.display()
            ));
        }
    }
    let meta = fs::symlink_metadata(dir).map_err(|e| {
        format!(
            "failed to inspect private cache directory `{}`: {e}",
            dir.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "refusing to use unsafe cache path `{}`: expected a real directory",
            dir.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let expected_uid = current_euid();
        if meta.uid() != expected_uid {
            return Err(format!(
                "refusing to use cache directory `{}` owned by uid {} (expected {})",
                dir.display(),
                meta.uid(),
                expected_uid
            ));
        }
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "refusing to use cache directory `{}` with unsafe permissions {:04o} (must not be group/world accessible)",
                dir.display(),
                mode
            ));
        }
    }
    Ok(())
}

fn private_cache_subdir(name: &str) -> Result<PathBuf, String> {
    let root = select_cache_root();
    ensure_private_dir(&root)?;
    let sub = root.join(name);
    ensure_private_dir(&sub)?;
    Ok(sub)
}

/// Reserve a collision-free temporary binary path inside the verified user-private cache.
pub fn reserve_temp_binary(prefix: &str) -> Result<PathBuf, String> {
    let dir = private_cache_subdir("tmp")?;
    reserve_temp_path(&dir, prefix, env::consts::EXE_SUFFIX).map_err(|e| {
        format!(
            "failed to reserve temporary executable in `{}`: {e}",
            dir.display()
        )
    })
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Resolve paths before lml switches to a project or cache directory. Keep
// symlink names intact, especially for LLVM drivers selected by argv[0].
pub(crate) fn env_path(name: &str) -> Option<PathBuf> {
    std::path::absolute(env::var_os(name)?).ok()
}

fn user_home_dir() -> Option<PathBuf> {
    env_path("HOME").or_else(|| env_path("USERPROFILE"))
}

fn exe_name(base: &str) -> String {
    format!("{}{}", base, env::consts::EXE_SUFFIX)
}

pub(crate) fn join_exe(dir: &Path, stem: &str) -> PathBuf {
    dir.join(exe_name(stem))
}

fn push_ancestor_candidates(start: &Path, rels: &[&str], out: &mut Vec<PathBuf>) {
    let mut cur = Some(start);
    for _ in 0..5 {
        let Some(dir) = cur else { break };
        for rel in rels {
            out.push(dir.join(rel));
        }
        cur = dir.parent();
    }
}

pub fn find_lml() -> Option<PathBuf> {
    if let Some(mut p) = env_path("LML_BIN") {
        if p.is_file() {
            return Some(p);
        }
        if !env::consts::EXE_SUFFIX.is_empty()
            && !p.to_string_lossy().ends_with(env::consts::EXE_SUFFIX)
        {
            p.as_mut_os_string().push(env::consts::EXE_SUFFIX);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let lml_exe = exe_name("lml");
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join(&lml_exe);
            if cand.is_file() {
                return std::path::absolute(cand).ok();
            }
        }
    }
    let mut candidates = Vec::new();
    let rel_lml = format!("lml/build/{}", lml_exe);
    let rel_pkg = format!("lml-pkg/lml/build/{}", lml_exe);
    let rels = [rel_lml.as_str(), rel_pkg.as_str()];
    if let Ok(cwd) = env::current_dir() {
        push_ancestor_candidates(&cwd, &rels, &mut candidates);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        push_ancestor_candidates(dir, &rels, &mut candidates);
    }
    if let Some(h) = user_home_dir() {
        candidates.push(h.join(".local/bin").join(&lml_exe));
        candidates.push(h.join(&rel_pkg));
        candidates.push(h.join("projects").join(&rel_pkg));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn find_lml_std() -> Option<PathBuf> {
    if let Some(dir) = env_path("LML_STD_DIR")
        && dir.join("core/core.ll").is_file()
    {
        return Some(dir);
    }
    let mut candidates = Vec::new();
    let rels = ["lml-std", "std", "lml-pkg/lml-std"];
    if let Ok(cwd) = env::current_dir() {
        push_ancestor_candidates(&cwd, &rels, &mut candidates);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        push_ancestor_candidates(dir, &rels, &mut candidates);
    }
    if let Some(h) = user_home_dir() {
        candidates.push(h.join("lml-pkg/lml-std"));
        candidates.push(h.join("projects/lml-pkg/lml-std"));
        candidates.push(h.join("lml-std"));
    }
    candidates
        .into_iter()
        .find(|p| p.join("core/core.ll").is_file())
}

pub(crate) fn local_llvm_bin() -> Option<PathBuf> {
    let dir = user_home_dir()?.join(".local/llvm-23/bin");
    join_exe(&dir, "clang").is_file().then_some(dir)
}

fn llvm_major(tool: &Path) -> Option<u32> {
    let output = Command::new(tool).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| {
            let (_, version) = line.split_once("version ")?;
            version.split('.').next()?.trim().parse().ok()
        })
}

/// A custom LLVM installation can provide only unversioned driver names.
/// Resolve relative PATH entries before changing to the build directory.
pub(crate) fn path_llvm_tool(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .filter_map(|dir| std::path::absolute(join_exe(&dir, name)).ok())
        .find(|tool| tool.is_file() && llvm_major(tool).is_some_and(|version| version >= 23))
}

fn find_llvm_bin_dir() -> Option<(String, Option<u32>)> {
    if let Some(dir) = env_path("LLVM_BIN")
        && join_exe(&dir, "clang").is_file()
    {
        return Some((dir.to_string_lossy().into_owned(), None));
    }
    if let Some(dir) = local_llvm_bin() {
        return Some((dir.to_string_lossy().into_owned(), None));
    }
    if let Some(clang) = path_llvm_tool("clang") {
        return Some((clang.parent()?.to_string_lossy().into_owned(), None));
    }
    #[cfg(windows)]
    {
        // Respect an existing `clang.exe` already on PATH before probing default install paths.
        if let Ok(path_var) = env::var("PATH") {
            for dir in env::split_paths(&path_var) {
                if join_exe(&dir, "clang").is_file() {
                    return Some((dir.to_string_lossy().into_owned(), None));
                }
            }
        }
        let mut win_dirs = Vec::new();
        if let Some(h) = user_home_dir() {
            win_dirs.push(h.join("scoop/apps/llvm/current/bin"));
        }
        win_dirs.push(PathBuf::from(r"C:\Program Files\LLVM\bin"));
        win_dirs.push(PathBuf::from(r"C:\Program Files (x86)\LLVM\bin"));
        for dir in win_dirs {
            if join_exe(&dir, "clang").is_file() {
                return Some((dir.to_string_lossy().into_owned(), None));
            }
        }
    }
    for ver in [23u32, 22] {
        let lib_bin = format!("/usr/lib/llvm-{}/bin", ver);
        if Path::new(&lib_bin).join("clang").is_file() {
            return Some((lib_bin, Some(ver)));
        }
        if Path::new(&format!("/usr/bin/clang-{}", ver)).is_file() {
            return Some((String::new(), Some(ver)));
        }
    }
    for brew in [
        "/opt/homebrew/opt/llvm/bin",
        "/usr/local/opt/llvm/bin",
        "/home/linuxbrew/.linuxbrew/opt/llvm/bin",
    ] {
        if Path::new(brew).join("clang").is_file() {
            return Some((brew.to_string(), None));
        }
    }
    None
}

pub fn find_llvm_readobj() -> Option<String> {
    if let Some(dir) = env_path("LLVM_BIN") {
        let cand = join_exe(&dir, "llvm-readobj");
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    if let Some(bin) = local_llvm_bin()
        .map(|p| join_exe(&p, "llvm-readobj"))
        .filter(|p| p.is_file())
    {
        return Some(bin.to_string_lossy().into_owned());
    }
    if let Some((dir, _)) = find_llvm_bin_dir()
        && !dir.is_empty()
    {
        let cand = join_exe(Path::new(&dir), "llvm-readobj");
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    if let Some(tool) = path_llvm_tool("llvm-readobj") {
        return Some(tool.to_string_lossy().into_owned());
    }
    for cand in [
        "llvm-readobj-23",
        "/usr/lib/llvm-23/bin/llvm-readobj",
        "llvm-readobj-22",
        "/usr/lib/llvm-22/bin/llvm-readobj",
        "llvm-readobj",
    ] {
        if Command::new(cand)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return Some(cand.to_string());
        }
    }
    None
}

pub fn has_lld() -> bool {
    if let Some(dir) = env_path("LLVM_BIN")
        && (join_exe(&dir, "ld.lld").is_file() || join_exe(&dir, "lld-link").is_file())
    {
        return true;
    }
    if local_llvm_bin().is_some_and(|dir| {
        join_exe(&dir, "ld.lld").is_file() || join_exe(&dir, "lld-link").is_file()
    }) {
        return true;
    }
    if let Some((dir, _)) = find_llvm_bin_dir()
        && !dir.is_empty()
    {
        let p = Path::new(&dir);
        if join_exe(p, "ld.lld").is_file() || join_exe(p, "lld-link").is_file() {
            return true;
        }
    }
    for cand in [
        "ld.lld-23",
        "/usr/lib/llvm-23/bin/ld.lld",
        "ld.lld-22",
        "/usr/lib/llvm-22/bin/ld.lld",
        "ld.lld",
        "lld-link",
    ] {
        if Command::new(cand)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return true;
        }
    }
    false
}

/// Prepend the selected LLVM tool directory and shims for versioned system tools.
pub fn build_llvm_path(cache_dir: &Path) -> String {
    let mut parts: Vec<PathBuf> = Vec::new();
    let detected = find_llvm_bin_dir();

    if let Some((ref dir, ver_opt)) = detected {
        if !dir.is_empty() {
            parts.push(PathBuf::from(dir));
        }
        if let Some(ver) = ver_opt {
            let shim_dir = cache_dir.join(format!("llvm-shim-v{}", ver));
            if ensure_private_dir(&shim_dir).is_ok() {
                let _lock = CrossProcessLock::acquire(&shim_dir);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::symlink;
                    static SHIM_SEQ: AtomicUsize = AtomicUsize::new(0);
                    for tool in [
                        "clang",
                        "lld",
                        "ld.lld",
                        "lld-link",
                        "ld64.lld",
                        "llvm-readobj",
                        "llvm-link",
                        "opt",
                        "llvm-ar",
                        "llvm-lib",
                        "llvm-dlltool",
                        "llvm-objdump",
                    ] {
                        let lib_src = PathBuf::from(format!("/usr/lib/llvm-{}/bin/{}", ver, tool));
                        let usr_src = PathBuf::from(format!("/usr/bin/{}-{}", tool, ver));
                        let src = if lib_src.is_file() {
                            Some(lib_src)
                        } else if usr_src.is_file() {
                            Some(usr_src)
                        } else {
                            None
                        };
                        if let Some(src_path) = src {
                            let dst = shim_dir.join(tool);
                            if fs::read_link(&dst).ok().as_deref() != Some(src_path.as_path()) {
                                let seq = SHIM_SEQ.fetch_add(1, Ordering::Relaxed);
                                let tmp = shim_dir
                                    .join(format!(".{tool}.{}.{seq}.tmp", std::process::id()));
                                if symlink(&src_path, &tmp).is_ok()
                                    && fs::rename(&tmp, &dst).is_err()
                                {
                                    let _ = fs::remove_file(&tmp);
                                }
                            }
                        }
                    }
                }
                parts.push(shim_dir);
            }
        }
    }

    if let Some(home) = user_home_dir() {
        parts.push(home.join(".local/bin"));
    }
    let current_path = env::var("PATH").unwrap_or_default();
    parts.extend(env::split_paths(&current_path));
    env::join_paths(
        parts
            .into_iter()
            .map(|p| std::path::absolute(&p).unwrap_or(p)),
    )
    .map(|s| s.to_string_lossy().into_owned())
    .unwrap_or(current_path)
}

pub fn normalize_lml_opt(opt_level: &str) -> &'static str {
    match opt_level.trim_start_matches('-') {
        "O0" => "O0",
        "O1" => "O1",
        "O2" => "O2",
        "O3" => "O3",
        "Oz" => "Oz",
        _ => "O2",
    }
}

pub fn lint_ir(ir: &str) -> Result<(), String> {
    let lml = find_lml()
        .ok_or_else(|| "lml CLI not found (set LML_BIN or put `lml` on PATH)".to_string())?;
    let tmp_dir = private_cache_subdir("tmp")?;
    let tmp = TempFileGuard(
        write_temp_file(&tmp_dir, "minst_lint", ".ll", ir.as_bytes())
            .map_err(|e| format!("failed to write temp IR for lint: {}", e))?,
    );
    let out = Command::new(&lml)
        .arg("lint")
        .arg(&tmp.0)
        .output()
        .map_err(|e| format!("failed to execute `{}`: {}", lml.display(), e))?;
    drop(tmp);
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        Err(format!("{}{}", stdout, stderr).trim().to_string())
    }
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if let Ok(existing) = fs::read_to_string(path)
        && existing == content
    {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create dir `{}`: {}", parent.display(), e))?;
    }
    fs::write(path, content).map_err(|e| format!("failed to write `{}`: {}", path.display(), e))
}

// Use declarations, not a substring search in user-supplied string constants.
const OPTIONAL_PACKAGES: &[(&str, &str)] = &[
    ("lml/cli", "lml_cli_"),
    ("lml/http", "lml_http_"),
    ("lml/http1", "lml_http1_"),
    ("lml/process", "lml_process_"),
    ("lml-ext/hex", "lml_hex_"),
    ("lml-ext/gfx", "lml_fb_"),
    ("lml-ext/bitmap", "lml_bitmap_"),
    ("lml-ext/window", "lml_window_"),
    ("lml-ext/audio", "lml_audio_"),
];

fn packages(ir: &str) -> Vec<&'static str> {
    let mut names = Vec::new();
    for symbol in ir
        .lines()
        .filter(|line| line.starts_with("declare "))
        .filter_map(|line| line.split_once('@').map(|(_, s)| s))
    {
        for &(name, prefix) in OPTIONAL_PACKAGES {
            if symbol.starts_with(prefix) && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort_unstable();
    names
}

// Both lml.json and the staged extension manifests contain this JSON string
// fragment. A backslash is a valid filename character on Unix.
fn local_package_prefix(dir: &Path) -> String {
    let path = dir.to_string_lossy();
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    let mut prefix = String::from("path:");
    crate::diagnostic::push_json_string_content(&mut prefix, &path);
    prefix.push('/');
    prefix
}

fn local_package_path_prefix(dir: &Path) -> String {
    let path = dir.to_string_lossy();
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    format!("path:{path}/")
}

fn rewrite_extension_manifest(
    mut manifest: JsonVal,
    std_prefix: &str,
    queue: &mut VecDeque<String>,
) -> JsonVal {
    if let JsonVal::Obj(entries) = &mut manifest {
        for (k, v) in entries.iter_mut() {
            if k == "dependencies"
                && let JsonVal::Obj(deps) = v
            {
                for (dep_name, dep_spec) in deps.iter_mut() {
                    if let JsonVal::Str(spec) = dep_spec {
                        if let Some(sub) = spec.strip_prefix("github:lml-pkg/lml-std@main#") {
                            *spec = format!("{std_prefix}{sub}");
                        } else if let Some(sub) = spec.strip_prefix("github:lml-pkg/lml-ext@main#")
                        {
                            let pkg = sub.to_string();
                            queue.push_back(pkg.clone());
                            *spec = format!("path:../{pkg}");
                        } else if let Some(sub) = spec.strip_prefix("path:../")
                            && dep_name.starts_with("lml-ext/")
                        {
                            queue.push_back(sub.to_string());
                        }
                    }
                }
            }
        }
    }
    manifest
}

// A local lml-std uses path: specs. lml rejects the same package when a
// downstream extension also requests it from GitHub. Stage only the requested
// extension packages under build/ with matching paths; never edit a checkout.
fn stage_extensions(dir: &Path, std: Option<&Path>, extras: &[&str]) -> Result<(), String> {
    let Some(std) = std else { return Ok(()) };
    let root = env_path("LML_EXT_DIR").unwrap_or_else(|| std.join("../lml-ext"));
    stage_extensions_from(dir, std, &root, extras)
}

fn stage_extensions_from(
    dir: &Path,
    std: &Path,
    root: &Path,
    extras: &[&str],
) -> Result<(), String> {
    let ext_root = dir.join("build/minst-ext");
    let std_prefix = local_package_path_prefix(std);
    let mut queue: VecDeque<String> = extras
        .iter()
        .filter_map(|s| s.strip_prefix("lml-ext/"))
        .map(str::to_owned)
        .collect();
    let mut staged = HashSet::new();

    while let Some(pkg) = queue.pop_front() {
        if pkg.is_empty()
            || pkg.contains(['/', '\\'])
            || pkg == "."
            || pkg == ".."
            || !staged.insert(pkg.clone())
        {
            continue;
        }
        let src = root.join(&pkg);
        let dst = ext_root.join(&pkg);
        let manifest_path = src.join("lml-pkg.json");
        let raw_spec = fs::read_to_string(&manifest_path).map_err(|e| {
            format!(
                "cannot read lml-ext/{pkg} at {}: {e}; set LML_EXT_DIR to the lml-ext checkout",
                src.display()
            )
        })?;
        let parsed = parse_json_result(&raw_spec)
            .map_err(|e| format!("invalid JSON in `{}`: {e}", manifest_path.display()))?;
        let spec = rewrite_extension_manifest(parsed, &std_prefix, &mut queue).to_json_string();
        let mut current_ll = HashSet::new();
        for entry in fs::read_dir(&src).map_err(|e| e.to_string())? {
            let file = entry.map_err(|e| e.to_string())?;
            if file.path().extension().is_some_and(|ext| ext == "ll") {
                let name = file.file_name();
                let ir = fs::read_to_string(file.path()).map_err(|e| e.to_string())?;
                write_if_changed(&dst.join(&name), &ir)?;
                current_ll.insert(name);
            }
        }
        if let Ok(existing) = fs::read_dir(&dst) {
            for entry in existing.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "ll")
                    && !current_ll.contains(&entry.file_name())
                {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        write_if_changed(&dst.join("lml-pkg.json"), &spec)?;
    }

    if ext_root.is_dir()
        && let Ok(entries) = fs::read_dir(&ext_root)
    {
        for entry in entries.flatten() {
            let keep = entry
                .file_name()
                .to_str()
                .is_some_and(|name| staged.contains(name));
            if !keep {
                let path = entry.path();
                if path.is_dir() {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    Ok(())
}

fn render_manifest(
    name: &str,
    lml_std: Option<&Path>,
    default_opt: &str,
    extras: &[&str],
) -> String {
    let include_http = extras.contains(&"lml/http");
    let mut deps = Vec::new();
    for &name in [
        "lml/core",
        "lml/fs",
        "lml/math",
        "lml/json",
        "lml/thread",
        "lml/compress",
        "lml/net",
    ]
    .iter()
    .chain(extras)
    {
        let (ns, pkg) = name.split_once('/').unwrap();
        let (repo, root) = if ns == "lml" {
            ("lml-std", lml_std)
        } else {
            ("lml-ext", lml_std.map(|_| Path::new("build/minst-ext")))
        };
        let path = match root {
            Some(dir) => format!("{}{pkg}", local_package_prefix(dir)),
            None => format!("github:lml-pkg/{repo}@main#{pkg}"),
        };
        deps.push(format!("    \"{name}\": \"{path}\""));
    }
    let deps = deps.join(",\n");

    let linux_targets = if include_http {
        format!(
            r#"    "linux": {{
      "out": "build/{name}",
      "sources": ["runtime/entry_linux_crt.ll"]
    }},"#
        )
    } else {
        format!(
            r#"    "linux": {{
      "entry": "_start",
      "out": "build/{name}"
    }},
    "linux-x86_64": {{
      "sources": ["runtime/entry_linux_x64.ll"]
    }},
    "linux-aarch64": {{
      "sources": ["runtime/entry_linux_arm64.ll"]
    }},"#
        )
    };

    let win_libs = if include_http {
        "[\"kernel32.lib\", \"ws2_32.lib\", \"winhttp.lib\"]"
    } else {
        "[\"kernel32.lib\", \"ws2_32.lib\"]"
    };

    let platforms = if include_http {
        r#"    "linux-x86_64",
    "linux-aarch64",
    "windows-x86_64",
    "windows-aarch64""#
    } else {
        r#"    "linux-x86_64",
    "linux-aarch64",
    "windows-x86_64",
    "windows-aarch64",
    "macos-aarch64""#
    };

    format!(
        r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "platforms": [
{platforms}
  ],
  "optLevel": "{default_opt}",
  "sources": [
    "src/app.ll"
  ],
  "dependencies": {{
{deps}
  }},
  "targets": {{
{linux_targets}
    "windows": {{
      "subsystem": "console",
      "entry": "mainCRTStartup",
      "out": "build/{name}.exe",
      "sources": ["runtime/entry_win.ll"],
      "winLibs": {win_libs}
    }},
    "macos": {{
      "entry": "main",
      "out": "build/{name}",
      "sources": ["runtime/entry_macos_arm64.ll"]
    }}
  }}
}}
"#
    )
}

// Keep the file in place. Removing a held lock races new openers on
// Windows, and a slow build must never lose its lock to an age heuristic.
// Closing the owning handle releases the lock, including on process exit.
struct CrossProcessLock {
    _file: fs::File,
}

impl CrossProcessLock {
    fn acquire(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("cannot prepare build directory `{}`: {e}", dir.display()))?;
        let path = dir.join(".minst.lock");
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .and_then(|file| {
                file.lock()?;
                Ok(file)
            })
            .map_err(|e| format!("cannot lock lml workspace `{}`: {e}", path.display()))?;
        Ok(Self { _file: file })
    }
}

fn lint_and_build(
    lml: &Path,
    dir: &Path,
    output: &Path,
    opt: &str,
    target: Option<&str>,
) -> Result<(), String> {
    let shim_cache = private_cache_subdir("llvm-shims")?;
    let path = build_llvm_path(&shim_cache);
    for action in ["lint", "build"] {
        let mut command = Command::new(lml);
        command.current_dir(dir).env("PATH", &path).arg(action);
        if action == "lint" {
            command.arg("src/app.ll");
        } else {
            command
                .args(["--opt", normalize_lml_opt(opt), "-o"])
                .arg(output);
            if let Some(target) = target {
                command.arg("--target").arg(target);
            }
        }
        let result = command
            .output()
            .map_err(|e| format!("failed to run `lml {action}`: {e}"))?;
        if !result.status.success() {
            let stdout = String::from_utf8_lossy(&result.stdout);
            let stderr = String::from_utf8_lossy(&result.stderr);
            let mut error = format!("lml {action} failed:\n{stdout}{stderr}")
                .trim_end()
                .to_owned();
            if action == "build"
                && let Some(clang) = env::split_paths(&path)
                    .map(|dir| join_exe(&dir, "clang"))
                    .find(|file| file.is_file())
                && let Some(version) = llvm_major(&clang)
                && version < 23
            {
                error.push_str(&format!(
                    "\nFound Clang {version} at `{}`. Native builds require LLVM 23. Set LLVM_BIN to its bin directory.",
                    clang.display()
                ));
            }
            return Err(error);
        }
    }
    Ok(())
}

/// Replace regular files by name without truncating another hard link.
pub fn write_llvm_ir(output: &Path, ir: &str) -> std::io::Result<()> {
    if output.metadata().is_ok_and(|meta| !meta.is_file()) {
        // Pipes and devices cannot be replaced by a regular file.
        return fs::write(output, ir);
    }
    StagedOutput::text(output, ir)?.publish()
}

// Publish by rename so concurrent launches only see completed executables.
fn publish_binary(built: &Path, output: &Path) -> std::io::Result<()> {
    fs::create_dir_all(output_parent(output))?;
    match fs::rename(built, output) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            // A workspace in a different filesystem needs one private copy
            // next to the destination before the atomic replacement.
            replace_output(output, |sibling| fs::copy(built, sibling).map(|_| ()))?;
            let _ = fs::remove_file(built);
            Ok(())
        }
        result => result,
    }
}

fn build_and_publish(
    lml: &Path,
    dir: &Path,
    output: &Path,
    opt: &str,
    target: Option<&str>,
) -> Result<(), String> {
    let build = dir.join("build");
    fs::create_dir_all(&build)
        .map_err(|e| format!("failed to create `{}`: {e}", build.display()))?;
    let suffix = if target_is_windows(target) {
        ".exe"
    } else {
        ""
    };
    let staged = reserve_output(&build, output, suffix)
        .map_err(|e| format!("cannot stage in `{}`: {e}", build.display()))?;
    let relative = staged.strip_prefix(dir).expect("staged in build directory");
    let result = lint_and_build(lml, dir, relative, opt, target).and_then(|()| {
        publish_binary(&staged, output)
            .map_err(|e| format!("failed to publish `{}`: {e}", output.display()))
    });
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

/// Builds a native binary from emitted minst LLVM 23 IR using `lml` + `lml-std`.
/// Uses pure Zero-CRT by default; enables `lml/http` on-demand only when the IR references `@lml_http_`.
pub fn build_binary_with_lml(
    ir: &str,
    bin_out: &Path,
    opt_level: &str,
    target: Option<&str>,
) -> Result<(), String> {
    let lml = find_lml().ok_or_else(|| {
        "lml CLI not found (install https://github.com/lml-pkg/lml or set LML_BIN)".to_string()
    })?;
    let lml_std = find_lml_std().ok_or_else(|| {
        "lml-std checkout not found (clone https://github.com/lml-pkg/lml-std or set LML_STD_DIR)"
            .to_string()
    })?;

    let extras = packages(ir);
    let cache_dir = private_cache_subdir(if extras.contains(&"lml/http") {
        HTTP_CACHE
    } else {
        DEFAULT_CACHE
    })?;
    let _lock = CrossProcessLock::acquire(&cache_dir)?;
    fs::create_dir_all(cache_dir.join("src"))
        .map_err(|e| format!("failed to prepare lml cache dir: {}", e))?;
    fs::create_dir_all(cache_dir.join("runtime"))
        .map_err(|e| format!("failed to prepare lml runtime dir: {}", e))?;

    for (path, contents) in RUNTIME_FILES {
        write_if_changed(&cache_dir.join(path), contents)?;
    }

    stage_extensions(&cache_dir, Some(&lml_std), &extras)?;
    let manifest = render_manifest("minst_app", Some(&lml_std), "O0", &extras);
    write_if_changed(&cache_dir.join("lml.json"), &manifest)?;

    let app_ll = cache_dir.join("src/app.ll");
    fs::write(&app_ll, ir).map_err(|e| format!("failed to write `{}`: {}", app_ll.display(), e))?;

    build_and_publish(&lml, &cache_dir, bin_out, opt_level, target)
}

/// Check a project output relative to the project directory.
pub fn project_output_conflict(dir: &Path, output: &Path, emit_ir: bool) -> Option<PathBuf> {
    project_output_conflict_for_entry(dir, Path::new("src/main.ms"), output, emit_ir)
}

/// A single-file invocation can start outside both the entry and output projects.
pub fn project_output_conflict_for_entry(
    dir: &Path,
    entry: &Path,
    output: &Path,
    emit_ir: bool,
) -> Option<PathBuf> {
    let dir = std::path::absolute(dir).ok()?;
    let dest = crate::publication_path(&dir.join(output));
    let matches = crate::output_matches(&dest);
    let mut seen = std::collections::HashSet::new();
    for path in [&dir, &dir.join(entry), &dest] {
        // Check both spellings. An alias can be declared by its own project
        // and point into another one, even with missing output directories.
        let resolved = path.ancestors().find_map(|p| p.canonicalize().ok());
        for root in std::iter::once(path).chain(resolved.as_ref()) {
            for parent in root.ancestors() {
                if !seen.insert(parent.to_path_buf()) {
                    break;
                }
                let file = parent.join("lml.json");
                if !file.is_file() {
                    continue;
                }
                let manifest = fs::read_to_string(file)
                    .ok()
                    .and_then(|text| parse_json(&text))
                    .unwrap_or(JsonVal::Null);
                if let Some(input) = conflicting_project_input(parent, &manifest, &matches, emit_ir)
                {
                    return Some(input);
                }
            }
        }
    }
    None
}

// Also reserved as project names: the default executable is build/<name>.
const BUILD_ENTRIES: [&str; 3] = [".minst.lock", "obj", "minst-ext"];

fn conflicting_project_input(
    dir: &Path,
    manifest: &JsonVal,
    matches: impl Fn(&Path) -> bool,
    emit_ir: bool,
) -> Option<PathBuf> {
    let mut inputs = vec!["lml.json", "lml.lock", "src/main.ms"];
    inputs.extend(RUNTIME_FILES.map(|(name, _)| name));
    if !emit_ir {
        inputs.push("src/app.ll");
    }
    // Keep sources for every target intact, including inactive entry shims.
    let targets = match manifest.get("targets") {
        Some(JsonVal::Obj(entries)) => entries.as_slice(),
        _ => &[],
    };
    for config in std::iter::once(manifest).chain(targets.iter().map(|(_, value)| value)) {
        for field in ["sources", "testSources"] {
            for item in config
                .get(field)
                .and_then(JsonVal::as_arr)
                .unwrap_or_default()
            {
                if let JsonVal::Str(path) = item
                    && !(emit_ir && Path::new(path) == Path::new("src/app.ll"))
                {
                    inputs.push(path);
                }
            }
        }
        inputs.extend(config.get_str("rc"));
        inputs.extend(config.get_str("profile"));
    }
    let build = dir.join("build");
    inputs
        .into_iter()
        .map(|input| dir.join(input))
        .chain(BUILD_ENTRIES.iter().map(|name| build.join(name)))
        .find(|path| matches(path))
}

/// Builds directly inside a `minst` + `lml` project directory using the project's own `lml.json`,
/// preserving any user-declared `dependencies`, custom `.ll` sources, and `lml.lock`.
pub fn build_project_with_lml(
    project_dir: &Path,
    ir: &str,
    bin_out: &Path,
    opt_level: &str,
    target: Option<&str>,
) -> Result<(), String> {
    build_project(project_dir, ir, bin_out, opt_level, target, false)
}

/// Resolve imports and link the harness against the same nearest project,
/// including when a directory spans several independent projects.
#[derive(Default)]
pub(crate) struct TestContext {
    project: Option<PathBuf>,
    pub(crate) entry_dir: Option<PathBuf>,
}

impl TestContext {
    pub(crate) fn discover(file: &Path) -> std::io::Result<Self> {
        let source = file.canonicalize()?;
        let project = source
            .ancestors()
            .skip(1)
            .find(|dir| dir.join("lml.json").is_file() && dir.join("src/main.ms").is_file())
            .map(Path::to_owned);
        let entry_dir = project
            .as_ref()
            .map(|p| p.join("src"))
            .filter(|src| source.starts_with(src));
        Ok(Self { project, entry_dir })
    }

    pub(crate) fn build(&self, ir: &str, bin_out: &Path, opt_level: &str) -> Result<(), String> {
        if let Some(root) = &self.project {
            build_project(root, ir, bin_out, opt_level, None, true)
        } else {
            build_binary_with_lml(ir, bin_out, opt_level, None)
        }
    }
}

struct TestModuleGuard {
    app: PathBuf,
    previous: Option<PathBuf>,
    armed: bool,
}

impl TestModuleGuard {
    fn restore_now(&mut self) -> Result<(), String> {
        if !self.armed {
            return Ok(());
        }
        self.armed = false;
        match self.previous.take() {
            Some(path) => fs::rename(&path, &self.app).map_err(|e| {
                format!(
                    "could not restore {} from {}: {e}",
                    self.app.display(),
                    path.display()
                )
            }),
            None => match fs::remove_file(&self.app) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("could not remove {}: {e}", self.app.display()))
                }
                _ => Ok(()),
            },
        }
    }
}

impl Drop for TestModuleGuard {
    fn drop(&mut self) {
        let _ = self.restore_now();
    }
}

struct ManifestRestoreGuard {
    path: PathBuf,
    original: String,
    armed: bool,
}

impl ManifestRestoreGuard {
    fn restore_now(&mut self) -> Result<(), String> {
        if !self.armed {
            return Ok(());
        }
        self.armed = false;
        replace_output(&self.path, |tmp| fs::write(tmp, &self.original))
            .map_err(|e| format!("failed to restore lml.json: {e}"))
    }
}

impl Drop for ManifestRestoreGuard {
    fn drop(&mut self) {
        let _ = self.restore_now();
    }
}

// The project lock spans staging, linking, and restoration. A harness must
// never survive a successful, failed, or panicking test build as the application module.
fn with_test_module(
    app: &Path,
    ir: &str,
    link: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let previous = match app.symlink_metadata() {
        Ok(meta) if meta.is_file() || meta.is_symlink() => {
            let saved = reserve_output(output_parent(app), app, "").map_err(|e| e.to_string())?;
            if let Err(e) = fs::rename(app, &saved) {
                let _ = fs::remove_file(&saved);
                return Err(format!("failed to save {}: {e}", app.display()));
            }
            Some(saved)
        }
        Ok(_) => return Err(format!("expected a file at {}", app.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    let mut guard = TestModuleGuard {
        app: app.to_owned(),
        previous,
        armed: true,
    };
    let result = replace_output(app, |tmp| fs::write(tmp, ir))
        .map_err(|e| format!("failed to stage test module: {e}"))
        .and_then(|()| link());
    guard.restore_now()?;
    result
}

// An unchanged scaffold can refer to the selected checkout through a
// different absolute path after a cwd change. Compare physical locations,
// but keep the original spelling for the byte check and staged packages.
fn scaffold_std_dir<'a>(dir: &'a Path, dependencies: Option<&'a JsonVal>) -> &'a Path {
    if let Some(stored) = dependencies
        .and_then(|deps| deps.get_str("lml/core"))
        .and_then(|s| s.strip_prefix("path:"))
        .and_then(|s| s.strip_suffix("/core"))
        .map(Path::new)
        && stored.is_absolute()
        && stored != dir
        && let (Ok(a), Ok(b)) = (stored.canonicalize(), dir.canonicalize())
        && a == b
    {
        return stored;
    }
    dir
}

fn build_project(
    project_dir: &Path,
    ir: &str,
    bin_out: &Path,
    opt_level: &str,
    target: Option<&str>,
    test: bool,
) -> Result<(), String> {
    let lml = find_lml().ok_or_else(|| {
        "lml CLI not found (install https://github.com/lml-pkg/lml or set LML_BIN)".to_string()
    })?;

    // Manifest refresh, staging, lint, link and publishing the result form
    // one operation for builds sharing this project.
    let _lock = CrossProcessLock::acquire(&project_dir.join("build"))?;
    // Only refresh manifests that still match our scaffold byte for byte.
    // Hand-edited lml.json files (including dependency pins) are user-owned.
    let manifest = project_dir.join("lml.json");
    let current = fs::read_to_string(&manifest)
        .map_err(|e| format!("failed to read `{}`: {e}", manifest.display()))?;
    let parsed =
        parse_json_result(&current).map_err(|e| format!("invalid JSON in lml.json: {e}"))?;
    if !matches!(parsed, JsonVal::Obj(_)) {
        return Err("expected a JSON object in lml.json".into());
    }
    let destination = project_dir.join(bin_out);
    let matches = crate::output_matches(&destination);
    if let Some(input) = conflicting_project_input(project_dir, &parsed, matches, false) {
        return Err(format!(
            "output would overwrite project input {}",
            input.display()
        ));
    }
    let mut manifest_guard = None;
    if let Some(name) = parsed.get_str("name") {
        let dependencies = parsed.get("dependencies");
        let mut old: Vec<_> = OPTIONAL_PACKAGES
            .iter()
            .map(|&(pkg, _)| pkg)
            .filter(|pkg| dependencies.is_some_and(|deps| deps.get(pkg).is_some()))
            .collect();
        old.sort_unstable();
        let local = find_lml_std();
        let std = local
            .as_deref()
            .map(|dir| scaffold_std_dir(dir, dependencies));
        if current == render_manifest(name, std, "O2", &old) {
            let extras = packages(ir);
            stage_extensions(project_dir, std, &extras)?;
            if extras.contains(&"lml/http")
                && !project_dir.join("runtime/entry_linux_crt.ll").exists()
            {
                write_if_changed(
                    &project_dir.join("runtime/entry_linux_crt.ll"),
                    ENTRY_LINUX_CRT_LL,
                )?;
            }
            if old != extras {
                let updated = render_manifest(name, std, "O2", &extras);
                replace_output(&manifest, |tmp| fs::write(tmp, updated))
                    .map_err(|e| format!("failed to refresh lml.json: {e}"))?;
                if test {
                    manifest_guard = Some(ManifestRestoreGuard {
                        path: manifest.clone(),
                        original: current,
                        armed: true,
                    });
                }
            }
        }
    }
    let app_ll = project_dir.join("src/app.ll");
    if test {
        let result = with_test_module(&app_ll, ir, || {
            build_and_publish(&lml, project_dir, bin_out, opt_level, target)
        });
        if let Some(mut guard) = manifest_guard {
            guard.restore_now()?;
        }
        return result;
    }
    if let Some(parent) = app_ll.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {}", parent.display(), e))?;
    }
    // Publish the generated module by name so another link to a source file
    // can never be truncated during staging.
    replace_output(&app_ll, |tmp| fs::write(tmp, ir))
        .map_err(|e| format!("failed to write `{}`: {}", app_ll.display(), e))?;

    // lml already installs project-local outputs by rename and can reuse a
    // matching link stamp. Outputs outside the project require our own stage.
    if bin_out.is_absolute()
        || bin_out
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return build_and_publish(&lml, project_dir, &destination, opt_level, target);
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    lint_and_build(&lml, project_dir, bin_out, opt_level, target)
}

#[derive(Debug, Clone)]
pub struct ProjectConfig {
    pub name: String,
    pub root_dir: PathBuf,
    pub entry_file: PathBuf,
    pub default_opt: Option<String>,
}

/// Detects a `minst` + `lml` project in `dir` (`lml.json` + `src/main.ms`).
pub fn detect_project(dir: &Path) -> Option<ProjectConfig> {
    detect_project_for_target(dir, None)
}

/// Use lml's root, OS and OS-architecture order for the selected build target.
pub fn detect_project_for_target(dir: &Path, target: Option<&str>) -> Option<ProjectConfig> {
    let manifest_path = dir.join("lml.json");
    let entry_file = dir.join("src/main.ms");
    if !manifest_path.is_file() || !entry_file.is_file() {
        return None;
    }
    // Presence identifies the project. The locked build reports the actual
    // error if the manifest is unreadable or malformed.
    let parsed = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|text| parse_json(&text))
        .unwrap_or(JsonVal::Null);
    let name = parsed
        .get_str("name")
        .into_iter()
        .chain(dir.file_name().and_then(|s| s.to_str()))
        .find(|s| validate_project_name(s).is_ok())
        .unwrap_or("minst_app")
        .to_owned();
    let default_opt = project_opt(&parsed, target).map(str::to_owned);
    Some(ProjectConfig {
        name,
        root_dir: dir.to_path_buf(),
        entry_file,
        default_opt,
    })
}

fn project_opt<'a>(manifest: &'a JsonVal, target: Option<&str>) -> Option<&'a str> {
    let root = manifest.get_str("optLevel");
    let Some(JsonVal::Obj(targets)) = manifest.get("targets") else {
        return root;
    };
    let (os, arch) = target
        .and_then(|t| t.split_once('-'))
        .unwrap_or((env::consts::OS, env::consts::ARCH));
    let (long, short) = match arch.to_ascii_lowercase().as_str() {
        "x64" | "x86_64" => ("x86_64", "x64"),
        "arm64" | "aarch64" => ("aarch64", "arm64"),
        _ => (arch, arch),
    };
    let mut os_opt = None;
    let mut arch_opt = None;
    for (key, settings) in targets {
        let Some(level) = settings.get_str("optLevel") else {
            continue;
        };
        if key.eq_ignore_ascii_case(os) {
            os_opt = Some(level);
        } else if let Some((platform, cpu)) = key.split_once('-')
            && platform.eq_ignore_ascii_case(os)
            && (cpu.eq_ignore_ascii_case(long) || cpu.eq_ignore_ascii_case(short))
        {
            arch_opt = Some(level);
        }
    }
    arch_opt.or(os_opt).or(root)
}

fn validate_project_name(name: &str) -> Result<(), &'static str> {
    // lml reads the manifest name into a 128-byte NUL-terminated buffer.
    if name.len() >= 128 {
        return Err("project name exceeds the lml limit of 127 UTF-8 bytes");
    }
    if name.trim().is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '"', '<', '>', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return Err("expected a non-empty project name valid as a portable file name");
    }
    if BUILD_ENTRIES.iter().any(|s| s.eq_ignore_ascii_case(name)) {
        return Err("project name conflicts with a reserved build directory or lock file");
    }
    // Windows recognizes device names even with an extension, including
    // superscript port numbers (e.g. COM¹.exe).
    let base = name
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let port = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || port
            .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']) || matches!(n, "¹" | "²" | "³"))
    {
        return Err("project name is a reserved Windows device name");
    }
    Ok(())
}

/// Scaffolds a cross-platform Zero-CRT `minst` + `lml` project directory.
pub fn init_project(dir: &Path, name: &str) -> Result<(), String> {
    validate_project_name(name)?;
    let local_std = find_lml_std();
    let manifest = render_manifest(name, local_std.as_deref(), "O2", &[]);
    let name = name.replace('{', "\\{").replace('}', "\\}");
    let main_ms = format!(
        r#"fn greeting(target: str) -> str {{
    return "Hello from {{target}} (Zero-CRT minst + lml)!"
}}

fn main() {{
    print(greeting("{name}"))
}}

test "greets project" {{
    assert greeting("{name}") == "Hello from {name} (Zero-CRT minst + lml)!"
}}
"#
    );
    let files = [
        ("lml.json", manifest.as_str()),
        ("src/main.ms", main_ms.as_str()),
    ];
    // Preflight every file before creating any. Repeating init with the same
    // scaffold is harmless, even if an unrelated file is present.
    let mut missing = Vec::new();
    for (relative, content) in files.into_iter().chain(RUNTIME_FILES) {
        let path = dir.join(relative);
        match fs::read(&path) {
            Ok(existing) if existing == content.as_bytes() => (),
            Ok(_) => return Err(format!("refusing to overwrite `{}`", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push((path, content)),
            Err(e) => return Err(format!("failed to read `{}`: {e}", path.display())),
        }
    }
    for (path, content) in missing {
        fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::File::create_new(&path))
            .and_then(|mut file| file.write_all(content.as_bytes()))
            .map_err(|e| format!("failed to initialize `{}`: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::create_temp_dir;

    #[test]
    fn cache_root_resolution_prefers_xdg_then_home_then_uid_temp() {
        #[cfg(unix)]
        {
            let xdg = resolve_cache_root_from(
                Some(OsString::from("/var/cache/custom")),
                None,
                Some(PathBuf::from("/home/alice")),
                PathBuf::from("/tmp"),
                Some(1000),
            );
            assert_eq!(xdg, PathBuf::from("/var/cache/custom/minst"));

            // Relative XDG_CACHE_HOME is ignored per XDG spec
            let rel_xdg = resolve_cache_root_from(
                Some(OsString::from("relative/cache")),
                None,
                Some(PathBuf::from("/home/alice")),
                PathBuf::from("/tmp"),
                Some(1000),
            );
            assert_eq!(rel_xdg, PathBuf::from("/home/alice/.cache/minst"));

            let uid_fallback =
                resolve_cache_root_from(None, None, None, PathBuf::from("/tmp"), Some(4242));
            assert_eq!(uid_fallback, PathBuf::from("/tmp/minst-uid-4242"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_rejects_symlinks_and_group_world_modes() {
        use std::os::unix::fs::PermissionsExt;

        let base = create_temp_dir(&env::temp_dir(), "minst_priv_dir").unwrap();
        let ok_dir = base.join("good");
        ensure_private_dir(&ok_dir).expect("should create 0o700 dir");
        let mode = fs::symlink_metadata(&ok_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o077, 0);

        // Group/world-accessible directory must be rejected
        let loose = base.join("loose");
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(ensure_private_dir(&loose).is_err());

        // Symlink must be rejected even if pointing to a 0o700 directory
        let link = base.join("link");
        std::os::unix::fs::symlink(&ok_dir, &link).unwrap();
        assert!(ensure_private_dir(&link).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_module_and_manifest_guards_restore_on_panic() {
        let dir = create_temp_dir(&env::temp_dir(), "minst_restore_guard").unwrap();
        let app = dir.join("app.ll");
        let manifest = dir.join("lml.json");
        fs::write(&app, "; original app").unwrap();
        fs::write(&manifest, r#"{"name":"orig"}"#).unwrap();

        let panicked = std::panic::catch_unwind(|| {
            let _manifest_guard = ManifestRestoreGuard {
                path: manifest.clone(),
                original: r#"{"name":"orig"}"#.to_string(),
                armed: true,
            };
            fs::write(&manifest, r#"{"name":"temp"}"#).unwrap();
            let _ = with_test_module(&app, "; test harness", || -> Result<(), String> {
                assert_eq!(fs::read_to_string(&app).unwrap(), "; test harness");
                panic!("simulated linker panic");
            });
        });
        assert!(panicked.is_err());
        assert_eq!(fs::read_to_string(&app).unwrap(), "; original app");
        assert_eq!(fs::read_to_string(&manifest).unwrap(), r#"{"name":"orig"}"#);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_extensions_removes_stale_files_and_rewrites_dependencies_structurally() {
        let root = create_temp_dir(&env::temp_dir(), "minst_stage_ext").unwrap();
        let std_dir = root.join("lml-std");
        let ext_src = root.join("lml-ext").join("hex");
        let work_dir = root.join("work");
        fs::create_dir_all(&std_dir).unwrap();
        fs::create_dir_all(&ext_src).unwrap();
        fs::create_dir_all(&work_dir).unwrap();

        fs::write(ext_src.join("hex.ll"), "; hex current").unwrap();
        fs::write(
            ext_src.join("lml-pkg.json"),
            r#"{
  "name": "lml-ext/hex",
  "description": "github:lml-pkg/lml-std@main#core stays intact in description",
  "dependencies": {
    "lml/core": "github:lml-pkg/lml-std@main#core"
  }
}"#,
        )
        .unwrap();

        // Pre-populate stale .ll file inside hex and a stale unused extension dir
        let stale_ll = work_dir.join("build/minst-ext/hex/old_stale.ll");
        let stale_pkg = work_dir.join("build/minst-ext/obsolete/stale.ll");
        fs::create_dir_all(stale_ll.parent().unwrap()).unwrap();
        fs::create_dir_all(stale_pkg.parent().unwrap()).unwrap();
        fs::write(&stale_ll, "; stale").unwrap();
        fs::write(&stale_pkg, "; obsolete").unwrap();

        stage_extensions_from(&work_dir, &std_dir, &root.join("lml-ext"), &["lml-ext/hex"])
            .unwrap();

        assert!(work_dir.join("build/minst-ext/hex/hex.ll").is_file());
        assert!(!stale_ll.exists(), "stale .ll file must be removed");
        assert!(
            !work_dir.join("build/minst-ext/obsolete").exists(),
            "stale package directory must be removed"
        );
        let staged_manifest =
            fs::read_to_string(work_dir.join("build/minst-ext/hex/lml-pkg.json")).unwrap();
        let parsed = parse_json(&staged_manifest).unwrap();
        // Description was NOT mutated by raw string replacement
        assert_eq!(
            parsed.get_str("description"),
            Some("github:lml-pkg/lml-std@main#core stays intact in description")
        );
        // Dependency WAS rewritten to path:...
        let dep = parsed
            .get("dependencies")
            .and_then(|d| d.get_str("lml/core"))
            .unwrap();
        assert!(dep.starts_with("path:") && dep.ends_with("/core"), "{dep}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn entry_shims_and_host_target_matching() {
        assert!(ENTRY_LINUX_X64_LL.contains("xorq %rbp, %rbp"));
        assert!(ENTRY_WINDOWS_LL.contains("%not_argv0 = icmp ne i32 %cur_argc, 0"));
        assert!(ENTRY_WINDOWS_LL.contains("%do_bs = and i1 %is_bs, %not_argv0"));

        assert!(target_matches_platform("linux-x86_64", "linux", "x86_64"));
        assert!(target_matches_platform("linux-x64", "linux", "x86_64"));
        assert!(target_matches_platform(
            "x86_64-unknown-linux-gnu",
            "linux",
            "x86_64"
        ));
        assert!(!target_matches_platform(
            "windows-x86_64",
            "linux",
            "x86_64"
        ));
        assert!(!target_matches_platform("linux-aarch64", "linux", "x86_64"));
        assert!(!target_matches_platform("macos-arm64", "linux", "x86_64"));
        assert!(target_matches_platform("macos-arm64", "macos", "aarch64"));
        assert!(target_matches_platform(
            "aarch64-apple-darwin",
            "macos",
            "aarch64"
        ));
        assert!(target_matches_platform("windows-x64", "windows", "x86_64"));
    }
}
