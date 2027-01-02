use super::helpers::*;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;

use minst::test_runner::{TestOptions, run_tests_configured};
use minst::{check_source, compile_to_llvm_ir};

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("minst_reg_{tag}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn lsp_frame(payload: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", payload.len(), payload)
}

#[test]
fn http_url_userinfo_target_and_post_content_type_validation() {
    let parse_src = r#"
use std.http
use std.str

extern fn __minst_live_alloc_count() -> i64

fn exercise() -> Result<(), str> {
    let ok_url = http.parse_url("https://example.com:8443/path?k=1#frag")?
    assert ok_url.secure && ok_url.host == "example.com" && ok_url.port == 8443 && ok_url.target == "/path?k=1"

    let ipv6 = http.parse_url("http://[::1]:8080/api")?
    assert !ipv6.secure && ipv6.host == "[::1]" && ipv6.port == 8080 && ipv6.target == "/api"

    // Userinfo '@' in authority must be rejected.
    assert http.parse_url("http://user@example.com/") == err("invalid host or port")
    assert http.parse_url("https://user:pass@example.com/a") == err("invalid host or port")

    // Spaces and control bytes (including CR/LF/TAB/DEL) in target must be rejected.
    assert http.parse_url("http://example.com/a b") == err("invalid URL target")
    assert http.parse_url("http://example.com/a\r\nHost: evil") == err("invalid URL target")
    assert http.parse_url("http://example.com/a\nb") == err("invalid URL target")
    assert http.parse_url("http://example.com/a\tb") == err("invalid URL target")
    let del = str.from_chars([127 as char])
    assert http.parse_url("http://example.com/a" + del) == err("invalid URL target")
    return ok(())
}

fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("http_parse_url_validation.ms", parse_src, "");

    #[cfg(any(target_os = "linux", windows))]
    {
        let post_src = r#"
use std.http
use std.str

extern fn __minst_live_alloc_count() -> i64

fn exercise() -> Result<(), str> {
    let nul = str.from_chars([0 as char])
    let del = str.from_chars([127 as char])
    let ctrl = str.from_chars([31 as char])
    assert http.post("http://127.0.0.1:1/x", "body", "text/plain\r\nX-Injected: 1") == err("invalid content type")
    assert http.post("http://127.0.0.1:1/x", "body", "text/plain\nX-Injected: 1") == err("invalid content type")
    assert http.post("http://127.0.0.1:1/x", "body", "text/plain\r") == err("invalid content type")
    assert http.post("http://127.0.0.1:1/x", "body", "text/plain" + nul) == err("invalid content type")
    assert http.post("http://127.0.0.1:1/x", "body", "text/plain" + ctrl) == err("invalid content type")
    assert http.post("http://127.0.0.1:1/x", "body", "text/plain" + del) == err("invalid content type")
    return ok(())
}

fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
        assert_ownership_modes("http_post_content_type_validation.ms", post_src, "");
    }
}

#[test]
fn fs_file_and_net_tcp_stream_fields_are_private() {
    for src in [
        "use std.fs\nfn main() { let _ = fs.File { fd: 1 } }",
        "use std.fs\nfn main() { let _ = fs.File {} }",
        "use std.fs\nfn inspect(f: fs.File) -> i64 { return f.fd }",
        "use std.net\nfn main() { let _ = net.TcpStream { fd: 1 } }",
        "use std.net\nfn main() { let _ = net.TcpStream {} }",
        "use std.net\nfn inspect(s: net.TcpStream) -> i64 { return s.fd }",
    ] {
        assert_rejected(src, "E216");
    }
    // Missing field on a record whose fields are public still reports E208.
    assert_rejected(
        "type Pair { pub a: i32, pub b: i32 }\nfn main() { let _ = Pair { a: 1 } }",
        "E208",
    );
}

#[test]
fn compress_corrupt_4k_ff_fails_immediately_without_amplification() {
    let dir = unique_temp_dir("compress_corrupt");
    let file = dir.join("corrupt.ms");
    let test_src = r#"use std.compress

test "corrupt 4k ff fails without retry amplification" {
    var bad: [u8] = []
    for _ in 0..4096 {
        bad.push(255)
    }
    assert compress.inflate(bad) == err("decompression failed")
    assert compress.zlib_decompress(bad) == err("decompression failed")
}
"#;
    fs::write(&file, test_src).unwrap();

    let options = TestOptions {
        stats: true,
        ..Default::default()
    };
    let report = run_tests_configured(&file, None, "O0", options);
    assert_eq!((report.passed, report.failed), (1, 0), "{report:?}");
    let stats = report.results[0].stats.unwrap();
    // Only the 4 KiB input list buffer (~8 KiB with doubling); never ~12.6 MiB retry amplification.
    assert!(
        stats.allocated_bytes <= 16384,
        "unexpected decompression allocation amplification: {stats:?}"
    );

    let mc_src = r#"
use std.compress
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    var bad: [u8] = []
    for _ in 0..4096 {
        bad.push(255)
    }
    assert compress.inflate(bad) == err("decompression failed")
    assert compress.zlib_decompress(bad) == err("decompression failed")
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("compress_corrupt_4k.ms", mc_src, "");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn process_run_filter_handles_200kib_duplex_without_deadlock() {
    let src = r#"
use std.process
use std.str

extern fn __minst_live_alloc_count() -> i64

fn exercise() -> Result<(), str> {
    let payload = str.repeat("0123456789abcdef", 12800)
    assert len(payload) == 204800
    let echoed = process.run_filter(["/bin/cat"], payload)?
    assert len(echoed) == 204800
    assert echoed == payload
    return ok(())
}

fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("process_duplex_200k.ms", src, "");
}

#[test]
fn path_stem_handles_dotfiles_and_multi_extensions() {
    let src = r#"
use std.path

extern fn __minst_live_alloc_count() -> i64

fn exercise() {
    assert path.stem(".bashrc") == ".bashrc"
    assert path.stem("/a/.env") == ".env"
    assert path.stem(".a.b") == ".a"
    assert path.stem(".") == "."
    assert path.stem("..") == ".."
    assert path.stem("a.tar.gz") == "a.tar"
    assert path.stem("dir/.hidden/") == ".hidden"
    assert path.stem("D:\\dir\\.env\\") == ".env"
}

fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("path_stem_dotfiles.ms", src, "");
}

#[test]
fn json_value_layout_size_is_64_bytes_normal_and_memory_check() {
    let src = r#"
use std.json

fn main() {
    assert size_of<json.Value>() == 64
}
"#;
    assert_ownership_modes("json_value_size_64.ms", src, "");
}

#[test]
fn json_deep_25k_array_and_object_stringify_clone_drop_stack_safe() {
    let src = r#"
use std.json
use std.str

extern fn __minst_live_alloc_count() -> i64

fn exercise() -> Result<(), str> {
    // 1. 25,000-deep Array: build, stringify, clone, re-stringify, drop
    var deep_arr = json.Value.Null
    for _ in 0..25000 {
        var xs: [json.Value] = []
        xs.push(replace(mut deep_arr, json.Value.Null))
        deep_arr = json.Value.Array(replace(mut xs, []))
    }
    let arr_str = json.stringify(deep_arr)
    assert len(arr_str) == 50004
    assert str.starts_with(arr_str, "[[[[")
    assert str.ends_with(arr_str, "null" + str.repeat("]", 25000))
    let arr_copy = clone(deep_arr)
    assert json.stringify(arr_copy) == arr_str

    // 2. 25,000-deep Object: build, stringify, clone, re-stringify, drop
    var deep_obj = json.Value.Int(7)
    for _ in 0..25000 {
        var obj = Map<str, json.Value>.new()
        obj.insert("k", replace(mut deep_obj, json.Value.Null))
        deep_obj = json.Value.Object(replace(mut obj, Map<str, json.Value>.new()))
    }
    let obj_str = json.stringify(deep_obj)
    assert len(obj_str) == 150001
    assert str.starts_with(obj_str, "\{\"k\":\{\"k\":")
    assert str.ends_with(obj_str, "7" + str.repeat("}", 25000))
    let obj_copy = clone(deep_obj)
    assert json.stringify(obj_copy) == obj_str

    // 3. Pretty-printing nested trees + tombstoned objects (all deleted keys -> "{}")
    var m = Map<str, json.Value>.new()
    m.insert("gone", json.Value.Bool(true))
    let _ = m.remove("gone")
    assert json.stringify(json.Value.Object(clone(m))) == "\{}"
    assert json.stringify_pretty(json.Value.Object(m), 2) == "\{}"

    var m2 = Map<str, json.Value>.new()
    m2.insert("drop_me", json.Value.Int(1))
    m2.insert("keep_a", json.Value.Str("hi\n\"q\""))
    m2.insert("drop_mid", json.Value.Float(1.5))
    m2.insert("keep_b", json.Value.Array([json.Value.Bool(false), json.Value.Null]))
    let _ = m2.remove("drop_me")
    let _ = m2.remove("drop_mid")
    let pretty = json.stringify_pretty(json.Value.Object(m2), 2)
    assert json.parse(pretty)? == json.parse("\{\"keep_a\":\"hi\\n\\\"q\\\"\",\"keep_b\":[false,null]}")?

    var nested_pretty = json.Value.Int(42)
    for _ in 0..80 {
        var xs: [json.Value] = []
        xs.push(replace(mut nested_pretty, json.Value.Null))
        nested_pretty = json.Value.Array(replace(mut xs, []))
    }
    let pretty_nested = json.stringify_pretty(nested_pretty, 2)
    assert contains(pretty_nested, "42")
    return ok(())
}

fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("json_deep_25k.ms", src, "");
    let ir = compile_to_llvm_ir("json_deep_25k.ms", src).llvm_ir.unwrap();
    let body = ir_body(&ir, "minst_mod_std.json.write_value");
    assert!(
        !body.contains("@__minst_clone_"),
        "write_value must not clone values"
    );
}

#[test]
fn map_float_and_optional_float_keys_canonicalize_nan_and_negative_zero() {
    let src = r#"
use std.math

extern fn __minst_live_alloc_count() -> i64

fn exercise() {
    let nan1 = 0.0 / 0.0
    let nan2 = -nan1
    let nan3 = math.sqrt(-1.0)
    // Regular IEEE 754 equality keeps NaN != NaN.
    assert nan1 != nan1
    assert !(nan1 == nan2)

    var m = Map<f64, i32>.new()
    m.insert(nan1, 10)
    m.insert(nan2, 20)
    m.insert(nan3, 30)
    assert len(m) == 1
    assert contains(m, nan1)
    assert contains(m, nan2)
    assert get(m, nan3) == some(30)
    assert m == m
    assert m == clone(m)

    m.insert(-0.0, 1)
    m.insert(0.0, 2)
    assert len(m) == 2
    assert get(m, -0.0) == some(2)
    assert get(m, 0.0) == some(2)
    assert m.remove(nan2)
    assert len(m) == 1
    assert !contains(m, nan1)

    // f32 keys
    let f_zero: f32 = 0.0
    let fnan1: f32 = f_zero / f_zero
    let fnan2: f32 = -fnan1
    assert fnan1 != fnan1
    var mf = Map<f32, i32>.new()
    mf.insert(fnan1, 7)
    mf.insert(fnan2, 9)
    assert len(mf) == 1
    assert contains(mf, fnan1)
    assert get(mf, fnan2) == some(9)
    assert mf == mf
    assert mf.remove(fnan1)
    assert is_empty(mf)

    // Compound float keys: f64?
    var mo = Map<f64?, i32>.new()
    mo.insert(some(nan1), 100)
    mo.insert(some(nan3), 200)
    mo.insert(some(-0.0), 1)
    mo.insert(some(0.0), 2)
    mo.insert(none, 3)
    assert len(mo) == 3
    assert contains(mo, some(nan2))
    assert get(mo, some(nan2)) == some(200)
    assert get(mo, some(-0.0)) == some(2)
    assert get(mo, none) == some(3)
    assert mo == mo
    assert mo.remove(some(nan1))
    assert len(mo) == 2
}

fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("map_float_nan_keys.ms", src, "");
}

#[test]
fn interpolation_15_parts_and_multi_arg_print_minimize_allocs_and_copies() {
    let dir = unique_temp_dir("interp_15");
    let file = dir.join("interp.ms");
    let test_src = r#"test "15-part interpolation single buffer" {
    let a0 = 0
    let a1 = 1
    let a2 = 2
    let a3 = 3
    let a4 = 4
    let a5 = 5
    let a6 = 6
    let a7 = 7
    let a8 = 8
    let a9 = 9
    let a10 = 10
    let a11 = 11
    let a12 = 12
    let a13 = 13
    let a14 = 14
    let s = "{a0},{a1},{a2},{a3},{a4},{a5},{a6},{a7},{a8},{a9},{a10},{a11},{a12},{a13},{a14}"
    assert s == "0,1,2,3,4,5,6,7,8,9,10,11,12,13,14"
}
"#;
    fs::write(&file, test_src).unwrap();

    let options = TestOptions {
        stats: true,
        ..Default::default()
    };
    let report = run_tests_configured(&file, None, "O0", options);
    assert_eq!((report.passed, report.failed), (1, 0), "{report:?}");
    let stats = report.results[0].stats.unwrap();
    assert!(
        stats.allocations <= 2,
        "expected <= 2 allocs, got {stats:?}"
    );
    assert_eq!(
        stats.copies, 0,
        "expected 0 intermediate copies, got {stats:?}"
    );

    let print_src = r#"
extern fn __minst_live_alloc_count() -> i64
fn main() {
    let tag = "val"
    print(tag, 1, 2, 3, true, false, 'x', 42)
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(
        "multi_arg_print.ms",
        print_src,
        "val 1 2 3 true false x 42\n",
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn map_clone_64_items_preallocates_two_buffers() {
    let dir = unique_temp_dir("map_clone_prealloc");
    let file = dir.join("map_clone.ms");
    let test_src = r#"fn build() -> Map<i32, i32> {
    var m = Map<i32, i32>.new()
    for i in 0..64 {
        m.insert(i, i * 3)
    }
    return m
}

test "build only" {
    let m = build()
    assert len(m) == 64
}

test "build and clone" {
    let m = build()
    var c = clone(m)
    assert len(c) == 64
    assert c == m
    c.insert(0, 999)
    assert get(m, 0) == some(0)
    assert get(c, 0) == some(999)
}
"#;
    fs::write(&file, test_src).unwrap();

    let options = TestOptions {
        stats: true,
        ..Default::default()
    };
    let report = run_tests_configured(&file, None, "O0", options);
    assert_eq!((report.passed, report.failed), (2, 0), "{report:?}");
    let allocs_of = |name: &str| {
        report
            .results
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| r.stats)
            .unwrap()
            .allocations
    };
    let build_only = allocs_of("build only");
    let build_and_clone = allocs_of("build and clone");
    assert_eq!(
        build_and_clone - build_only,
        2,
        "cloning 64-item Map<i32, i32> should perform exactly 2 allocations (entries + buckets); build={build_only}, build+clone={build_and_clone}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fmt_unary_minus_and_top_level_grouping_via_cli() {
    let dir = unique_temp_dir("fmt_rules");
    let file = dir.join("sample.ms");
    let input = r#"const A: i32 = 1
pub const B: i32 = 2
extern fn ext_a()
pub extern fn ext_b()
fn one() {}
fn two() {}
fn main() {
    let x: i32? = none
    let y = 7
    let a = x ?? -1
    let b = y & -1
    let c = -(y + 1)
    assert a == -1 && b == 7 && c == -8
}
"#;
    let expected = "\
const A: i32 = 1
pub const B: i32 = 2

extern fn ext_a()
pub extern fn ext_b()

fn one() {}

fn two() {}

fn main() {
    let x: i32? = none
    let y = 7
    let a = x ?? -1
    let b = y & -1
    let c = -(y + 1)
    assert a == -1 && b == 7 && c == -8
}
";
    fs::write(&file, input).unwrap();
    let exe = env!("CARGO_BIN_EXE_minst");
    let run = Command::new(exe)
        .args(["fmt", file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let formatted = fs::read_to_string(&file).unwrap();
    assert_eq!(formatted, expected);

    let check = Command::new(exe)
        .args(["fmt", file.to_str().unwrap(), "--check"])
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reserved_extern_symbol_rejected_at_check_with_e200() {
    for src in [
        "extern fn minst_fn_bar(x: i32)\nfn main() {}",
        "extern fn alias_fn(x: i32) = \"minst_fn_bar\"\nfn main() {}",
        "extern fn alias_mod() = \"minst_mod_foo\"\nfn main() {}",
        "extern fn alias_mc() = \"mc.finish\"\nfn main() {}",
    ] {
        assert_rejected(src, "E200");
    }
}

#[test]
fn generic_ord_missing_bound_emits_single_e211() {
    let ds = check_source(
        "ord_bound.ms",
        "fn lt<T>(a: T, b: T) -> bool { return a < b }\nfn main() {}",
    );
    assert_eq!(ds.len(), 1, "expected exactly one diagnostic, got {ds:?}");
    assert_eq!(ds[0].code, "E211");
}

#[test]
fn pattern_short_circuiting_avoids_reading_uninitialized_payloads() {
    let src = r#"
use std.str

extern fn __minst_live_alloc_count() -> i64

enum Inner {
    Empty
    Text(str)
}

enum Outer {
    Empty
    Text(str)
    Wrap(Inner)
}

fn check_some(x: str??) -> i32 {
    return match x {
        some(some("hit")) => 1
        some(some(_)) => 2
        some(none) => 3
        none => 4
    }
}

fn check_res(r: Result<str?, str?>) -> i32 {
    return match r {
        ok(some("ok")) => 1
        ok(_) => 2
        err(some("bad")) => 3
        err(_) => 4
    }
}

fn check_enum(p: Outer) -> i32 {
    return match p {
        Outer.Wrap(Inner.Text("yes")) => 1
        Outer.Wrap(Inner.Empty) => 2
        Outer.Text("top") => 3
        Outer.Empty => 4
        _ => 5
    }
}

fn exercise() {
    let hit = str.repeat("hit", 1)
    let bad = str.repeat("bad", 1)
    let yes = str.repeat("yes", 1)
    assert check_some(none) == 4
    assert check_some(some(none)) == 3
    assert check_some(some(some(hit))) == 1

    assert check_res(err(none)) == 4
    assert check_res(err(some(bad))) == 3
    assert check_res(ok(none)) == 2
    assert check_res(ok(some("ok"))) == 1

    assert check_enum(Outer.Empty) == 4
    assert check_enum(Outer.Text("top")) == 3
    assert check_enum(Outer.Wrap(Inner.Empty)) == 2
    assert check_enum(Outer.Wrap(Inner.Text(yes))) == 1
}

fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("pattern_short_circuit.ms", src, "");
}

#[test]
fn native_embed_rejects_parent_dir_and_symlink_escapes() {
    let dir = unique_temp_dir("embed_escape");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let secret = dir.join("secret.bin");
    fs::write(&secret, b"top-secret").unwrap();
    let app = sub.join("app.ms");

    let parent_escape = r#"use std.native as mem
fn main() {
    let _ = mem.embed("../secret.bin", 1)
}
"#;
    fs::write(&app, parent_escape).unwrap();
    let ds = check_source(app.to_str().unwrap(), parent_escape);
    assert!(
        ds.iter()
            .any(|d| d.code == "E207" && d.message.contains("escapes")),
        "{ds:?}"
    );
    assert!(
        compile_to_llvm_ir(app.to_str().unwrap(), parent_escape)
            .llvm_ir
            .is_none()
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = sub.join("escaped_link.bin");
        symlink(&secret, &link).unwrap();
        let sym_escape = r#"use std.native as mem
fn main() {
    let _ = mem.embed("escaped_link.bin", 1)
}
"#;
        let ds = check_source(app.to_str().unwrap(), sym_escape);
        assert!(
            ds.iter()
                .any(|d| d.code == "E207" && d.message.contains("outside")),
            "{ds:?}"
        );
        assert!(
            compile_to_llvm_ir(app.to_str().unwrap(), sym_escape)
                .llvm_ir
                .is_none()
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn minst_run_rejects_non_host_target_upfront() {
    let dir = unique_temp_dir("run_target");
    let file = dir.join("main.ms");
    fs::write(&file, "fn main() { print(1) }\n").unwrap();
    let non_host = if cfg!(target_os = "windows") {
        "linux-aarch64"
    } else {
        "windows-x86_64"
    };
    let exe = env!("CARGO_BIN_EXE_minst");
    let out = Command::new(exe)
        .args(["run", "--target", non_host, file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "expected non-host run rejection");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("E302") && combined.contains("cannot execute non-host target"),
        "unexpected output: {combined}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lsp_hardening_oversized_content_length_header_line_deep_json_and_deep_ms() {
    let exe = env!("CARGO_BIN_EXE_minst");

    // 1. Oversized Content-Length rejected immediately without OOM.
    let mut child = Command::new(exe)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"Content-Length: 999999999\r\n\r\n")
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(
        !out.status.success(),
        "oversized Content-Length should fail cleanly"
    );

    // 2. Unbounded header line (> 8192 bytes) rejected immediately.
    let mut child = Command::new(exe)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let long_header = format!("X-Long: {}\r\n\r\n", "a".repeat(16384));
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(long_header.as_bytes())
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(
        !out.status.success(),
        "oversized header line should fail cleanly"
    );

    // 3. Deeply nested JSON RPC body returns Parse error (-32700) without crashing,
    //    and deeply nested .ms source produces a clean diagnostic without stack overflow.
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
    let initialized = r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
    let deep_json = format!("{}{}", "[".repeat(512), "]".repeat(512));
    let deep_ms = format!(
        "fn main() {{ let x = {}1{} }}",
        "(".repeat(400),
        ")".repeat(400)
    );
    let did_open = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"file:///deep.ms","languageId":"minst","version":1,"text":"{}"}}}}}}"#,
        deep_ms.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let shutdown = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;

    let session = format!(
        "{}{}{}{}{}{}",
        lsp_frame(init),
        lsp_frame(initialized),
        lsp_frame(&deep_json),
        lsp_frame(&did_open),
        lsp_frame(shutdown),
        lsp_frame(exit)
    );
    let mut child = Command::new(exe)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(session.as_bytes())
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "LSP server crashed on deep JSON / deep .ms:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("-32700"),
        "expected Parse error for deeply nested JSON:\n{stdout}"
    );
    assert!(
        stdout.contains("publishDiagnostics") && stdout.contains("file:///deep.ms"),
        "expected diagnostic notification for deeply nested .ms:\n{stdout}"
    );
    assert!(
        stdout.contains("\"id\":2"),
        "expected clean shutdown response after deep inputs:\n{stdout}"
    );
}
