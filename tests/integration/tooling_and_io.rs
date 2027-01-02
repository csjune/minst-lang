use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::{AI_SPEC, check_source, compile_to_llvm_ir};

#[test]
fn ai_spec_is_compact_and_embedded() {
    assert!(AI_SPEC.contains("minst"));
    assert!(AI_SPEC.contains("no macros"));
    assert!(AI_SPEC.contains("|>"));
    assert!(AI_SPEC.contains("LLVM 23"));
    assert!(AI_SPEC.contains("filter"));
    assert!(AI_SPEC.contains("size_of<T>()"));
    assert!(AI_SPEC.contains("parse<i32>"));
    assert!(AI_SPEC.contains("RAII Drop"));
    assert!(AI_SPEC.contains("std.native"));
    // Keep the 1-page AI spec compact (~700-1000 tokens, well under 4KB)
    assert!(
        AI_SPEC.len() < 4000,
        "AI spec grew too large: {} bytes",
        AI_SPEC.len()
    );

    let std_spec = minst::STD_SPEC;
    for m in [
        "use std.str",
        "use std.list",
        "use std.fs",
        "use std.path",
        "use std.env",
        "use std.math",
        "use std.io",
        "use std.time",
        "use std.rand",
        "use std.json",
        "use std.compress",
        "use std.cli",
        "use std.net",
    ] {
        assert!(std_spec.contains(m), "STD_SPEC missing `{}`", m);
    }
    assert!(std_spec.contains("[:0]const u8"));
    assert!(std_spec.contains("minst test"));
    assert!(std_spec.contains("minst fmt"));
    assert!(std_spec.contains("minst lsp"));
}

#[test]
fn run_generic_types_enums_and_methods() {
    let src = r#"
type Pair<A, B> {
    first: A
    second: B

    fn swap(self) -> Pair<B, A> {
        return Pair<B, A> { first: self.second, second: self.first }
    }
}

type Holder<T> {
    value: T

    fn new(v: T) -> Holder<T> {
        return Holder { value: v }
    }

    fn get(self) -> T {
        return self.value
    }

    fn pair_with<U>(self, other: U) -> Pair<T, U> {
        return Pair<T, U> { first: self.value, second: other }
    }
}

enum Either<L, R> {
    Left(L)
    Right(R)
    Empty
}

enum Tree<T> {
    Leaf(T)
    Node([Tree<T>])
}

fn tree_count<T>(t: Tree<T>) -> i32 {
    return match t {
        Tree.Leaf(_) => 1
        Tree.Node(kids) => {
            var total = 0
            for k in kids {
                total += tree_count(k)
            }
            return total
        }
    }
}

fn first_of<A, B>(p: Pair<A, B>) -> A {
    return p.first
}

fn main() {
    let p1 = Pair<i32, str> { first: 10, second: "ten" }
    let p2 = Pair { first: 10, second: "ten" }
    assert(p1 == p2)
    let swapped = p1.swap()
    assert(swapped.first == "ten")
    assert(swapped.second == 10)
    assert(first_of(swapped) == "ten")

    let h = Holder<i32>.new(42)
    assert(h.get() == 42)
    let hp = h.pair_with("ans")
    assert(hp.first == 42 && hp.second == "ans")

    let e1: Either<i32, str> = Either<i32, str>.Left(7)
    let e2 = Either<i32, str>.Right("ok")
    let e3 = Either<i32, str>.Empty
    assert(e1 == Either<i32, str>.Left(7))
    assert(e1 != e2)
    assert(e3 == Either<i32, str>.Empty)

    let tag_val = match e1 {
        Either.Left(n) => n
        Either.Right(_) => 0
        Either.Empty => -1
    }
    assert(tag_val == 7)

    let t1 = Tree<i32>.Node([Tree<i32>.Leaf(1), Tree<i32>.Node([Tree<i32>.Leaf(2), Tree<i32>.Leaf(3)])])
    let t2 = Tree<i32>.Node([Tree<i32>.Leaf(1), Tree<i32>.Node([Tree<i32>.Leaf(2), Tree<i32>.Leaf(3)])])
    let t3 = Tree<i32>.Node([Tree<i32>.Leaf(1), Tree<i32>.Leaf(99)])
    assert(t1 == t2)
    assert(t1 != t3)
    assert(tree_count(t1) == 3)

    print("generics_ok:{hp.first}:{hp.second}:{tree_count(t1)}")
}
"#;
    let (stdout, _ir) = compile_and_run("generic_types_test.ms", src);
    assert_eq!(stdout, "generics_ok:42:ans:3\n");
}

#[test]
fn run_universal_structural_equality() {
    let src = r#"
use std.json

fn make_ok(n: i32) -> Result<i32, str> {
    return ok(n)
}

fn make_err(msg: str) -> Result<i32, str> {
    return err(msg)
}

fn main() -> Result<(), str> {
    assert([1, 2, 3] == [1, 2, 3])
    assert([1, 2, 3] != [1, 2, 4])
    assert([["a", "b"], ["c"]] == [["a", "b"], ["c"]])

    var m1 = Map<str, i32>.new()
    m1.insert("a", 1)
    m1.insert("b", 2)
    var m2 = Map<str, i32>.new()
    m2.insert("b", 2)
    m2.insert("a", 1)
    assert(m1 == m2)
    m2.insert("c", 3)
    assert(m1 != m2)

    assert(make_ok(5) == make_ok(5))
    assert(make_ok(5) != make_ok(6))
    assert(make_ok(5) != make_err("boom"))
    assert(make_err("boom") == make_err("boom"))

    let o1: [i32]? = some([10, 20])
    let o2: [i32]? = some([10, 20])
    assert(o1 == o2)
    assert(none != o1)

    let j1 = json.parse("\{\"x\": [1, true, null], \"y\": \{\"z\": \"hi\"\}\}")?
    let j2 = json.parse("\{\"y\": \{\"z\": \"hi\"\}, \"x\": [1, true, null]\}")?
    let j3 = json.parse("\{\"x\": [1, false, null], \"y\": \{\"z\": \"hi\"\}\}")?
    assert(j1 == j2)
    assert(j1 != j3)

    print("eq_ok")
    return ok(())
}
"#;
    let (stdout, _ir) = compile_and_run("structural_eq_test.ms", src);
    assert_eq!(stdout, "eq_ok\n");
}

#[test]
fn enforces_strict_static_type_checking_e207() {
    let cases = [
        (
            "let_mismatch",
            "fn main() { let x: i32 = \"hello\"\n print(x) }",
        ),
        (
            "assign_mismatch",
            "fn main() { var x = 1\n x = \"oops\"\n print(x) }",
        ),
        (
            "return_mismatch",
            "fn f() -> i32 { return \"bad\" }\nfn main() { print(f()) }",
        ),
        (
            "call_arg_mismatch",
            "fn g(x: i32) { print(x) }\nfn main() { g(\"bad\") }",
        ),
        (
            "struct_field_mismatch",
            "type Pt { x: i32 }\nfn main() { let p = Pt { x: \"bad\" }\n print(p.x) }",
        ),
    ];
    for (name, src) in cases {
        let diags = check_source(&format!("{}.ms", name), src);
        assert!(
            diags.iter().any(|d| d.code == "E207"),
            "case `{}` expected E207, got {:?}",
            name,
            diags
        );
    }
}

#[test]
fn verifies_deterministic_drop_zero_leaks_and_no_double_free() {
    let src = r#"
use std.str
use std.json

extern fn __minst_live_alloc_count() -> i64

type Pair<A, B> {
    first: A
    second: B
}

enum Tree<T> {
    Leaf(T)
    Node([Tree<T>])
}

fn consume_str(take s: str) -> usize {
    return len(s)
}

fn make_owned_res(ok_flag: bool, n: i32) -> Result<str, str> {
    if ok_flag {
        return ok("val-{n}")
    }
    return err("err-{n}")
}

fn early_return_test(flag: bool) -> str {
    let a = "hello-" + "world"
    let xs = [a, "extra-{flag}"]
    var m = Map<str, [str]>.new()
    m.insert("k", xs)
    if flag {
        return "early-{len(xs)}"
    }
    return "late"
}

fn workload() -> Result<i32, str> {
    var acc = 0
    var i = 0
    while i < 200 {
        // 1. Owned strings, mutation, interpolation, std.str splits
        var s = "item-{i}"
        s += "-suffix"
        let parts = str.split(str.trim("  a,b,{s}  "), ",")
        let joined = str.join(parts, "|")
        assert(len(joined) > 0)

        // 2. Nested Map<str, [str]> with overwrite + remove
        var m = Map<str, [str]>.new()
        m.insert("k1", ["x-{i}", "y-{i}"])
        m.insert("k1", ["overwritten-{i}"])
        m.insert("k2", ["z-{i}"])
        assert(m.remove("k2"))

        // 3. Generic struct + recursive generic enum
        let p = Pair<str, [i32]> { first: "p-{i}", second: [i, i + 1] }
        let t = Tree<str>.Node([Tree<str>.Leaf("l-{i}"), Tree<str>.Leaf(p.first)])
        let t2 = Tree<str>.Node([Tree<str>.Leaf("l-{i}"), Tree<str>.Leaf("p-{i}")])
        assert(t == t2)

        // 4. Take moves (unconditional + conditional)
        let moved = "take-{i}"
        let mlen = consume_str(take moved)
        assert(mlen > 0)
        let cond_s = "cond-{i}"
        if i % 2 == 0 {
            let _ = consume_str(take cond_s)
        }

        // 5. Match on rvalue Result / Option + early return function
        let er = early_return_test(i % 2 == 0)
        assert(len(er) > 0)
        let matched = match make_owned_res(i % 2 == 0, i) {
            ok(v) => v
            err(e) => e
        }
        assert(len(matched) > 0)

        // 6. JSON parse + stringify
        let jv = json.parse("\{\"k\": \"v-{i}\", \"arr\": [1, 2, 3]\}")?
        let js = json.stringify(jv)
        assert(len(js) > 10)

        // 7. Pipelines (map / filter / fold on both ints and owned strings)
        let total = [1, 2, 3, 4]
            |> map((x) => x + i)
            |> filter((x) => x % 2 == 0)
            |> fold(0, (a, b) => a + b)
        let sfold = ["a", "b", "c"]
            |> map((x) => "{x}-{i}")
            |> fold("", (a, b) => a + b)
        assert(len(sfold) > 0)
        acc += total

        // 8. Break / continue with live locals
        var j = 0
        while j < 5 {
            let tmp_loop = "loop-{i}-{j}"
            j += 1
            if j == 2 {
                continue
            }
            if j == 4 {
                break
            }
            assert(len(tmp_loop) > 0)
        }

        i += 1
    }
    return ok(acc)
}

fn main() -> Result<(), str> {
    let before = __minst_live_alloc_count()
    let total = workload()?
    let after = __minst_live_alloc_count()
    print("drop_ok:before={before}:after={after}:total={total}")
    assert(after == before)
    return ok(())
}
"#;
    let (stdout, _ir) = compile_and_run("raii_drop_test.ms", src);
    assert!(
        stdout.starts_with("drop_ok:before=0:after=0:"),
        "expected exact 0 live allocations before and after workload, got: {}",
        stdout
    );
}

#[test]
fn runs_first_class_minst_test_runner() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_test_runner_it_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let file = dir.join("math_spec.ms");
    let src = r#"
use std.str

fn add(a: i32, b: i32) -> i32 {
    return a + b
}

fn main() {
    print("normal main untouched")
}

test "math addition passes" {
    assert add(2, 3) == 5
}

test "result test with try passes" -> Result<(), str> {
    let n = parse<i32>("42")?
    assert n == 42
    assert str.trim("  ok  ") == "ok"
    return ok(())
}

test "intentional failure is isolated" {
    assert add(1, 1) == 999
}

test "runs even after prior failure" {
    assert [1, 2, 3] == [1, 2, 3]
}
"#;
    fs::write(&file, src).unwrap();

    // 1. Run all tests via library runner: 3 pass, 1 fails (isolated!)
    let report = minst::test_runner::run_tests(&file, None, "O0");
    assert!(
        report.compile_errors.is_empty(),
        "unexpected compile errors: {:?}",
        report.compile_errors
    );
    assert_eq!(report.passed, 3, "report: {:?}", report);
    assert_eq!(report.failed, 1, "report: {:?}", report);
    assert!(!report.is_ok());

    let text = minst::test_runner::format_report_text(&report);
    assert!(text.contains("running 4 tests"), "{}", text);
    assert!(text.contains("math addition passes ... ok"), "{}", text);
    assert!(
        text.contains("intentional failure is isolated ... FAIL"),
        "{}",
        text
    );
    assert!(
        text.contains("runs even after prior failure ... ok"),
        "{}",
        text
    );

    let json = minst::test_runner::format_report_json(&report);
    assert!(json.contains("\"passed\":3,\"failed\":1"), "{}", json);
    assert!(json.contains("\"ok\":false"), "{}", json);

    // 2. Run filtered subset (`--filter passes`) -> 2 pass, 0 fail!
    let filtered = minst::test_runner::run_tests(&file, Some("passes"), "O0");
    assert!(filtered.is_ok(), "filtered report: {:?}", filtered);
    assert_eq!(filtered.passed, 2);
    assert_eq!(filtered.failed, 0);

    // 3. Normal compile_to_llvm_ir ignores test blocks and runs fn main()
    let (stdout, _ir) = compile_and_run(&file.to_string_lossy(), src);
    assert_eq!(stdout, "normal main untouched\n");

    // 4. Verify CLI `minst test --filter passes --format json`
    let bin = env!("CARGO_BIN_EXE_minst");
    let cli = Command::new(bin)
        .args(["test", "--filter", "passes", "--format", "json"])
        .arg(&dir)
        .output()
        .expect("run minst test CLI");
    assert!(
        cli.status.success(),
        "CLI minst test failed: {}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli_out = String::from_utf8_lossy(&cli.stdout);
    assert!(cli_out.contains("\"ok\":true"), "{}", cli_out);
    assert!(cli_out.contains("\"passed\":2,\"failed\":0"), "{}", cli_out);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn generated_tests_preserve_scalar_widths_and_ordinary_test_semantics() {
    use minst::test_runner::{TestOptions, run_tests_configured};
    let file = std::env::temp_dir().join(format!("minst_inputs_{}.ms", std::process::id()));
    let source = r#"
use std.math
test "ordinary" { print(42) }
test "scalar edges"(a:i8,b:u8,c:i16,d:u16,e:i32,f:u32,
    /* widths */ g:i64,h:u64,j:isize,k:usize,flag:bool) -> Result<(),str> {
    print("{a} {b} {c} {d} {e} {f} {g} {h} {j} {k} {flag}")
    let parsed = parse<u64>("{h}")?
    assert math.checked_add(h, 0) == some(parsed)
    return ok(())
}
test "short circuit"(flag:bool) {
    var n = 0
    assert true || tick(mut n) == 2
    assert !(false && tick(mut n) == 2)
    assert n == 0
}
fn tick(mut n:i32) -> i32 {
    n += 1
    print(n)
    return n
}
test "operands"(flag:bool) {
    var n = 0
    assert tick(mut n) == 8
}
test "boolean"(flag:bool) { assert flag == true }
test "signed" { assert (-128 as i8) > (1 as i8) }
test "unsigned" { assert (18446744073709551615 as u64) < (0 as u64) }
"#;
    let formatted = minst::fmt::format_source("inputs.ms", source).unwrap();
    let (harness, _) = minst::compile_tests_to_llvm_ir("inputs.ms", &formatted);
    with_verified_binary(&harness.llvm_ir.unwrap(), "O2", |bin| {
        let mut arg = Command::new(bin);
        arg.args([
            "1",
            "-128",
            "255",
            "-32768",
            "65535",
            "-2147483648",
            "4294967295",
            "-9223372036854775808",
            "-1",
            "-9223372036854775808",
            "-1",
            "1",
        ]);
        let run = arg.output().unwrap();
        assert!(run.status.success(), "{run:?}");
        assert!(String::from_utf8_lossy(&run.stdout).ends_with("18446744073709551615 true\n"));
        assert_eq!(
            Command::new(bin).args(["1", "2"]).status().unwrap().code(),
            Some(2)
        );
    });
    assert_eq!(
        minst::fmt::format_source("inputs.ms", &formatted).unwrap(),
        formatted
    );
    assert!(formatted.contains("/* widths */"));
    fs::write(&file, formatted).unwrap();
    for (level, checked) in [("O0", false), ("O2", true)] {
        let config = TestOptions {
            cases: Some(8),
            seed: Some(17),
            stats: true,
            compile: minst::CompileOptions {
                memory_check: checked,
            },
            ..Default::default()
        };
        let report = run_tests_configured(&file, None, level, config);
        assert_eq!((report.passed, report.failed), (3, 4), "{report:#?}");
        let tests = report.results;
        assert_eq!(tests[0].stdout, "42\n");
        assert!(tests[0].generated.is_none());
        let lines = tests[1].stdout.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 8);
        assert_eq!(
            lines[2],
            "127 255 32767 65535 2147483647 4294967295 9223372036854775807 18446744073709551615 9223372036854775807 18446744073709551615 true"
        );
        assert_eq!(
            lines[3],
            "-128 0 -32768 0 -2147483648 0 -9223372036854775808 0 -9223372036854775808 0 false"
        );
        assert!(tests[2].stdout.is_empty());
        assert_eq!(tests[3].stdout, "1\n");
        for (test, (op, left, right)) in tests[3..].iter().zip([
            ("==", "1", "8"),
            ("==", "false", "true"),
            (">", "-128", "1"),
            ("<", "18446744073709551615", "0"),
        ]) {
            let cmp = test
                .assertion
                .as_ref()
                .unwrap()
                .comparison
                .as_ref()
                .unwrap();
            assert_eq!(
                (cmp.operator, cmp.left.as_str(), cmp.right.as_str()),
                (op, left, right)
            );
            assert!(test.stderr.starts_with("minst assertion failed"));
            assert!(!test.stderr.contains('\0'));
        }
    }
    fs::remove_file(file).unwrap();
    for (header, code) in [
        ("()", "E115"),
        ("(n:str)", "E207"),
        ("(n:f32)", "E207"),
        ("(n:usize?)", "E207"),
        ("(mut n:i8)", "E207"),
        ("(take n:i16)", "E207"),
        ("(_:bool)", "E207"),
        ("(n:bool) -> bool", "E207"),
        ("(x:u32,x:u32)", "E200"),
    ] {
        assert_rejected(&format!("test \"invalid\"{header} {{}}"), code);
    }
}

#[test]
fn generated_failures_shrink_at_the_same_site_and_replay_exact_values() {
    use minst::test_runner::{TestOptions, format_report_json, run_tests_configured};
    let dir = std::env::temp_dir().join(format!("minst_replay_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("pages.ms");
    let source = r#"use std.str
test "페이지"(rows: u32) {
    let pages = rows / 25
    assert pages * 25 >= rows
}
test "페이지"(rows: u32) { assert true }
test "different assertions"(n:u8) {
    if n == 0 { assert false }
    assert n < 20
}
test "budget"(width:u8) { assert len(str.repeat("x", width as usize)) == width as usize }
"#;
    fs::write(&file, source).unwrap();
    fs::write(
        dir.join("other.ms"),
        "test \"페이지\"(rows:u32) { assert false }",
    )
    .unwrap();
    let config = TestOptions {
        seed: Some(17),
        cases: Some(8),
        ..Default::default()
    };
    let report = run_tests_configured(&file, None, "O0", config.clone());
    assert_eq!((report.passed, report.failed), (2, 2), "{report:#?}");
    let gen0 = report.results[0].generated.as_ref().unwrap();
    let error = gen0.failure.as_ref().unwrap();
    assert!(error.stable && error.shrink_attempts > 0);
    assert_eq!(error.inputs[0].1, "1");
    assert_ne!(error.original, error.inputs);
    assert_eq!(report.results[0].assertion.as_ref().unwrap().line, 4);
    let second = &report.results[2];
    assert_eq!(
        second
            .generated
            .as_ref()
            .unwrap()
            .failure
            .as_ref()
            .unwrap()
            .inputs[0]
            .1,
        "20"
    );
    assert_eq!(second.assertion.as_ref().unwrap().line, 9);
    let json = format_report_json(&report);
    assert!(json.contains(r#""inputs":{"rows":1}"#), "{json}");
    assert!(json.contains(r#""operator":">=","left":0,"right":1"#));
    let repeated = run_tests_configured(&file, Some("페이지"), "O2", config);
    let again = repeated.results[0]
        .generated
        .as_ref()
        .unwrap()
        .failure
        .as_ref()
        .unwrap();
    assert_eq!(again.original, error.original);
    assert_eq!(again.replay, error.replay);
    let cli = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_minst"))
            .arg("test")
            .arg(&dir)
            .args(flags)
            .output()
            .unwrap()
    };
    let before = cli(&[
        "--replay",
        &error.replay,
        "--format",
        "json",
        "--memory-check",
        "--stats",
    ]);
    assert_eq!(before.status.code(), Some(1));
    let output = String::from_utf8(before.stdout).unwrap();
    for field in [
        r#""passed":0,"failed":1"#,
        r#""replayed":true"#,
        r#""shrink_attempts":0"#,
        r#""inputs":{"rows":1}"#,
    ] {
        assert!(output.contains(field), "{output}");
    }
    let fixed = source
        .replace(
            "rows / 25",
            "rows / 25 + (if rows % 25 == 0 { 0 } else { 1 })",
        )
        .replace("pages * 25 >= rows", "(pages as u64) * 25 >= (rows as u64)");
    fs::write(&file, fixed).unwrap();
    let after = cli(&["--replay", &error.replay, "-O2"]);
    assert!(after.status.success(), "{after:?}");
    assert!(String::from_utf8_lossy(&after.stdout).contains("replayed 1 case"));
    for bad in [
        format!("{}.1", error.replay),
        error.replay.replace("values.1", "values.-1"),
        error.replay.replace("rows-u32", "rows-u8"),
    ] {
        let out = cli(&["--replay", &bad]);
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("invalid replay"));
    }
    let costs = cli(&[
        "--seed",
        "17",
        "--cases",
        "1",
        "--filter",
        "budget",
        "--max-allocated-bytes",
        "26",
    ]);
    assert_eq!(costs.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&costs.stdout).contains("reduced to width=26"),
        "{costs:?}"
    );
    for flags in [
        vec!["--cases", "0"],
        vec!["--cases", "-1"],
        vec!["--seed", "18446744073709551616"],
        vec!["--replay"],
        vec!["--replay", "garbage"],
        vec!["--replay", &error.replay, "--seed", "17"],
        vec!["--cases", "2", "--replay", &error.replay],
        vec!["--seed", "1", "--seed", "2"],
    ] {
        assert_eq!(cli(&flags).status.code(), Some(2), "{flags:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn simultaneous_worker_failures_publish_one_complete_test_report() {
    use minst::test_runner::{TestOptions, run_tests_configured};
    let file =
        std::env::temp_dir().join(format!("minst_concurrent_assert_{}.ms", std::process::id()));
    let src = r#"use std.thread as t
test "many failures" {
    t.init_pool(4)
    eprint("start")
    t.parallel_for(0, 4096, 1, (i) => { assert i < 0 })
    t.shutdown_pool()
}
test "other output" {
    t.init_pool(4)
    eprint("start")
    t.parallel_for(0, 4096, 1, (i) => {
        if i % 8 == 0 { eprint("another worker") }
        else { assert i == -1 }
    })
    t.shutdown_pool()
}
"#;
    fs::write(&file, src).unwrap();
    for (level, checked) in [("O0", false), ("O2", true)] {
        for stats in [false, true] {
            let options = TestOptions {
                stats,
                compile: minst::CompileOptions {
                    memory_check: checked,
                },
                ..Default::default()
            };
            let report = run_tests_configured(&file, None, level, options);
            assert_eq!(report.failed, 2, "{report:?}");
            for (i, test) in report.results.iter().enumerate() {
                assert_eq!(test.exit_code, Some(1));
                assert_eq!(test.stats.is_some(), stats);
                assert!(test.stderr.starts_with("start\n"));
                assert_eq!(test.stderr.matches("minst assertion failed").count(), 1);
                assert!(!test.stderr.contains('\0'), "{test:?}");
                let site = test.assertion.as_ref().unwrap();
                assert_eq!(site.line, [5, 13][i]);
                let cmp = site.comparison.as_ref().unwrap();
                assert_eq!(cmp.right, ["0", "-1"][i]);
            }
        }
    }
    fs::remove_file(file).unwrap();
}

#[test]
fn path_queries_keep_their_managed_storage_until_cleanup() {
    let ir = compile_to_llvm_ir(
        "paths.ms",
        r#"use std.env
use std.fs
fn main() {
    let _ = env.cwd()
    let _ = env.exe_path()
    let _ = fs.config_dir()
}"#,
    )
    .llvm_ir
    .unwrap();
    for symbol in [
        "lml_fs_get_cwd",
        "lml_fs_exe_path",
        "lml_fs_user_config_dir",
    ] {
        let call = format!("call i32 @{symbol}(");
        let body = ir.split("\ndefine ").find(|s| s.contains(&call)).unwrap();
        assert!(body.contains("call ptr @__minst_alloc(i64 4096)"));
        assert!(body.contains("call void @__minst_free("));
        assert!(!body.contains("call %MinstStr @__minst_str_from_owned_cstr("));
    }
}

#[test]
fn test_stats_include_reserved_capacity_on_success_and_failure() {
    use minst::test_runner::{TestOptions, run_tests_configured};
    let dir = std::env::temp_dir().join(format!("minst_capacity_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let data = dir.join("data.bin");
    fs::write(&data, [1, 0, 2]).unwrap();
    let file = dir.join("cost.ms");
    let source = r#"use std.fs
use std.env
use std.thread
fn indices(n: usize, success: bool) -> Result<[usize]?, [usize]> {
    let xs = thread.parallel_generate(n, (i) => i)
    if success { return ok(some(xs)) }
    return err(xs)
}
test "executable" { let _ = env.exe_path() }
test "config" { let _ = fs.config_dir() }
test "cwd" { let _ = env.cwd() }
test "format" { print(7) }
test "file" -> Result<(), str> {
    var bytes = fs.read_bytes("DATA_FILE")?
    assert len(bytes) == 3
    bytes.push(8)
    assert len(bytes) == 4 && bytes[0] == 1 && bytes[1] == 0 && bytes[2] == 2 && bytes[3] == 8
    return ok(())
}
test "wrapped success" { let _ = indices(1000, true) }
test "wrapped error" { let _ = indices(1000, false) }
fn churn(n: i32) {
    var m = Map<i32, i32>.new()
    m.insert(1, 5)
    for i in 0..n {
        m.insert(2, i)
        assert m.remove(2)
    }
    assert m.keys() == [1] && get(m, 1) == some(5)
}
test "short churn" { churn(16) }
test "long churn" { churn(65536) }"#;
    fs::write(
        &file,
        source.replace("DATA_FILE", &data.to_string_lossy().replace('\\', "/")),
    )
    .unwrap();
    for level in ["O0", "O2"] {
        for memory_check in [false, true] {
            let options = TestOptions {
                stats: true,
                compile: minst::CompileOptions { memory_check },
                ..Default::default()
            };
            let report = run_tests_configured(&file, None, level, options);
            assert_eq!((report.passed, report.failed), (9, 0), "{report:?}");
            for path in &report.results[..3] {
                let stats = path.stats.unwrap();
                assert_eq!(
                    (stats.allocations, stats.allocated_bytes, stats.copies),
                    (1, 4096, 0),
                    "{path:?}"
                );
            }
            let formatted = &report.results[3];
            assert_eq!(formatted.stdout, "7\n");
            assert!(formatted.stats.unwrap().allocated_bytes > 2);
            let binary = report.results[4].stats.unwrap();
            // The file's spare terminator slot allows one push without growing.
            assert_eq!((binary.allocations, binary.allocated_bytes), (1, 4));
            for wrapped in &report.results[5..7] {
                let stats = wrapped.stats.unwrap();
                assert_eq!(
                    (stats.allocations, stats.allocated_bytes, stats.copies),
                    (1, 8000, 0),
                    "{wrapped:?}"
                );
            }
            let short = report.results[7].stats.unwrap();
            let long = report.results[8].stats.unwrap();
            assert_eq!(short, long);
            assert!(long.allocated_bytes < 1024, "{long:?}");
        }
    }
    #[cfg(target_os = "linux")]
    {
        // An absolute but oversized XDG path forces lml to reject the query.
        let output = Command::new(env!("CARGO_BIN_EXE_minst"))
            .arg("test")
            .arg(&file)
            .args([
                "--filter",
                "config",
                "--memory-check",
                "--format",
                "json",
                "--max-allocated-bytes",
                "4095",
            ])
            .env("XDG_CONFIG_HOME", format!("/{}", "x".repeat(4096)))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let json = String::from_utf8(output.stdout).unwrap();
        assert!(
            json.contains(r#""allocations":1,"allocated_bytes":4096"#),
            "{json}"
        );
        assert!(json.contains(r#""actual":4096,"limit":4095"#), "{json}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_stats_count_the_entire_worker_pool_and_enforce_inclusive_limits() {
    use minst::test_runner::{TestOptions, TestStats, run_tests_configured};
    let file = std::env::temp_dir().join(format!("minst_costs_{}.ms", std::process::id()));
    let src = r#"
use std.str
use std.thread as t
extern fn lml_exit(status: i32)
test "measure empty" {
    assert str.repeat("two", 0) == ""
    let xs: [i32] = []
    assert is_empty(map(xs, (n) => n as i64))
}
test "measure repeat" {
    eprint("test output")
    assert len(str.repeat("ab", 5)) == 10
}
test "measure single byte" { assert len(str.repeat("x", 15)) == 15 }
test "measure workers" {
    t.init_pool(4)
    let xs = t.parallel_generate(67, (i) => str.repeat("yo", 3))
    assert xs[3] == "yoyoyo"
    t.shutdown_pool()
}
test "measure growth" {
    var xs: [u64] = []
    for i in 0..32 { xs.push(i as u64) }
    assert xs[31] == 31
}
test "measure clone" {
    let s = str.repeat("xy", 2)
    let x = clone(s)
    assert len(x) == 4
}
test "measure map" {
    let xs = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17]
    let ys = map(xs, (n) => n as i64)
    assert len(ys) == 17
    assert ys[16] == 17
}
test "early" { lml_exit(0) }
test "assertion" { assert false }
test "returned error" -> Result<(), str> { return err("bad") }
"#;
    fs::write(&file, src).unwrap();
    let plain = minst::compile_tests_to_llvm_ir("plain.ms", src)
        .0
        .llvm_ir
        .unwrap();
    assert!(!plain.contains("@test.allocated"));
    let mut baseline = None;
    for level in ["O0", "O2"] {
        for memory_check in [false, true] {
            let options = TestOptions {
                compile: minst::CompileOptions { memory_check },
                stats: true,
                ..Default::default()
            };
            let report = run_tests_configured(&file, None, level, options);
            assert_eq!((report.passed, report.failed), (7, 3), "{report:?}");
            let tests = &report.results;
            assert_eq!(tests[1].stderr, "test output\n");
            let totals = tests[..7]
                .iter()
                .map(|r| r.stats.unwrap())
                .collect::<Vec<_>>();
            let stats = |allocations, allocated_bytes, copies, copied_bytes| TestStats {
                allocations,
                allocated_bytes,
                copies,
                copied_bytes,
            };
            assert_eq!(totals[0], TestStats::default());
            assert_eq!(totals[1], stats(1, 11, 4, 10));
            assert_eq!(totals[2], stats(1, 16, 0, 0));
            assert_eq!(totals[3], stats(68, 67 * (24 + 7), 201, 402));
            assert!(totals[4].allocations > 1 && totals[4].copies == 0);
            assert_eq!(totals[5], stats(2, 10, 3, 8));
            assert_eq!(totals[6], stats(2, 17 * (4 + 8), 0, 0));
            assert_eq!(baseline.get_or_insert_with(|| totals.clone()), &totals);
            assert!(tests[7].stderr.contains("missing test statistics"));
            assert!(tests[8].stderr.contains("assertion failed"));
            assert_eq!(tests[9].stderr, "bad\n");
            assert_eq!(tests[8].stats, Some(TestStats::default()));
            assert_eq!(tests[9].stats, Some(TestStats::default()));
        }
    }
    let cli = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_minst"))
            .args(["test", "--filter", "measure repeat"])
            .arg(&file)
            .args(flags)
            .output()
            .unwrap()
    };
    let ok = cli(&[
        "--max-allocations",
        "1",
        "--max-allocated-bytes",
        "11",
        "--max-copies",
        "4",
        "--max-copied-bytes",
        "10",
    ]);
    assert!(ok.status.success(), "{ok:?}");
    assert!(
        String::from_utf8_lossy(&ok.stdout)
            .contains("allocations 1 (11 bytes), copies 4 (10 bytes)")
    );
    let failed = cli(&[
        "--format",
        "json",
        "--max-allocations",
        "0",
        "--max-allocated-bytes",
        "10",
        "--max-copies",
        "3",
        "--max-copied-bytes",
        "9",
    ]);
    assert_eq!(failed.status.code(), Some(1));
    let json = String::from_utf8(failed.stdout).unwrap();
    assert!(
        json.contains(
            r#""stats":{"allocations":1,"allocated_bytes":11,"copies":4,"copied_bytes":10}"#
        ),
        "{json}"
    );
    assert_eq!(json.matches(r#""metric":"#).count(), 4);
    assert!(json.contains(r#""metric":"copied_bytes","actual":10,"limit":9"#));
    assert!(json.contains(r#""stderr":"test output\n""#));
    let absent = cli(&["--filter", "missing", "--max-allocations", "1"]);
    assert_eq!(absent.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&absent.stderr).contains("no tests matched"));
    for flags in [
        vec!["--max-allocations"],
        vec!["--max-copies", "-1"],
        vec!["--max-allocated-bytes", "18446744073709551616"],
        vec!["--max-copies", "1", "--max-copies", "2"],
    ] {
        assert_eq!(cli(&flags).status.code(), Some(2));
    }
    fs::remove_file(file).unwrap();
}

#[test]
fn formats_minst_source_canonically_and_idempotently() {
    let ugly = r#"
use std.str
use std.list

// A comment before type
type   Pair<A,B> : Show{
first:A
second:B
fn swap(self)->Pair<B,A>{
return Pair<B,A>{first:self.second,second:self.first}
}
}
fn compute(x:i32)->i32{
let neg=-x
let diff=x-1
let xs=[1,2,3]
|>filter((v)=>v>1)
|>map((v)=>v*2)
if x<10&&diff>0{
return neg+xs[0]
}
return diff
}
test "fmt works"{
assert compute(5)==-1
}
"#;

    let formatted = minst::fmt::format_source("ugly.ms", ugly).expect("format ugly.ms");
    assert!(
        formatted.contains("use std.str\nuse std.list\n"),
        "{}",
        formatted
    );
    assert!(
        formatted.contains("// A comment before type\n"),
        "{}",
        formatted
    );
    assert!(
        formatted.contains("type Pair<A, B> : Show {\n"),
        "{}",
        formatted
    );
    assert!(formatted.contains("    first: A\n"), "{}", formatted);
    assert!(
        formatted.contains("    fn swap(self) -> Pair<B, A> {\n"),
        "{}",
        formatted
    );
    assert!(
        formatted
            .contains("        return Pair<B, A> { first: self.second, second: self.first }\n"),
        "{}",
        formatted
    );
    assert!(formatted.contains("    let neg = -x\n"), "{}", formatted);
    assert!(
        formatted.contains("    let diff = x - 1\n"),
        "{}",
        formatted
    );
    assert!(
        formatted.contains("        |> filter((v) => v > 1)\n"),
        "{}",
        formatted
    );
    assert!(
        formatted.contains("    if x < 10 && diff > 0 {\n"),
        "{}",
        formatted
    );
    assert!(
        formatted.contains("test \"fmt works\" {\n"),
        "{}",
        formatted
    );

    // Strictly idempotent: fmt(fmt(x)) == fmt(x)
    let second = minst::fmt::format_source("ugly.ms", &formatted).expect("re-format");
    assert_eq!(formatted, second, "formatter must be idempotent");

    // Verify CLI `--check` returns failure on unformatted file, then passes after `minst fmt`
    let pid = std::process::id();
    let tmp = std::env::temp_dir().join(format!("minst_fmt_cli_{}.ms", pid));
    fs::write(&tmp, ugly).unwrap();
    let bin = env!("CARGO_BIN_EXE_minst");
    let chk1 = Command::new(bin)
        .args(["fmt", "--check"])
        .arg(&tmp)
        .output()
        .expect("minst fmt --check");
    assert!(
        !chk1.status.success(),
        "expected --check to fail on ugly file"
    );

    let run_fmt = Command::new(bin)
        .arg("fmt")
        .arg(&tmp)
        .output()
        .expect("minst fmt");
    assert!(run_fmt.status.success());

    let chk2 = Command::new(bin)
        .args(["fmt", "--check"])
        .arg(&tmp)
        .output()
        .expect("minst fmt --check after fmt");
    assert!(chk2.status.success(), "expected --check to pass after fmt");
    let _ = fs::remove_file(&tmp);

    // Every example and std file formats cleanly and idempotently!
    for dir in ["examples", "std"] {
        for f in minst::test_runner::discover_ms_files(std::path::Path::new(dir)).unwrap() {
            let src = fs::read_to_string(&f).unwrap();
            let fstr = f.to_string_lossy().into_owned();
            let once = minst::fmt::format_source(&fstr, &src)
                .unwrap_or_else(|e| panic!("fmt failed on {}: {:?}", fstr, e));
            let twice = minst::fmt::format_source(&fstr, &once)
                .unwrap_or_else(|e| panic!("second fmt failed on {}: {:?}", fstr, e));
            assert_eq!(once, twice, "formatter not idempotent on {}", fstr);
        }
    }
}

#[test]
fn cli_streams_unicode_clusters_and_preserves_option_consumption() {
    let source = r#"
use std.cli
use std.str
fn main() {
    let empty = cli.parse([])
    assert empty.program == "" && is_empty(empty.positionals)
    let flags = cli.parse(["tool", "-" + str.repeat("a한🙂a", 512)])
    assert flags.flags.keys() == ["a", "한", "🙂"]
    let args = cli.parse_with([
        "tool", "-한🙂", "-ab", "v", "-o=first", "--o=a=b",
        "--empty=", "--out", "--", "-", "", "--", "-abc", "--out"
    ], ["ab", "o", "out"])
    assert args.flags.keys() == ["한", "🙂"]
    assert args.option("ab") == some("v")
    assert args.option("o") == some("a=b")
    assert args.option("empty") == some("")
    assert args.option("out") == some("--")
    assert args.positionals == ["-", "", "-abc", "--out"]
    assert cli.parse_with(["tool", "-ab"], ["ab"]).flags.keys() == ["a", "b"]
    assert cli.parse_with(["tool", "--out"], ["out"]).has_flag("out")
}
"#;
    assert_ownership_modes("cli_options.ms", source, "");
    let ir = compile_to_llvm_ir("cli_options.ms", source)
        .llvm_ir
        .unwrap();
    for name in ["parse_with", "add_cluster"] {
        let body = ir_body(&ir, &format!("minst_mod_std.cli.{name}"));
        assert!(!body.contains("@minst_mod_std.str.split("));
    }
}

#[test]
fn compression_borrows_text_and_embeds_raw_deflate_between_gzip_fields() {
    let src = r#"
use std.compress as c
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() -> Result<(),str> {
    let sample = "123456789"
    let raw = c.deflate(str.to_bytes(sample))?
    let gz = c.gzip_compress_text(sample)?
    let header: [u8] = [31, 139, 8, 0, 0, 0, 0, 0, 0, 255]
    let trailer: [u8] = [38, 57, 244, 203, 9, 0, 0, 0]
    assert len(gz) == len(raw) + 18
    for i, b in header { assert gz[i] == b }
    for i, b in raw { assert gz[10 + i] == b }
    for i, b in trailer { assert gz[10 + len(raw) + i] == b }
    assert c.gzip_decompress([]) == err("gzip decompression failed")
    let nul = str.from_chars([0 as char])
    for text in ["", nul, sample, str.repeat("한" + nul + "🍊", 2048)] {
        let bytes = str.to_bytes(text)
        assert c.crc32_str(text) == c.crc32(bytes)
        assert c.adler32_str(text) == c.adler32(bytes)
        let z = c.zlib_compress_text(text)?
        assert z == c.zlib_compress(bytes)?
        assert c.zlib_decompress_text(z)? == text
        var member = c.gzip_compress_text(text)?
        assert member == c.gzip_compress(bytes)?
        assert c.gzip_decompress_text(member)? == text
        for b in gz { member.push(b) }
        assert c.gzip_decompress_text(member)? == text + sample
    }
    return ok(())
}
fn main() -> Result<(),str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("compress_text.ms", src, "");
    let ir = compile_to_llvm_ir("compress_text.ms", src).llvm_ir.unwrap();
    for name in [
        "crc32_str",
        "adler32_str",
        "gzip_compress_text",
        "zlib_compress_text",
    ] {
        let body = ir_body(&ir, &format!("minst_mod_std.compress.{name}"));
        assert!(!body.contains("@minst_mod_std.str.to_bytes("), "{name}");
    }
}

#[test]
fn raw_and_zlib_inflate_reach_the_full_output_limit() {
    let source = r#"
use std.compress as c
use std.str
fn data()->[u8] {
    var text = "a"
    for _ in 0..24 { text = text + text }
    return str.to_bytes(text)
}
fn main()->Result<(),str> {
    let bytes = data()
    let raw = c.deflate(bytes)?
    let wrapped = c.zlib_compress(bytes)?
    assert len(bytes) == 16777216
    assert c.inflate(raw)? == bytes
    assert c.zlib_decompress(wrapped)? == bytes
    assert c.inflate([]) == err("decompression failed")
    assert c.zlib_decompress([0]) == err("decompression failed")
    assert c.inflate(c.deflate([])?)? == []
    assert c.zlib_decompress(c.zlib_compress([])?)? == []
    return ok(())
}
"#;
    assert_native_pair("inflate.ms", source, "");

    // Verify single-shot lml *_alloc decompression adopts buffers cleanly under
    // --memory-check without retry loops or leaks on empty/non-empty/corrupt inputs.
    let fixture = r#"
use std.compress as c
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() -> Result<(), str> {
    let data = str.to_bytes(str.repeat("a", 1000))
    assert c.inflate(c.deflate(data)?)? == data
    assert c.zlib_decompress(c.zlib_compress(data)?)? == data
    assert c.inflate(c.deflate([])?)? == []
    assert c.zlib_decompress(c.zlib_compress([])?)? == []
    assert c.inflate([]) == err("decompression failed")
    assert c.zlib_decompress([0]) == err("decompression failed")
    return ok(())
}
fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    let ir = instrumented("inflate_alloc.ms", fixture);
    let inflate_fn = ir_body(&ir, "__minst_inflate");
    assert!(
        inflate_fn.contains("@lml_inflate_raw_alloc"),
        "{inflate_fn}"
    );
    assert!(
        inflate_fn.contains("@lml_zlib_decompress_alloc"),
        "{inflate_fn}"
    );
    for level in ["O0", "O2"] {
        let out = run_verified_ir(&ir, level);
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn run_std_compress_and_cli_roundtrip() {
    let src = r#"
use std.compress
use std.cli
use std.str

extern fn __minst_live_alloc_count() -> i64

fn run_tier3_work() -> Result<str, str> {
    // 1. Standard CRC-32 & Adler-32 test vectors
    assert compress.crc32_str("123456789") == 3421780262
    assert compress.adler32_str("Wikipedia") == 300286872

    // 2. Raw DEFLATE / INFLATE round-trip
    let payload = str.repeat("minst-zero-crt-compression-", 20)
    let raw_bytes = str.to_bytes(payload)
    let def = compress.deflate(raw_bytes)?
    assert len(def) < len(raw_bytes)
    let inf = compress.inflate(def)?
    assert inf == raw_bytes

    // 3. Zlib round-trip
    let z = compress.zlib_compress_text(payload)?
    assert len(z) < len(payload)
    let z_out = compress.zlib_decompress_text(z)?
    assert z_out == payload

    // 4. Gzip round-trip + invalid input rejection
    let gz = compress.gzip_compress_text(payload)?
    assert len(gz) < len(payload)
    let gz_out = compress.gzip_decompress_text(gz)?
    assert gz_out == payload

    let bad_gz: [u8] = [1, 2, 3, 4]
    let bad_ok = match compress.gzip_decompress(bad_gz) {
        ok(_) => false
        err(_) => true
    }
    assert bad_ok

    // 5. std.cli parsing (long flags, clustered short flags, =opts, value opts, -- separator)
    let argv = [
        "mytool",
        "--verbose",
        "-qf",
        "--format=json",
        "--out",
        "result.bin",
        "src/app.ms",
        "--",
        "--literal-arg",
    ]
    let parsed = cli.parse_with(argv, ["out"])
    assert parsed.program == "mytool"
    assert parsed.has_flag("verbose")
    assert parsed.has_flag("q")
    assert parsed.has_flag("f")
    assert !parsed.has_flag("missing")
    assert parsed.option("format") ?? "text" == "json"
    assert parsed.option("out") ?? "" == "result.bin"
    assert parsed.option("unset") ?? "fallback" == "fallback"
    assert len(parsed.positionals) == 2
    assert parsed.positionals[0] == "src/app.ms"
    assert parsed.positionals[1] == "--literal-arg"

    return ok("tier3_ok:{len(def)}:{len(z)}:{len(gz)}")
}

fn main() -> Result<(), str> {
    let before = __minst_live_alloc_count()
    if true {
        let summary = run_tier3_work()?
        print(summary)
    }
    let after = __minst_live_alloc_count()
    assert after == before
    return ok(())
}
"#;
    let (stdout, _ir) = compile_and_run("tier3_compress_cli.ms", src);
    assert!(stdout.starts_with("tier3_ok:"), "got stdout: {}", stdout);
}

#[test]
fn run_std_net_tcp_loopback_echo() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback TcpListener");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept client");
        let mut buf = [0u8; 256];
        let n = stream.read(&mut buf).expect("read from client");
        let mut reply = b"ECHO:".to_vec();
        reply.extend_from_slice(&buf[..n]);
        stream.write_all(&reply).expect("write echo reply");
    });

    let src = format!(
        r#"
use std.net

extern fn __minst_live_alloc_count() -> i64

fn run_client() -> Result<str, str> {{
    let bad = match net.parse_endpoint("not-an-endpoint") {{
        ok(_) => false
        err(_) => true
    }}
    assert bad

    let ep = net.parse_endpoint("127.0.0.1:{port}")?
    assert ep.port == {port}

    var conn = net.TcpStream.connect("127.0.0.1:{port}", 5)?
    conn.send_bytes([])?
    conn.send_text("hello zero-crt tcp")?
    let reply = conn.recv_text(256)?
    conn.close()
    return ok(reply)
}}

fn main() -> Result<(), str> {{
    let before = __minst_live_alloc_count()
    if true {{
        let reply = run_client()?
        assert reply == "ECHO:hello zero-crt tcp"
        print("net_ok:{{reply}}")
    }}
    let after = __minst_live_alloc_count()
    assert after == before
    return ok(())
}}
"#
    );

    let (stdout, _ir) = compile_and_run("tier3_net_test.ms", &src);
    server.join().expect("server thread join");
    assert_eq!(stdout, "net_ok:ECHO:hello zero-crt tcp\n");
}

#[test]
fn project_mode_cli_init_check_build_run_test_fmt() {
    let pid = std::process::id();
    let proj_dir = std::env::temp_dir().join(format!("minst_proj_mode_{}", pid));
    let _ = fs::remove_dir_all(&proj_dir);
    let bin = env!("CARGO_BIN_EXE_minst");

    // 1. `minst init myproj <dir>`
    let init = Command::new(bin)
        .args(["init", "myproj"])
        .arg(&proj_dir)
        .output()
        .expect("minst init");
    assert!(
        init.status.success(),
        "minst init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    // 2. `minst check` (no args) inside project dir
    let chk = Command::new(bin)
        .arg("check")
        .current_dir(&proj_dir)
        .output()
        .expect("minst check");
    assert!(
        chk.status.success(),
        "minst check failed: {}",
        String::from_utf8_lossy(&chk.stderr)
    );

    // 3. `minst fmt --check` (no args) inside project dir
    let fmt_chk = Command::new(bin)
        .args(["fmt", "--check"])
        .current_dir(&proj_dir)
        .output()
        .expect("minst fmt --check");
    assert!(
        fmt_chk.status.success(),
        "minst fmt --check failed: {}",
        String::from_utf8_lossy(&fmt_chk.stderr)
    );

    // 4. `minst test` (no args) inside project dir
    let tst = Command::new(bin)
        .args(["test", "--format", "json"])
        .current_dir(&proj_dir)
        .output()
        .expect("minst test");
    assert!(
        tst.status.success(),
        "minst test failed: {}",
        String::from_utf8_lossy(&tst.stderr)
    );
    let tst_out = String::from_utf8_lossy(&tst.stdout);
    assert!(tst_out.contains("\"passed\":1,\"failed\":0"), "{}", tst_out);

    // 5. `minst build` (no args) -> produces `build/myproj` and `src/app.ll`
    let bld = Command::new(bin)
        .args(["build", "-O0"])
        .current_dir(&proj_dir)
        .output()
        .expect("minst build");
    assert!(
        bld.status.success(),
        "minst build failed: {}",
        String::from_utf8_lossy(&bld.stderr)
    );
    let built_bin = proj_dir.join(format!("build/myproj{}", std::env::consts::EXE_SUFFIX));
    assert!(
        built_bin.is_file(),
        "expected {} to exist",
        built_bin.display()
    );
    assert!(proj_dir.join("src/app.ll").is_file(), "expected src/app.ll");

    let built_run = Command::new(&built_bin).output().expect("run built binary");
    assert!(built_run.status.success());
    assert_eq!(
        String::from_utf8_lossy(&built_run.stdout),
        "Hello from myproj (Zero-CRT minst + lml)!\n"
    );

    // 6. `minst run` (no args) inside project dir
    let run = Command::new(bin)
        .arg("run")
        .current_dir(&proj_dir)
        .output()
        .expect("minst run");
    assert!(
        run.status.success(),
        "minst run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "Hello from myproj (Zero-CRT minst + lml)!\n"
    );

    // 7. Verify project's own `lml.json` custom sources are genuinely compiled & linked
    fs::write(
        proj_dir.join("src/extra_native.ll"),
        "define dso_local i64 @custom_native_add(i64 %a, i64 %b) nounwind {\nentry:\n  %r = add i64 %a, %b\n  ret i64 %r\n}\n",
    )
    .unwrap();
    let manifest_text = fs::read_to_string(proj_dir.join("lml.json")).unwrap();
    let patched_manifest = manifest_text.replace(
        "\"src/app.ll\"",
        "\"src/app.ll\",\n    \"src/extra_native.ll\"",
    );
    fs::write(proj_dir.join("lml.json"), patched_manifest).unwrap();
    fs::write(
        proj_dir.join("src/main.ms"),
        "extern fn custom_native_add(a: i64, b: i64) -> i64\n\nfn main() {\n    print(\"custom={custom_native_add(19, 23)}\")\n}\n",
    )
    .unwrap();
    let custom_run = Command::new(bin)
        .arg("run")
        .current_dir(&proj_dir)
        .output()
        .expect("minst run with custom lml.json source");
    assert!(
        custom_run.status.success(),
        "minst run with custom lml.json failed: {}",
        String::from_utf8_lossy(&custom_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&custom_run.stdout), "custom=42\n");

    let _ = fs::remove_dir_all(&proj_dir);
}

#[test]
fn run_example_tier3_demo() {
    let src = fs::read_to_string("examples/tier3_demo.ms").unwrap();
    let (stdout, _ir) = compile_and_run("examples/tier3_demo.ms", &src);
    assert!(
        stdout.starts_with("tier3_demo: target=input.ms level=fast verbose=on crc="),
        "unexpected stdout: {}",
        stdout
    );

    let report =
        minst::test_runner::run_tests(std::path::Path::new("examples/tier3_demo.ms"), None, "O0");
    assert!(report.is_ok(), "tier3_demo tests failed: {:?}", report);
    assert_eq!(report.passed, 2);
    assert_eq!(report.failed, 0);
}

#[test]
fn match_exhaustiveness_and_arm_type_checking() {
    // 1. Missing enum variant -> E220
    let d_enum = check_source(
        "exh_enum.ms",
        r#"
enum Color {
    Red
    Green
    Blue
}
fn main() {
    let c = Color.Red
    match c {
        Color.Red => print("r")
        Color.Green => print("g")
    }
}
"#,
    );
    assert!(
        d_enum
            .iter()
            .any(|d| d.code == "E220" && d.message.contains("Color.Blue")),
        "expected E220 missing Color.Blue, got {:?}",
        d_enum
    );

    // 2. Missing Option `none` -> E220
    let d_opt = check_source(
        "exh_opt.ms",
        r#"
fn main() {
    let x: i32? = some(1)
    match x {
        some(v) => print("{v}")
    }
}
"#,
    );
    assert!(
        d_opt
            .iter()
            .any(|d| d.code == "E220" && d.message.contains("none")),
        "expected E220 missing none, got {:?}",
        d_opt
    );

    // 3. Missing Result `err` -> E220
    let d_res = check_source(
        "exh_res.ms",
        r#"
fn f() -> Result<i32, str> {
    return ok(1)
}
fn main() {
    let r = f()
    match r {
        ok(v) => print("{v}")
    }
}
"#,
    );
    assert!(
        d_res
            .iter()
            .any(|d| d.code == "E220" && d.message.contains("err(_)")),
        "expected E220 missing err(_), got {:?}",
        d_res
    );

    // 4. Missing bool `false` and int wildcard `_` -> E220
    let d_bool = check_source(
        "exh_bool.ms",
        "fn main() {\n    let b = true\n    match b {\n        true => print(\"t\")\n    }\n}\n",
    );
    assert!(
        d_bool
            .iter()
            .any(|d| d.code == "E220" && d.message.contains("false")),
        "expected E220 missing false, got {:?}",
        d_bool
    );

    let d_int = check_source(
        "exh_int.ms",
        "fn main() {\n    let n = 5\n    match n {\n        0 => print(\"z\")\n    }\n}\n",
    );
    assert!(
        d_int
            .iter()
            .any(|d| d.code == "E220" && d.message.contains("wildcard")),
        "expected E220 missing wildcard, got {:?}",
        d_int
    );

    // 5. Match expression arm type mismatch -> E207
    let d_arm = check_source(
        "arm_ty.ms",
        r#"
fn main() {
    let b = true
    let x = match b {
        true => 1
        false => "nope"
    }
    print("{x}")
}
"#,
    );
    assert!(
        d_arm
            .iter()
            .any(|d| d.code == "E207" && d.message.contains("match arm type mismatch")),
        "expected E207 match arm mismatch, got {:?}",
        d_arm
    );
}

#[test]
fn bitwise_and_shift_operators_and_nested_generics() {
    // Rust borrow `&x` and closure `|x|` still emit crisp E109 / E124
    let d_borrow = check_source(
        "borrow.ms",
        "fn main() {\n    let x = 1\n    let y = &x\n}\n",
    );
    assert!(
        d_borrow.iter().any(|d| d.code == "E109"),
        "expected E109 for prefix &, got {:?}",
        d_borrow
    );
    let d_clos = check_source("clos.ms", "fn main() {\n    let f = |x| x + 1\n}\n");
    assert!(
        d_clos.iter().any(|d| d.code == "E124"),
        "expected E124 for prefix |, got {:?}",
        d_clos
    );

    // Non-integer bitwise op rejected with E207
    let d_bad = check_source("bad_bit.ms", "fn main() {\n    let x = 1.5 & 2.5\n}\n");
    assert!(
        d_bad.iter().any(|d| d.code == "E207"),
        "expected E207 for float &, got {:?}",
        d_bad
    );

    let src = r#"type Pair<A, B> {
    first: A
    second: B
}

fn main() {
    let a: u32 = 240
    let b: u32 = 15
    assert (a | b) == 255
    assert (255 & 15) == 15
    assert (170 ^ 255) == 85
    assert (1 << 8) == 256
    assert (256 >> 4) == 16

    // Signed arithmetic right shift vs unsigned logical right shift
    let neg: i32 = -16
    assert (neg >> 2) == -4
    let high: u32 = 2147483648
    assert (high >> 1) == 1073741824

    // Unary bitwise NOT on integer
    let zero: u8 = 0
    assert (!zero) == 255
    let one: i32 = 1
    assert (!one) == -2

    // Precedence: bitwise binds tighter than comparison
    assert a & 15 == 0

    // Compound bitwise assignments
    var flags: u32 = 1
    flags |= 4
    flags <<= 1
    assert flags == 10
    flags ^= 2
    assert flags == 8
    flags >>= 2
    assert flags == 2
    flags &= 3
    assert flags == 2

    // Nested generics closing with `>>` (not misparsed as shift)
    var m = Map<str, Pair<i32, i32>>.new()
    m.insert("pt", Pair<i32, i32> { first: 3, second: 4 })
    match get(m, "pt") {
        some(p) => print("bit_ok:{p.first},{p.second},{flags}")
        none => assert false
    }
}
"#;
    // Verify formatter round-trip preserves `>>` in both shift and nested generics
    let formatted = minst::fmt::format_source("bitwise.ms", src).expect("fmt bitwise.ms");
    assert!(
        formatted.contains("Map<str, Pair<i32, i32>>.new()"),
        "{}",
        formatted
    );
    assert!(formatted.contains("flags >>= 2"), "{}", formatted);
    let formatted2 = minst::fmt::format_source("bitwise.ms", &formatted).expect("idempotent fmt");
    assert_eq!(formatted, formatted2);

    let (stdout, _ir) = compile_and_run("bitwise_test.ms", &formatted);
    assert_eq!(stdout, "bit_ok:3,4,2\n");
}

#[test]
fn custom_drop_trait_raii_order_move_and_tcp_auto_close() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::thread;

    // 1. Missing/invalid drop signature rejected with E207
    let d_missing = check_source(
        "drop_missing.ms",
        "type Bad : Drop {\n    id: i32\n}\nfn main() {}\n",
    );
    assert!(
        d_missing
            .iter()
            .any(|d| d.code == "E207" && d.message.contains("missing method `drop`")),
        "expected E207 missing drop, got {:?}",
        d_missing
    );
    let d_sig = check_source(
        "drop_bad_sig.ms",
        "type Bad : Drop {\n    id: i32\n    fn drop(self) {}\n}\nfn main() {}\n",
    );
    assert!(
        d_sig
            .iter()
            .any(|d| d.code == "E207" && d.message.contains("fn drop(mut self)")),
        "expected E207 bad drop signature, got {:?}",
        d_sig
    );

    // 2. Custom Drop type cannot be implicitly copied (move-only, E215 on reuse)
    let d_move = check_source(
        "drop_move.ms",
        r#"
type Res : Drop {
    id: i32
    fn drop(mut self) {}
}
fn main() {
    let a = Res { id: 1 }
    let b = a
    print("{a.id}")
}
"#,
    );
    assert!(
        d_move.iter().any(|d| d.code == "E215"),
        "expected E215 use-after-move for custom Drop type, got {:?}",
        d_move
    );

    // 3. Runtime deterministic custom Drop:
    //    - LIFO order within block
    //    - id == 0 (identical to zeroinitializer!) still runs drop once, never skipped or double-dropped
    //    - move via `take` / `let b = a` / `return` transfers drop ownership cleanly (exactly 1 drop)
    //    - reassignment drops old value first
    //    - generic `Guard<T> : Drop` monomorphizes cleanly
    //    - TcpStream auto-closes on scope exit WITHOUT calling `.close()`
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept client");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).expect("read until EOF");
        String::from_utf8_lossy(&buf).into_owned()
    });

    let src = format!(
        r#"
use std.net

extern fn __minst_live_alloc_count() -> i64

type Guard : Drop {{
    id: i32
    label: str

    fn drop(mut self) {{
        print("drop:{{self.id}}:{{self.label}}")
    }}
}}

type BoxGuard<T> : Drop {{
    tag: str
    val: T

    fn drop(mut self) {{
        print("bdrop:{{self.tag}}")
    }}
}}

fn make_zero_guard() -> Guard {{
    let g = Guard {{ id: 0, label: "zero" }}
    return g
}}

fn consume_guard(take g: Guard) {{
    print("consume:{{g.id}}")
}}

fn send_without_manual_close() -> Result<(), str> {{
    let conn = net.TcpStream.connect("127.0.0.1:{port}", 5)?
    conn.send_text("auto-close-works")?
    return ok(())
}}

fn main() -> Result<(), str> {{
    let before = __minst_live_alloc_count()
    if true {{
        let g0 = make_zero_guard()
        let g1 = Guard {{ id: 1, label: "first" }}
        let g2 = g1
        consume_guard(take g2)
        var g3 = Guard {{ id: 3, label: "old" }}
        g3 = Guard {{ id: 4, label: "new" }}
        let bg = BoxGuard<str> {{ tag: "gen", val: "payload" }}
    }}
    send_without_manual_close()?
    let after = __minst_live_alloc_count()
    assert after == before
    print("all_dropped")
    return ok(())
}}
"#
    );

    let (stdout, _ir) = compile_and_run("custom_drop_test.ms", &src);
    let received = server.join().expect("server thread join");
    assert_eq!(received, "auto-close-works");
    assert_eq!(
        stdout,
        "consume:1\ndrop:1:first\ndrop:3:old\ndrop:gen\ndrop:4:new\ndrop:0:zero\nall_dropped\n"
            .replace("drop:gen", "bdrop:gen")
    );
}

#[test]
fn map_rebuild_preserves_order_and_drops_each_moved_value_once() {
    let src = r#"
type Item: Drop {
    id: i32, data: str
    fn drop(mut self) {
        assert self.data == "x{self.id}"
        print(self.id)
    }
}
fn item(id: i32) -> Item { return Item { id, data: "x{id}" } }
fn main() {
    var m = Map<i32, Item>.new()
    m.insert(10, item(100))
    m.insert(20, item(200))
    m.insert(30, item(300))
    for i in 0..48 {
        assert m.remove(20)
        m.insert(20, item(i))
    }
    m.insert(30, item(301))
    assert m.keys() == [10, 30, 20]
    var ids: [i32] = []
    for k, v in m { ids.push(v.id) }
    assert ids == [100, 301, 47]
    assert m.remove(10)
    m.insert(10, item(101))
    assert m.keys() == [30, 20, 10]
    m.clear()
    assert is_empty(m)
    m.insert(40, item(400))
}"#;
    let mut expected = String::from("200\n");
    for i in 0..47 {
        expected.push_str(&format!("{i}\n"));
    }
    expected.push_str("300\n100\n301\n47\n101\n400\n");
    assert_ownership_modes("map_rebuild.ms", src, &expected);
}

#[test]
fn map_o1_hash_table_stress_compaction_struct_keys_and_zero_leak() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64

type Key {
    a: i32
    b: str
}

fn run_stress() {
    // 1. High-volume string-keyed map: insert 4000, remove 2000, overwrite, re-insert -> triggers rehash & compaction
    var m = Map<str, i32>.new()
    for i in 0..4000 {
        m.insert("k_{i}", i * 3)
    }
    assert len(m) == 4000
    assert get(m, "k_0") == some(0)
    assert get(m, "k_2500") == some(7500)
    assert get(m, "k_3999") == some(11997)
    assert get(m, "missing") == none

    // Overwrite existing keys
    for i in 0..500 {
        m.insert("k_{i}", i * 10)
    }
    assert len(m) == 4000
    assert get(m, "k_42") == some(420)

    // Remove half (generates tombstones)
    for i in 0..2000 {
        assert m.remove("k_{i}")
    }
    assert len(m) == 2000
    assert !contains(m, "k_42")
    assert contains(m, "k_2000")

    // Re-insert 2000 new keys (triggers compaction & rehash)
    for i in 4000..6000 {
        m.insert("k_{i}", i)
    }
    assert len(m) == 4000
    assert get(m, "k_2000") == some(6000)
    assert get(m, "k_5999") == some(5999)

    // 2. Insertion order preserved on keys()/values() and deep clone independence
    var ord = Map<str, i32>.new()
    ord.insert("first", 1)
    ord.insert("second", 2)
    ord.insert("third", 3)
    assert ord.remove("second")
    ord.insert("fourth", 4)
    let ks = ord.keys()
    assert ks == ["first", "third", "fourth"]
    let vs = ord.values()
    assert vs == [1, 3, 4]

    var cloned = ord
    cloned.insert("fifth", 5)
    assert len(ord) == 3
    assert len(cloned) == 4
    assert ord != cloned

    // Order-independent equality
    var rev = Map<str, i32>.new()
    rev.insert("fourth", 4)
    rev.insert("third", 3)
    rev.insert("first", 1)
    assert ord == rev

    // 3. Composite struct keys with heap string fields
    var km = Map<Key, i32>.new()
    km.insert(Key { a: 1, b: "alpha" }, 100)
    km.insert(Key { a: 2, b: "beta" }, 200)
    assert get(km, Key { a: 1, b: "alpha" }) == some(100)
    assert get(km, Key { a: 2, b: "beta" }) == some(200)
    assert get(km, Key { a: 1, b: "beta" }) == none
    assert km.remove(Key { a: 1, b: "alpha" })
    assert len(km) == 1
}

fn main() {
    let before = __minst_live_alloc_count()
    run_stress()
    let after = __minst_live_alloc_count()
    assert after == before
    print("map_o1_ok")
}
"#;
    let (stdout, ir) = compile_and_run("map_o1_stress.ms", src);
    assert_eq!(stdout, "map_o1_ok\n");
    assert!(ir.contains("%MinstMap = type"));
    assert!(ir.contains("@lml_murmur_hash64a"));
}

#[test]
fn run_std_fs_binary_and_streaming_file_drop() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_tier4_fs_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let dir_s = dir.to_string_lossy().replace('\\', "/");

    let src = format!(
        r#"
use std.fs
use std.path

extern fn __minst_live_alloc_count() -> i64

fn run_fs_ops() -> Result<(), str> {{
    let root = "{dir_s}"
    let bin_path = path.join(root, "blob.bin")
    fs.write_bytes(bin_path, [])?
    assert fs.read_bytes(bin_path)? == []
    let raw: [u8] = [0, 1, 2, 255, 0, 65, 66]
    fs.write_bytes(bin_path, raw)?
    let got = fs.read_bytes(bin_path)?
    assert got == raw

    let log_path = path.join(root, "stream.txt")
    if true {{
        let f = fs.File.open_write(log_path)?
        assert f.write([])? == 0
        let n1 = f.write_text("hello ")?
        assert n1 == 6
        var emptied: [u8] = [1]
        let _ = emptied.pop()
        assert f.write(emptied)? == 0 && f.write([])? == 0
        assert f.seek(0, 1)? == 6
        let bs: [u8] = [109, 105, 110, 115, 116]
        let n2 = f.write(bs)?
        assert n2 == 5
        // Dropped automatically on scope exit without manual .close()
    }}
    if true {{
        var fa = fs.File.open_append(log_path)?
        assert fa.write([])? == 0
        let n3 = fa.write_text("!")?
        assert n3 == 1
        fa.close()
        assert fa.write([]) == err("file is closed")
    }}
    if true {{
        var fr = fs.File.open_read(log_path)?
        assert is_empty(fr.read(0)?)
        match fr.read(18446744073709551615) {{
            ok(_) => return err("oversized read reported success")
            err(_) => {{}}
        }}
        assert fr.read_text(1)? == "h"
        let pos = fr.seek(6, 0)?
        assert pos == 6
        let tail = fr.read_text(64)?
        assert tail == "minst!"
        fr.close()
    }}
    assert fs.read_text(log_path)? == "hello minst!"
    return ok(())
}}

fn main() -> Result<(), str> {{
    let before = __minst_live_alloc_count()
    run_fs_ops()?
    let after = __minst_live_alloc_count()
    assert after == before
    print("tier4_fs_ok")
    return ok(())
}}
"#
    );

    assert_ownership_modes("tier4_fs_test.ms", &src, "tier4_fs_ok\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn run_std_math_f32_kernels() {
    let src = r#"
use std.math

fn main() {
    let a: f32 = 9.0
    assert math.abs_f32(math.sqrt_f32(a) - 3.0) < 0.0001
    assert math.abs_f32(-4.25) == 4.25
    assert math.floor_f32(3.75) == 3.0
    assert math.ceil_f32(3.25) == 4.0
    assert math.abs_f32(math.hypot_f32(3.0, 4.0) - 5.0) < 0.0001
    assert math.abs_f32(math.cbrt_f32(27.0) - 3.0) < 0.0001
    assert math.abs_f32(math.pow_f32(2.0, 5.0) - 32.0) < 0.001
    assert math.abs_f32(math.exp2_f32(4.0) - 16.0) < 0.001
    assert math.abs_f32(math.log2_f32(16.0) - 4.0) < 0.001
    assert math.abs_f32(math.sin_f32(0.0)) < 0.0001
    assert math.abs_f32(math.cos_f32(0.0) - 1.0) < 0.0001
    assert math.abs_f32(math.fmod_f32(7.5, 2.0) - 1.5) < 0.0001
    print("tier4_math_f32_ok")
}
"#;
    let (stdout, _ir) = compile_and_run("tier4_math_f32.ms", src);
    assert_eq!(stdout, "tier4_math_f32_ok\n");
}

#[test]
fn run_std_thread_parallel_for_2d_and_atomic_i64() {
    let src = r#"
use std.thread

extern fn __minst_live_alloc_count() -> i64

fn run_parallel() {
    assert thread.cpu_count() >= 1
    thread.init_pool(4)
    assert thread.pool_size() >= 1

    let sum = thread.AtomicI64.new(0)
    let scale: i64 = 2
    thread.parallel_for(1, 1001, 32, (i) => {
        sum.fetch_add(i * scale)
    })
    assert sum.load() == 1001000

    let pixels = thread.AtomicI64.new(0)
    thread.parallel_for_2d(0, 0, 40, 30, (x, y) => {
        pixels.fetch_add((x + y) as i64)
    })
    // sum_{x=0..39, y=0..29} (x + y) = 30*(39*40/2) + 40*(29*30/2) = 23400 + 17400 = 40800
    assert pixels.load() == 40800

    assert pixels.compare_exchange(40800, 100)
    assert !pixels.compare_exchange(999, 200)
    assert pixels.fetch_sub(25) == 100
    assert pixels.load() == 75
    pixels.store(7)
    assert pixels.load() == 7

    thread.shutdown_pool()
}

fn main() {
    let before = __minst_live_alloc_count()
    run_parallel()
    let after = __minst_live_alloc_count()
    assert after == before
    print("tier4_thread_ok")
}
"#;
    let (stdout, _ir) = compile_and_run("tier4_thread_test.ms", src);
    assert_eq!(stdout, "tier4_thread_ok\n");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn http_conversion_failure_stops_before_dispatch() {
    let src = r#"
use std.http
fn main() {
    let result = http.request("GET", "http://127.0.0.1/test", "X-Test: yes\r\n", [], 1)
    match result {
        ok(_) => print("ok")
        err(e) => print(e)
    }
}
"#;
    let ir = compile_to_llvm_ir("http_alloc.ms", src).llvm_ir.unwrap();
    // A failed conversion must stop before the transport can interpret a
    // missing pointer as an intentionally absent header. Never make a request.
    let dispatch = "%rc = call i32 @lml_http_request_w(";
    assert!(ir.contains(dispatch));
    let ir = ir.replace(
        dispatch,
        &format!("call void @lml_exit(i32 19)\n  {dispatch}"),
    );
    let convert = "%raw = call ptr @lml_utf8_to_utf16_alloc(ptr %data, i32 %n)";
    assert!(ir.contains(convert));
    // First bytes of the method, host, target and header respectively.
    for &initial in b"G1/X" {
        let injected = ir.replace(
            convert,
            &format!(
                "%first = load i8, ptr %data
  %fail = icmp eq i8 %first, {initial}
  br i1 %fail, label %finish, label %convert
convert:
  %p = call ptr @lml_utf8_to_utf16_alloc(ptr %data, i32 %n)
  br label %finish
finish:
  %raw = phi ptr [ null, %entry ], [ %p, %convert ]"
            ),
        );
        let run = run_verified_ir(&injected, "O2");
        assert_eq!(run.status.code(), Some(71), "initial {initial}");
        assert!(run.stdout.is_empty());
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn http_url_authorities_require_a_host_and_an_unsigned_decimal_port() {
    assert_ownership_modes(
        "url.ms",
        r#"use std.http
use std.str
fn main() -> Result<(), str> {
    for authority in [
        "[]", "[]:443", "[ ]", "[::1]extra", "[[::1]", "[::1", "host]",
        "a b", "a\tb", "a\rb", "a\nb", ":80", "a:", "a:+123", "a:-1",
        "a:0", "a:65536", "a: 80", "a:8b", "[::1]:+1", "[::1]:"
    ] {
        match http.parse_url("https://{authority}/") {
            ok(_) => return err("accepted {authority}")
            err(_) => {}
        }
    }
    let del = str.from_chars([127 as char])
    assert http.parse_url("https://a{del}b/") == err("invalid host or port")
    let a = http.parse_url("http://[::1]:00023?x=%23#ignored")?
    assert a.host == "[::1]" && a.port == 23 && a.target == "/?x=%23"
    let b = http.parse_url("https://example.test:65535/한/%3F#")?
    assert b.secure && b.port == 65535 && b.target == "/한/%3F"
    return ok(())
}"#,
        "",
    );
}
