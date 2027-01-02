use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::diagnostic::format_diagnostics_json;
use minst::lml::build_binary_with_lml;
use minst::{check_source, compile_to_llvm_ir};

#[test]
fn concurrent_native_builds_keep_staged_output_isolated() {
    use minst::lml::{build_project_with_lml, init_project};
    let dir = std::env::temp_dir().join(format!("minst_parallel_build_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    init_project(&dir, "shared").unwrap();
    let exe = env!("CARGO_BIN_EXE_minst");
    let suffix = std::env::consts::EXE_SUFFIX;
    let mut jobs = Vec::new();
    for i in 0..4 {
        let source = dir.join(format!("test_{i}.ms"));
        let binary = dir.join(format!("single_{i}{suffix}"));
        fs::write(&source, format!("fn main() {{print({i})}}")).unwrap();
        let process = Command::new(exe)
            .args(["build", "-O0"])
            .arg(source)
            .arg("-o")
            .arg(&binary)
            .spawn()
            .unwrap();
        jobs.push((binary, process));
    }
    for (i, (binary, mut job)) in jobs.into_iter().enumerate() {
        assert!(job.wait().unwrap().success());
        let out = Command::new(binary).output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, format!("{i}\n").as_bytes());
    }
    let project = &dir;
    fs::create_dir_all(dir.join("build")).unwrap();
    let prior = dir.join(format!("build/.minst_out{suffix}"));
    let reserved = dir.join(format!("build/.minst_out.0{suffix}"));
    fs::write(&prior, "existing").unwrap();
    fs::write(&reserved, "existing").unwrap();
    std::thread::scope(|threads| {
        for i in 0..4 {
            threads.spawn(move || {
                let source = format!("fn main() {{print({i})}}");
                let ir = compile_to_llvm_ir("main.ms", &source).llvm_ir.unwrap();
                let binary = project.join(format!("project_{i}{suffix}"));
                build_project_with_lml(project, &ir, &binary, "O0", None).unwrap();
                let out = Command::new(binary).output().unwrap();
                assert!(out.status.success());
                assert_eq!(out.stdout, format!("{i}\n").as_bytes());
            });
        }
    });
    for path in [prior, reserved] {
        assert_eq!(fs::read_to_string(path).unwrap(), "existing");
    }
    assert!(!dir.join(format!("build/.minst_out.1{suffix}")).exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn init_requires_a_portable_name_that_fits_the_manifest_and_build_directory() {
    use minst::lml::{detect_project, init_project, project_output_conflict};
    let dir = std::env::temp_dir().join(format!("minst_init_names_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let limit = format!("{}x", "한".repeat(42));
    assert_eq!(limit.len(), 127);
    for name in [
        "obj",
        "OBJ",
        "minst-ext",
        ".minst.lock",
        "con",
        "Nul.txt",
        "PRN",
        "aux .log",
        "COM1",
        "com9.exe",
        "LPT2.tar.gz",
        "COM²",
        "lpt³.txt",
        &format!("{limit}x"),
        &"x".repeat(128),
    ] {
        assert!(init_project(&dir, name).is_err(), "{name}");
        assert!(!dir.exists());
    }
    for name in ["object", "CON2", "COM10", "lpt", "cache", &limit] {
        init_project(&dir, name).unwrap();
        assert_eq!(detect_project(&dir).unwrap().name, name);
        fs::remove_dir_all(&dir).unwrap();
    }
    init_project(&dir, "demo").unwrap();
    for name in ["obj", "minst-ext", ".minst.lock"] {
        let output = std::path::Path::new("build").join(name);
        assert!(project_output_conflict(&dir, &output, false).is_some());
        assert!(project_output_conflict(&dir, &output, true).is_some());
    }
    assert!(!dir.join("build").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn init_is_non_destructive_and_checks_conflicts_before_creation() {
    use minst::lml::init_project;
    let dir = std::env::temp_dir().join(format!("minst_keep_init_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for name in [
        "",
        "bad\"quote",
        "path/name",
        "bad\\name",
        "..",
        "line\nbreak",
    ] {
        assert!(init_project(&dir, name).is_err(), "{name:?}");
        assert!(!dir.exists());
    }
    for conflict in ["src/main.ms", "lml.json", "runtime/entry_win.ll"] {
        let file = dir.join(conflict);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "prior contents").unwrap();
        let error = init_project(&dir, "app").unwrap_err();
        assert!(error.contains("refusing to overwrite"), "{error}");
        assert_eq!(fs::read_to_string(file).unwrap(), "prior contents");
        assert!(!dir.join("runtime/entry_linux_x64.ll").exists());
        assert_eq!(dir.join("lml.json").exists(), conflict == "lml.json");
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("keep.txt"), "unrelated").unwrap();
    init_project(&dir, "demo-{app}").unwrap();
    init_project(&dir, "demo-{app}").unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("keep.txt")).unwrap(),
        "unrelated"
    );
    let src = fs::read_to_string(dir.join("src/main.ms")).unwrap();
    assert_native_pair(
        "init.ms",
        &src,
        "Hello from demo-{app} (Zero-CRT minst + lml)!\n",
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn arithmetic_edges_are_defined_at_every_width_and_optimization_level() {
    use std::fmt::Write;
    let mut src = String::from(
        r#"
use std.math
fn rem32(x:f32,y:f32)->f32 { return x % y }
fn rem64(x:f64,y:f64)->f64 { return x % y }
fn main() {
    let inf = 1.0 / 0.0
    let nan = 0.0 / 0.0
    let neg = -inf
    assert rem32(-5.5, 2.5) == -0.5
    assert rem64(5.5, -2.5) == 0.5
    assert math.fmod(5.5, 2.5) == rem64(5.5,2.5)
    assert math.fmod_f32(5.5, 2.5) == rem32(5.5,2.5)
    let width:u8 = 12 / ((255 + 1) % 3 - 1)
    assert width == 0
    let bad = rem64(inf,2.0)
    assert bad != bad
    assert rem64(2.0,inf) == 2.0
    assert (1.0e100 as u64) == 18446744073709551615
    assert (-1.99 as i32) == -1
    assert (-1.99 as u32) == 0
    assert (9223372036854774784.0 as i64) == 9223372036854774784
    assert (18446744073709549568.0 as u64) == 18446744073709549568
"#,
    );
    for (bits, suffix) in [(8, "8"), (16, "16"), (32, "32"), (64, "64"), (64, "size")] {
        for signed in [true, false] {
            let prefix = if signed { "i" } else { "u" };
            let ty = format!("{prefix}{suffix}");
            let end = 1i128 << (bits - i32::from(signed));
            let (lo, hi) = if signed {
                (-end, end - 1)
            } else {
                (0, end - 1)
            };
            writeln!(
                src,
                r#"
    let one{ty}: {ty} = 1
    let high{ty}: {ty} = {hi}
    let bits{ty}: {ty} = {bits}
    var shifted{ty} = one{ty}
    shifted{ty} <<= bits{ty}
    assert shifted{ty} == one{ty}
    shifted{ty} >>= bits{ty} + 1
    assert shifted{ty} == 0
    assert (high{ty} >> bits{ty}) == high{ty}
    assert (high{ty} << (bits{ty} + 1)) == (high{ty} << 1)
    assert high{ty} / one{ty} == high{ty}
    assert high{ty} % one{ty} == 0
"#
            )
            .unwrap();
            if signed {
                writeln!(
                    src,
                    r#"
    let low{ty}: {ty} = {lo}
    let minus{ty}: {ty} = -1
    assert low{ty} / minus{ty} == low{ty}
    assert low{ty} % minus{ty} == 0
    var divided{ty} = low{ty}
    divided{ty} /= minus{ty}
    assert divided{ty} == low{ty}
    assert (one{ty} << minus{ty}) == low{ty}
    assert (low{ty} >> minus{ty}) == minus{ty}
    assert (low{ty} + 1) / minus{ty} == high{ty}
"#
                )
                .unwrap();
            }
            for float in ["f32", "f64"] {
                writeln!(
                    src,
                    r#"
    assert ((nan as {float}) as {ty}) == 0
    assert ((inf as {float}) as {ty}) == {hi}
    assert ((neg as {float}) as {ty}) == {lo}
    assert ((12.875 as {float}) as {ty}) == 12
"#
                )
                .unwrap();
            }
        }
    }
    src.push_str("    print(\"ok\")\n}\n");
    assert_ownership_modes("arithmetic.ms", &src, "ok\n");
}

#[test]
fn integer_zero_divisors_are_diagnosed_or_exit_before_the_operation() {
    for stmt in ["print(1 / 0)", "print(1 % -0)", "var a:i64=2\na /= 3 - 3"] {
        assert_rejected(&format!("fn main(){{\n{stmt}\n}}"), "E225");
    }
    for (ty, operation) in [
        ("i8", "print(a / b)"),
        ("u16", "print(a % b)"),
        ("i32", "print(a % b)"),
        ("u64", "a /= b"),
    ] {
        let src = format!("fn main(){{\nvar a:{ty}=7\nlet b:{ty}=0\n{operation}\nprint(9)\n}}");
        for memory_check in [false, true] {
            let ir = minst::CompileOptions { memory_check }
                .compile("zero.ms", &src)
                .llvm_ir
                .unwrap();
            for level in ["O0", "O2"] {
                let out = run_verified_ir(&ir, level);
                assert_eq!(out.status.code(), Some(1), "{ty} {level}");
                assert!(out.stdout.is_empty());
                assert_eq!(out.stderr, b"minst integer division by zero\n");
            }
        }
    }
}

#[test]
fn temporary_projections_move_one_element_or_borrow_an_intact_drop_owner() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
type Guard : Drop {
    id: i32
    label: str
    fn drop(mut self) { print(self.id) }
    fn read(self) -> i32 { return self.id }
    fn finish(take self) -> i32 { return self.id }
}
type Pair { first: Guard, last: Guard, extra: str }
type Parent<T> : Drop {
    kids: [T]
    fn drop(mut self) { print(20 + len(self.kids)) }
}
fn guard(n: i32) -> Guard { return Guard { id: n, label: "g{n}" } }
fn pair() -> Pair { return Pair { first: guard(7), last: guard(8), extra: "a" + "b" } }
fn kids() -> [Guard] { return [guard(1), guard(2), guard(3)] }
fn parent() -> Parent<Guard> { return Parent<Guard> { kids: kids() } }
fn see(a: Guard, b: Guard) { print(a.id + b.id) }
fn add(a: Guard, n: i32) { print(a.id + n) }
fn index() -> usize? { return none }
fn number() -> i32? { return none }
fn skip_index() -> i32? { return some(parent().kids[index()?].id) }
fn skip_arg() -> i32? {
    add(parent().kids[0], number()?)
    return some(1)
}
fn work() {
    let saved = pair().first
    assert saved.label == "g7"
    assert [pair()][0].last.finish() == 8
    let middle = kids()[1]
    assert middle.id == 2
    assert kids()[0].finish() == 1
    assert kids()[2].label == "g3"
    ((x) => print(x.id))(parent().kids[2])
    see(guard(6), parent().kids[1])
    see(parent().kids[1], guard(6))
    assert parent().kids[0].read() == 1
    assert parent().kids[2].label == "g3"
    assert len(parent().kids) == 3
    assert contains(parent().kids, parent().kids[0])
    assert skip_index() == none
    assert skip_arg() == none
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    let parent = "23\n1\n2\n3\n";
    let expected = format!(
        "8\n7\n8\n1\n3\n2\n3\n1\n1\n2\n3\n3\n{parent}8\n{parent}6\n8\n6\n{parent}{}2\n7\n",
        parent.repeat(7)
    );
    assert_ownership_modes("projections.ms", source, &expected);
    for invalid in [
        "let moved = parent().kids",
        "let moved = parent().kids[1]",
        "parent().kids[0].finish()",
    ] {
        assert_rejected(
            &source.replace(
                "let saved = pair().first",
                &format!("{invalid}\nlet saved = pair().first"),
            ),
            "E215",
        );
    }
}

#[test]
fn external_calls_commit_transfers_after_arguments_and_release_temporary_borrows() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
extern fn passthrough(take s: str, n: i64) -> str
extern fn read_len(s: str, n: i64) -> i64
type Parent : Drop {
    text: str
    fn drop(mut self) { assert self.text == "ab" }
}
fn missing() -> i64? { return none }
fn attempt(which: i32) -> i64? {
    if which == 0 { return some(read_len("a" + "b", missing()?)) }
    if which == 1 { return some(read_len(Parent { text: "a" + "b" }.text, missing()?)) }
    if which == 2 { return some(len(passthrough("a" + "b", missing()?)) as i64) }
    let s = "a" + "b"
    return some(len(passthrough(take s, missing()?)) as i64)
}
fn work() {
    let x = "ab" + "cd"
    let y = passthrough(take x, 0)
    assert y == "abcd"
    assert read_len(y, 2) == 6
    assert read_len("x" + "y", 3) == 5
    assert read_len(Parent { text: "a" + "b" }.text, 2) == 4
    assert passthrough("s" + "t", 0) == "st"
    for i in 0..4 { assert attempt(i) == none }
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    let name = "external.ms";
    for ir in [
        compile_to_llvm_ir(name, source)
            .llvm_ir
            .expect("ordinary external call"),
        instrumented(name, source),
    ] {
        let ir = ir
            .replace(
                "declare %MinstStr @passthrough(%MinstStr, i64) nounwind",
                r#"define %MinstStr @passthrough(%MinstStr %s, i64 %n) nounwind {
entry:
  ret %MinstStr %s
}"#,
            )
            .replace(
                "declare i64 @read_len(%MinstStr, i64) nounwind",
                r#"define i64 @read_len(%MinstStr %s, i64 %n) nounwind {
entry:
  %len = extractvalue %MinstStr %s, 1
  %out = add i64 %len, %n
  ret i64 %out
}"#,
            );
        for level in ["O0", "O2"] {
            let run = run_verified_ir(&ir, level);
            assert!(
                run.status.success(),
                "{level}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }
}

#[test]
fn external_abi_is_shared_by_the_runtime_modules_and_callbacks() {
    let dir = std::env::temp_dir().join(format!("minst_extern_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let name = dir.join("main.ms");
    let name = name.to_str().unwrap();
    fs::write(
        dir.join("api.ms"),
        r#"
pub type Number { pub n: i64 }
pub extern fn native_n(x: Number) -> i64
pub extern fn lml_exit(status: i32)
pub extern fn take_text(take x: str)
"#,
    )
    .unwrap();
    let source = r#"use api
extern fn lml_exit(status: i32)
extern fn lml_thread_current_id() -> i64
type Number { text: str }
fn main() {
    let x = api.Number { n: 7 }
    assert api.native_n(x) == 7
    assert map([x], api.native_n) == [7]
    assert lml_thread_current_id() == lml_thread_current_id()
    if false { api.lml_exit(1)
        lml_exit(2) }
}
"#;
    for ir in [
        compile_to_llvm_ir(name, source)
            .llvm_ir
            .expect("ordinary import"),
        instrumented(name, source),
    ] {
        for symbol in ["@lml_exit(", "@native_n(", "@lml_thread_current_id("] {
            assert_eq!(
                ir.lines()
                    .filter(|l| l.starts_with("declare ") && l.contains(symbol))
                    .count(),
                1
            );
        }
        let ir = ir.replace(
            "declare i64 @native_n(%type.api.Number) nounwind",
            r#"define i64 @native_n(%type.api.Number %x) nounwind {
entry:
  %n = extractvalue %type.api.Number %x, 0
  ret i64 %n
}"#,
        );
        let run = run_verified_ir(&ir, "O2");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    for (symbol, program) in [
        ("lml_exit", "extern fn lml_exit()\nfn main() { lml_exit() }"),
        ("lml_exit", "extern fn lml_exit()\nfn main() {}"),
        ("take_text", "extern fn take_text(x: str)\nfn main() {}"),
        (
            "take_text",
            "extern fn take_text(x: str)\nfn main() { api.take_text(\"a\")\ntake_text(\"b\") }",
        ),
    ] {
        let out = compile_to_llvm_ir(name, &format!("use api\n{program}"));
        assert!(out.llvm_ir.is_none());
        assert!(
            out.diagnostics.iter().any(|d| d.code == "E304"
                && d.message.contains(symbol)
                && d.file == name
                && d.span.line == 2),
            "{:?}",
            out.diagnostics
        );
    }
    assert_rejected("extern fn __minst_print(x: str)", "E200");
    assert_rejected("extern fn minst_main()", "E200");
    assert_rejected(
        "extern fn minst_fn_x()\nfn x() {}\nfn main() { minst_fn_x() }",
        "E200",
    );
    assert_rejected("extern fn __minst_live_alloc_count() -> u8", "E207");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn replacing_a_running_executable_publishes_a_complete_new_image() {
    use minst::lml::{build_project_with_lml, init_project};
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let dir = std::env::temp_dir().join(format!("minst_replace_{}", std::process::id()));
    init_project(&dir, "replace").unwrap();
    let binary = dir.join("app");
    let first = compile_to_llvm_ir(
        "first.ms",
        r#"
use std.io
fn main() {
    print("ready")
    let input = io.read_line()
    print("old")
}
"#,
    )
    .llvm_ir
    .unwrap();
    let second = compile_to_llvm_ir("second.ms", r#"fn main() { print("new") }"#)
        .llvm_ir
        .unwrap();
    for project in [false, true] {
        let build = |ir: &str| {
            if project {
                build_project_with_lml(&dir, ir, &binary, "O0", None)
            } else {
                build_binary_with_lml(ir, &binary, "O0", None)
            }
        };
        build(&first).unwrap();
        let mut old = Command::new(&binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(old.stdout.take().unwrap()).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "ready");
        let replaced = build(&second);
        drop(old.stdin.take());
        assert!(old.wait().unwrap().success());
        assert_eq!(lines.next().unwrap().unwrap(), "old");
        replaced.unwrap();
        let before = fs::read(&binary).unwrap();
        assert!(build("invalid LLVM IR").is_err());
        assert_eq!(fs::read(&binary).unwrap(), before);
        let out = Command::new(&binary).output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"new\n");
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn path_components_keep_all_utf8_bytes_and_native_names_reject_nul() {
    let dir = std::env::temp_dir().join(format!("minst_names_std_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let program = r#"
use std.path
use std.str
use std.fs
use std.net
use std.env

extern fn __minst_live_alloc_count() -> i64

fn exercise() -> Result<(), str> {
    for width in [0, 1022, 1023, 1024, 5000] {
        let name = str.repeat("x", width as usize) + "🍊.한"
        let file = "dir/" + name + ".txt"
        assert path.basename(file) == name + ".txt"
        assert path.stem(file) == name
        assert path.stem("D:\\dir\\" + name + ".txt\\") == name
    }
    assert path.basename("") == ""
    assert path.basename("///") == "/"
    assert path.stem(".name") == ".name"
    assert path.stem("dir.ext/one/two/") == "two"
    let nul = str.from_chars([0 as char])
    let root = "__DIR__"
    let real = path.join(root, "test.txt")
    let data = "abc" + nul + "한"
    fs.write_text(real, data)?
    let invalid = real + nul + "other"
    assert !fs.exists(invalid) && !fs.is_file(invalid)
    assert !fs.is_dir(root + nul)
    assert fs.read_bytes(invalid) == err("invalid file path")
    assert fs.read_text(invalid) == err("invalid file path")
    assert fs.write_text(invalid, "") == err("invalid file path")
    assert fs.append_text(invalid, "no") == err("invalid file path")
    assert fs.write_bytes(invalid, [42]) == err("invalid file path")
    assert fs.rename(real, invalid) == err("invalid file path")
    assert fs.remove(invalid) == err("invalid file path")
    assert fs.File.open_write(invalid) == err("invalid file path")
    assert fs.list_dir(root + nul) == err("invalid file path")
    assert fs.read_text(real)? == data
    fs.remove(real)?
    assert path.basename(invalid) == "" && path.stem(invalid) == ""
    assert path.dirname(invalid) == "" && !path.is_absolute(invalid)
    assert path.join(invalid, "a") == "" && path.join("a", invalid) == ""
    assert env.get("PATH" + nul + "other") == none
    assert net.parse_endpoint("127.0.0.1:80" + nul) == err("invalid IPv4 endpoint")
    return ok(())
}

fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#
    .replace("__DIR__", &dir.to_string_lossy().replace('\\', "/"));
    assert_ownership_modes("names.ms", &program, "");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn value_call_and_constructor_positions_are_distinct_during_checking() {
    let prelude = r#"
type Entry {
    n: i32
    fn new(n: i32) -> Entry { return Entry { n } }
}
enum Choice<T> { No, Yes(T) }
type Holder<T> {
    item: T
    fn new(item: T) -> Holder<T> { return Holder<T> { item } }
}
fn number() -> i32 { return 1 }
"#;
    for (expr, code) in [
        ("Entry.n", "E207"),
        ("Entry.new", "E207"),
        ("Entry.missing", "E207"),
        ("Map.new", "E207"),
        ("Map.new()", "E207"),
        ("1()", "E207"),
        ("(n + 1)(4)", "E207"),
        ("[1][0]()", "E207"),
        ("number()()", "E207"),
        ("(n as i32)()", "E207"),
        ("n<i32>", "E212"),
        ("item.n<i32>", "E212"),
        ("item<i32>.n", "E212"),
        ("Choice.Yes<i32>(1)", "E212"),
        ("Choice<i32>.No<i32>()", "E212"),
        ("Map<i32, str>.new<i32>()", "E212"),
        ("Choice.Yes(mut n)", "E203"),
        ("Choice.Yes(take n)", "E203"),
        ("((x) => x)(mut n)", "E203"),
        ("((x) => x)(take n)", "E203"),
    ] {
        assert_rejected(
            &format!("{prelude}fn main() {{\nvar n=1\nlet item=Entry.new(n)\nlet bad={expr}\n}}"),
            code,
        );
    }
    assert_rejected("fn main(){let x: i32 = Map.new()}", "E207");
    assert_rejected("fn main(){let x: Map<i32, i32> = Map.new<i32>()}", "E212");
    let source = format!(
        "{prelude}{}",
        r#"
fn id<T>(v: T) -> T { return v }
fn empty(m: Map<i32, str>) -> bool { return is_empty(m) }
fn main() {
    let maps: [Map<i32, str>] = [Map.new()]
    assert empty(maps[0]) && empty(Map.new())
    let x = Entry.new(7)
    let Choice = x
    let Holder = x
    assert Holder<i32>.new(Holder.n).item == 7
    assert Choice<i32>.Yes(Choice.n) != Choice<i32>.No
    assert Choice.n == Holder.n
    assert map([1,2],id<i32>) == [1,2]
}
"#
    );
    assert_ownership_modes("calls.ms", &source, "");
}

#[test]
fn observations_keep_drop_owners_intact_and_release_operands_in_reverse() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
type Guard : Drop {
    n: i32
    text: str
    fn drop(mut self) { print(self.n) }
}
type Outer : Drop {
    item: Guard
    fn drop(mut self) { print(self.item.n + 10) }
}
fn g(n: i32) -> Guard { return Guard { n, text: "g{n}" } }
fn outer(n: i32) -> Outer { return Outer { item: g(n) } }
fn no() -> i32? { return none }
fn exit() -> bool? { return some(outer(5).item == g(no()?)) }
fn work() {
    assert g(1) != g(2)
    assert [g(1)] != [g(2)]
    assert outer(3).item != outer(4).item
    assert exit() == none
    let named = g(6)
    assert "{outer(7).item}" == "{named}"
    print(outer(8).item.text)
    assert "{outer(9).item.text}" == "g9"
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(
        "observe.ms",
        source,
        "2\n1\n2\n1\n14\n4\n13\n3\n15\n5\n17\n7\n18\n8\ng8\n19\n9\n6\n",
    );
}

#[test]
fn adjacent_interpolation_captures_a_borrow_before_later_parts_change_its_owner() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
fn change(mut s: str) -> str {
    s = "next" + "!"
    return "x" + "y"
}
fn consume(take s: str) -> i32 { return 1 }
fn clear(mut xs: [str]) -> str {
    xs.clear()
    return "after"
}
fn missing(mut s: str) -> str? {
    s = "new" + "!"
    return none
}
fn stopped() -> str? {
    var text = "a" + "b"
    return some("{text}{missing(mut text)?}")
}
fn work() {
    var text = "one" + "!"
    print("{text}{change(mut text)}", text)
    print("{text}{consume(take text)}")
    var names = ["two" + "!"]
    print("{names[0]}{clear(mut names)}", len(names))
    var s = "three" + "!"
    let first = "{s}"
    assert "{s}A{change(mut s)}" == "three!Axy"
    assert first == "three!"
    assert stopped() == none
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(
        "interpolation_order.ms",
        source,
        "one!xy next!\nnext!1\ntwo!after 0\n",
    );
}

#[test]
fn cli_closed_pipes_preserve_status_and_other_write_errors_fail() {
    let cli = env!("CARGO_BIN_EXE_minst");
    for (args, expected) in [
        (&["spec", "std"][..], 0),
        (&["emit", "examples/hello.ms"], 0),
        (&["check", "examples/hello.ms", "--format", "json"], 0),
        (&["check", "missing.ms", "--format", "json"], 1),
    ] {
        let (read, write) = std::io::pipe().unwrap();
        drop(read);
        let out = Command::new(cli).args(args).stdout(write).output().unwrap();
        assert_eq!(out.status.code(), Some(expected), "{args:?} {out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
    }
    for (arg, status) in [("--help", 0), ("unknown", 2)] {
        let (read, write) = std::io::pipe().unwrap();
        drop(read);
        let out = Command::new(cli).arg(arg).stderr(write).output().unwrap();
        assert_eq!(out.status.code(), Some(status));
    }
    #[cfg(target_os = "linux")]
    {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let out = Command::new(cli).arg("spec").stdout(full).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("failed to write stdout"));
    }
}

#[cfg(unix)]
#[test]
fn run_forwards_non_utf8_program_arguments_verbatim() {
    use std::os::unix::ffi::OsStrExt;

    let cli = env!("CARGO_BIN_EXE_minst");
    let invalid = std::ffi::OsStr::from_bytes(b"partial\xff");
    let bad = Command::new(cli)
        .arg("check")
        .arg(invalid)
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("UTF-8"));

    let path = std::env::temp_dir().join(format!("minst_argv_{}.ms", std::process::id()));
    fs::write(
        &path,
        r#"use std.env
fn main() {
    let argv = env.args()
    assert len(argv) == 6
    for i in 1..len(argv) { print(argv[i]) }
}
"#,
    )
    .unwrap();
    let out = Command::new(cli)
        .arg("run")
        .arg(&path)
        .args(["--memory-check", "--", "한글"])
        .arg(invalid)
        .args(["", "--", "--help"])
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, "한글\n�\n\n--\n--help\n".as_bytes());
}

#[test]
fn cli_help_ignored_flags_and_run_arguments_are_distinct() {
    let dir = std::env::temp_dir().join(format!("minst_cli_flags_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    for cmd in [
        "init", "spec", "lsp", "test", "fmt", "check", "lint", "emit", "build", "run",
    ] {
        let result = cli(&[cmd, "--help"]);
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stderr).contains("Usage:"),
            "{cmd}"
        );
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    fs::write(
        dir.join("app.ms"),
        "use std.env\nfn main() { let args=env.args()\nprint(args[1]) }",
    )
    .unwrap();
    for args in [
        &["check", "app.ms", "-o", "bin"][..],
        &["lint", "app.ms", "--target", "linux-aarch64"],
        &["emit", "app.ms", "--target", "linux-aarch64"],
        &["emit", "app.ms", "-O2"],
        &["run", "app.ms", "--output", "bin"],
        &["build", "app.ms", "--", "unused"],
        &["spec", "std", "extra"],
        &["lsp", "extra"],
        &["--version", "extra"],
        &["unknown", "missing.ms"],
    ] {
        let out = cli(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
    }
    assert!(!dir.join("bin").exists());
    let out = cli(&["run", "app.ms", "-O2", "--", "--help"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"--help\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_protects_source_paths_and_preserves_ir_and_program_output() {
    let dir = std::env::temp_dir().join(format!("minst_cli_output_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let src = "use child\nfn main() { print(child.value()) }\n";
    let dep = "pub fn value() -> i32 { return 7 }\n";
    fs::write(dir.join("app.ms"), src).unwrap();
    fs::write(dir.join("child.ms"), dep).unwrap();
    let cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&dir)
            .args(args)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert!(
            out.stderr.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), String::from_utf8(out.stdout).unwrap())
    };
    let reject = |path: &str| {
        for command in ["build", "emit"] {
            let (ok, message) = cli(&[command, "app.ms", "-o", path]);
            assert!(
                !ok && message.contains("\"code\":\"E300\"") && message.contains("would overwrite"),
                "{command} {path}: {message}"
            );
            assert_eq!(fs::read_to_string(dir.join("app.ms")).unwrap(), src);
            assert_eq!(fs::read_to_string(dir.join("child.ms")).unwrap(), dep);
        }
    };
    reject("./app.ms");
    reject("child.ms");
    reject("pending/../app.ms");
    reject("pending/inner/../../child.ms");
    assert!(!dir.join("pending").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("app.ms", dir.join("alias.ll")).unwrap();
        fs::hard_link(dir.join("child.ms"), dir.join("link.ll")).unwrap();
        reject("alias.ll");
        reject("link.ll");
        fs::create_dir_all(dir.join("nested/leaf")).unwrap();
        std::os::unix::fs::symlink("nested/leaf", dir.join("alias_dir")).unwrap();
        reject("alias_dir/missing/../../../app.ms");
        assert!(!dir.join("nested/leaf/missing").exists());
        fs::write(dir.join("implicit"), "fn main() {}").unwrap();
        assert!(!cli(&["build", "implicit"]).0);
        assert_eq!(
            fs::read_to_string(dir.join("implicit")).unwrap(),
            "fn main() {}"
        );
    }
    let (ok, error) = cli(&["emit", "app.ms", "-o", "."]);
    assert!(!ok && error.contains("\"code\":\"E300\""), "{error}");
    fs::write(dir.join("app.ll"), "previous").unwrap();
    let (ok, report) = cli(&["emit", "app.ms", "-o", "app.ll"]);
    assert!(
        ok && report.trim() == format_diagnostics_json(&[]),
        "{report}"
    );
    let (ok, ir) = cli(&["emit", "app.ms"]);
    assert!(ok && ir.contains("@minst_main") && !ir.starts_with('{'));
    assert_eq!(ir, fs::read_to_string(dir.join("app.ll")).unwrap());
    assert_eq!(cli(&["run", "app.ms"]), (true, "7\n".into()));
    assert!(!fs::read_dir(&dir).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".minst_out.")
    }));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn discovery_visits_overlapping_and_recursive_aliases_once() {
    let dir = std::env::temp_dir().join(format!("minst_aliases_{}", std::process::id()));
    fs::create_dir_all(dir.join("sub")).unwrap();
    let file = dir.join("a.ms");
    fs::write(&file, "test \"once\" { assert true }\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&dir, dir.join("sub/loop")).unwrap();
        std::os::unix::fs::symlink(&file, dir.join("b.ms")).unwrap();
    }
    let files = minst::test_runner::discover_ms_files(&dir).unwrap();
    assert_eq!(files, vec![file.clone()]);
    let report =
        minst::fmt::format_paths(&[dir.clone(), file.clone(), dir.join("sub/../a.ms")], true)
            .unwrap();
    assert_eq!(report.checked_files, 1);
    let result = minst::test_runner::run_tests(&dir, None, "O0");
    assert!(result.is_ok() && result.passed == 1, "{result:?}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn imported_constants_keep_their_declared_types_across_local_expression_ids() {
    let dir = std::env::temp_dir().join(format!("minst_const_ids_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (module, declaration) in [
        ("wide", "pub const VALUE: i64 = 25000000000"),
        ("limit", "pub const VALUE: u64 = 0xffff_ffff_ffff_ffff"),
        ("factor", "pub const VALUE: f32 = 1.25"),
        ("label", "pub const VALUE: str = \"name\""),
        ("flag", "pub const VALUE: bool = true"),
    ] {
        fs::write(dir.join(format!("{module}.ms")), declaration).unwrap();
    }
    let file = dir.join("app.ms");
    assert_ownership_modes(
        file.to_str().unwrap(),
        r#"
use wide as w
use limit
use factor
use label
use flag
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let local: u8 = 2
    let values = [w.VALUE,w.VALUE]
    assert values[0] == 25000000000
    assert factor.VALUE == 1.25
    assert flag.VALUE
    print("{label.VALUE} {local} {values[1]} {limit.VALUE}")
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#,
        "name 2 25000000000 18446744073709551615\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_stored_generic_types_trigger_destructor_specialization() {
    let setup = r#"
use std.thread as t
type Owner<T>: Drop {
    value: T
    fn drop(mut self) { let alias = self.value }
}
type Store<T> { entry: Owner<T>? }
enum Node<T> { Empty, Full(Owner<T>) }
type Worker<T> { fn work() { let storage: [T] = [] } }
fn relay<T>() { Worker<T>.work() }
fn width<T>() -> usize { return size_of<T>() }
"#;
    for storage in [
        "let x = Store<t.AtomicI64> { entry: none }",
        "let x: [Store<t.AtomicI64>] = []",
        "let x = Node<t.AtomicI64>.Empty",
        "let x: Map<i32, Result<Node<t.AtomicI64>, str>> = Map.new()",
        "relay<Owner<t.AtomicI64>>()",
    ] {
        assert_rejected(&format!("{setup}\nfn main() {{ {storage} }}"), "E215");
    }
    assert_ownership_modes(
        "inactive_drop.ms",
        &format!("{setup}\nfn main() {{ assert width<Owner<t.AtomicI64>>() > 0 }}"),
        "",
    );
    assert_rejected(
        "type Bound<T:Copy> { x:T }\nfn main(){ print(size_of<Bound<[i32]>>()) }",
        "E211",
    );
}

#[test]
fn destructor_growth_follows_storage_through_nested_records_enums_and_generic_calls() {
    let setup = r#"
type Store<U> { items:[Owner<U>] }
enum Node<U> { Empty, Full(Owner<U>) }
fn create<U>() { let elements: [U] = [] }
fn relay<U>() { create<U>() }
fn width<U>() -> usize { return size_of<U>() }
type Owner<T>:Drop {
    item:T
    fn width() -> usize { return size_of<T>() }
    fn drop(mut self) {
        ACTION
    }
}
fn main(){let x=Owner<i32>{item:7}}
"#;
    for action in [
        "let x=Store<[T]>{items:[]}",
        "let x=Node<[T]>.Empty",
        "relay<Owner<[T]>>()",
        "let x:Map<i32,Store<[T]>> = Map.new()",
    ] {
        assert_rejected(&setup.replace("ACTION", action), "E212");
    }
    let finite = setup.replace(
        "ACTION",
        r#"
        assert size_of<Owner<[T]>>() > 0
        assert size_of<Result<Owner<[T]>,str>>() > 0
        assert Owner<[T]>.width() > 0
        assert width<Owner<[T]>>() > 0
        relay<Owner<T>>()
        print("done")
"#,
    );
    assert_ownership_modes("finite_drop.ms", &finite, "done\n");
    assert_ownership_modes(
        "recursive_drop.ms",
        r#"
type Holder<T>: Drop { item:T
    fn drop(mut self) { print(2) }
}
type Node<T>: Drop { item:T
    kids:[Holder<Node<T>>]
    fn drop(mut self) { print(1) }
}
fn main(){ let node=Node<i32> {item:3,kids:[]} }
"#,
        "1\n",
    );
}

#[test]
fn imported_generic_storage_checks_the_destructor_in_its_own_module() {
    let dir = std::env::temp_dir().join(format!("minst_nested_owner_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("store.ms"),
        r#"
type Inner<T>:Drop { item:T
    fn drop(mut self) {let copied=self.item}
}
pub type Store<U>{ kids:[Inner<U>] }
pub fn empty<V>() {let elements:[V]=[]}
"#,
    )
    .unwrap();
    let name = dir.join("main.ms");
    let src = "use std.thread as t\nuse store as st\nfn main(){st.empty<st.Store<t.AtomicI64>>()}";
    let diags = check_source(name.to_str().unwrap(), src);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E215" && d.file.ends_with("store.ms")),
        "{diags:?}"
    );
    assert_ownership_modes(
        name.to_str().unwrap(),
        &src.replace("t.AtomicI64", "str"),
        "",
    );
    let caller_type = r#"use std.thread as t
use store as st
type Local<T>:Drop {
    item:T
    fn drop(mut self) {let copied=self.item}
}
fn main() {st.empty<Local<t.AtomicI64>>()}
"#;
    let diags = check_source(name.to_str().unwrap(), caller_type);
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E215" && d.file.ends_with("main.ms")),
        "{diags:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn join_sort_and_extrema_read_owned_strings_without_copying_each_candidate() {
    let src = r#"
use std.str
use std.list
extern fn __minst_live_alloc_count() -> i64
fn test_values() {
    let zero = str.from_chars([0 as char])
    let sep = zero + "🍊"
    var parts = ["z" + "b", "", "한" + "글", "a" + zero, "z" + "b"]
    let joined = str.join(parts,sep)
    var ordered = list.sort(parts)
    let low = list.min(parts)
    let high = list.max(parts)
    assert parts[0] == "zb" && parts[2] == "한글"
    assert ordered == ["","a" + zero,"zb","zb","한글"]
    ordered[4] = "other"
    assert high == some("한글") && parts[2] == "한글"
    parts.clear()
    assert low == some("") && high == some("한글")
    assert joined == "zb" + sep + sep + "한글" + sep + "a" + zero + sep + "zb"
    assert str.from_bytes(str.to_bytes(joined)) == ok(joined)
    assert str.repeat(sep,2) == sep + sep
    assert str.join(["hi" + "!"],"_") == "hi!"
    assert str.join(parts,sep) == ""
    assert list.min(parts) == none && list.max(parts) == none
    assert list.sort(parts) == parts
    assert list.sort([7]) == [7]
    assert list.sort([7, -2, 1, 8, -4, 2, 8, 0, 3, 5, 6, 4, 1, 2, 9, -1]) == [-4, -2, -1, 0, 1, 1, 2, 2, 3, 4, 5, 6, 7, 8, 8, 9]
}
fn main(){
    test_values()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("borrowed_std.ms", src, "");
    let ir = compile_to_llvm_ir("borrowed_std.ms", src).llvm_ir.unwrap();
    for (name, limit) in [
        ("std.str.join", 0),
        ("std.list.sort.3.str", 2),
        ("std.list.min.3.str", 1),
        ("std.list.max.3.str", 1),
    ] {
        let function = ir_body(&ir, &format!("minst_mod_{name}"));
        let clones = function
            .matches("call %MinstStr @__minst_str_clone")
            .count();
        assert!(clones <= limit, "{name}: {clones} string clone sites");
    }
}

#[test]
fn decimal_parsing_rounds_once_and_rejects_non_finite_results() {
    let src = r#"
use std.str
use std.json
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    // The two outer decimals round to the midpoint in binary64.
    let data = ["1.000000059604644775390624", "1.000000059604644775390625", "1.000000059604644775390626"]
    let next: f32 = 1.000000059604644775390626
    assert next > 1.0
    assert parse<f32>(data[2]) == ok(next)
    let rounded = data |> map(parse<f32>)
    assert rounded == [ok(1.0), ok(1.0), ok(next)]
    assert parse<f32>("3.4028235e38") == ok(3.4028235e38)
    assert parse<f32>("1e-45") == ok(1e-45)
    assert parse<f64>("1.7976931348623157e308") == ok(1.7976931348623157e308)
    assert parse<f64>("5e-324") == ok(5e-324)
    assert parse<f32>("-3.402824e38") == err("invalid float")
    assert parse<f64>("-3.402824e38") == ok(-3.402824e38)
    assert parse<f64>(str.slice("a1e3099", 1, 6) ?? "") == err("invalid float")
    assert parse<f64>(str.slice("a1e3099", 1, 5) ?? "") == ok(1e30)
    let nul = str.from_chars([0 as char])
    for bad in ["", " ", " 42", "0.0 ", "+", "-", ".", "NaN", "-NaN", "+inf", "-Infinity", "1e309", "-1e309", "1{nul}2"] {
        assert parse<f32>(bad) == err("invalid float")
        assert parse<f64>(bad) == err("invalid float")
    }
    assert json.is_valid("1.7976931348623157e308")
    assert !json.is_valid("[1e309]")
    assert json.parse("-1e309") == err("invalid float")
    assert json.get_raw("\{\"x\":1e309\}", "x") == some("1e309")
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("decimal_parse.ms", src, "");
}

#[test]
fn checked_record_layouts_preserve_field_order_snapshots_and_partial_cleanup() {
    let dir = std::env::temp_dir().join(format!("minst_record_layouts_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("record.ms"),
        "pub type Pair<T> { pub left: T, pub right: T, pub name: str }",
    )
    .unwrap();
    let file = dir.join("app.ms");
    let src = r#"
use record as r
extern fn __minst_live_alloc_count() -> i64
type Guard: Drop {
    id: i32
    text: str
    fn drop(mut self) { print("drop {self.id}") }
}
fn guard(n: i32) -> Guard {
    print("make {n}")
    return Guard { text: "id {n}", id: n }
}
fn build(s: str?) -> bool? {
    let pair = r.Pair { right: guard(1), left: guard(2), name: s? }
    assert pair.left.id == 2 && pair.right.id == 1 && pair.name == "ok"
    return some(true)
}
fn change<T>(p: r.Pair<T>, s: str?) -> r.Pair<T>? {
    return some(r.Pair { ..p, left: p.right, name: s? })
}
fn exercise() {
    let n:u8=9
    let a = r.Pair { right: 255, name: "n{n}", left: n }
    let b = r.Pair<u8> { left: 255, right: n, name: "ok" }
    assert change(a, some("ok")) == some(r.Pair {..b, right: 255})
    let strings = r.Pair { right: ["right {n}"], left: ["left {n}"], name: a.name }
    assert change(strings, none) == none
    var newer = change(strings, some("copy")) ?? strings
    newer.left.clear()
    assert newer.right == ["right 9"] && strings.left == ["left 9"]
    assert build(none) == none
    assert build(some("ok")) == some(true)
}
fn main() {
    exercise()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(
        file.to_str().unwrap(),
        src,
        "make 1\nmake 2\ndrop 2\ndrop 1\nmake 1\nmake 2\ndrop 1\ndrop 2\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn filter_checks_the_implicit_copy_at_the_input() {
    let prelude = r#"
type Item: Drop { id: i32
    fn drop(mut self) {}
}
type Group { items: [Item] }
fn item() -> Item { return Item { id: 2 } }
fn positive(x: Item) -> bool { return x.id > 0 }
fn keep<T>(xs: [T]) -> [T] { return filter(xs, (x) => true) }
"#;
    for expression in [
        "filter(xs, positive)",
        "[item()] |> filter((x) => true)",
        "filter([Group { items: [item()] }], (g) => false)",
        "map([1], (x) => item()) |> filter(positive)",
        "keep(xs)",
    ] {
        let source =
            format!("{prelude}fn main() {{\nlet xs = [item()]\nlet kept = {expression}\n}}");
        let diagnostics = check_source("filter.ms", &source);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "E215" && d.span.line > 1 && d.message.contains("filter")),
            "{source}: {diagnostics:?}"
        );
        assert_rejected(&source, "E215");
    }
}

#[test]
fn scoped_readers_keep_projected_owners_alive_through_callbacks_and_control_flow() {
    let src = r#"
use std.thread as t
extern fn __minst_live_alloc_count() -> i64
type Owner<T>: Drop {
    id: i32
    value: T
    fn drop(mut self) { print("end {self.id}") }
}
type Numbers: Drop {
    values: [i32]
    fn drop(mut self) { assert self.values == [7,8]
        print("numbers") }
}
fn own<T>(id: i32, take value: T) -> Owner<T> { return Owner { id, value } }
fn items(id: i32) -> Owner<[t.AtomicI64]> { return own(id, [t.AtomicI64.new(1),t.AtomicI64.new(2)]) }
fn entries(id: i32) -> Owner<Map<str,t.AtomicI64>> {
    var m=Map<str,t.AtomicI64>.new()
    m.insert("hi" + "!", t.AtomicI64.new(7))
    return own(id,take m)
}
fn inc(n:i32) -> i32 { print(n)
    return n+1 }
fn read(x:t.AtomicI64) -> i64 {return x.load()}
fn fail(x:t.AtomicI64) -> Result<i64,str> {
    if x.load()==2 {return err("skip")}
    return ok(x.load())
}
fn fold_or_exit(n:i64?) -> i64? {
    return some(fold(items(6).value, n?, (sum, x)=>sum+x.load()))
}
fn leave() -> i64 {
    match own(10,some(t.AtomicI64.new(9))).value {
        some(x) => return x.load()
        none => return 0
    }
}
fn visit() {
    let numbers = map(Numbers {values:[7,8]}.values,inc)
    assert numbers == [8,9]
    let seq = items(1).value |> map(read)
    assert seq == [1,2]
    assert t.parallel_map(items(2).value, read) == seq
    assert filter_map(items(3).value, (x)=>some(x.load())) == seq
    assert try_map(items(4).value, fail) == err("skip")
    assert any(items(5).value, (x)=>x.load()==1)
    assert fold_or_exit(none) == none
    assert fold_or_exit(some(1)) == some(4)
    for x in items(7).value {
        if x.load()==1 {continue}
        print(x.load())
        break
    }
    for k,v in entries(8).value {print(k,v.load())}
    assert entries(9).value.keys() == ["hi!"]
    assert leave()==9
    assert own(11,some(t.AtomicI64.new(3))).value?.load() == some(3)
    let empty:t.AtomicI64?=none
    assert own(12,take empty).value?.load() == none
    let a = tap(own(13,["a" + "b"]).value, (v)=>print(v[0]))
    assert a == ["ab"]
    assert filter(own(14,["ab"+"c","d"]).value, (x)=>len(x)>1) == ["abc"]
    assert all(items(15).value, (x)=>x.load()>0)
    var m = Map<str, i32>.new()
    m.insert("abc", 1)
    assert m.remove(own(16,"a"+"bc").value)
}
fn main() {
    t.init_pool(3)
    visit()
    t.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(
        "scoped_reads.ms",
        src,
        concat!(
            "7\n8\nnumbers\nend 1\nend 2\nend 3\nend 4\nend 5\nend 6\nend 6\n",
            "2\nend 7\nhi! 7\nend 8\nend 9\nend 10\nend 11\nend 12\nab\nend 13\n",
            "end 14\nend 15\nend 16\n"
        ),
    );
    for invalid in [
        "let a = items(1).value",
        "let a = tap(items(1).value, (v) => print(len(v)))",
        "let a = map(items(1).value, (x) => x)",
        "for x in items(1).value { let a = x }",
        "match own(1,some(t.AtomicI64.new(3))).value {some(x)=>{let a=x}\nnone=>{}}",
        "let a = entries(1).value.values()",
    ] {
        let case = src.replace("    visit()", &format!("    {invalid}"));
        assert_rejected(&case, "E215");
    }
}

#[test]
fn broken_manifests_keep_project_mode_and_do_not_stage_ir() {
    let dir = std::env::temp_dir().join(format!("minst_bad_manifest_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    minst::lml::init_project(&dir, "demo").unwrap();
    let file = dir.join("lml.json");
    let app = dir.join("src/app.ll");
    fs::write(&app, "; prior output").unwrap();
    for bytes in [b"\xff".as_slice(), b"{", b"[]"] {
        fs::write(&file, bytes).unwrap();
        assert!(minst::lml::detect_project(&dir).is_some());
        for command in ["build", "run", "test"] {
            let out = Command::new(env!("CARGO_BIN_EXE_minst"))
                .args([command, "--format", "json"])
                .current_dir(&dir)
                .output()
                .unwrap();
            let json = String::from_utf8(out.stdout).unwrap();
            assert_eq!(out.status.code(), Some(1), "{command}: {json}");
            assert!(
                json.contains(r#""code":"E302""#) && json.contains("lml.json"),
                "{json}"
            );
            assert_eq!(fs::read(&file).unwrap(), bytes);
            assert_eq!(fs::read_to_string(&app).unwrap(), "; prior output");
        }
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn project_options_use_decoded_root_and_specific_target_fields() {
    use minst::lml::{detect_project, detect_project_for_target, init_project};
    let dir = std::env::temp_dir().join(format!("minst_opt_settings_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    init_project(&dir, "demo").unwrap();
    let file = dir.join("lml.json");
    let scaffold = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        r#"{
        "info":{"name":"other","optLevel":"O0"},
        "targets":{
            "linux-x64":{"optLevel":"O3"},
            "linux":{"optLevel":"O1"},
            "windows":{"optLevel":"O0"},
            "windows-aarch64":{"optLevel":"Oz"}
        },
        "name":"d\u0065mo",
        "optLevel":"O2"
    }"#,
    )
    .unwrap();
    for (target, level) in [
        ("linux-x86_64", "O3"),
        ("linux-x64", "O3"),
        ("linux-aarch64", "O1"),
        ("windows-arm64", "Oz"),
        ("windows-x86_64", "O0"),
        ("macos-aarch64", "O2"),
    ] {
        let project = detect_project_for_target(&dir, Some(target)).unwrap();
        assert_eq!(project.name, "demo");
        assert_eq!(project.default_opt.as_deref(), Some(level), "{target}");
    }

    let host = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    assert_eq!(
        detect_project(&dir).unwrap().default_opt,
        detect_project_for_target(&dir, Some(&host))
            .unwrap()
            .default_opt
    );

    let edited = scaffold.replacen("\"demo\"", r#""d\u0065mo""#, 1);
    fs::write(&file, &edited).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_minst"))
        .arg("build")
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        dir.join(format!("build/demo{}", std::env::consts::EXE_SUFFIX))
            .is_file()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cli_preserves_project_inputs_and_allows_the_generated_ir_slot() {
    use minst::lml::{build_project_with_lml, init_project};
    let dir = std::env::temp_dir().join(format!("minst_proj_outputs_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    init_project(&dir, "demo").unwrap();
    let file = dir.join("lml.json");
    let scaffold = fs::read_to_string(&file).unwrap();
    let custom = scaffold
        .replace(r#""src/app.ll""#, r#""src/app.ll", "src/native.ll""#)
        .replacen(
            '{',
            r#"{"testSources":["test.ll"], "rc":"icon.rc", "profile":"data.prof", "#,
            1,
        );
    fs::write(&file, &custom).unwrap();
    for path in [
        "src/native.ll",
        "test.ll",
        "icon.rc",
        "data.prof",
        "lml.lock",
    ] {
        fs::write(dir.join(path), path).unwrap();
    }
    let cli = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&dir)
            .args(args)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert!(
            out.stderr.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), String::from_utf8(out.stdout).unwrap())
    };
    let reject = |path: &str| {
        let before = fs::read(dir.join(path)).unwrap();
        for args in [["emit", "-o", path], ["build", "-o", path]] {
            let (ok, text) = cli(&args);
            assert!(
                !ok && text.contains(r#""code":"E300""#) && text.contains("would overwrite"),
                "{args:?} {text}"
            );
            assert_eq!(fs::read(dir.join(path)).unwrap(), before);
        }
    };
    for path in [
        "src/../lml.json",
        "lml.lock",
        "src/native.ll",
        "test.ll",
        "icon.rc",
        "data.prof",
        "runtime/entry_win.ll",
        "runtime/entry_linux_crt.ll",
    ] {
        reject(path);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&file, dir.join("alias.json")).unwrap();
        fs::hard_link(dir.join("src/native.ll"), dir.join("alias.ll")).unwrap();
        reject("alias.json");
        reject("alias.ll");
    }
    for input in ["lml.json", "lml.lock", "test.ll", "data.prof"] {
        let source = format!("{input}.ms");
        fs::write(dir.join(&source), "fn main() {}").unwrap();
        let before = fs::read(dir.join(input)).unwrap();
        // Select the suffix-free output name even on a Windows host.
        let (ok, text) = cli(&["build", &source, "--target", "linux-x86_64"]);
        assert!(!ok && text.contains(r#""code":"E300""#), "{input} {text}");
        assert_eq!(fs::read(dir.join(input)).unwrap(), before);
    }
    assert!(!cli(&["build", "src/main.ms", "-o", "pending/../lml.json"]).0);
    assert!(!dir.join("pending").exists());
    assert!(!cli(&["emit", "src/main.ms", "-o", "lml.json"]).0);
    assert!(!cli(&["build", "-o", "src/app.ll"]).0);
    let error =
        build_project_with_lml(&dir, "", &dir.join("src/native.ll"), "O0", None).unwrap_err();
    assert!(error.contains("would overwrite"), "{error}");
    assert!(!dir.join("src/app.ll").exists());
    assert_eq!(fs::read_to_string(&file).unwrap(), custom);
    assert!(cli(&["emit", "-o", "src/app.ll"]).0);
    assert!(
        fs::read_to_string(dir.join("src/app.ll"))
            .unwrap()
            .contains("@minst_main")
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn single_file_outputs_protect_enclosing_projects_from_other_directories() {
    let root = std::env::temp_dir().join(format!("minst_outer_outputs_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let project = root.join("p");
    let src = project.join("src");
    fs::create_dir_all(&src).unwrap();
    let manifest = r#"{"sources":["src/app.ll", "hand.ll", "../shared.ll"]}"#;
    fs::write(project.join("lml.json"), manifest).unwrap();
    fs::write(project.join("hand.ll"), "; native").unwrap();
    fs::write(root.join("shared.ll"), "; shared").unwrap();
    fs::write(src.join("main.ms"), "fn main() {}").unwrap();
    fs::write(root.join("app.ms"), "fn main() {}").unwrap();
    let reject = |cwd: &std::path::Path, input: &str, output: &str| {
        for command in ["emit", "build"] {
            let out = Command::new(env!("CARGO_BIN_EXE_minst"))
                .current_dir(cwd)
                .args([command, input, "-o", output, "--format", "json"])
                .output()
                .unwrap();
            let json = String::from_utf8(out.stdout).unwrap();
            assert!(
                !out.status.success()
                    && json.contains(r#""code":"E300""#)
                    && json.contains("would overwrite"),
                "{command} {input} -o {output}: {json}"
            );
        }
    };
    reject(&src, "main.ms", "../lml.json");
    reject(&root, "p/src/main.ms", "shared.ll");
    reject(&root, "app.ms", "p/hand.ll");
    reject(&root, "app.ms", "pending/../p/lml.json");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(project.join("hand.ll"), root.join("alias.ll")).unwrap();
        std::os::unix::fs::symlink(src.join("main.ms"), root.join("alias.ms")).unwrap();
        reject(&root, "app.ms", "alias.ll");
        reject(&root, "alias.ms", "shared.ll");
    }
    assert!(!root.join("pending").exists());
    assert_eq!(
        fs::read_to_string(project.join("lml.json")).unwrap(),
        manifest
    );
    assert_eq!(fs::read(project.join("hand.ll")).unwrap(), b"; native");
    assert_eq!(fs::read(root.join("shared.ll")).unwrap(), b"; shared");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn relative_project_output_is_published_from_the_project_directory() {
    use minst::lml::{build_project_with_lml, init_project};
    let dir = std::env::temp_dir().join(format!("minst_relative_output_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    init_project(&dir, "demo").unwrap();
    let name = format!("out/../new/demo{}", std::env::consts::EXE_SUFFIX);
    let ir = compile_to_llvm_ir("app.ms", "fn main(){ print(8) }")
        .llvm_ir
        .unwrap();
    build_project_with_lml(&dir, &ir, std::path::Path::new(&name), "O0", None).unwrap();
    let bin = dir
        .join("new")
        .join(format!("demo{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(Command::new(bin).output().unwrap().stdout, b"8\n");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn generated_project_ir_replaces_aliases_without_changing_their_source() {
    use minst::lml::{build_project_with_lml, init_project};
    let dir = std::env::temp_dir().join(format!("minst_stage_alias_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    init_project(&dir, "demo").unwrap();
    let main = dir.join("src/main.ms");
    let app = dir.join("src/app.ll");
    let source = fs::read_to_string(&main).unwrap();
    let ir = compile_to_llvm_ir("main.ms", &source).llvm_ir.unwrap();
    for symlink in [false, true] {
        if symlink {
            std::os::unix::fs::symlink(&main, &app).unwrap();
        } else {
            fs::hard_link(&main, &app).unwrap();
        }
        build_project_with_lml(&dir, &ir, &dir.join("demo"), "O0", None).unwrap();
        assert_eq!(fs::read_to_string(&main).unwrap(), source);
        assert_eq!(fs::read_to_string(&app).unwrap(), ir);
        fs::remove_file(&app).unwrap();
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn nested_project_tests_resolve_imports_from_the_application_source_root() {
    let parent = std::env::temp_dir().join(format!("minst_nested_tests_{}", std::process::id()));
    let _ = fs::remove_dir_all(&parent);
    let project = parent.join("demo");
    minst::lml::init_project(&project, "demo").unwrap();
    let src = project.join("src");
    let geo = src.join("geo");
    fs::create_dir_all(geo.join("geo")).unwrap();
    let file = geo.join("line.ms");
    let code = r#"use geo.point
pub fn value() -> i32 { return point.value() }
test "geometry" { assert value() == 42 }
"#;
    fs::write(&file, code).unwrap();
    fs::write(
        src.join("main.ms"),
        "use geo.line\nfn main(){print(line.value())}",
    )
    .unwrap();
    fs::write(geo.join("point.ms"), "pub fn value() -> i32 { return 42 }").unwrap();
    fs::write(
        geo.join("geo/point.ms"),
        "pub fn value() -> i32 { return 0 }",
    )
    .unwrap();

    for path in [&parent, &file] {
        let report = minst::test_runner::run_tests_with_options(
            path,
            Some("geo"),
            "O2",
            minst::CompileOptions { memory_check: true },
        );
        assert!(report.is_ok() && report.passed == 1, "{report:?}");
    }

    // A missing project import must not fall back to the shadow file.
    fs::remove_file(geo.join("point.ms")).unwrap();
    let (out, _) = minst::compile_tests_to_llvm_ir(file.to_str().unwrap(), code);
    assert!(out.diagnostics.iter().any(|d| d.code == "E219"), "{out:?}");

    // A stand-alone suite outside src/ retains its local import root.
    let suite = project.join("tests");
    fs::create_dir_all(suite.join("geo")).unwrap();
    fs::write(
        suite.join("geo/point.ms"),
        "pub fn value() -> i32 { return 42 }",
    )
    .unwrap();
    fs::write(suite.join("line.ms"), code).unwrap();
    let report = minst::test_runner::run_tests(&suite, None, "O0");
    assert!(report.is_ok() && report.passed == 1, "{report:?}");
    fs::remove_dir_all(parent).unwrap();
}

#[test]
fn test_json_reports_the_same_diagnostics_as_check() {
    let file = std::env::temp_dir().join(format!("minst_test_한_{}.ms", std::process::id()));
    let code = r#"test "이름" { prnt(1) }"#;
    fs::write(&file, code).unwrap();
    let report = minst::test_runner::run_tests(&file, None, "O0");
    fs::remove_file(&file).unwrap();
    let json = minst::test_runner::format_report_json(&report);
    let diags = check_source(file.to_str().unwrap(), code);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, "E206");
    assert!(diags[0].hint.is_some());
    assert!(json.contains(&diags[0].to_json()), "{json}");
}

#[test]
fn project_test_harness_links_custom_sources_and_restores_application_on_failure() {
    let parent = std::env::temp_dir().join(format!("minst_test_project_{}", std::process::id()));
    let _ = fs::remove_dir_all(&parent);
    let dir = parent.join("demo");
    minst::lml::init_project(&dir, "demo").unwrap();
    let manifest = dir.join("lml.json");
    let app = dir.join("src/app.ll");
    let source = dir.join("src/main.ms");
    let original = fs::read_to_string(&manifest).unwrap();
    let run = |args: &[&str], success: bool| {
        let result = Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&parent)
            .arg("test")
            .args(args)
            .args(["--format", "json"])
            .output()
            .unwrap();
        let report = String::from_utf8(result.stdout).unwrap();
        assert_eq!(
            result.status.success(),
            success,
            "{args:?} {report} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        if success {
            assert!(report.contains(r#""passed":1"#), "{report}");
        } else {
            assert!(report.contains(r#""code":"E302""#), "{report}");
        }
    };
    // An extension needed only by the harness cannot become an app dependency.
    fs::write(
        &source,
        r#"use std.hex
test "neighbors" {
    let cell = hex.neighbor(2, 3, 0, 4)
    assert cell.x == 6 && cell.y == 3
    assert hex.distance(2, 3, cell.x, cell.y) == 4
}
"#,
    )
    .unwrap();
    run(&["demo"], true);
    assert!(!app.exists());
    assert_eq!(fs::read_to_string(&manifest).unwrap(), original);

    let edited = original.replace(r#""src/app.ll""#, r#""src/app.ll", "src/native.ll""#);
    fs::write(&manifest, &edited).unwrap();
    fs::write(
        dir.join("src/native.ll"),
        "define i32 @plus1(i32 %n) {\nentry:\n  %x = add i32 %n, 1\n  ret i32 %x\n}\n",
    )
    .unwrap();
    let program = r#"extern fn plus1(n:i32) -> i32
fn main(){ print(plus1(41)) }
test "native" { assert plus1(41) == 42 }
"#;
    fs::write(&source, program).unwrap();
    let ir = compile_to_llvm_ir("main.ms", program).llvm_ir.unwrap();
    fs::write(&app, &ir).unwrap();
    run(&["demo/src/main.ms", "--memory-check", "-O2"], true);
    assert_eq!(fs::read_to_string(&app).unwrap(), ir);
    fs::write(dir.join("src/check.ms"), program).unwrap();
    run(&["demo/src/check.ms"], true);
    fs::write(&source, program.replace("plus1", "missing_function")).unwrap();
    run(&["demo/src/main.ms"], false);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), edited);
    assert_eq!(fs::read_to_string(&app).unwrap(), ir);
    assert!(
        !fs::read_dir(dir.join("src"))
            .unwrap()
            .flatten()
            .any(|item| item
                .file_name()
                .to_string_lossy()
                .starts_with(".minst_out."))
    );
    fs::remove_dir_all(&parent).unwrap();
}

#[test]
fn native_storage_preserves_unaligned_values_bits_and_atomic_results() {
    let mut src = String::from(
        r#"
use std.native as mem
const SIZE: usize = 2 * 64
fn area() -> usize { return mem.static_zero(SIZE,64) }
fn main(){
    let p=mem.stack(SIZE,64)
    assert p%64==0
    let z=area()
    assert z%64==0 && mem.load_u64(z)==0
    mem.fill(p,15,128)
    mem.store_i32(p+3,-42)
    mem.copy(z,p,16)
    mem.move(z+1,z,16)
    assert mem.load_i32(area()+4)==-42
    assert mem.load_u8(z+16)==15
    let text=mem.literal("πb")
    assert mem.load_u8(text+2)==98 && mem.load_u8(text+3)==0
    assert mem.f32_bits(mem.f32_from_bits(2147483648))==2147483648
    assert mem.f64_bits(mem.f64_from_bits(9221120237041090626))==9221120237041090626
    mem.store_f32(p+3,-1.25)
    assert mem.load_f32(p+3)==-1.25
    mem.store_f64(p+1,3.25)
    assert mem.load_f64(p+1)==3.25
    mem.store_f64(p,1.5)
    assert mem.atomic_fetch_add_f64(p,2.5)==1.5
    assert mem.load_f64(p)==4.0
"#,
    );
    for t in [
        "u8", "i8", "i16", "u16", "i32", "u32", "i64", "u64", "isize", "usize",
    ] {
        src.push_str(&format!(
            "    mem.store_{t}(p+1,83)\n    assert mem.load_{t}(p+1)==83\n"
        ));
    }
    for t in ["i32", "i64"] {
        src.push_str(&format!(
            r#"
    mem.atomic_store_{t}(p,1)
    assert mem.atomic_fetch_add_{t}(p,3)==1
    assert mem.atomic_compare_exchange_{t}(p,8,11)==4
    assert mem.atomic_compare_exchange_{t}(p,4,17)==4
    assert mem.atomic_load_{t}(p)==17
"#
        ));
    }
    src.push_str("    print(\"native memory ok\")\n}");
    assert_ownership_modes("memory_ops.ms", &src, "native memory ok\n");
}

#[test]
fn native_callback_addresses_reuse_the_declared_abi_across_modules() {
    let dir = std::env::temp_dir().join(format!("minst_callback_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("ffi.ms"),
        r#"
pub extern fn parallel(a:i64,b:i64,chunk:i64,f:ptr,ctx:ptr)="lml_parallel_for"
pub extern fn pause()="lml_thread_yield"
pub extern fn length(text:ptr,cap:usize)->usize="lml_strnlen"
pub fn shift(x:usize)->usize {return x+1}
"#,
    )
    .unwrap();
    let src = r#"
use std.native as mem
use std.thread
use ffi
extern fn dispatch(addr:ptr,a:i64,b:i64,chunk:i64,f:ptr,ctx:ptr)=indirect
extern fn invoke(addr:ptr)=indirect
extern fn advance(addr:ptr,ctx:ptr)->ptr=indirect
extern fn allocate(n:usize)->ptr="lml_alloc"
extern fn release(p:ptr)="lml_free"
fn add(first:i64,last:i64,worker:i32,ctx:usize) {
    let _=mem.atomic_fetch_add_i64(ctx,last-first)
}
fn main(){
    let p=mem.stack(8,8)
    mem.atomic_store_i64(p,0)
    thread.init_pool(2)
    dispatch(mem.function(ffi.parallel),0,999,3,mem.function(add),p)
    invoke(mem.function(ffi.pause))
    thread.shutdown_pool()
    let q=allocate(5)
    mem.copy(q,mem.literal("test"),5)
    let tail=advance(mem.function(ffi.shift),q)
    print(mem.atomic_load_i64(p),ffi.length(tail,4))
    release(q)
}
"#;
    let file = dir.join("run.ms");
    let name = file.to_str().unwrap();
    let (stdout, ir) = compile_and_run(name, src);
    assert_eq!(stdout, "999 3\n");
    assert!(ir.contains("(i64 %a0, i64 %a1, i32 %a2, ptr %a3)"));
    assert!(ir.contains("ptrtoint ptr @lml_parallel_for to i64"));
    assert!(ir.contains("call ptr @lml_alloc(i64 5)"));
    assert!(!ir.contains("@dispatch("));
    assert_ownership_modes(name, src, "999 3\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_scalar_and_vector_operations_use_declared_widths_and_lane_order() {
    let src = r#"
type Quad {x:f32,y:f32,z:f32,w:f32}
extern fn fast_exp(x:vector<Quad>)->vector<Quad>="lml_exp4f"
extern fn absolute(x:vector<Quad>)->vector<Quad>="llvm.fabs.v4f32"
extern fn maximum(x:vector<Quad>)->f32="llvm.vector.reduce.fmax.v4f32"
extern fn zeroes(x:u32,poison:bool)->u32="llvm.ctlz.i32"
extern fn minimum(x:i32,y:i32)->i32="llvm.smin.i32"
fn main(){
    let q=absolute(Quad{x:-7.0,y:3.0,z:0.0,w:-1.0})
    print(q.x,q.y,q.z,q.w,maximum(q),fast_exp(q).z)
    print(zeroes(1,false),minimum(-2,42))
}
"#;
    assert_ownership_modes("vectors.ms", src, "7 3 0 1 7 1\n31 -2\n");
}

#[test]
fn native_embed_resolves_relative_to_its_module_and_preserves_inputs() {
    let dir = std::env::temp_dir().join(format!("minst_asset_{}", std::process::id()));
    let sub = dir.join("assets");
    fs::create_dir_all(&sub).unwrap();
    let asset = sub.join("values.bin");
    let bytes = [0u8, 255, 34, 92, 42];
    fs::write(&asset, bytes).unwrap();
    fs::write(
        sub.join("table.ms"),
        r#"
use std.native as mem
pub const ALIGN:usize=64
pub fn start()->usize{return mem.embed("values.bin",ALIGN)}
pub fn again()->usize{return mem.embed("values.bin",64)}
"#,
    )
    .unwrap();
    let src = r#"
use assets.table
use std.native as mem
fn main(){
    let p=table.start()
    assert p % table.ALIGN==0
    assert p==table.again()
    print(mem.load_u8(p),mem.load_u8(p+1),mem.load_u8(p+2),mem.load_u8(p+3),mem.load_u8(p+4))
}
"#;
    let file = dir.join("app.ms");
    let name = file.to_str().unwrap();
    let (stdout, ir) = compile_and_run(name, src);
    assert_eq!(stdout, "0 255 34 92 42\n");
    assert_eq!(ir.matches("private constant [5 x i8]").count(), 1);
    assert_ownership_modes(name, src, &stdout);
    let opts = minst::CompileOptions::default();
    let failed = opts.compile_for_output(name, src, Some(&asset));
    assert!(failed.diagnostics.iter().any(|d| d.code == "E300"));
    assert_eq!(fs::read(&asset).unwrap(), bytes);
    fs::remove_file(&asset).unwrap();
    assert!(check_source(name, src).is_empty());
    let failed = opts.compile(name, src);
    assert!(
        failed
            .diagnostics
            .iter()
            .any(|d| d.code == "E304" && d.file.ends_with("table.ms"))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn project_native_commands_check_generated_ir_against_all_inputs() {
    let dir = std::env::temp_dir().join(format!("minst_stage_inputs_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    minst::lml::init_project(&dir, "demo").unwrap();
    let src = dir.join("src");
    let app = src.join("app.ll");
    let main = src.join("main.ms");
    let check = |kind: &str| {
        let before = fs::read(&app).unwrap();
        for command in ["build", "run"] {
            let out = Command::new(env!("CARGO_BIN_EXE_minst"))
                .current_dir(&dir)
                .args([command, "--format", "json"])
                .output()
                .unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(
                !out.status.success() && text.contains(r#""code":"E300""#) && text.contains(kind),
                "{command}: {text}"
            );
            assert_eq!(fs::read(&app).unwrap(), before);
        }
    };
    fs::write(&app, b"asset").unwrap();
    fs::write(&main, "use data\nfn main(){print(data.first())}").unwrap();
    fs::write(
        src.join("data.ms"),
        r#"use std.native as mem
pub fn first()->u8 {return mem.load_u8(mem.embed("../src/app.ll",1))}"#,
    )
    .unwrap();
    check("embedded file");
    // Emitting elsewhere does not stage application IR.
    assert!(
        Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&dir)
            .args(["emit", "-o", "other.ll"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(fs::read(&app).unwrap(), b"asset");
    #[cfg(unix)]
    {
        fs::write(&app, "fn main(){}").unwrap();
        fs::remove_file(&main).unwrap();
        std::os::unix::fs::symlink(&app, &main).unwrap();
        check("source file");
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn native_symbol_aliases_share_abi_checks_including_callback_addresses() {
    let src = r#"
use std.native as mem
extern fn size(s:ptr,n:usize)->usize="lml_strnlen"
extern fn length(s:ptr,n:usize)->usize="lml_strnlen"
extern fn invoke(f:ptr,s:ptr,n:usize)->usize=indirect
fn main(){
    let p=mem.literal("abc")
    print(size(p,4),invoke(mem.function(length),p,2))
}
"#;
    let (stdout, ir) = compile_and_run("aliases.ms", src);
    assert_eq!(stdout, "3 2\n");
    assert_eq!(ir.matches("declare i64 @lml_strnlen(").count(), 1);
    let bad = src.replace("fn length(s:ptr", "fn length(s:usize");
    let result = compile_to_llvm_ir("aliases.ms", &bad);
    assert!(result.llvm_ir.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|error| error.code == "E304" && error.message.contains("lml_strnlen"))
    );
}

#[test]
fn external_abi_checks_include_unused_declarations_without_linking_them() {
    let name = "declarations.ms";
    for (first, second, call) in [
        ("read(p: ptr)", "read_bad(p: usize)", "read(0)"),
        ("read(p: str)", "take_text(take p: str)", r#"read("x")"#),
        ("read() -> i32", "wide() -> i64", "read()"),
    ] {
        for body in ["", call] {
            let source = format!(
                r#"extern fn {first} = "foreign"
extern fn {second} = "foreign"
fn main() {{ {body} }}"#
            );
            let out = compile_to_llvm_ir(name, &source);
            assert!(out.llvm_ir.is_none(), "{source}");
            assert!(
                out.diagnostics.iter().any(|d| d.code == "E304"
                    && d.message.contains("foreign")
                    && d.file == name
                    && d.span.line == 2),
                "{source}: {:?}",
                out.diagnostics
            );
        }
    }
    let source = r#"
type Handle : Drop { n: i32
    fn drop(mut self) {}
}
extern fn first(p: ptr) = "foreign"
extern fn second(p: ptr) = "foreign"
extern fn unused(h: Handle)
fn main() { print(42) }
"#;
    let (stdout, ir) = compile_and_run(name, source);
    assert_eq!(stdout, "42\n");
    for ir in [ir, instrumented(name, source)] {
        assert!(!ir.contains("@foreign("));
        assert!(!ir.contains("@unused("));
    }
}

#[test]
fn native_callbacks_preserve_plain_record_parameters_and_results() {
    let dir = std::env::temp_dir().join(format!("minst_record_callback_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("records.ms"),
        r#"
pub type Narrow { pub x:f32,pub y:f32 }
pub type Wide { pub x:f64,pub y:f64 }
pub type Pair { pub a:Narrow,pub b:Wide }
"#,
    )
    .unwrap();
    fs::write(
        dir.join("generate.ms"),
        r#"
use records as rec
pub fn pair32(s:usize)->rec.Narrow {
 return rec.Narrow{x:s as f32,y:(s*2) as f32}
}
pub fn pair64(s:usize)->rec.Wide {
 return rec.Wide{x:s as f64,y:(s*2) as f64}
}
pub fn flip(p:rec.Pair)->rec.Pair {
 return rec.Pair{a:rec.Narrow{x:p.a.y,y:p.a.x},b:rec.Wide{x:p.b.y,y:p.b.x}}
}
"#,
    )
    .unwrap();
    let src = r#"
use generate as gen
use records as rec
use std.native as mem
extern fn call32(addr:ptr,p:ptr)->rec.Narrow=indirect
extern fn call64(addr:ptr,p:ptr)->rec.Wide=indirect
extern fn flip(addr:ptr,p:rec.Pair)->rec.Pair=indirect
fn main(){
 let a=call32(mem.function(gen.pair32),13)
 let b=call64(mem.function(gen.pair64),17)
 let c=flip(mem.function(gen.flip),rec.Pair{a,b})
 print(a.x,a.y,b.x,b.y,c.a.x,c.a.y,c.b.x,c.b.y)
}
"#;
    let file = dir.join("main.ms");
    assert_ownership_modes(file.to_str().unwrap(), src, "13 26 17 34 26 13 34 17\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_fma_preserves_low_product_bits_in_both_precisions() {
    let src = r#"
use std.native as mem
use std.time
extern fn fused32(a:f32,b:f32,c:f32)->f32="llvm.fma.f32"
extern fn fused64(a:f64,b:f64,c:f64)->f64="llvm.fma.f64"
fn check_bits(odd:bool){
    // (1 + k ulp) * (1 - k ulp) - 1 must keep the product's low bits.
    let k:u32=if odd {1} else {2}
    let x=mem.f32_from_bits(0x3f800000+k)
    let y=mem.f32_from_bits(0x3f800000-2*k)
    let z=mem.f32_bits(fused32(x,y,-1.0))
    assert z==if odd {0xa8800000} else {0xa9800000}
    let n=k as u64
    let a=mem.f64_from_bits(0x3ff0000000000000+n)
    let b=mem.f64_from_bits(0x3ff0000000000000-2*n)
    let c=mem.f64_bits(fused64(a,b,-1.0))
    assert c==if odd {0xb970000000000000} else {0xb990000000000000}
}
fn main(){
    let odd=time.monotonic_ns()%2!=0
    check_bits(odd)
    check_bits(!odd)
    print("fma ok")
}
"#;
    assert_ownership_modes("fused.ms", src, "fma ok\n");
}
