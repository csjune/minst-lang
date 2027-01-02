use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::diagnostic::format_diagnostics_json;
use minst::lml::{build_binary_with_lml, find_lml};
use minst::{check_source, compile_to_llvm_ir};

#[cfg(any(target_os = "linux", windows))]
#[test]
fn run_std_http_loopback_get_and_post() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind http loopback");
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().expect("accept http");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            let mut expected_body = 0usize;
            loop {
                let n = stream.read(&mut chunk).expect("read http req");
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let hdr_text = String::from_utf8_lossy(&raw[..pos]);
                    for line in hdr_text.split("\r\n") {
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("Content-Length")
                        {
                            expected_body = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(hend) = header_end
                    && raw.len() >= hend + expected_body
                {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&raw).into_owned();
            if req.starts_with("GET /hello?x=1 ") || req.starts_with("GET /?q=a/b%23c ") {
                let body = "hello-from-http";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            } else if req.starts_with("POST /echo ") {
                let body_part = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let reply = format!("ECHO:{}", body_part);
                let resp = format!(
                    "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(resp.as_bytes()).unwrap();
            } else {
                let resp =
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad";
                stream.write_all(resp.as_bytes()).unwrap();
            }
        }
    });

    let src = format!(
        r#"
use std.http
use std.str

extern fn __minst_live_alloc_count() -> i64

fn run_http() -> Result<(), str> {{
    let body = http.HttpResponse {{ status: 200, body: [255] }}
    assert body.body_text() == err("invalid UTF-8")
    let p1 = http.parse_url("https://example.com/a/b?k=v")?
    assert p1.secure && p1.host == "example.com" && p1.port == 443 && p1.target == "/a/b?k=v"
    let p2 = http.parse_url("http://[::1]:8080/ping")?
    assert !p2.secure && p2.host == "[::1]" && p2.port == 8080 && p2.target == "/ping"

    let p3 = http.parse_url("https://example.test?query=one#ignored")?
    assert p3.host == "example.test" && p3.port == 443 && p3.target == "/?query=one"
    let p4 = http.parse_url("http://[::1]:8080?x#fragment")?
    assert p4.host == "[::1]" && p4.port == 8080 && p4.target == "/?x"
    assert (http.parse_url("https://example.test#fragment/inside?query")?).target == "/"
    assert (http.parse_url("https://example.test?")?).target == "/?"
    assert (http.parse_url("https://example.test/한/%23x?y=%3F#z")?).target == "/한/%23x?y=%3F"
    assert http.parse_url("https://?nohost") == err("invalid host or port")
    let nul = str.from_chars([0 as char])
    assert http.parse_url("https://example.test" + nul) == err("invalid URL")
    assert http.request("GET" + nul, "", "", [], 1) == err("invalid HTTP request")
    assert http.request("GET", "", nul, [], 1) == err("invalid HTTP request")
    let root = http.get("http://127.0.0.1:{port}?q=a/b%23c#not-sent")?
    assert root.status == 200
    let r1 = http.get("http://127.0.0.1:{port}/hello?x=1#not-sent")?
    assert r1.status == 200
    assert r1.body_text()? == "hello-from-http"

    let r2 = http.post("http://127.0.0.1:{port}/echo", "minst-body", "text/plain")?
    assert r2.status == 201
    assert r2.body_text()? == "ECHO:minst-body"
    return ok(())
}}

fn main() -> Result<(), str> {{
    let before = __minst_live_alloc_count()
    run_http()?
    let after = __minst_live_alloc_count()
    assert after == before
    print("tier4_http_ok")
    return ok(())
}}
"#
    );

    let (stdout, _ir) = compile_and_run("tier4_http_test.ms", &src);
    server.join().expect("http server thread join");
    assert_eq!(stdout, "tier4_http_ok\n");
}

#[test]
fn lsp_v02_formatting_code_actions_references_rename_and_signature_help() {
    use std::io::Cursor;

    fn frame(body: &str) -> String {
        format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
    }

    let uri = "file:///tmp/minst_lsp_v02_test.ms";
    let unformatted = "fn bump(mut n: i32) {\nn+=1\n}\nfn main() {\nvar x=1\nbump(x)\nlet s=str.trim(\" hi \")\nlet b=true\nmatch b {\ntrue => print(\"{s}\")\n}\n}\n";
    let escaped_doc = minst::diagnostic::json_escape(unformatted);

    let mut reqs = String::new();
    reqs.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    ));
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{}","languageId":"minst","version":1,"text":{}}}}}}}"#,
        uri, escaped_doc
    )));
    // 2. Formatting
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/formatting","params":{{"textDocument":{{"uri":"{}"}}}}}}"#,
        uri
    )));
    // 3. CodeActions across whole file (E203 missing mut, E217 missing use std.str, E220 missing false arm)
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"textDocument/codeAction","params":{{"textDocument":{{"uri":"{}"}},"range":{{"start":{{"line":0,"character":0}},"end":{{"line":20,"character":0}}}},"context":{{"diagnostics":[]}}}}}}"#,
        uri
    )));
    // 4. References to `bump` (line 0, char 4)
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":4,"method":"textDocument/references","params":{{"textDocument":{{"uri":"{}"}},"position":{{"line":0,"character":4}}}}}}"#,
        uri
    )));
    // 5. prepareRename on `bump`
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":5,"method":"textDocument/prepareRename","params":{{"textDocument":{{"uri":"{}"}},"position":{{"line":0,"character":4}}}}}}"#,
        uri
    )));
    // 6. rename `bump` -> `increment`
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":6,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{}"}},"position":{{"line":0,"character":4}},"newName":"increment"}}}}"#,
        uri
    )));
    // 7. signatureHelp inside `bump(x)` (line 5, char 6)
    reqs.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":7,"method":"textDocument/signatureHelp","params":{{"textDocument":{{"uri":"{}"}},"position":{{"line":5,"character":6}}}}}}"#,
        uri
    )));
    reqs.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":8,"method":"shutdown","params":null}"#,
    ));
    reqs.push_str(&frame(r#"{"jsonrpc":"2.0","method":"exit"}"#));

    let mut reader = Cursor::new(reqs.into_bytes());
    let mut out_bytes = Vec::new();
    minst::lsp::run_server(&mut reader, &mut out_bytes).expect("lsp run_server");
    let out = String::from_utf8(out_bytes).expect("utf8 lsp output");

    // Capabilities advertised
    assert!(
        out.contains("\"documentFormattingProvider\":true"),
        "{}",
        out
    );
    assert!(out.contains("\"codeActionProvider\":true"), "{}", out);
    assert!(out.contains("\"referencesProvider\":true"), "{}", out);
    assert!(out.contains("\"prepareProvider\":true"), "{}", out);
    assert!(out.contains("\"signatureHelpProvider\""), "{}", out);

    // Formatting returns canonicalized source
    assert!(out.contains("n += 1"), "expected formatted edit: {}", out);

    // CodeActions contain E203 (`mut `), E217 (`use std.str`), and E220 (`false =>`) quick-fixes
    assert!(out.contains("Add `mut` at call site"), "{}", out);
    assert!(out.contains("Add `use std.str`"), "{}", out);
    assert!(out.contains("Add missing match arm"), "{}", out);
    assert!(out.contains("false => {}"), "{}", out);

    // prepareRename & rename
    assert!(out.contains("\"placeholder\":\"bump\""), "{}", out);
    assert!(out.contains("\"newText\":\"increment\""), "{}", out);

    // signatureHelp for `bump`
    assert!(out.contains("fn bump(mut n: i32)"), "{}", out);
    assert!(out.contains("\"activeParameter\":0"), "{}", out);
}

#[test]
fn run_example_v02_demo() {
    let src = fs::read_to_string("examples/v02_demo.ms").unwrap();
    let (stdout, _ir) = compile_and_run("examples/v02_demo.ms", &src);
    assert_eq!(
        stdout,
        "v02_demo: hi=4660 lo=43981 sum=10100\ndropped:v02\n"
    );

    let report =
        minst::test_runner::run_tests(std::path::Path::new("examples/v02_demo.ms"), None, "O0");
    assert!(report.is_ok(), "v02_demo tests failed: {:?}", report);
    assert_eq!(report.passed, 4);
    assert_eq!(report.failed, 0);
}

#[test]
fn formatter_preflights_all_inputs_before_replacing_files() {
    let dir = std::env::temp_dir().join(format!("minst_fmt_batch_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.ms");
    let b = dir.join("b.ms");
    let c = dir.join("c.ms");
    let original = "fn f(){print(1)}";
    fs::write(&a, original).unwrap();
    fs::write(&b, "fn broken( {").unwrap();
    fs::write(&c, [0xff]).unwrap();
    let paths = [&dir, &a, &b];
    for check in [false, true] {
        let errors = minst::fmt::format_paths(&paths, check).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|d| d.file.ends_with("b.ms") && d.code == "E113")
        );
        assert!(
            errors
                .iter()
                .any(|d| d.file.ends_with("c.ms") && d.code == "E300")
        );
        assert_eq!(fs::read_to_string(&a).unwrap(), original);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    }
    fs::remove_file(c).unwrap();
    fs::write(&b, original).unwrap();
    let mode = b.metadata().unwrap().permissions();
    let mut readonly = mode.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&b, readonly).unwrap();
    let check = minst::fmt::format_paths(&paths, true).unwrap();
    assert_eq!(check.checked_files, 2);
    assert_eq!(check.changed_files.len(), 2);
    let errors = minst::fmt::format_paths(&paths, false).unwrap_err();
    fs::set_permissions(&b, mode).unwrap();
    assert_eq!(errors[0].code, "E300");
    assert_eq!(fs::read_to_string(&a).unwrap(), original);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);

    let report = minst::fmt::format_paths(&paths, false).unwrap();
    assert_eq!(report.changed_files, check.changed_files);
    assert!(
        minst::fmt::format_paths(&paths, true)
            .unwrap()
            .changed_files
            .is_empty()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn formatter_follows_symlinks_without_truncating_other_hard_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = std::env::temp_dir().join(format!("minst_fmt_links_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("source.ms");
    let alias = dir.join("alias.ms");
    let copy = dir.join("original");
    let original = "fn f(){print(1)}";
    fs::write(&file, original).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
    fs::hard_link(&file, &copy).unwrap();
    symlink("source.ms", &alias).unwrap();
    let report = minst::fmt::format_paths(&[&alias, &file], false).unwrap();
    assert_eq!(report.changed_files, std::slice::from_ref(&alias));
    assert!(alias.is_symlink());
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o750);
    assert_eq!(
        fs::read_to_string(alias).unwrap(),
        minst::fmt::format_source("source.ms", original).unwrap()
    );
    assert_eq!(fs::read_to_string(copy).unwrap(), original);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fmt_multiple_roots_report_once_and_version_matches_build() {
    let cli = env!("CARGO_BIN_EXE_minst");
    let output = Command::new(cli).arg("--version").output().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        format!("minst {}", env!("CARGO_PKG_VERSION"))
    );
    let dir = std::env::temp_dir().join(format!("minst_fmt_roots_{}", std::process::id()));
    for sub in ["first", "last"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
        fs::write(dir.join(sub).join("a.ms"), "fn main() {\nlet x=1\n}\n").unwrap();
    }
    let run = |check: bool| {
        let mut cmd = Command::new(cli);
        cmd.current_dir(&dir)
            .args(["fmt", "first", "last", "first/a.ms", "--format", "json"]);
        if check {
            cmd.arg("--check");
        }
        let output = cmd.output().unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let (ok, report) = run(true);
    assert!(
        !ok && report.contains("\"checked\":2,\"changed\":2"),
        "{report}"
    );
    assert!(run(false).0);
    let (ok, report) = run(true);
    assert!(
        ok && report.contains("\"checked\":2,\"changed\":0"),
        "{report}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lml_abi_all_std_modules_and_project_rebuilds() {
    use minst::lml::{build_project_with_lml, init_project};
    let dir = std::env::temp_dir().join(format!("minst_abi_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    init_project(&dir, "check_abi").unwrap();
    let manifest = dir.join("lml.json");
    let original = fs::read_to_string(&manifest).unwrap();
    let binary = dir.join(format!("program{}", std::env::consts::EXE_SUFFIX));
    let targets = [
        "linux-x64",
        "linux-arm64",
        "windows-x64",
        "windows-arm64",
        "macos-arm64",
    ];
    let build = |source: &str| {
        let out = compile_to_llvm_ir("app.ms", source);
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        build_project_with_lml(&dir, &out.llvm_ir.unwrap(), &binary, "O2", None).unwrap();
        fs::read_to_string(&manifest).unwrap()
    };
    for tls in [false, true] {
        let mut src = String::new();
        for &(id, _) in minst::module::STD_MODULES {
            if id != "std.http" || tls {
                src.push_str(&format!("use {id}\n"));
            }
        }
        src.push_str("fn main() {\n    print(\"abi\")\n}\n");
        if tls && cfg!(target_os = "macos") {
            // lml/http has Linux and Windows backends only. Still check all
            // adapters on macOS without linking an unsupported native client.
            let out = compile_to_llvm_ir("app.ms", &src);
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            minst::lml::lint_ir(&out.llvm_ir.unwrap()).unwrap();
            continue;
        }
        let rendered = build(&src);
        assert_eq!(rendered.contains("\"lml/http\""), tls);
        assert_eq!(rendered.contains("\"macos-aarch64\""), !tls);
        assert_eq!(rendered.contains("entry_linux_crt.ll"), tls);
        assert_eq!(rendered.contains("winhttp.lib"), tls);
        assert!(rendered.contains("\"lml/http1\"") && rendered.contains("\"lml-ext/window\""));
        let run = Command::new(&binary).output().unwrap();
        assert!(run.status.success());
        assert_eq!(run.stdout, b"abi\n");
        for target in &targets[..if tls { 4 } else { 5 }] {
            let result = Command::new(find_lml().unwrap())
                .current_dir(&dir)
                .args(["lint", "--abi", "--target", target])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "ABI ({target}, tls={tls}): {}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
    // Text in a string must not add a dependency or change the entry point.
    let minimal = "fn main() {\n    print(\"@lml_http_request @lml_window_open\")\n}\n";
    assert_eq!(build(minimal), original);
    let customized = original.replace("\"O2\"", "\"O0\"");
    fs::write(&manifest, &customized).unwrap();
    assert_eq!(build(minimal), customized);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lml_json_raw_lookup_counts_depth_across_the_whole_object() {
    let source = r#"use std.json
use std.str

extern fn __minst_live_alloc_count() -> i64

fn nested(n: usize) -> str {
    return str.repeat("[", n) + "0" + str.repeat("]", n)
}

fn check_depth() {
    let at_limit = nested(31)
    let deeper = nested(32)
    let text = "\{\"x\":{at_limit}\}"
    assert json.get_raw(text, "x") == some(at_limit)
    assert json.get_raw("\{\"x\":{deeper}\}", "x") == none
    assert json.get_raw("\{\"x\":1,\"y\":{deeper}\}", "x") == none
    assert json.is_valid("\{\"x\":{deeper}\}")
    assert json.is_valid(nested(64))
    assert !json.is_valid(nested(65))
}

fn main() {
    let start = __minst_live_alloc_count()
    check_depth()
    assert __minst_live_alloc_count() == start
}
"#;
    assert_ownership_modes("json_depth.ms", source, "");
}

#[test]
fn lml_buffer_ownership_utf8_json_and_filter_errors() {
    let filter_checks = if cfg!(windows) {
        // lml/process run_filter is documented as Linux/macOS only and returns err on Windows without leaking.
        r#"    match process.run_filter(["/bin/cat"], nul) {
        ok(_) => return err("unexpected filter support on windows")
        err(_) => {}
    }
    match process.run_filter(["/bin/echo", nul], "") {
        ok(_) => return err("embedded NUL accepted")
        err(_) => {}
    }"#
    } else {
        r#"    assert process.run_filter(["/bin/cat"], nul)? == nul
    assert process.run_filter(["/bin/echo", "one two"], "")? == "one two\n"
    match process.run_filter(["/bin/false"], "") {
        ok(_) => return err("nonzero exit accepted")
        err(_) => {}
    }
    match process.run_filter(["/bin/echo", nul], "") {
        ok(_) => return err("embedded NUL accepted")
        err(_) => {}
    }"#
    };
    let source = r#"
use std.json
use std.str
use std.process

extern fn __minst_live_alloc_count() -> i64

fn check() -> Result<(), str> {
    let invalid: [u8] = [192, 128, 237, 160, 128, 255]
    assert !str.is_valid_utf8(invalid)
    assert str.is_valid_utf8(str.to_bytes("�한🚀"))
    assert str.char_count("�한🚀") == 3
    assert str.from_chars(str.chars("�한🚀")) == "�한🚀"
    let text = "\{\"item\": [1, true], \"n\": null\}"
    assert json.is_valid(text)
    assert !json.is_valid("[1,]")
    assert !json.is_valid("true false")
    assert json.get_raw(text + " ", "item") == some("[1, true]")
    assert json.get_raw(text, "n") == some("null")
    let duplicate = "\{\"x\":0, \"\\u0078\": 123\}"
    assert json.get_raw(duplicate, "x") == some("123")
    assert json.get(json.parse(duplicate)?, "x") == some(json.Value.Int(123))
    let raw = "\{\"x\":\"\\uD800\"\}"
    assert !json.is_valid(raw)
    assert json.get_raw(raw, "x") == some("\"\\uD800\"")
    assert json.get_raw(text, "missing") == none
    assert json.get_raw(text + "!", "item") == none
    let nul = str.from_bytes([110, 0, 120])?
    assert json.get_raw(text, nul) == none
__FILTER_CHECKS__
    return ok(())
}

fn main() -> Result<(), str> {
    let before = __minst_live_alloc_count()
    check()?
    assert before == __minst_live_alloc_count()
    print("owned")
    return ok(())
}
"#
    .replace("__FILTER_CHECKS__", filter_checks);
    let (stdout, ir) = compile_and_run("ownership.ms", &source);
    assert_eq!(stdout, "owned\n");
    assert!(ir.contains("@lml_utf8_next(") && ir.contains("call i32 @lml_json_obj_get_raw("));
    assert!(!ir.contains("@lml_window_open("));
}

#[test]
fn lml_listener_tcp_timeouts_and_eof() {
    let (stdout, ir) = compile_and_run(
        "loopback.ms",
        r#"
use std.net
use std.str
extern fn __minst_live_alloc_count() -> i64

fn exchange() -> Result<(), str> {
    var listener = net.TcpListener.bind_loopback(0)?
    assert listener.port > 0
    assert listener.try_accept()? == none
    var client = net.TcpStream.connect("127.0.0.1:{listener.port}", 2)?
    let server = match listener.try_accept()? {
        some(stream) => stream
        none => return err("no connection")
    }
    listener.close()
    match server.recv_bytes_timeout(1, 5) {
        ok(_) => return err("no timeout")
        err(msg) => assert msg == "tcp recv timeout"
    }
    let byte: [u8] = [65]
    client.send_bytes_timeout(byte, 1000)?
    assert server.recv_bytes_timeout(1, 1000)? == byte
    client.close()
    assert len(server.recv_bytes(1)?) == 0
    return ok(())
}

fn main() -> Result<(), str> {
    let count = __minst_live_alloc_count()
    exchange()?
    assert __minst_live_alloc_count() == count
    print("loopback")
    return ok(())
}
"#,
    );
    assert_eq!(stdout, "loopback\n");
    assert!(ir.contains("@lml_tcp_recv("));
}

#[test]
fn lml_ext_hex_distance_caps_only_the_final_result() {
    let source = r#"use std.hex

fn main() {
    assert hex.distance(0, -1000000000, 0, 1000000000) == 2000000000
    assert hex.distance(-2147483648, 0, 2147483647, 0) == 2147483647
    assert hex.distance(2147483647, 0, -2147483648, 0) == 2147483647
}
"#;
    assert_native_pair("hex_distance.ms", source, "");
}

#[test]
fn lml_ext_headless_graphics_audio_and_drops() {
    let (stdout, _) = compile_and_run(
        "extensions.ms",
        include_str!("../../examples/extensions.ms"),
    );
    assert_eq!(stdout, "extensions ok\n");
    let (stdout, _) = compile_and_run(
        "headless.ms",
        r#"
use std.gfx
use std.bitmap
use std.window
use std.audio
extern fn __minst_live_alloc_count() -> i64

fn check() -> Result<(), str> {
    var pixels: [u32] = [0, 0, 0, 0]
    assert !gfx.fill_rect(mut pixels, 3, 3, 0, 0, 1, 1, 99)
    assert !bitmap.draw_glyph(mut pixels, 2, 2, 0, 0, [1], 1, 99)
    assert pixels[0] == 0
    assert bitmap.align(100, 10, 2, 1) == 40
    match window.Window.open("invalid", 0, 1) {
        ok(_) => return err("invalid window opened")
        err(_) => {}
    }
    var samples: [f32] = []
    for i in 0..300 {
        samples.push(0.0)
    }
    samples.push(-2.0)
    let pcm = audio.to_pcm16(samples)
    assert len(pcm) == 301 && pcm[300] == -32767
    match audio.Playback.loop_pcm(pcm, 48000, 2) {
        ok(_) => return err("partial stereo frame accepted")
        err(_) => {}
    }
    return ok(())
}

fn main() -> Result<(), str> {
    let count = __minst_live_alloc_count()
    check()?
    assert __minst_live_alloc_count() == count
    print("headless")
    return ok(())
}
"#,
    );
    assert_eq!(stdout, "headless\n");
}

#[test]
fn lml_http1_static_post_json_loopback() {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for status in [200, 503] {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).unwrap() > 0);
            }
            assert!(headers.starts_with("POST /check HTTP/1."), "{headers}");
            let mut body = [0; 4];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"true");
            write!(socket, "HTTP/1.1 {status} Test\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n2\r\nok\r\n0\r\n\r\n").unwrap();
        }
    });
    let source = r#"
use std.http1
extern fn __minst_live_alloc_count() -> i64
fn check() -> Result<(), str> {
    let url = "http://127.0.0.1:PORT/check"
    assert http1.post_json(url, "true")? == "ok"
    match http1.post_json(url, "true") {
        err(_) => {}
        ok(_) => return err("503 accepted")
    }
    match http1.post_json("https://127.0.0.1:PORT/check", "true") {
        err(_) => {}
        ok(_) => return err("unexpected TLS downgrade")
    }
    return ok(())
}
fn main() -> Result<(), str> {
    let count = __minst_live_alloc_count()
    check()?
    assert __minst_live_alloc_count() == count
    print("http1 ok")
    return ok(())
}
"#
    .replace("PORT", &port.to_string());
    let (stdout, ir) = compile_and_run("http1.ms", &source);
    server.join().unwrap();
    assert_eq!(stdout, "http1 ok\n");
    assert!(ir.contains("@lml_http1_post_json(") && !ir.contains("@lml_http_"));
}

#[test]
fn match_temporary_drop_payload_moves_and_borrows_once() {
    let (stdout, _) = compile_and_run(
        "drop_match.ms",
        r#"
type Resource : Drop {
    id: i32
    pub fn drop(mut self) {
        print("drop {self.id}")
    }
}
fn make(id: i32) -> Result<Resource?, str> {
    return ok(some(Resource { id: id }))
}
fn unwrap() -> Resource {
    match make(2) {
        ok(some(r)) => return r
        _ => return Resource { id: 0 }
    }
}
fn main() {
    match make(1) {
        ok(some(r)) => print("borrow {r.id}")
        _ => {}
    }
    let resource = unwrap()
    print("owned {resource.id}")
}
"#,
    );
    assert_eq!(stdout, "borrow 1\ndrop 1\nowned 2\ndrop 2\n");
}

#[test]
fn contextual_clones_require_copyable_completed_payloads() {
    let resource = "type D:Drop { id:i32\nfn drop(mut self){} }";
    for (ty, value) in [
        ("Result<D,str>", "ok(d)"),
        ("Result<D,str>", "err(\"missing\")"),
        ("Result<str,D>", "err(d)"),
        ("[Result<D,str>]", "[ok(d)]"),
        ("Result<D,str>?", "some(ok(d))"),
        ("Result<[D],str>", "ok([d])"),
        ("D?", "none"),
        ("[D]", "[]"),
    ] {
        for expr in [format!("clone({value})"), format!("{value} |> clone")] {
            assert_rejected(
                &format!("{resource}\nfn main(){{let d=D{{id:5}}\nlet x:{ty}={expr}}}"),
                "E215",
            );
        }
    }
    let generic = "fn empty<T>()->[T] { return clone([]) }";
    assert_rejected(
        &format!("{resource}\n{generic}\nfn main(){{let _=empty<D>()}}"),
        "E215",
    );
    assert_ownership_modes(
        "clone_context.ms",
        r#"
fn empty<T>() -> [T] { return clone([]) }
fn main() -> Result<(),str> {
    let x: Result<[str],str> = clone(ok(["a{2}"]))
    let y: Result<str,str> = err("e{1}") |> clone
    let n: str? = clone(none)
    assert is_empty(empty<str>()) && n == none && y == err("e1")
    print((x?)[0])
    return ok(())
}"#,
        "a2\n",
    );
}

#[test]
fn reject_explicit_cloning_of_drop_handles() {
    let source = r#"
type Resource : Drop {
    id: i32
    fn drop(mut self) {}
}
fn main() {
    let handle = Resource { id: 4 }
    let other = clone(handle)
}
"#;
    for expr in ["clone(handle)", "handle |> clone", "[handle] |> map(clone)"] {
        let diag = check_source("clone.ms", &source.replace("clone(handle)", expr));
        assert!(diag.iter().any(|d| d.code == "E215"), "{diag:?}");
    }
    let out = compile_to_llvm_ir(
        "clone_generic.ms",
        r#"
use std.window
fn copy<T>(value: T) -> T {
    return clone(value)
}
fn main() -> Result<(), str> {
    let window = window.Window.open("test", 64, 64)?
    let other = copy(window)
    return ok(())
}
"#,
    );
    assert!(
        out.diagnostics.iter().any(|d| d.code == "E215"),
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn env_lookup_distinguishes_missing_empty_and_full_utf8_values() {
    let source = r#"use std.env
use std.str
extern fn __minst_live_alloc_count() -> i64

fn check() {
    assert env.get("") == none
    assert env.get("MINST_EMPTY=") == none
    assert env.get("MINST_ABSENT") == none
    assert env.get("MINST_EMPTY") == some("")
    assert env.get("MINST_LOCAL") == some(str.repeat("x", 255))
    assert env.get("MINST_EDGE") == some(str.repeat("y", 256))
    assert env.get("MINST_LONG") == some(str.repeat("한", 12000))
}

fn main() {
    let before = __minst_live_alloc_count()
    check()
    assert __minst_live_alloc_count() == before
}
"#;
    let dir = std::env::temp_dir().join(format!("minst_env_lookup_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    minst::lml::init_project(&dir, "lookup").unwrap();
    let bin = dir.join(format!("lookup{}", std::env::consts::EXE_SUFFIX));
    for (checked, level) in [(false, "O0"), (true, "O2")] {
        let out = minst::CompileOptions {
            memory_check: checked,
        }
        .compile("lookup.ms", source);
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        minst::lml::build_project_with_lml(&dir, &out.llvm_ir.unwrap(), &bin, level, None).unwrap();
        assert!(
            fs::read_to_string(dir.join("lml.json"))
                .unwrap()
                .contains("\"lml/cli\"")
        );
        let run = Command::new(&bin)
            .env_remove("MINST_ABSENT")
            .env("MINST_EMPTY", "")
            .env("MINST_LOCAL", "x".repeat(255))
            .env("MINST_EDGE", "y".repeat(256))
            .env("MINST_LONG", "한".repeat(12000))
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{level}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn env_args_and_cli_parse_env_preserve_quotes_and_unicode() {
    let src = r#"
use std.env
use std.cli

extern fn __minst_live_alloc_count() -> i64

fn run_check() {
    let args = env.args()
    assert len(args) == 7
    assert args[1] == "--verbose"
    assert args[2] == "--out=dir name\\file.txt"
    assert args[3] == "two words"
    assert args[4] == "quote\"here"
    assert args[5] == ""
    assert args[6] == "한글🚀"

    let parsed = cli.parse_env()
    assert parsed.has_flag("verbose")
    assert parsed.option("out") ?? "" == "dir name\\file.txt"
    assert len(parsed.positionals) == 4
    assert parsed.positionals[0] == "two words"
    assert parsed.positionals[1] == "quote\"here"
    assert parsed.positionals[2] == ""
    assert parsed.positionals[3] == "한글🚀"
}

fn main() {
    let before = __minst_live_alloc_count()
    run_check()
    assert __minst_live_alloc_count() == before
    print("args_ok")
}
"#;
    let out = compile_to_llvm_ir("args_check.ms", src);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let bin = std::env::temp_dir().join(format!(
        "minst_args_check_{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    build_binary_with_lml(out.llvm_ir.as_deref().unwrap(), &bin, "O0", None).unwrap();
    let res = Command::new(&bin)
        .args([
            "--verbose",
            "--out=dir name\\file.txt",
            "two words",
            "quote\"here",
            "",
            "한글🚀",
        ])
        .output()
        .expect("run args_check binary");
    let _ = fs::remove_file(&bin);
    assert!(
        res.status.success(),
        "args_check failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&res.stdout), "args_ok\n");
}

#[test]
fn lexer_fmt_and_build_handle_utf8_bom_crlf_and_host_exe() {
    let bom_crlf = "\u{FEFF}fn main() {\r\n    let x=42\r\n    print(\"bom={x}\")\r\n}\r\n";
    let diags = check_source("bom_crlf.ms", bom_crlf);
    assert!(
        diags.is_empty(),
        "expected BOM+CRLF to check cleanly: {:?}",
        diags
    );

    let formatted = minst::fmt::format_source("bom_crlf.ms", bom_crlf).expect("fmt BOM+CRLF");
    assert!(!formatted.starts_with('\u{FEFF}'));
    assert!(!formatted.contains('\r'));
    assert_eq!(
        formatted,
        "fn main() {\n    let x = 42\n    print(\"bom={x}\")\n}\n"
    );

    let (stdout, _) = compile_and_run("bom_crlf.ms", bom_crlf);
    assert_eq!(stdout, "bom=42\n");

    // Verify `minst build <file.ms>` produces `.exe` on Windows hosts (and no suffix on Unix)
    let dir = std::env::temp_dir().join(format!("minst_host_exe_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src_file = dir.join("hi.ms");
    fs::write(&src_file, bom_crlf).unwrap();
    let cli = env!("CARGO_BIN_EXE_minst");
    let bld = Command::new(cli)
        .args(["build", "hi.ms", "-O0"])
        .current_dir(&dir)
        .output()
        .expect("run minst build");
    assert!(
        bld.status.success(),
        "minst build failed: {}",
        String::from_utf8_lossy(&bld.stderr)
    );
    let expected_bin = dir.join(format!("hi{}", std::env::consts::EXE_SUFFIX));
    assert!(
        expected_bin.is_file(),
        "expected default output binary at {}",
        expected_bin.display()
    );
    let run = Command::new(&expected_bin).output().expect("run hi binary");
    assert!(run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout), "bom=42\n");
    let _ = fs::remove_dir_all(&dir);
}
#[test]
fn rejects_missing_returns_invalid_operands_and_chained_comparisons() {
    for body in [
        "",
        "42",
        "return",
        "if flag { return 1 }",
        "loop { if flag { break } }",
    ] {
        expect_syntax_diagnostic("E221", &format!("fn f(flag: bool) -> i32 {{ {body} }}"));
    }
    for stmt in [
        "if 1 {}",
        "while 1 {}",
        "let x = 1 + true",
        "print(1 && 2)",
        "assert 1",
        "let x = !1.0",
        "let x = true < 1",
        "let x = if true { print(1) } else { 3 }",
        "let x = if none { 1 } else { 3 }",
        "let x = none + 2",
        "let x = if 1 { 2 } else { 3 }",
        "let x = if true { 2 } else { false }",
    ] {
        expect_syntax_diagnostic("E207", &format!("fn main() {{ {stmt} }}"));
    }
    for expr in ["3 < 2 < 1", "true == true == true", "1 < 2 == true"] {
        expect_syntax_diagnostic("E125", &format!("fn main() {{ print({expr}) }}"));
    }
    assert!(!check_source("if.ms", "fn main() { let n = if true { 1 } }").is_empty());
}

#[test]
fn validates_try_and_recursive_pattern_coverage() {
    for src in [
        "fn main() { let n = 1? }",
        "fn main() { let n: i32? = none\nprint(n?) }",
        "fn source() -> i32? { return none }\nfn f() -> Result<i32,str> { return ok(source()?) }",
        "fn f(r: Result<i32,str>) -> i32? { return some(r?) }",
        "fn f(r: Result<i32,i32>) -> Result<i32,str> { return ok(r?) }",
        "fn f(b: bool) { match b { 1 => print(1), _ => print(0) } }",
        "fn f(b: bool) { match b { flase => print(0) } }",
        "enum T { A, B }\nfn f(x: T) { match x { T.A => print(0), B => print(1) } }",
    ] {
        expect_syntax_diagnostic("E207", src);
    }
    expect_syntax_diagnostic(
        "E220",
        "enum P { Pair(bool,bool) }\nfn f(x: P) { match x { P.Pair(true,_) => print(1), P.Pair(_,true) => print(2) } }",
    );
    for src in [
        "fn f(x: bool) { match x { _ => print(0), true => print(1) } }",
        "fn f(x: bool?) { match x { some(true) => print(0), some(false) => print(1), some(_) => print(2), none => print(3) } }",
        "fn f(n: i32) { match n { 0x10 => print(0), 16 => print(1), _ => print(2) } }",
        "fn f(n: i32) { match n { -0 => print(0), 0 => print(1), _ => print(2) } }",
        "fn f(n: u8) { match n { 0 => print(0), -0x0 => print(1), _ => print(2) } }",
        "fn f(n: i64?) { match n { some(-0b0) => print(1), some(0) => print(2), _ => print(3) } }",
    ] {
        expect_syntax_diagnostic("E222", src);
    }
}

#[test]
fn integer_pattern_values_are_canonical_without_changing_source_spelling() {
    let source = r#"
fn pick(n:i8)->i32 {
    return match n { -0x0_0 => 1, -0b1000_0000 => 2, _ => 3 }
}
fn main() { print(pick(0), pick(-128), pick(-1)) }
"#;
    let formatted = minst::fmt::format_source("pattern.ms", source).unwrap();
    assert!(formatted.contains("-0x0_0"));
    assert!(formatted.contains("-0b1000_0000"));
    assert_ownership_modes("pattern.ms", source, "1 2 3\n");
}

#[test]
fn run_nested_match_try_and_lazy_if_without_leaks() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
enum Flag { Pair(bool, bool) }
fn classify(r: Result<bool?,str>) -> i32 {
    return match r {
        ok(some(true)) => 1
        ok(some(false)) => 2
        ok(none) => 3
        err(_) => 4
    }
}
fn either(f: Flag) -> bool {
    match f {
        Flag.Pair(true, _) => { return true }
        Flag.Pair(false, true) => { return true }
        Flag.Pair(false, false) => { return false }
    }
}
fn inc(x: i32?) -> i32? { return some(x? + 1) }
fn propagate(x: Result<i32,str>) -> Result<bool,str> { return ok(x? > 0) }
fn fresh(mut count: i32) -> [str] {
    count += 1
    return ["count {count}"]
}
fn exercise() {
    var n = 0
    let a = if false { fresh(mut n) } else if true { fresh(mut n) } else { fresh(mut n) }
    assert n == 1
    let b = if true { a } else { fresh(mut n) }
    assert a == b && n == 1
    let x: Result<bool?,str>=ok(some(false))
    assert classify(x) == 2
    assert either(Flag.Pair(false, true))
    assert !either(Flag.Pair(false, false))
    assert inc(none) == none
    assert inc(some(1)) == some(2)
    let r: Result<i32,str> = err("failure {n}")
    match propagate(r) {
        ok(_) => assert false
        err(msg) => assert msg == "failure 1"
    }
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count() == before
    print("ok")
}
"#;
    let (stdout, _) = compile_and_run("patterns.ms", src);
    assert_eq!(stdout.trim(), "ok");
}

#[test]
fn run_newlines_precedence_shorthand_and_generic_closers() {
    let src = r#"
type Pair<T> { first: T, second: T }
fn double(x: i32) -> i32 { return x * 2 }
fn main() {
    let first = (1
        + 2)
    let p = Pair<i32> { first: first, second: 9 }
    let xs = [1
        + 2]
    let m: Map<str, Map<str, i32>>=Map<str, Map<str, i32>>.new()
    let r: Result<Result<i32, str>,str>=ok(ok(1))
    assert p.first == xs[0]
    assert 1 + 2 * 3 |> double == 14
    assert 1 << 1 + 2 == 8
    assert 1 | 2 ^ 3 & 1 == 3
    assert true || false && false
    assert (1 < 2) == true
    assert 3 >= 2 && 8 >> 2 == 2
    assert (3 |> (x) => x * 2 + 1) == 7
    if false { assert false }
    else { print(1
        + 2) }
}
"#;
    let formatted = minst::fmt::format_source("syntax.ms", src).unwrap();
    assert!(!formatted.contains("first: first"), "{formatted}");
    assert_eq!(
        minst::fmt::format_source("syntax.ms", &formatted).unwrap(),
        formatted
    );
    assert_eq!(compile_and_run("syntax.ms", &formatted).0.trim(), "3");
    let comment = "fn f(first: i32) { let p = Pair { first: /* keep */ first } }";
    assert!(
        minst::fmt::format_source("c.ms", comment)
            .unwrap()
            .contains("/* keep */")
    );
}

#[test]
fn run_typed_constants_and_numeric_boundaries() {
    let (stdout, ir) = compile_and_run("syntax.ms", include_str!("../../examples/syntax.ms"));
    assert_eq!(stdout.trim(), "Ada: adult");
    assert!(ir.contains(&format!("0x{:016X}", 1.25e-3_f64.to_bits())));
    let source = r#"
const MIN: i8 = -128
const MAX: u64 = 0xFFFF_FFFF_FFFF_FFFF
const NAME: str = "minst"
const VALUE: f32 = 1.5e+2 / 3.0
fn main() {
    let f: f64 = 2_5.0e-1
    assert f == 2.5
    assert VALUE == 50.0
    assert MIN == -128
    assert MAX == 18446744073709551615
    let bits: u8 = 0b1111_1111
    match bits { 0xFF => print(NAME), _ => assert false }
}
"#;
    let formatted = minst::fmt::format_source("numbers.ms", source).unwrap();
    assert!(formatted.contains("2_5.0e-1") && formatted.contains("1.5e+2"));
    assert_eq!(compile_and_run("numbers.ms", &formatted).0.trim(), "minst");
    for init in [
        "1__2",
        "1_",
        "0b210",
        "0x",
        "0x_W",
        "1e",
        "1.5e+",
        "1e400",
        "18446744073709551616",
    ] {
        expect_syntax_diagnostic("E126", &format!("fn main() {{ let x = {init} }}"));
    }
    for stmt in [
        "let x: u8 = 256",
        "let x: u8 = 200 + 256",
        "let x: i8 = -129",
        "let x: u64 = -1",
        "let x: f32 = 1e99",
        "let x = 2147483648",
    ] {
        expect_syntax_diagnostic("E225", &format!("fn main() {{ {stmt} }}"));
    }
    for init in ["read()", "1/0", "127+1", "true", "[2]"] {
        expect_syntax_diagnostic("E223", &format!("const X: i8 = {init}"));
    }
    assert!(!check_source("const.ms", "const X = 1").is_empty());
    expect_syntax_diagnostic("E201", "const X: i32 = 3\nfn main() { X = 42 }");
}

#[test]
fn module_constant_visibility_and_aliases() {
    let dir = std::env::temp_dir().join(format!("minst_constants_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("config.ms"),
        "pub const SIZE: i64 = 4 * 1024\nconst HIDDEN: str = \"private\"\n",
    )
    .unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    let source = "use config as cfg\nfn main() { print(cfg.SIZE) }";
    assert_eq!(compile_and_run(file, source).0.trim(), "4096");
    let typo = check_source(file, &source.replace("SIZE", "SIZ"));
    assert!(
        typo.iter()
            .any(|d| d.code == "E206" && d.hint.as_deref() == Some("did you mean `cfg.SIZE`?"))
    );
    let hidden = check_source(file, &source.replace("SIZE", "HIDEN"));
    assert!(hidden.iter().any(|d| d.code == "E206" && d.hint.is_none()));
    assert!(
        check_source(file, &source.replace("SIZE", "HIDDEN"))
            .iter()
            .any(|d| d.code == "E216")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn explicit_take_and_opt_in_copy_lints() {
    let prefix =
        "fn consume(take a: [i32]) {}\nfn read(a: [i32]) {}\nfn main() {\nlet xs = [1, 2]\n";
    for call in [
        "consume(xs)",
        "xs |> consume",
        "read(take xs)",
        "xs |> read(take _)",
    ] {
        expect_syntax_diagnostic("E203", &format!("{prefix}{call}\n}}"));
    }
    for (code, call) in [
        ("E224", "xs.clone()"),
        ("E224", "[xs] |> map((x) => x.clone())"),
        ("E203", "clone(take xs)"),
        ("E203", "clone(mut xs)"),
        ("E204", "clone()"),
        ("E204", "clone(xs, xs)"),
        ("E204", "xs |> fold(0, clone)"),
        ("E212", "clone<i32>(1)"),
    ] {
        expect_syntax_diagnostic(code, &format!("{prefix}{call}\n}}"));
    }
    let src = format!(
        "{prefix}let copy = clone(xs)\nconsume([1])\nconsume(clone(copy))\nxs |> consume(take _)\n}}"
    );
    assert!(check_source("lint.ms", &src).is_empty());
    let warnings = minst::lint_source("lint.ms", &src);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].code, "W201");
    assert_eq!(warnings[0].severity, minst::diagnostic::Severity::Warning);
}

#[test]
fn clone_builtin_and_declared_method_are_independent() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64

type Record {
    n: i32
    fn clone(self) -> i32 { return self.n + 1 }
}

fn fresh(n: i32) -> [str] { return ["value {n}"] }
fn exercise() {
    let r = Record { n: 4 }
    assert r.clone() == 5
    assert clone(r).n == 4
    let input = [fresh(1), fresh(2)]
    var copies = input |> map(clone)
    var backup = input |> clone
    copies[0].push("extra")
    backup[1].push("extra")
    assert len(input[0]) == 1 && len(input[1]) == 1
    assert len(copies[0]) == 2 && len(backup[1]) == 2
    assert clone(fresh(3))[0] == "value 3"
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count() == before
    print("ok")
}
"#;
    assert_eq!(compile_and_run("clone.ms", src).0.trim(), "ok");
    let diagnostics = check_source(
        "old.ms",
        "fn main() { let xs = [1]\nlet copy = xs.clone() }",
    );
    assert!(diagnostics.iter().any(|d| {
        d.code == "E224"
            && d.hint
                .as_deref()
                .is_some_and(|hint| hint.contains("clone(x)"))
    }));
}

#[test]
fn builtin_names_cannot_silently_bypass_a_user_declaration() {
    for name in [
        "clone", "get", "len", "contains", "parse", "print", "map", "fold", "size_of",
    ] {
        let src = format!("fn {name}(x: i32) -> i32 {{ return x }}\nfn main() {{}}");
        assert_rejected(&src, "E200");
        assert!(
            minst::lint_source("collision.ms", &src)
                .iter()
                .any(|d| d.code == "E200")
        );
    }
    assert_rejected(
        "fn get(xs:[i32],key:usize)->i32? {return some(42)}\nfn main(){print(get([5],0) ?? 0)}",
        "E200",
    );
    assert_rejected("extern fn get() -> i32", "E200");
    assert_native_pair(
        "query_target.ms",
        r#"
type Value { fn get(self) -> i32 { return 42 } }
fn main() {
    let v = Value {}
    assert v.get() == 42
    assert get([5],0) == some(5)
    assert ([[1], [2]] |> map(len)) == [1, 1]
    print(v.get())
}
"#,
        "42\n",
    );
}

#[test]
fn collection_signatures_reject_invalid_calls_before_lowering() {
    let prefix = r#"
fn effect() -> i32 { print("must not disappear")
    return 1 }
fn main() {
    var xs = [1, 2]
    var m = Map<str, i32>.new()
    let fixed = [1]
    let frozen = Map<str, str>.new()
"#;
    for (code, call) in [
        ("E204", "xs.len(effect())"),
        ("E204", "m.is_empty(effect())"),
        ("E224", "\"a\".len()"),
        ("E224", "\"a\".is_empty()"),
        ("E204", "len()"),
        ("E204", "is_empty(xs, effect())"),
        ("E207", "len(1)"),
        ("E207", "is_empty(true)"),
        ("E207", "xs |> map(len)"),
        ("E207", "[xs] |> filter(len)"),
        ("E204", "xs |> fold(0, is_empty)"),
        ("E203", "len(take xs)"),
        ("E203", "is_empty(mut xs)"),
        ("E212", "len<i32>(xs)"),
        ("E224", "xs.get(0)"),
        ("E224", "xs.contains(1)"),
        ("E206", "m.pop()"),
        ("E206", "m.unknown()"),
        ("E204", "xs.push()"),
        ("E204", "xs.pop(1)"),
        ("E204", "xs.clear(effect())"),
        ("E204", "m.keys(effect())"),
        ("E204", "m.insert(\"key\")"),
        ("E204", "m.remove()"),
        ("E224", "m.contains(0)"),
        ("E207", "contains(m, 0)"),
        ("E207", "get(m, true)"),
        ("E207", "m.insert(\"k\", false)"),
        ("E207", "xs.push(\"not an int\")"),
        ("E203", "xs.push(take 3)"),
        ("E212", "xs.push<i32>(3)"),
        ("E201", "fixed.pop()"),
        ("E201", "fixed.clear()"),
        ("E201", "frozen.clear()"),
        ("E214", "xs.push(xs[0])"),
    ] {
        expect_syntax_diagnostic(code, &format!("{prefix}{call}\n}}"));
    }
    for (module, call, replacement) in [
        ("str", "s.byte_len(\"text\")", "len(x)"),
        ("str", "s.is_empty(\"\")", "is_empty(x)"),
        ("list", "s.is_empty([1])", "is_empty(x)"),
        ("list", "[[1]] |> map(s.is_empty)", "is_empty(x)"),
    ] {
        let src = format!("use std.{module} as s\nfn main() {{ {call} }}");
        let diags = check_source("migration.ms", &src);
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E224"
                    && d.hint.as_deref().is_some_and(|h| h.contains(replacement))),
            "{src}: {diags:?}"
        );
    }
}

#[test]
fn collection_queries_work_in_pipelines_without_reserving_method_names() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64

type Bag {
    n: i32
    fn push(self, n: i32) -> i32 { return self.n + n }
    fn clear(self) -> i32 { return self.n }
    fn len(self) -> i32 { return 7 }
    fn is_empty(self) -> bool { return false }
}
fn exercise() {
    let bag = Bag { n: 2 }
    assert bag.push(3) == 5 && bag.clear() == 2
    assert bag.len() == 7 && !bag.is_empty()
    let words = ["", "한", "hello"]
    let sizes = words |> map(len)
    assert sizes[0] == 0 && sizes[1] == 3 && sizes[2] == 5
    assert words |> any(is_empty)
    assert !(words |> all(is_empty))
    assert words |> filter(is_empty) |> len == 1
    assert "" |> is_empty
    assert len("word {bag.n}") == 6
    let empty: [i32] = []
    let lists = [empty, [2, 3]]
    assert lists |> filter(is_empty) |> len == 1
    assert (lists |> map(len))[1] == 2
    var m = Map<str, i32>.new()
    assert is_empty(m)
    m.insert("first", 1)
    m.insert("second", 2)
    assert m.remove("first")
    assert len(m) == 1 && !is_empty(m)
    assert ([m] |> map(len))[0] == 1
    assert !([m] |> any(is_empty))
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count() == before
    print("ok")
}
"#;
    assert_eq!(compile_and_run("queries.ms", src).0.trim(), "ok");
}

#[test]
fn collection_pop_and_clear_transfer_ownership_and_reuse_storage_safely() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64

type Guard : Drop {
    id: i32
    name: str
    fn drop(mut self) { print("drop {self.id}") }
}
fn guard(id: i32) -> Guard { return Guard { id, name: "guard {id}" } }
fn last(mut xs: [str]) -> str? { return xs.pop() }
fn exercise() {
    var guards: [Guard] = []
    guards.push(guard(1))
    guards.push(guard(2))
    let popped = guards.pop()
    assert len(guards) == 1
    guards.clear()
    guards.clear()
    assert is_empty(guards)
    match popped {
        some(g) => print(g.name)
        none => assert false
    }
    guards.push(guard(3))
    guards.pop()
    match guards.pop() {
        some(_) => assert false
        none => print("empty")
    }
    var m = Map<str, Guard>.new()
    m.insert("key {4}", guard(4))
    m.insert("key {5}", guard(5))
    assert m.remove("key 4")
    m.clear()
    m.clear()
    assert is_empty(m) && !contains(m, "key 5")
    m.insert("key {6}", guard(6))
    assert len(m) == 1 && contains(m, "key 6")
    m.clear()
    var words: [str] = []
    assert last(mut words) == none
    for i in 0..32 {
        words.push("test {i}")
        let result = last(mut words)
        words.push("other {i}")
        words.clear()
        assert result == some("test {i}")
    }
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count() == before
    print("done")
}
"#;
    let (out, _) = compile_and_run("pop_clear.ms", src);
    assert_eq!(
        out,
        "drop 1\nguard 2\ndrop 3\nempty\ndrop 4\ndrop 5\ndrop 6\ndrop 2\ndone\n"
    );
}

#[test]
fn contains_without_imports_borrows_and_searches_the_right_domain() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64

type Item {
    name: str
    ids: [i32]
    fn contains(self, id: i32) -> bool { return contains(self.ids, id) }
}
fn has<T: Eq>(xs: [T], x: T) -> bool { return xs |> contains(x) }
fn next(mut count: i32) -> str {
    count += 1
    return "entry {count}"
}
fn exercise() {
    assert contains("", "") && contains("가나다", "")
    assert "가나다" |> contains("나다")
    assert !contains("minst", "Minst") && !contains("x", "xx")
    assert "aaab" |> contains("aab")
    assert contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaab", "aaaaaaaaaaaaaaaaab")
    assert !contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "aaaaaaaaaaaaaaaaab")
    let empty: [i32] = []
    assert !contains(empty, 0)
    let nums: [u8] = [0, 255]
    assert contains(nums, 255)
    let item = Item { name: "item {1}", ids: [2, 3] }
    assert item.contains(3)
    assert has([item], Item { name: "item 1", ids: [2, 3] })
    assert !contains([item], Item { name: "item 1", ids: [3, 2] })
    let nested = [[1, 2], [3]]
    assert contains(nested, [1, 2])
    assert contains(nested, nested[1])
    var n = 0
    assert !contains(next(mut n), next(mut n))
    assert n == 2
    var names = Map<str, str>.new()
    names.insert("key {n}", "value {n}")
    assert names |> contains("key 2")
    assert !contains(names, "value 2")
    assert contains(clone(names), "key {n}")
    assert names.remove("key 2")
    assert !contains(names, "key 2")
    assert len(nested) == 2 && item.name == "item 1"
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count() == before
    print("ok")
}
"#;
    let (out, ir) = compile_and_run("contains.ms", src);
    assert_eq!(out.trim(), "ok");
    assert!(!ir.contains("@minst_mod_std.str.split("));
}

#[test]
fn string_builders_copy_payload_bytes_and_lines_preserve_unpaired_cr() {
    let src = r#"
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let nul = str.from_chars([0 as char])
    let tail = "한" + nul + "\r"
    assert str.lines("") == []
    assert str.lines("\r") == ["\r"]
    assert str.lines("\r\n\n") == ["", ""]
    assert str.lines("a\rb\r\r\n" + tail) == ["a\rb\r", tail]
    assert str.lines(tail + "\r\n") == [tail]
    assert str.to_bytes("") == []
    assert str.join(["", ""], "") == ""
    assert str.join(["한"], "") == "한"
    assert str.join(["A", "B", "C"], "") == "ABC"
    assert str.replace("abcabc", "abc", "") == ""
    let text = str.join(["A", "", tail], nul)
    var bytes = str.to_bytes(text)
    assert len(bytes) == len(text)
    assert bytes == [65, 0, 0, 237, 149, 156, 0, 13]
    bytes[0] = 66
    bytes.push(0)
    let copied = str.from_bytes(bytes)
    bytes.clear()
    assert copied == ok("B" + nul + nul + tail + nul)
    assert text == "A" + nul + nul + tail
    let many = str.repeat(text, 1025)
    assert str.replace(many, text, tail) == str.repeat(tail, 1025)
    assert str.join(["", many, ""], "") == many
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("string_bytes.ms", src, "");
    let ir = compile_to_llvm_ir("string_bytes.ms", src).llvm_ir.unwrap();
    for name in ["to_bytes", "join", "replace"] {
        let body = ir_body(&ir, &format!("minst_mod_std.str.{name}"));
        assert!(body.contains("@__minst_append_bytes("), "{name}");
    }
    for name in [
        "join",
        "replace",
        "from_chars",
        "to_ascii_lower",
        "to_ascii_upper",
    ] {
        let body = ir_body(&ir, &format!("minst_mod_std.str.{name}"));
        assert!(body.contains("@__minst_finish_utf8("), "{name}");
        assert!(!body.contains("@__minst_str_from_bytes("), "{name}");
    }
    assert!(ir_body(&ir, "minst_mod_std.str.from_bytes").contains("@__minst_str_from_bytes("));
}

#[test]
fn repeat_checks_the_full_size_before_allocating_one_sentinel_buffer() {
    let src = r#"
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let nul = str.from_chars([0 as char])
    let unit = "한" + nul + "🍊"
    assert str.repeat("",18446744073709551615) == ""
    assert str.repeat(unit,0) == ""
    assert str.repeat(unit,1) == unit
    assert str.repeat(nul,5) == nul+nul+nul+nul+nul
    var expected = ""
    for i in 1..=33 {
        expected += unit
        assert str.repeat(unit,i as usize) == expected
    }
    let blocks = str.repeat(unit,4097)
    assert len(blocks) == len(unit)*4097
    assert str.ends_with(blocks, unit+unit)
    assert str.repeat("a",5) == "aaaaa"
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("repeat.ms", src, "");
    let ir = compile_to_llvm_ir("repeat.ms", src).llvm_ir.unwrap();
    let body = ir_body(&ir, "__minst_repeat_nonempty");
    assert_eq!(body.matches("call ptr @__minst_alloc(").count(), 1);
    assert!(!body.contains("@__minst_realloc("));
    for (input, count) in [("ab", u64::MAX), ("a", i64::MAX as u64)] {
        let case = format!("use std.str\nfn main(){{ print(str.repeat(\"{input}\",{count})) }}");
        let ir = compile_to_llvm_ir("overflow.ms", &case).llvm_ir.unwrap();
        let run = run_verified_ir(&ir, "O2");
        assert_eq!(run.status.code(), Some(71), "{case}");
        assert!(run.stdout.is_empty());
    }
}

#[test]
fn string_search_and_replacement_handle_overlapping_prefixes_and_nuls() {
    let src = r#"
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let nul = str.from_chars([0 as char])
    let unit = "한" + nul + "🍊"
    let pattern = str.repeat(unit, 8) + "!"
    let prefix = str.repeat(unit, 23)
    let text = prefix + pattern + pattern
    assert str.index_of(text, pattern) == some(len(prefix))
    assert str.index_of(text, pattern + "?") == none
    assert str.split(text, pattern) == [prefix, "", ""]
    assert str.replace(text, pattern, nul) == prefix + nul + nul
    assert str.replace(text, pattern, "") == prefix
    assert str.replace(text, pattern, pattern) == text
    assert str.replace(text, "absent", "") == text
    assert str.replace("aaaaa", "aa", "b") == "bba"
    assert str.index_of(text, "") == some(0)
    assert str.split(unit, "") == ["한", nul, "🍊"]
    assert str.replace(text, "", "a") == text
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("string_search.ms", src, "");
    let ir = compile_to_llvm_ir("string_search.ms", src).llvm_ir.unwrap();
    let body = ir_body(&ir, "minst_mod_std.str.replace");
    assert!(!body.contains("@minst_mod_std.str.split("));
}

#[test]
fn contains_checks_modes_types_and_migration_hints() {
    for (code, expr) in [
        ("E204", "contains()"),
        ("E204", "contains(xs)"),
        ("E204", "xs |> contains(1, 2)"),
        ("E204", "xs |> map(contains)"),
        ("E203", "contains(mut xs, 1)"),
        ("E203", "contains(xs, take 1)"),
        ("E207", "contains(1, 1)"),
        ("E207", "contains(\"abc\", 1)"),
        ("E207", "contains(xs, false)"),
        ("E225", "contains(xs, 256)"),
        ("E212", "contains<u8>(xs, 1)"),
    ] {
        expect_syntax_diagnostic(
            code,
            &format!("fn main() {{\nvar xs: [u8] = [1]\n{expr}\n}}"),
        );
    }
    for (module, call) in [
        ("list", "s.contains([1], 1)"),
        ("str", "s.contains(\"abc\", \"a\")"),
    ] {
        let src = format!("use std.{module} as s\nfn main() {{ {call} }}");
        let ds = check_source("old.ms", &src);
        assert!(
            ds.iter().any(|d| d.code == "E224"
                && d.hint
                    .as_deref()
                    .is_some_and(|h| h.contains("contains(x, value)"))),
            "{ds:?}"
        );
    }
}

#[test]
fn methods_are_private_across_modules_unless_exported() {
    let dir = std::env::temp_dir().join(format!("minst_method_visibility_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("model.ms"),
        r#"
pub type Counter {
    n: i32
    fn hidden() -> Counter { return Counter { n: 7 } }
    fn secret(self) -> i32 { return self.n }
    pub fn new() -> Counter { return Counter.hidden() }
    pub fn read(self) -> i32 { return self.secret() }
}
pub type Holder<T> {
    pub value: T
    fn wrap(value: T) -> Holder<T> { return Holder<T> { value } }
    fn inner(self) -> T { return self.value }
    pub fn get(self) -> T { return self.inner() }
}
pub fn make() -> Counter { return Counter.hidden() }
"#,
    )
    .unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    let prefix = r#"use model as m
fn main() {
    let c = m.Counter.new()
    let h = m.Holder<i32> { value: 42 }
"#;
    for expr in [
        "m.Counter.hidden()",
        "c.secret()",
        "m.make().secret()",
        "h.inner()",
        "m.Holder<i32>.wrap(1)",
    ] {
        let source = format!("{prefix}    {expr}\n}}");
        let ds = check_source(file, &source);
        assert!(
            ds.iter().any(
                |d| d.code == "E216" && d.hint.as_deref().is_some_and(|h| h.contains("pub fn"))
            ),
            "{expr}: {ds:?}"
        );
        assert!(compile_to_llvm_ir(file, &source).llvm_ir.is_none());
    }
    let source = format!("{prefix}    print(c.read())\n    print(h.get())\n}}");
    assert_eq!(compile_and_run(file, &source).0, "7\n42\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn naming_lints_are_opt_in_and_exclude_abi_names() {
    let source = r#"
extern fn ForeignABI(x: i32) -> i32
const maxSize: i32 = 10
const PI_F32: f32 = 3.14
type Item {
    fn readValue(self) -> i32 { return maxSize }
    fn remove(self) -> bool { return true }
}
fn badName() -> bool { return false }
fn main() {}
"#;
    assert!(check_source("names.ms", source).is_empty());
    let ds = minst::lint_source("names.ms", source);
    assert_eq!(ds.len(), 3, "{ds:?}");
    assert!(
        ds.iter()
            .all(|d| d.severity == minst::diagnostic::Severity::Warning)
    );
    assert_eq!(ds.iter().filter(|d| d.code == "W202").count(), 2);
    assert!(
        ds.iter()
            .any(|d| d.code == "W203" && d.message.contains("maxSize"))
    );
    let json = format_diagnostics_json(&ds);
    assert!(json.contains("\"ok\":true") && json.contains("W202") && json.contains("W203"));
}

#[test]
fn renamed_std_apis_have_no_legacy_aliases() {
    for (module, call) in [
        ("math", "m.pi()"),
        ("math", "m.e()"),
        ("time", "m.cpu_count()"),
        ("time", "m.yield_now()"),
        ("fs", "m.mkdir_p(\"abc\")"),
        ("audio", "m.pcm16([1.0])"),
        ("gfx", "m.fits([0], 1, 1)"),
        ("str", "m.to_upper(\"abc\")"),
        ("str", "m.to_lower(\"xyz\")"),
        ("thread", "m.cleanup_pool()"),
        ("thread", "m.num_threads()"),
        ("rand", "m.Rng.new().below(2)"),
        ("rand", "m.Rng.new().range(1, 2)"),
    ] {
        let source = format!("use std.{module} as m\nfn main() {{ {call} }}");
        expect_syntax_diagnostic("E206", &source);
    }
    let src = r#"
use std.gfx
use std.rand
use std.thread
use std.math as numbers
fn main() {
    assert numbers.PI > numbers.E
    let pixels: [u32] = [0, 0, 0, 0]
    assert gfx.matches_size(pixels, 2, 2)
    assert !gfx.matches_size(pixels, 1, 1)
    var rng = rand.Rng.seeded_stream(1, 2)
    assert rng.next_below(1) == 0
    assert rng.next_range(5, 6) == 5
    thread.yield_now()
    print("ok")
}
"#;
    assert_eq!(compile_and_run("api.ms", src).0.trim(), "ok");
}

#[test]
fn typed_range_endpoints_and_inclusive_maximum() {
    let src = r#"
fn first_index(xs: [i32]) -> usize? {
    for i in 0..len(xs) {
        return some(i)
    }
    return none
}
fn main() {
    assert first_index([10]) == some(0)
    let empty: [i32] = []
    assert first_index(empty) == none
    let hi: u8 = 255
    var count = 0
    for i in 254..=hi {
        count += 1
        assert count <= 2
        continue
    }
    assert count == 2
    let start: i16 = -2
    for i in start..0 {
        assert i < 0
    }
}
"#;
    compile_and_run("ranges.ms", src);
    for (range, code) in [
        ("a..b", "E207"),
        ("0..true", "E207"),
        ("0..1.5", "E207"),
        ("256..a", "E225"),
        ("-1..a", "E225"),
    ] {
        let source =
            format!("fn main() {{\n let a: u8 = 2\n let b: i32 = 3\n for i in {range} {{}}\n}}");
        let out = check_source("bad_range.ms", &source);
        assert!(out.iter().any(|d| d.code == code), "{range}: {:?}", out);
    }
}

#[test]
fn scoped_loans_cover_call_arguments_callbacks_and_iteration() {
    let prefix = r#"
fn inspect(a: [i32], b: i32) {}
fn invalidate(mut data: [i32]) -> i32 {
    data.clear()
    return 0
}
fn consume(take data: [i32]) -> i32 { return 1 }
fn main() {
    var xs = [1, 2, 3]
    var m = Map<str, i32>.new()
"#;
    for (code, line) in [
        ("E214", "inspect(xs, invalidate(mut xs))"),
        ("E214", "inspect(xs, consume(take xs))"),
        ("E214", "xs.push(invalidate(mut xs))"),
        ("E214", "let v = xs[invalidate(mut xs)]"),
        ("E214", "xs[0] = invalidate(mut xs)"),
        ("E214", "for i, item in xs { xs.push(4) }"),
        ("E214", "for item in xs { xs = [1] }"),
        ("E214", "for k, v in m { m.remove(k) }"),
        ("E214", "let r = xs |> map((x) => invalidate(mut xs))"),
        ("E214", "let r = xs |> any((x) => invalidate(mut xs) == x)"),
        (
            "E214",
            "let r = xs |> map((x) => [1] |> map((y) => invalidate(mut xs)))",
        ),
        ("E215", "for item in [xs] { consume(take item) }"),
        ("E215", "let n = [xs] |> map((v) => consume(take v))"),
        ("E207", "for i, i in xs {}"),
        ("E207", "for i, v in 0..4 {}"),
        ("E207", "for k in m {}"),
    ] {
        let src = format!("{prefix}{line}\n}}");
        let out = compile_to_llvm_ir("loan.ms", &src);
        assert!(
            out.llvm_ir.is_none() && out.diagnostics.iter().any(|d| d.code == code),
            "{line}: {:?}",
            out.diagnostics
        );
    }
}

#[test]
fn indexed_list_and_live_map_iteration_preserve_order_and_ownership() {
    let src = r#"
use std.list
type Pair { left: [i32], right: [i32] }
fn clear(mut xs: [i32]) -> i32 {
    xs.clear()
    return 0
}
fn inspect(xs: [i32], n: i32) { assert len(xs) == 2 }
fn build() -> Map<str, [str]> {
    var m = Map<str, [str]>.new()
    m.insert("A", ["a"])
    m.insert("B", ["b"])
    m.insert("C", ["c"])
    m.remove("B")
    m.insert("D", ["d"])
    return m
}
fn first() -> [str] {
    for key, value in build() {
        return value
    }
    return []
}
fn main() {
    var pair = Pair { left: [1, 2], right: [3] }
    inspect(pair.left, clear(mut pair.right))
    for i, x in pair.left {
        assert pair.left[i] == x
        pair.right.push(x)
    }
    var xs = [1, 2, 3]
    for i, x in xs {
        var xs = [4]
        xs.push(x)
        if i == 1 { continue }
        assert len(xs) == 2
    }
    inspect(pair.left, clear(mut xs))
    assert list.index_of(pair.right, 2) == some(1)
    var keys: [str] = []
    for k, v in build() {
        keys.push(k)
        if k == "C" { continue }
        assert len(v) == 1
    }
    assert keys == ["A", "C", "D"]
    assert first() == ["a"]
    for k, v in build() { break }
    let empty = Map<str, i32>.new()
    for k, v in empty { assert false }
}
"#;
    compile_and_run("iteration.ms", src);
}

#[test]
fn pending_arguments_and_callback_results_have_independent_lifetimes() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
fn read_flag(flag: bool) -> i32? {
    if flag { return some(1) }
    return none
}
fn read(data: [str], x: i32) -> i32 { return x }
fn take_data(take data: [str], x: i32) -> i32 { return x }
fn test_read(flag: bool) -> i32? { return some(read(["test {flag}"], read_flag(flag)?)) }
fn test_take(flag: bool) -> i32? { return some(take_data(["test {flag}"], read_flag(flag)?)) }
fn exercise() {
    let xs = ["hello {42}", "test {3}"]
    var output = xs |> map((x) => x)
    output.clear()
    assert xs[0] == "hello 42"
    var n = 0
    let empty: [str] = []
    let none_seen = empty |> any((x) => {
        n += 1
        return true
    })
    assert !none_seen && n == 0
    let hit = xs |> any((x) => {
        n += 1
        return true
    })
    assert hit && n == 1
}
fn main() {
    let baseline = __minst_live_alloc_count()
    for i in 0..30 {
        assert test_read(false) == none && test_take(false) == none
        assert test_read(true) == some(1) && test_take(true) == some(1)
        exercise()
    }
    assert __minst_live_alloc_count() == baseline
}
"#;
    compile_and_run("pending.ms", src);
    let invalid =
        "fn eat(take xs: [i32]) -> i32 { return 0 }\nfn main() { let a = [[1]] |> map(eat) }";
    assert!(
        check_source("eat.ms", invalid)
            .iter()
            .any(|d| d.code == "E203")
    );
}

#[test]
fn pipeline_transforms_are_ordered_short_circuit_and_drop_owned_values() {
    compile_and_run(
        "transforms.ms",
        r#"
use std.json
extern fn __minst_live_alloc_count() -> i64
fn convert(n: i32) -> Result<str, str> {
    assert n != 1000
    if n < 0 { return err("bad {n}") }
    return ok("number {n}")
}
fn even(n: i32) -> str? {
    if n % 2 != 0 { return none }
    return some("even {n}")
}
fn parse_all(xs: [str]) -> Result<i32, str> {
    let numbers = xs |> try_map(parse<i32>)?
    return ok(numbers |> fold(0, (a, b) => a + b))
}
fn exercise() {
    var calls = 0
    let answers = [0, 1, 2, 3] |> filter_map(even) |> tap((xs) => {
        calls += 1
        assert len(xs) == 2
    })
    assert calls == 1
    assert answers == ["even 0", "even 2"]
    var copy = answers |> tap((x) => { assert len(x) == 2 })
    copy.clear()
    assert len(answers) == 2
    let empty: [i32] = []
    assert is_empty(filter_map(empty, even))
    match try_map(empty, convert) {
        ok(xs) => assert is_empty(xs)
        err(_) => assert false
    }
    match [1, 2, -3, 1000] |> try_map(convert) {
        ok(_) => assert false
        err(e) => assert e == "bad -3"
    }
    match [1, 2] |> try_map((n) => convert(n)) {
        ok(xs) => assert xs == ["number 1", "number 2"]
        err(_) => assert false
    }
    let nums = [json.Value.Int(3), json.Value.Str("no")] |> filter_map(json.as_i64)
    assert len(nums) == 1 && nums[0] == 3
    assert parse_all(["1", "2"]) == ok(3)
    match parse_all(["10", "abc"]) {
        ok(_) => assert false
        err(e) => assert !is_empty(e)
    }
}
fn main() {
    let baseline = __minst_live_alloc_count()
    for i in 0..24 { exercise() }
    assert baseline == __minst_live_alloc_count()
}
"#,
    );
    for expr in [
        "try_map([1], (x) => some(x))",
        "filter_map([1], (x) => x)",
        "filter_map([\"1\"], parse<i32>)",
        "try_map([1], parse<i32>)",
        "tap([1], len)",
        "tap(xs, (v) => { xs.clear() })",
    ] {
        let src = format!("fn main() {{\nvar xs = [1]\nlet x = {expr}\n}}");
        let ds = check_source("transform_error.ms", &src);
        assert!(
            ds.iter()
                .any(|d| matches!(d.code.as_str(), "E207" | "E214")),
            "{expr}: {ds:?}"
        );
    }
}
