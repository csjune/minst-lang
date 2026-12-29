use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use minst::diagnostic::format_diagnostics_json;
use minst::llvm::{find_clang, find_opt};
use minst::lml::{build_binary_with_lml, find_llvm_readobj, find_lml, find_lml_std, has_lld};
use minst::{AI_SPEC, check_source, compile_to_llvm_ir};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn ir_body<'a>(ir: &'a str, symbol_suffix: &str) -> &'a str {
    // A generic specialization adds a length-prefixed owner before the name.
    let needle = format!("{symbol_suffix}(");
    ir.split("\ndefine ")
        .find(|f| f.lines().next().is_some_and(|line| line.contains(&needle)))
        .and_then(|f| f.split_once("\n}"))
        .map(|(body, _)| body)
        .expect(symbol_suffix)
}

fn compile_and_run(name: &str, source: &str) -> (String, String) {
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

#[test]
fn uses_llvm_23_and_lml_toolchain() {
    let clang = find_clang();
    let clang_ver = Command::new(&clang)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("failed to run `{}` --version: {}", clang, e));
    assert!(clang_ver.status.success(), "`{}` --version failed", clang);
    let clang_ver_text = String::from_utf8_lossy(&clang_ver.stdout);
    assert!(
        clang.contains("23")
            || clang.contains("22")
            || clang_ver_text.contains("version 23.")
            || clang_ver_text.contains("version 22."),
        "expected clang 23 (or 22 fallback) to be selected, got `{}` ({})",
        clang,
        clang_ver_text.lines().next().unwrap_or("")
    );
    if let Some(opt) = find_opt() {
        let opt_ver = Command::new(&opt)
            .arg("--version")
            .output()
            .unwrap_or_else(|e| panic!("failed to run `{}` --version: {}", opt, e));
        assert!(opt_ver.status.success(), "`{}` --version failed", opt);
        let opt_ver_text = String::from_utf8_lossy(&opt_ver.stdout);
        assert!(
            opt.contains("23")
                || opt.contains("22")
                || opt_ver_text.contains("version 23.")
                || opt_ver_text.contains("version 22."),
            "expected opt 23 (or 22 fallback) to be selected, got `{}` ({})",
            opt,
            opt_ver_text.lines().next().unwrap_or("")
        );
    } else {
        #[cfg(not(windows))]
        panic!("expected opt-23/opt-22 to be installed on non-Windows hosts");
    }
    assert!(find_lml().is_some(), "expected lml CLI to be available");
    assert!(
        find_lml_std().is_some(),
        "expected lml-std checkout to be available"
    );
}

#[test]
fn run_example_hello() {
    let src = fs::read_to_string("examples/hello.ms").unwrap();
    let (stdout, ir) = compile_and_run("examples/hello.ms", &src);
    assert_eq!(stdout, "Hello, minst!\nsum(1..=5) = 15\n");
    assert!(ir.contains("LLVM 23"));
    assert!(ir.contains("define dso_local i32 @minst_main()"));
    assert!(ir.contains("define %MinstStr @minst_fn_greet("));
}

#[test]
fn run_example_users() {
    let src = fs::read_to_string("examples/users.ms").unwrap();
    let (stdout, ir) = compile_and_run("examples/users.ms", &src);
    assert_eq!(stdout, "Adult: Alice (18)\n");
    assert!(ir.contains("%type.User = type"));
    assert!(ir.contains("define %MinstStr @minst_m_User.show("));
}

#[test]
fn run_example_calculator() {
    let src = fs::read_to_string("examples/calculator.ms").unwrap();
    let (stdout, ir) = compile_and_run("examples/calculator.ms", &src);
    assert_eq!(stdout, "result = 20\ncaught: division by zero\nmax = 42\n");
    assert!(ir.contains("%enum.Op = type"));
    assert!(ir.contains("define i32 @minst_g.16.minst_fn_max_val.3.i32("));
}

#[test]
fn run_example_pipeline() {
    let src = fs::read_to_string("examples/pipeline.ms").unwrap();
    let (stdout, _) = compile_and_run("examples/pipeline.ms", &src);
    assert_eq!(stdout, "result = 35\n");
}

#[test]
fn run_example_collections() {
    let src = fs::read_to_string("examples/collections.ms").unwrap();
    let (stdout, _) = compile_and_run("examples/collections.ms", &src);
    assert_eq!(stdout, "total=120 big=55\n");
}

#[test]
fn run_example_generics() {
    let src = fs::read_to_string("examples/generics.ms").unwrap();
    let (stdout, ir) = compile_and_run("examples/generics.ms", &src);
    assert_eq!(stdout, "book:$15 size=8 wide=42\n");
    assert!(ir.contains("define %MinstStr @minst_g.15.minst_fn_render.10.S7.Product("));
    assert!(ir.contains("define i64 @minst_g.11.minst_fn_id.3.i64("));
}

#[test]
fn run_value_semantics_map_list_and_take() {
    let src = r#"
fn consume(take items: [i32]) -> usize {
    return len(items)
}

fn bump(mut n: i32) {
    n = n + 10
}

fn main() {
    var count = 5
    bump(mut count)
    assert count == 15

    var scores: Map<str, i32> = Map.new()
    scores.insert("alice", 100)
    scores.insert("bob", 80)
    scores.insert("alice", 120)
    assert contains(scores, "alice")
    match get(scores, "alice") {
        some(s) => assert s == 120
        none => assert false
    }

    var nums = [1, 2, 3]
    nums.push(4)
    assert nums[3] == 4
    let n = consume(take nums)
    assert n == 4
    print("ok:{count}:{n}")
}
"#;
    let (stdout, _) = compile_and_run("value_semantics.ms", src);
    assert_eq!(stdout, "ok:15:4\n");
}

#[test]
fn run_pipeline_trailing_and_constructors() {
    let src = r#"
enum Boxed {
    Num(i32)
}

fn consume(take xs: [i32]) -> usize {
    return len(xs)
}

fn inc(x: i32) -> i32 {
    return x + 1
}

fn main() {
    let a = 5 |>
        inc |>
        some
    match a {
        some(v) => assert v == 6
        none => assert false
    }

    let b = 7 |> Boxed.Num
    match b {
        Boxed.Num(v) => assert v == 7
    }

    let xs = [1, 2, 3]
    let n = xs |> consume(take _)
    assert n == 3
    print("pipe_ok:{n}")
}
"#;
    let (stdout, _) = compile_and_run("pipe_extra.ms", src);
    assert_eq!(stdout, "pipe_ok:3\n");
}

#[test]
fn rejects_immutable_mutation_with_json_diagnostic() {
    let src = r#"
fn main() {
    let x = 10
    x = 20
}
"#;
    let diags = check_source("bad_mut.ms", src);
    assert!(!diags.is_empty());
    assert_eq!(diags[0].code, "E201");
    let json = format_diagnostics_json(&diags);
    assert!(json.contains("\"ok\":false"));
    assert!(json.contains("\"code\":\"E201\""));
    assert!(json.contains("\"hint\":"));
}

#[test]
fn rejects_missing_mut_at_call_site() {
    let src = r#"
fn inc(mut n: i32) {
    n = n + 1
}
fn main() {
    var x = 1
    inc(x)
}
"#;
    let diags = check_source("missing_mut.ms", src);
    assert!(diags.iter().any(|d| d.code == "E203"));
}

#[test]
fn rejects_rustisms_with_clear_hints() {
    assert!(
        check_source("semi.ms", "fn main() {\n    let x = 1;\n}\n")
            .iter()
            .any(|d| d.code == "E101")
    );
    assert!(
        check_source("colon.ms", "fn main() {\n    let x = Foo::Bar\n}\n")
            .iter()
            .any(|d| d.code == "E102")
    );
    assert!(
        check_source("lifetime.ms", "fn f(x: &'a str) {}\n")
            .iter()
            .any(|d| d.code == "E103")
    );
    assert!(
        check_source("macro.ms", "fn main() {\n    println!(\"hi\")\n}\n")
            .iter()
            .any(|d| d.code == "E104")
    );
    assert!(
        check_source("derive.ms", "#[derive(Debug)]\ntype A { x: i32 }\n")
            .iter()
            .any(|d| d.code == "E104")
    );
    assert!(
        check_source("letmut.ms", "fn main() {\n    let mut x = 1\n}\n")
            .iter()
            .any(|d| d.code == "E111")
    );
    assert!(
        check_source("iflet.ms", "fn main() {\n    if let some(x) = none {}\n}\n")
            .iter()
            .any(|d| d.code == "E119")
    );
    assert!(
        check_source(
            "rust_closure.ms",
            "fn main() {\n    let xs = [1, 2] |> map(|x| x + 1)\n}\n"
        )
        .iter()
        .any(|d| d.code == "E124")
    );
    let turbo = check_source(
        "turbofish.ms",
        "fn main() {\n    let r = parse::<i32>(\"42\")\n}\n",
    );
    assert!(
        turbo
            .iter()
            .any(|d| d.code == "E105" && d.hint.as_deref().is_some_and(|h| h.contains("<T>")))
    );
}

#[test]
fn enforces_trait_bounds_and_generic_arity() {
    // Missing trait impl at call site
    let missing_impl = check_source(
        "missing_trait_impl.ms",
        r#"
trait Show {
    fn show(self) -> str
}
type Plain {
    v: i32
}
fn render<T: Show>(x: T) -> str {
    return x.show()
}
fn main() {
    let p = Plain { v: 1 }
    let s = render(p)
}
"#,
    );
    assert!(missing_impl.iter().any(|d| {
        d.code == "E211"
            && d.hint
                .as_deref()
                .is_some_and(|h| h.contains("add `: Show` to `type Plain`"))
    }));

    // Calling trait method on unconstrained generic parameter T
    let missing_bound = check_source(
        "missing_method_bound.ms",
        r#"
trait Show {
    fn show(self) -> str
}
fn bad_render<T>(x: T) -> str {
    return x.show()
}
"#,
    );
    assert!(missing_bound.iter().any(|d| {
        d.code == "E211"
            && d.hint
                .as_deref()
                .is_some_and(|h| h.contains("add `: Show` to generic parameter `T`"))
    }));

    // Ordering comparison on unconstrained generic parameter T
    let missing_ord = check_source(
        "missing_ord.ms",
        r#"
fn bad_cmp<T>(a: T, b: T) -> bool {
    return a > b
}
"#,
    );
    assert!(missing_ord.iter().any(|d| {
        d.code == "E211"
            && d.hint
                .as_deref()
                .is_some_and(|h| h.contains("add `: Ord` to generic parameter `T`"))
    }));

    // Forwarding unconstrained T to bounded generic function
    let forward_missing = check_source(
        "forward_missing_bound.ms",
        r#"
trait Show {
    fn show(self) -> str
}
fn render<U: Show>(u: U) -> str {
    return u.show()
}
fn wrap<T>(x: T) -> str {
    return render(x)
}
"#,
    );
    assert!(forward_missing.iter().any(|d| d.code == "E211"));

    // Wrong generic type argument count
    let bad_arity = check_source(
        "bad_type_arity.ms",
        r#"
fn id<T>(x: T) -> T {
    return x
}
fn main() {
    let a = id<i32, i64>(1)
    let b = size_of<i32, i64>()
}
"#,
    );
    assert_eq!(bad_arity.iter().filter(|d| d.code == "E212").count(), 2);

    // Unsupported parse<T> target
    let bad_parse = check_source(
        "bad_parse_target.ms",
        "fn main() {\n    let r = parse<str>(\"hi\")\n}\n",
    );
    assert!(bad_parse.iter().any(|d| d.code == "E213"));
}

#[test]
fn comparisons_are_not_misparsed_as_generics() {
    let src = r#"
fn take_two(p: bool, q: bool) -> bool {
    return p && q
}

fn main() {
    let a = 1
    let b = 2
    let c = 5
    let d = 3
    assert take_two(a < b, c > (d + 1))
    assert a < b && c > d
    print("cmp_ok")
}
"#;
    let (stdout, _) = compile_and_run("cmp_disambig.ms", src);
    assert_eq!(stdout, "cmp_ok\n");
}

#[test]
fn rejects_invalid_pipeline_usage() {
    assert!(
        check_source("bad_rhs.ms", "fn main() {\n    let x = 1 |> 2\n}\n")
            .iter()
            .any(|d| d.code == "E122")
    );
    assert!(
        check_source(
            "multi_placeholder.ms",
            "fn f(a: i32, b: i32) -> i32 {\n    return a + b\n}\nfn main() {\n    let x = 1 |> f(_, _)\n}\n"
        )
        .iter()
        .any(|d| d.code == "E123")
    );
    assert!(
        check_source("stray_placeholder.ms", "fn main() {\n    let x = _\n}\n")
            .iter()
            .any(|d| d.code == "E210")
    );
}

#[test]
fn rejects_mutable_aliasing_and_allows_disjoint_fields() {
    // Two mut borrows of same variable -> E214
    let dbl_mut = check_source(
        "alias_dbl_mut.ms",
        r#"
fn exchange_ints(mut a: i32, mut b: i32) {
    let t = a
    a = b
    b = t
}
fn main() {
    var x = 1
    exchange_ints(mut x, mut x)
}
"#,
    );
    assert!(dbl_mut.iter().any(|d| d.code == "E214"));

    // Mut + read-only of same variable -> E214
    let mut_read = check_source(
        "alias_mut_read.ms",
        r#"
fn add_to(mut dst: i32, src: i32) {
    dst = dst + src
}
fn main() {
    var x = 5
    add_to(mut x, x)
}
"#,
    );
    assert!(mut_read.iter().any(|d| d.code == "E214"));

    // Mutating list while reading element from same list -> E214
    let list_alias = check_source(
        "alias_list_push.ms",
        r#"
fn main() {
    var xs = [1, 2]
    xs.push(xs[0])
}
"#,
    );
    assert!(list_alias.iter().any(|d| d.code == "E214"));

    // Struct whole + field overlap -> E214
    let prefix_alias = check_source(
        "alias_prefix.ms",
        r#"
type Pair {
    x: i32
    y: i32
}
fn touch(mut p: Pair, v: i32) {
    p.x = v
}
fn main() {
    var p = Pair { x: 1, y: 2 }
    touch(mut p, p.x)
}
"#,
    );
    assert!(prefix_alias.iter().any(|d| d.code == "E214"));

    // Same-call move + borrow -> E214
    let move_borrow = check_source(
        "alias_take_borrow.ms",
        r#"
fn peek_and_take(a: [i32], take b: [i32]) -> usize {
    return len(a) + len(b)
}
fn main() {
    let xs = [1, 2]
    let n = peek_and_take(xs, take xs)
}
"#,
    );
    assert!(move_borrow.iter().any(|d| d.code == "E214"));

    // Disjoint struct fields `mut p.x, mut p.y` and computed temp `xs.push(len(xs))` MUST pass!
    let ok_src = r#"
type Pair {
    x: i32
    y: i32
}
fn exchange_ints(mut a: i32, mut b: i32) {
    let t = a
    a = b
    b = t
}
fn main() {
    var p = Pair { x: 10, y: 20 }
    exchange_ints(mut p.x, mut p.y)
    assert p.x == 20
    assert p.y == 10

    var xs = [1, 2]
    let n = len(xs)
    xs.push(3)
    assert len(xs) == 3
    print("alias_ok:{p.x}:{p.y}:{n}")
}
"#;
    let (stdout, _) = compile_and_run("alias_disjoint_ok.ms", ok_src);
    assert_eq!(stdout, "alias_ok:20:10:2\n");
}

#[test]
fn rejects_use_after_move_and_allows_reassignment() {
    // Explicit `take` followed by read -> E215
    let basic_uam = check_source(
        "uam_basic.ms",
        r#"
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn main() {
    let xs = [1, 2, 3]
    let n = consume(take xs)
    let m = len(xs)
}
"#,
    );
    assert!(basic_uam.iter().any(|d| d.code == "E215"));

    // Explicit move into `take` param + pipeline `|> consume(take _)` -> E215
    let pipe_uam = check_source(
        "uam_pipe.ms",
        r#"
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn main() {
    let a = [1, 2]
    let n1 = consume(take a)
    let bad1 = len(a)

    let b = [3, 4]
    let n2 = b |> consume(take _)
    let bad2 = len(b)
}
"#,
    );
    assert_eq!(pipe_uam.iter().filter(|d| d.code == "E215").count(), 2);

    // Move inside loop without re-assign -> E215
    let loop_uam = check_source(
        "uam_loop.ms",
        r#"
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn main() {
    let xs = [1, 2]
    for i in 0..3 {
        let n = consume(take xs)
    }
}
"#,
    );
    assert!(loop_uam.iter().any(|d| d.code == "E215"));

    // Conditional move without exit then use after `if` -> E215
    let branch_uam = check_source(
        "uam_branch.ms",
        r#"
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn main() {
    let xs = [1, 2]
    if true {
        let n = consume(take xs)
    }
    let m = len(xs)
}
"#,
    );
    assert!(branch_uam.iter().any(|d| d.code == "E215"));

    // Move outer variable inside repeating `map` callback -> E215
    let lambda_uam = check_source(
        "uam_lambda.ms",
        r#"
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn main() {
    let outer = [1, 2]
    let res = [10, 20] |> map((i) => consume(take outer))
}
"#,
    );
    assert!(lambda_uam.iter().any(|d| d.code == "E215"));

    // Move non-Copy field out of struct -> E215
    let field_uam = check_source(
        "uam_field.ms",
        r#"
type Boxed {
    items: [i32]
}
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn main() {
    let b = Boxed { items: [1, 2] }
    let n = consume(take b.items)
}
"#,
    );
    assert!(field_uam.iter().any(|d| d.code == "E215"));

    // Valid cases: reassignment restores ownership, diverging branch, Copy primitive `take`
    let ok_src = r#"
fn consume(take xs: [i32]) -> usize {
    return len(xs)
}
fn consume_i32(take n: i32) -> i32 {
    return n + 1
}
fn maybe_take(flag: bool) -> usize {
    let xs = [1, 2, 3]
    if flag {
        return consume(take xs)
    }
    return len(xs)
}
fn main() {
    var xs = [1, 2]
    let a = consume(take xs)
    xs = [3, 4, 5]
    let b = len(xs)

    let num = 10
    let c = consume_i32(take num)
    assert num == 10

    let d = maybe_take(false)
    print("move_ok:{a}:{b}:{c}:{d}")
}
"#;
    let (stdout, _) = compile_and_run("move_valid_ok.ms", ok_src);
    assert_eq!(stdout, "move_ok:2:3:11:3\n");
}

#[test]
fn run_value_semantics_deep_copy_and_clone() {
    let src = r#"
type Team {
    name: str
    scores: [i32]
}

enum Payload {
    Empty
    Items([i32])
}

fn consume(take xs: [i32]) -> usize {
    return len(xs)
}

fn read_only_len(xs: [i32]) -> usize {
    return len(xs)
}

fn first_row(grid: [[i32]]) -> [i32] {
    return grid[0]
}

fn dup_generic<T>(x: T) -> [T] {
    return [clone(x), clone(x)]
}

fn main() {
    // 1. Flat list deep copy on let / assign
    var a = [1, 2, 3]
    var b = a
    b[0] = 99
    b.push(4)
    assert a[0] == 1
    assert len(a) == 3
    assert b[0] == 99
    assert len(b) == 4

    // 2. Nested list [[i32]] recursive deep copy
    var g1 = [[1, 2], [3, 4]]
    var g2 = g1
    g2[0][1] = 777
    g2[0].push(5)
    assert g1[0][1] == 2
    assert len(g1[0]) == 2
    assert g2[0][1] == 777
    assert len(g2[0]) == 3

    // 3. Struct with list field deep copy
    var scores = [10, 20]
    var t1 = Team { name: "Alpha", scores: scores }
    scores.push(999)
    assert len(t1.scores) == 2

    var t2 = t1
    t2.scores[0] = 0
    t2.scores.push(30)
    assert t1.scores[0] == 10
    assert len(t1.scores) == 2
    assert t2.scores[0] == 0
    assert len(t2.scores) == 3

    // 4. Map<str, [i32]> deep copy & get independence
    var m1 = Map<str, [i32]>.new()
    m1.insert("k", [5, 6])
    var m2 = m1
    m2.insert("k", [8, 9])
    m2.insert("extra", [7])
    assert !contains(m1, "extra")
    match get(m1, "k") {
        some(v) => {
            var mv = v
            mv[0] = 123
            assert mv[0] == 123
        }
        none => assert false
    }
    match get(m1, "k") {
        some(v) => assert v[0] == 5
        none => assert false
    }

    // 5. Enum payload deep copy
    var src_items = [4, 5]
    let p1 = Payload.Items(src_items)
    src_items.push(6)
    let p2 = p1
    match p2 {
        Payload.Items(xs) => {
            var copy_xs = xs
            copy_xs[0] = 44
            assert len(copy_xs) == 2
        }
        Payload.Empty => assert false
    }
    match p1 {
        Payload.Items(xs) => assert xs[0] == 4
        Payload.Empty => assert false
    }

    // 6. Explicit clone with a consuming parameter and unconstrained generic values
    let keep = [1, 2, 3]
    let taken_n = consume(clone(keep))
    assert taken_n == 3
    assert len(keep) == 3
    assert read_only_len(keep) == 3

    let s = clone("hello")
    assert s == "hello"

    let piped = keep |> clone
    assert len(piped) == 3

    var dups = dup_generic(keep)
    dups[0].push(42)
    assert len(dups[0]) == 4
    assert len(dups[1]) == 3
    assert len(keep) == 3

    // 7. Returning borrowed element & filter independence
    var r0 = first_row(g1)
    r0[0] = 555
    assert g1[0][0] == 1

    var flt = g1 |> filter((row) => len(row) == 2)
    flt[0][0] = 888
    assert g1[0][0] == 1

    print("deep_ok:{a[0]}:{g1[0][1]}:{t1.scores[0]}:{len(keep)}")
}
"#;
    let (stdout, ir) = compile_and_run("deep_copy.ms", src);
    assert_eq!(stdout, "deep_ok:1:2:10:3\n");
    assert!(ir.contains("define %MinstList @__minst_clone_list_i32("));
    assert!(ir.contains("define %MinstList @__minst_clone_list_list_i32("));
    assert!(ir.contains("define %type.Team @__minst_clone_S4.Team("));
    assert!(ir.contains("call %MinstStr @__minst_str_clone("));
}

#[test]
fn run_std_str_and_list_pipeline() {
    let src = r#"
use std.str
use std.str as s
use std.list

fn main() {
    let raw = "  banana, apple , cherry , apple  "
    let cleaned = raw
        |> str.trim
        |> str.split(",")
        |> map(str.trim)
        |> filter((w) => !is_empty(w))
        |> map(s.to_ascii_upper)
        |> list.sort

    assert len(cleaned) == 4
    assert cleaned[0] == "APPLE"
    assert cleaned[3] == "CHERRY"
    let joined = cleaned |> str.join("-")
    assert joined == "APPLE-APPLE-BANANA-CHERRY"

    assert str.starts_with("minst-lang", "minst")
    assert str.ends_with("minst-lang", "lang")
    assert contains("hello world", "wor")
    assert str.replace("a-b-a", "a", "X") == "X-b-X"
    assert str.repeat("ab", 3) == "ababab"
    assert str.to_ascii_lower("MiNsT") == "minst"
    assert str.to_ascii_upper("café") == "CAFé"
    assert str.to_ascii_lower("ÄBC") == "Äbc"

    let ls = str.lines("one\r\ntwo\nthree\n")
    assert len(ls) == 3
    assert ls[0] == "one"
    assert ls[1] == "two"
    assert ls[2] == "three"

    // Zig-style UTF-8 byte vs Unicode scalar separation
    let utf = "한글a"
    assert str.is_valid_utf8(str.to_bytes(utf))
    assert len(utf) == 7
    assert str.char_count(utf) == 3
    let cs = str.chars(utf)
    assert len(cs) == 3
    assert cs[2] == 'a'
    assert str.from_chars(cs) == "한글a"

    match str.utf8_byte_sequence_length(0xED) {
        some(n) => assert n == 3
        none => assert false
    }
    match str.byte_at("abc", 1) {
        some(b) => assert b == 98
        none => assert false
    }

    // Generic std.list algorithms
    let nums = [5, 2, 9, 1, 5, 6]
    let sorted = list.sort(nums)
    assert sorted[0] == 1
    assert sorted[5] == 9
    assert nums[0] == 5 // original untouched (value semantics)
    let rev = list.reverse(sorted)
    assert rev[0] == 9
    assert contains(nums, 9)
    assert !contains(nums, 99)
    let combined = list.concat([1, 2], [3, 4])
    assert len(combined) == 4
    let sub = list.slice(combined, 1, 3)
    assert len(sub) == 2
    assert sub[0] == 2
    assert sub[1] == 3

    match list.min(nums) {
        some(v) => assert v == 1
        none => assert false
    }
    match list.max(nums) {
        some(v) => assert v == 9
        none => assert false
    }

    print("{joined}:{str.char_count(utf)}:{sorted[0]}:{rev[0]}")
}
"#;
    let (stdout, ir) = compile_and_run("std_str_list.ms", src);
    assert_eq!(stdout, "APPLE-APPLE-BANANA-CHERRY:3:1:9\n");
    assert!(ir.contains("@minst_mod_std.str.trim"));
    assert!(ir.contains("@minst_g.23.minst_mod_std.list.sort.3.i32"));
}

#[test]
fn run_std_fs_path_env_and_result_main() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_fs_test_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    let dir_str = dir.to_string_lossy().replace('\\', "/");

    let src = format!(
        r#"
use std.fs
use std.path
use std.env
use std.str

fn main() -> Result<(), str> {{
    let base = "{dir_str}"
    let sub = path.join(base, "nested")
    fs.create_dir_all(sub)?
    assert fs.exists(sub)
    assert fs.is_dir(sub)

    let file = path.join(sub, "note.txt")
    assert path.basename(file) == "note.txt"
    assert path.stem(file) == "note"
    assert path.dirname(file) == sub
    assert path.is_absolute(file)

    fs.write_text(file, "  hello zero-crt  \n")?
    assert fs.is_file(file)
    let text = fs.read_text(file)? |> str.trim
    assert text == "hello zero-crt"

    let moved = path.join(sub, "moved.txt")
    fs.rename(file, moved)?
    assert !fs.exists(file)
    assert fs.is_file(moved)
    fs.remove(moved)?
    assert !fs.exists(moved)

    let cwd = env.cwd()?
    assert !is_empty(cwd)
    let exe = env.exe_path()?
    assert !is_empty(exe)
    let argv = env.args()
    assert len(argv) >= 1
    match env.get("PATH") {{
        some(p) => assert !is_empty(p)
        none => assert false
    }}
    match env.get("MINST_NONEXISTENT_ENV_VAR_XYZ") {{
        some(_) => assert false
        none => assert true
    }}

    print("fs_ok:{{text}}:{{path.stem(moved)}}")
    return ok(())
}}
"#
    );

    let (stdout, ir) = compile_and_run("std_fs_env.ms", &src);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(stdout, "fs_ok:hello zero-crt:moved\n");
    assert!(ir.contains("@lml_fs_read_file_alloc"));
    assert!(ir.contains("@lml_path_join_alloc"));
    assert!(ir.contains("@lml_cli_env_read"));
}

#[test]
fn run_std_math_on_lml_math() {
    let src = r#"
use std.math

fn main() {
    assert math.PI == 3.141592653589793
    assert math.E == 2.718281828459045
    assert math.sqrt(9.0) == 3.0
    assert math.abs(-4.5) == 4.5
    assert math.abs_i64(-42) == 42
    assert math.floor(3.7) == 3.0
    assert math.ceil(3.2) == 4.0
    assert math.trunc(-3.9) == -3.0
    assert math.round(2.6) == 3.0
    assert math.pow(2.0, 10.0) == 1024.0
    assert math.hypot(3.0, 4.0) == 5.0
    assert math.log2(8.0) == 3.0
    assert math.cos(0.0) == 1.0
    assert math.abs(math.sin(0.0)) < 0.0001
    assert math.abs(math.exp(0.0) - 1.0) < 0.0001
    assert math.min(10, 3) == 3
    assert math.max(10, 3) == 10
    assert math.clamp(15, 0, 10) == 10

    let roots = [4.0, 9.0, 16.0] |> map(math.sqrt)
    assert roots[0] == 2.0
    assert roots[2] == 4.0
    print("math_ok:{math.hypot(3.0, 4.0)}:{math.clamp(15, 0, 10)}")
}
"#;
    let (stdout, ir) = compile_and_run("std_math.ms", src);
    assert_eq!(stdout, "math_ok:5:10\n");
    assert!(ir.contains("declare double @lml_hypot(double, double)"));
    assert!(ir.contains("declare double @lml_pow(double, double)"));
}

#[test]
fn run_multi_file_modules_and_visibility() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_mod_test_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("geo")).unwrap();

    fs::write(
        dir.join("geo/point.ms"),
        r#"
fn secret_scale(x: i32) -> i32 {
    return x * 2
}

pub type Point {
    pub x: i32
    pub y: i32

    pub fn sum(self) -> i32 {
        return self.x + self.y
    }
}

pub enum Dir {
    Up
    Step(i32)
}

pub fn make(x: i32, y: i32) -> Point {
    return Point { x: secret_scale(x), y: y }
}
"#,
    )
    .unwrap();

    let main_path = dir.join("main.ms");
    let main_src = r#"
use geo.point as pt

fn main() {
    let p = pt.make(3, 4)
    let q = pt.Point { x: 1, y: 2 }
    let d = pt.Dir.Step(5)
    let bonus = match d {
        pt.Dir.Up => 0
        pt.Dir.Step(n) => n
    }
    print("mod_ok:{p.sum()}:{q.sum()}:{bonus}")
}
"#;
    fs::write(&main_path, main_src).unwrap();

    let (stdout, _) = compile_and_run(&main_path.to_string_lossy(), main_src);
    assert_eq!(stdout, "mod_ok:10:3:5\n");

    // Private function access must fail with E216
    let bad_src = r#"
use geo.point as pt
fn main() {
    let x = pt.secret_scale(3)
    print(x)
}
"#;
    let diags = check_source(&main_path.to_string_lossy(), bad_src);
    assert!(
        diags.iter().any(|d| d.code == "E216"),
        "expected E216 for private function, got {:?}",
        diags
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn local_imports_are_entry_relative_in_every_module_and_import_order() {
    let root = std::env::temp_dir().join(format!("minst_import_root_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let module = "use data\npub fn value()->i32 { return data.number() }";
    for (folder, n) in [("one", 1), ("two", 2)] {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("model.ms"), module).unwrap();
        fs::write(
            dir.join("data.ms"),
            format!("pub fn number()->i32 {{ return {n} }}"),
        )
        .unwrap();
    }
    let body = "fn main() { print(a.value())\nprint(b.value()) }";
    let main = format!("use one.model as a\nuse two.model as b\n{body}");
    let reverse = format!("use two.model as b\nuse one.model as a\n{body}");
    let entry = root.join("main.ms");
    fs::write(&entry, &main).unwrap();
    fs::write(root.join("reverse.ms"), &reverse).unwrap();
    let cli = |command: &str, file: &str| {
        Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&root)
            .args([command, file, "--format", "json"])
            .output()
            .unwrap()
    };
    let missing = |file: &str| {
        let out = cli("check", file);
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stdout).contains("E219"),
            "{out:?}"
        );
    };
    missing("main.ms");
    missing("reverse.ms");
    fs::write(root.join("data.ms"), "pub fn number()->i32 { return 3 }").unwrap();
    for file in [
        "main.ms",
        "./main.ms",
        entry.to_str().unwrap(),
        "reverse.ms",
    ] {
        let out = cli("run", file);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"3\n3\n", "{file}");
    }
    fs::create_dir(root.join("other")).unwrap();
    fs::write(root.join("other/app.ms"), module).unwrap();
    missing("other/app.ms");
    for folder in ["one", "two"] {
        fs::write(
            root.join(folder).join("model.ms"),
            module.replace("use data", &format!("use {folder}.data")),
        )
        .unwrap();
    }
    assert_ownership_modes(entry.to_str().unwrap(), &main, "1\n2\n");
    assert_eq!(
        compile_and_run(entry.to_str().unwrap(), &reverse).0,
        "1\n2\n"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_unimported_std_wildcards_and_cycles() {
    // 1. Missing `use std.str` produces E217 with crisp hint
    let missing_std = r#"
fn main() {
    let s = " hi " |> str.trim
    print(s)
}
"#;
    let d1 = check_source("missing_std.ms", missing_std);
    assert!(
        d1.iter()
            .any(|d| d.code == "E217"
                && d.hint.as_deref().is_some_and(|h| h.contains("use std.str"))),
        "expected E217 hint for std.str, got {:?}",
        d1
    );

    // 2. Wildcard import `use std.str.*` rejected with E116
    let wildcard = "use std.str.*\nfn main() {}\n";
    let d2 = check_source("wildcard.ms", wildcard);
    assert!(
        d2.iter().any(|d| d.code == "E116"),
        "expected E116 for wildcard import, got {:?}",
        d2
    );

    // 3. Unknown std module produces E219
    let unknown_std = "use std.nonexistent\nfn main() {}\n";
    let d3 = check_source("unknown_std.ms", unknown_std);
    assert!(
        d3.iter().any(|d| d.code == "E219"),
        "expected E219 for unknown std module, got {:?}",
        d3
    );

    // 4. Circular import produces E218
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_cycle_test_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("a.ms"),
        "use b\npub fn fa() -> i32 { return b.fb() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("b.ms"),
        "use a\npub fn fb() -> i32 { return a.fa() }\n",
    )
    .unwrap();
    let main_p = dir.join("main.ms");
    let d4 = check_source(&main_p.to_string_lossy(), "use a\nfn main() {}\n");
    assert!(
        d4.iter().any(|d| d.code == "E218"),
        "expected E218 for circular import, got {:?}",
        d4
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn local_package_paths_preserve_unix_names_in_project_and_extension_manifests() {
    let root = std::env::temp_dir().join(format!("minst-path-{}", std::process::id()));
    let project = root.join("demo");
    let std = root.join("std\\library\t\"quoted\"");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(find_lml_std().unwrap(), &std).unwrap();
    let run = |cwd: &std::path::Path, args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(cwd)
            .env("LML_BIN", find_lml().unwrap())
            .env("LML_STD_DIR", &std)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    run(&root, &["init", "demo"]);
    fs::write(
        project.join("src/main.ms"),
        include_str!("../examples/extensions.ms"),
    )
    .unwrap();
    assert_eq!(run(&project, &["run"]).trim(), "extensions ok");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn relative_lml_paths_survive_standalone_builds_and_project_creation() {
    let root = std::env::temp_dir().join(format!("minst-relative-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let project = root.join("demo");
    let temp = root.join("cache");
    let tools = std::path::Path::new("relative tools");
    fs::create_dir_all(&temp).unwrap();
    fs::create_dir_all(root.join(tools)).unwrap();
    let lml = find_lml().unwrap();
    let std = find_lml_std().unwrap();
    let relative = tools.join(format!("lml{}", std::env::consts::EXE_SUFFIX));
    fs::copy(&lml, root.join(&relative)).unwrap();
    fs::write(root.join("relative.ms"), r#"fn main(){print(22)}"#).unwrap();

    let command = |cwd: &std::path::Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_minst"));
        cmd.current_dir(cwd)
            .env("TMPDIR", &temp)
            .env("TMP", &temp)
            .env("TEMP", &temp)
            .env("LML_BIN", &lml)
            .env("LML_STD_DIR", &std);
        cmd
    };
    let run = |cmd: &mut Command| {
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let mut standalone = command(&root);
    standalone
        .env("LML_BIN", &relative)
        .args(["run", "relative.ms"]);
    assert_eq!(run(&mut standalone).trim(), "22");
    let path = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(tools.to_owned()).chain(std::env::split_paths(&path));
    standalone
        .env_remove("LML_BIN")
        .env("PATH", std::env::join_paths(dirs).unwrap());
    assert_eq!(run(&mut standalone).trim(), "22");

    // The same local checkout can be spelled differently after changing
    // directories. The generated manifest must still track optional imports.
    let local = std::path::Path::new(std.file_name().unwrap()).join("core/..");
    run(command(std.parent().unwrap())
        .env("LML_STD_DIR", local)
        .args(["init", "demo"])
        .arg(&project));
    assert!(run(command(&project).arg("run")).contains("Hello from demo"));
    fs::write(
        project.join("src/main.ms"),
        include_str!("../examples/extensions.ms"),
    )
    .unwrap();
    assert_eq!(run(command(&project).arg("run")).trim(), "extensions ok");
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn native_build_uses_llvm_23_on_path_before_an_older_system_clang() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("minst-path-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = root.join("old");
    let tools = root.join("custom llvm");
    let project = root.join("project");
    for dir in [&old, &tools] {
        fs::create_dir_all(dir).unwrap();
    }
    let path = std::env::var_os("PATH").unwrap();
    let clang = find_clang();
    let compiler = std::env::split_paths(&path)
        .map(|dir| dir.join(&clang))
        .find(|candidate| candidate.is_file())
        .unwrap();
    let driver = |dir: &std::path::Path, body: &str| {
        let file = dir.join("clang");
        fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    };
    driver(
        &old,
        "echo 'Ubuntu clang version 22.1.8'\n[ \"$1\" = --version ]",
    );
    driver(
        &tools,
        r#"[ "$1" = --version ] || echo used > "$SELECTED"
exec "$REAL_CLANG" "$@""#,
    );
    let mut dirs = vec![old.clone(), tools, compiler.parent().unwrap().to_owned()];
    dirs.extend(std::env::split_paths(&path));
    minst::lml::init_project(&project, "path23").unwrap();
    let marker = root.join("selected");
    let mut build = Command::new(env!("CARGO_BIN_EXE_minst"));
    build
        .current_dir(&project)
        .env_remove("LLVM_BIN")
        .env("LML_BIN", find_lml().unwrap())
        .env("LML_STD_DIR", find_lml_std().unwrap())
        .env("HOME", &root)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env("SELECTED", &marker)
        .env("REAL_CLANG", compiler)
        .arg("build");
    let output = build.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        marker.is_file(),
        "the PATH driver did not compile the project"
    );
    let run = Command::new(project.join("build/path23")).output().unwrap();
    assert!(run.status.success());
    assert!(String::from_utf8_lossy(&run.stdout).contains("Hello from path23"));
    // An explicit override takes precedence and an outdated driver is diagnosed.
    let failure = build.env("LLVM_BIN", old).arg("-O0").output().unwrap();
    let message = String::from_utf8_lossy(&failure.stderr);
    assert!(!failure.status.success());
    assert!(
        message.contains("Found Clang 22") && message.contains("LLVM_BIN"),
        "{message}"
    );
    // Standalone lml runs in a cache directory, outside the invoking directory.
    fs::remove_file(&marker).unwrap();
    fs::write(root.join("relative.ms"), "fn main() {}").unwrap();
    let output = build
        .current_dir(&root)
        .env("TMPDIR", &root)
        .env("LLVM_BIN", "./custom llvm")
        .arg("relative.ms")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(marker.is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn verifies_zero_crt_elf_and_minst_init() {
    let pid = std::process::id();
    let proj_dir = std::env::temp_dir().join(format!("minst_init_test_{}", pid));
    let _ = fs::remove_dir_all(&proj_dir);
    minst::lml::init_project(&proj_dir, "demo_app").expect("init_project should succeed");
    assert!(proj_dir.join("lml.json").is_file());
    assert!(proj_dir.join("src/main.ms").is_file());
    assert!(proj_dir.join("runtime/entry_linux_x64.ll").is_file());
    assert!(proj_dir.join("runtime/entry_linux_arm64.ll").is_file());
    assert!(proj_dir.join("runtime/entry_macos_arm64.ll").is_file());
    assert!(proj_dir.join("runtime/entry_win.ll").is_file());

    // Check the default link against each host’s expected system libraries.
    let src = fs::read_to_string(proj_dir.join("src/main.ms")).unwrap();
    let out = compile_to_llvm_ir("src/main.ms", &src);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let bin = proj_dir.join(format!("demo_app_bin{}", std::env::consts::EXE_SUFFIX));
    build_binary_with_lml(out.llvm_ir.as_deref().unwrap(), &bin, "O2", None).unwrap();

    let readobj_bin =
        find_llvm_readobj().expect("llvm-readobj-23 or llvm-readobj-22 should be installed");
    let readobj = Command::new(&readobj_bin)
        .arg("--needed-libs")
        .arg(&bin)
        .output()
        .expect("run llvm-readobj");
    assert!(readobj.status.success());
    let text = String::from_utf8_lossy(&readobj.stdout);
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if cfg!(windows) {
        let lower = text.to_ascii_lowercase();
        assert!(
            text.contains("Format: COFF-"),
            "expected Windows COFF binary, got:\n{}",
            text
        );
        assert!(
            lower.contains("kernel32.dll"),
            "expected KERNEL32.dll import in Windows Zero-CRT PE, got:\n{}",
            text
        );
        for crt in ["ucrtbase", "vcruntime", "msvcrt", "msvcp", "api-ms-win-crt"] {
            assert!(
                !lower.contains(crt),
                "unexpected CRT dependency `{}` in Windows Zero-CRT PE:\n{}",
                crt,
                text
            );
        }
    } else if cfg!(target_os = "macos") {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("libc++") && !lower.contains("libgcc"),
            "unexpected C++/GCC runtime in macOS Zero-CRT binary:\n{}",
            text
        );
    } else {
        assert!(
            compact.contains("NeededLibraries[]"),
            "expected Zero-CRT ELF with empty NeededLibraries, got:\n{}",
            text
        );
    }
    let _ = fs::remove_dir_all(&proj_dir);
}

#[test]
fn run_example_std_demo() {
    let src = fs::read_to_string("examples/std_demo.ms").unwrap();
    let (stdout, _ir) = compile_and_run("examples/std_demo.ms", &src);
    assert_eq!(
        stdout,
        "tags: LLVM | MINST | RUST | ZIG\nutf8: bytes=12, chars=8, valid=true\nhypot=5, path=src/main.ms, stem=main\n"
    );
}

#[test]
fn run_example_tier2_demo() {
    let src = fs::read_to_string("examples/tier2_demo.ms").unwrap();
    let (stdout, _ir) = compile_and_run("examples/tier2_demo.ms", &src);
    assert!(stdout.contains("json: lang=minst, rocket=🚀 (4B/1c)"));
    assert!(stdout.contains(
        "compact: {\"lang\":\"minst\",\"llvm\":23,\"zero_crt\":true,\"tags\":[\"fast\",\"🚀\"]}"
    ));
    assert!(stdout.contains("hash_nonzero=true"));
    assert!(stdout.contains("time: ok"));
}

#[test]
fn run_std_json_roundtrip_and_queries() {
    let src = r#"
use std.json
use std.str

fn main() -> Result<(), str> {
    let raw = "\{\"name\":\"minst\\nlang\",\"ver\":23,\"pi\":3.5,\"ok\":true,\"nil\":null,\"tags\":[\"a\",\"\\uD83D\\uDE00\"],\"nested\":\{\"x\":99\}\}"
    let v = json.parse(raw)?

    // Query nested fields
    match v |> json.get("ver") {
        some(vv) => {
            assert json.as_i64(vv) == some(23)
            assert json.as_f64(vv) == some(23.0)
        }
        none => return err("missing ver")
    }
    match v |> json.get("ok") {
        some(bv) => assert json.as_bool(bv) == some(true)
        none => return err("missing ok")
    }
    match v |> json.get("nil") {
        some(nv) => assert json.is_null(nv)
        none => return err("missing nil")
    }
    match v |> json.get("nested") {
        some(sub) => {
            match sub |> json.get("x") {
                some(xv) => assert json.as_i64(xv) == some(99)
                none => return err("missing x")
            }
        }
        none => return err("missing nested")
    }

    // Round-trip & pretty-print
    let compact = json.stringify(v)
    assert json.is_valid(compact)
    let pretty = json.stringify_pretty(v, 2)
    assert contains(pretty, "\n  \"name\": ")
    assert json.is_valid(pretty)

    // Spec-compliant rejections
    assert !json.is_valid("")
    assert !json.is_valid("\{bad\}")
    assert !json.is_valid("01")
    assert !json.is_valid("[1, 2,]")
    assert !json.is_valid("123 trailing")
    assert json.escape("a\"b\nc") == "\"a\\\"b\\nc\""

    print("json_ok:{compact}")
    return ok(())
}
"#;
    let (stdout, _ir) = compile_and_run("std_json_test.ms", src);
    assert_eq!(
        stdout,
        "json_ok:{\"name\":\"minst\\nlang\",\"ver\":23,\"pi\":3.5,\"ok\":true,\"nil\":null,\"tags\":[\"a\",\"😀\"],\"nested\":{\"x\":99}}\n"
    );
}

#[test]
fn json_transfers_nested_trees_and_serializes_into_one_buffer() {
    let src = r#"
use std.json
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() -> Result<(), str> {
    let compact = "\{\"a\":[1,\{\},[]],\"b\":null\}"
    let duplicate = "\{\"a\":[\"old\"],\"b\":null,\"a\":[1,\{\},[]]\}"
    let v = json.parse(duplicate)?
    assert json.stringify(v) == compact
    assert json.stringify_pretty(v, 0) == "\{\n\"a\": [\n1,\n\{\},\n[]\n],\n\"b\": null\n\}"
    assert json.stringify_pretty(v, 2) == "\{\n  \"a\": [\n    1,\n    \{\},\n    []\n  ],\n  \"b\": null\n\}"
    let nested = str.repeat("[", 62) + compact + str.repeat("]", 62)
    let tree = json.parse(nested)?
    assert json.stringify(tree) == nested
    assert json.parse(json.stringify_pretty(tree, 2)) == ok(tree)
    assert !json.is_valid("[" + nested + "]")
    assert !json.is_valid(nested + "extra")
    assert !json.is_valid("\{\"a\":[1,2],\"b\":[\{\"x\":4\},]\}")
    assert !json.is_valid("\{\"a\":true,\"b\":")
    return ok(())
}
fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("nested_json.ms", src, "");
    let ir = compile_to_llvm_ir("nested_json.ms", src).llvm_ir.unwrap();
    for name in [
        "parse_array",
        "parse_object",
        "parse_value",
        "parse",
        "write_value",
    ] {
        let body = ir_body(&ir, &format!("minst_mod_std.json.{name}"));
        assert!(!body.contains("@__minst_clone_"), "{name} copied a subtree");
        assert!(
            !body.contains("@minst_mod_std.str.join("),
            "{name} joined partial results"
        );
    }
}

#[test]
fn json_decodes_utf8_runs_and_escapes_into_owned_strings() {
    let src = r#"
use std.json
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() -> Result<(), str> {
    let raw = str.repeat("한🙂é", 511)
    let nul = str.from_chars([0 as char])
    let escapes = "\\n\\u0000\\uD83D\\uDE80\\\"\\\\"
    let text = "\n" + nul + "🚀\"\\"
    for prefix in ["", raw] {
        for suffix in ["", raw] {
            let plain = prefix + suffix
            assert json.as_str(json.parse("\"" + plain + "\"")?) == some(plain)
            let input = "\"" + prefix + escapes + suffix + "\\t" + suffix + "\""
            let v = json.parse(input)?
            assert json.as_str(v) == some(prefix + text + suffix + "\t" + suffix)
            assert json.parse(json.stringify(v)) == ok(v)
        }
    }
    for bad in ["\\", "\\x", "\\u12", "\\uD800", "\\uDE00", "\t", nul] {
        assert !json.is_valid("\"" + raw + "\\n" + raw + bad + "\"")
    }
    return ok(())
}
fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("json_strings.ms", src, "");
    let ir = compile_to_llvm_ir("json_strings.ms", src).llvm_ir.unwrap();
    let parse = ir_body(&ir, "minst_mod_std.json.parse_string_raw");
    assert!(parse.contains("@__minst_str_slice("));
    assert!(parse.contains("@__minst_append_bytes("));
    assert!(parse.contains("@__minst_finish_utf8("));
    assert!(!parse.contains("@minst_mod_std.str.from_bytes("));
    assert!(ir_body(&ir, "minst_mod_std.json.encode").contains("@__minst_finish_utf8("));
}

#[test]
fn json_escaping_spans_native_buffers_and_rejects_partial_results() {
    let src = r#"
use std.json
use std.str
extern fn __minst_live_alloc_count() -> i64
fn exercise() -> Result<(), str> {
    let prefix = str.repeat("a", 1048575)
    let value = prefix + "🙂\"\n" + str.from_chars([0 as char]) + prefix
    let escaped = "\"" + prefix + "🙂\\\"\\n\\u0000" + prefix + "\""
    assert json.escape(value) == escaped
    let object = "\{" + escaped + ":" + escaped + "\}"
    let tree = json.parse(object)?
    assert json.stringify(tree) == object
    assert json.escape("") == "\"\""
    return ok(())
}
fn main() -> Result<(), str> {
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}
"#;
    assert_ownership_modes("wide_json.ms", src, "");

    let ir = compile_to_llvm_ir(
        "escape_failure.ms",
        r#"use std.json
fn main() { print(json.escape("hello")) }
"#,
    )
    .llvm_ir
    .unwrap();
    for (function, check) in [
        ("__minst_json_escape_part", "icmp eq i32 %rc, 1"),
        ("__minst_buf_to_str", "icmp eq i32 %ok, 0"),
    ] {
        let body = ir_body(&ir, function);
        assert!(body.contains(check));
        let forced = body.replace(check, &check.replace("eq", "ne"));
        for level in ["O0", "O2"] {
            let run = run_verified_ir(&ir.replace(body, &forced), level);
            assert_eq!(run.status.code(), Some(71), "{function}");
            assert!(run.stdout.is_empty());
        }
    }
}

#[test]
fn text_writes_split_large_lengths_only_at_utf8_boundaries() {
    let src = r#"
use std.io
use std.str
fn main() {
    let text = "a" + str.from_chars([0 as char]) + "🙂한xβ"
    io.write("")
    io.write(text)
    print(text)
    io.ewrite("")
    io.ewrite(text)
    eprint(text)
}
"#;
    for ir in [
        compile_to_llvm_ir("wide_io.ms", src).llvm_ir.unwrap(),
        instrumented("wide_io.ms", src),
    ] {
        // Use five bytes as the ABI limit and mark each native call, so no
        // test needs to allocate gigabytes or rely on a console's decoder.
        let body = ir_body(&ir, "__minst_write");
        let small = body.replace("2147483647", "5").replace(
            "call void %sink(ptr %data, i32 %n)",
            "call void %sink(ptr %data, i32 %n)\n  call void %sink(ptr @.str_nl, i32 1)",
        );
        let ir = ir.replace(body, &small);
        let expected = "a\0\n🙂\n한x\nβ\na\0\n🙂\n한x\nβ\n\n".as_bytes();
        for level in ["O0", "O2"] {
            let run = run_verified_ir(&ir, level);
            assert!(run.status.success(), "{run:?}");
            assert_eq!(run.stdout, expected);
            assert_eq!(run.stderr, expected);
        }
    }
}

#[test]
fn run_std_time_rand_io_fs_list_dir_and_map_ops() {
    use std::io::Write;
    use std::process::Stdio;

    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_tier2_fs_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let dir_s = dir.to_string_lossy().replace('\\', "/");

    let src = format!(
        r#"
use std.io
use std.time
use std.thread
use std.rand
use std.fs
use std.path
use std.list
use std.str

fn main() -> Result<(), str> {{
    // 1. std.time
    let t0 = time.monotonic_ns()
    time.sleep_ms(2)
    let dt = time.elapsed_ms(t0)
    assert dt >= 1.0
    assert thread.cpu_count() >= 1

    // 2. std.rand (PCG32 value-semantics snapshot + MurmurHash64A)
    var rng = rand.Rng.seeded(1337)
    var snap = rng
    let a = rng.next_u32()
    let b = rng.next_below(50)
    let r = rng.next_range(10, 20)
    let f = rng.next_f64()
    assert b < 50
    assert r >= 10 && r < 20
    assert f >= 0.0 && f < 1.0
    assert snap.next_u32() == a
    assert snap.next_below(50) == b
    assert rand.hash_str("minst") == rand.hash_str("minst")
    assert rand.hash_str("minst") != rand.hash_str("other")

    // 3. Map.keys / values / remove
    var m = Map<str, i32>.new()
    m.insert("k1", 10)
    m.insert("k2", 20)
    m.insert("k3", 30)
    assert m.remove("k2")
    assert !m.remove("missing")
    let ks = m.keys()
    let vs = m.values()
    assert len(ks) == 2 && ks[0] == "k1" && ks[1] == "k3"
    assert len(vs) == 2 && vs[0] == 10 && vs[1] == 30

    // 4. fs.write_text + fs.append_text + fs.list_dir
    let root = "{dir_s}"
    let f1 = path.join(root, "alpha.txt")
    let f2 = path.join(root, "beta.txt")
    fs.write_text(f1, "hi ")?
    fs.append_text(f1, "minst")?
    fs.write_text(f2, "ok")?
    assert fs.read_text(f1)? == "hi minst"
    let entries = fs.list_dir(root)? |> list.sort |> str.join(",")
    assert entries == "alpha.txt,beta.txt"

    // 5. std.io stdin reading + stdout writing
    assert io.read_line() == some("")
    match io.read_line() {{
        some(s) => assert len(s) == 2047
        none => return err("missing long line")
    }}
    let l1 = match io.read_line() {{
        some(s) => s
        none => "<eof>"
    }}
    let rest = io.read_all()?
    assert io.read_line() == none
    io.writeln("tier2_ok:{{l1}}|{{rest}}|{{entries}}")
    return ok(())
}}
"#
    );

    let out = compile_to_llvm_ir("tier2_io_test.ms", &src);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let bin = std::env::temp_dir().join(format!(
        "minst_tier2_bin_{}{}",
        pid,
        std::env::consts::EXE_SUFFIX
    ));
    build_binary_with_lml(out.llvm_ir.as_deref().unwrap(), &bin, "O0", None).unwrap();

    let mut child = Command::new(&bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tier2_bin");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("\n{}\r\nfirst-line\r\nremaining-body", "x".repeat(2047)).as_bytes())
        .unwrap();
    let res = child.wait_with_output().expect("wait tier2_bin");
    let _ = fs::remove_file(&bin);
    let _ = fs::remove_dir_all(&dir);
    assert!(
        res.status.success(),
        "tier2_bin failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&res.stdout),
        "tier2_ok:first-line|remaining-body|alpha.txt,beta.txt\n"
    );
}

#[test]
fn builds_cross_target_linux_aarch64_zero_crt() {
    let src = fs::read_to_string("examples/tier2_demo.ms").unwrap();
    let out = compile_to_llvm_ir("examples/tier2_demo.ms", &src);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let ir = out.llvm_ir.as_deref().unwrap();
    let readobj_bin =
        find_llvm_readobj().expect("llvm-readobj-23 or llvm-readobj-22 should be installed");

    if has_lld() {
        let bin = std::env::temp_dir().join(format!("minst_arm64_cross_{}", std::process::id()));
        build_binary_with_lml(ir, &bin, "Oz", Some("linux-aarch64"))
            .expect("cross-compile to linux-aarch64 should succeed");

        let readobj = Command::new(&readobj_bin)
            .args(["--file-headers", "--needed-libs"])
            .arg(&bin)
            .output()
            .expect("run llvm-readobj");
        let _ = fs::remove_file(&bin);
        assert!(readobj.status.success());
        let text = String::from_utf8_lossy(&readobj.stdout);
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            text.contains("EM_AARCH64"),
            "expected EM_AARCH64 cross-compiled ELF, got:\n{}",
            text
        );
        assert!(
            compact.contains("NeededLibraries[]"),
            "expected Zero-CRT ARM64 ELF with empty NeededLibraries, got:\n{}",
            text
        );
    } else {
        // Fallback when ld.lld is not installed on host: verify IR compiles cleanly to an AArch64 ELF object.
        let ll_path =
            std::env::temp_dir().join(format!("minst_arm64_obj_{}.ll", std::process::id()));
        let obj_path =
            std::env::temp_dir().join(format!("minst_arm64_obj_{}.o", std::process::id()));
        fs::write(&ll_path, ir).unwrap();
        let cc = Command::new(find_clang())
            .args([
                "-x",
                "ir",
                "--target=aarch64-unknown-linux-gnu",
                "-Oz",
                "-c",
            ])
            .arg(&ll_path)
            .arg("-o")
            .arg(&obj_path)
            .output()
            .expect("run clang for aarch64 object");
        let _ = fs::remove_file(&ll_path);
        assert!(
            cc.status.success(),
            "clang aarch64 codegen failed: {}",
            String::from_utf8_lossy(&cc.stderr)
        );
        let readobj = Command::new(&readobj_bin)
            .arg("--file-headers")
            .arg(&obj_path)
            .output()
            .expect("run llvm-readobj");
        let _ = fs::remove_file(&obj_path);
        assert!(readobj.status.success());
        let text = String::from_utf8_lossy(&readobj.stdout);
        assert!(
            text.contains("EM_AARCH64"),
            "expected EM_AARCH64 object, got:\n{}",
            text
        );
    }
}

#[test]
fn diagnostics_include_did_you_mean_and_source_snippets() {
    // 1. Typo in `use std.jsn` -> suggests `std.json`
    let d_mod = check_source("typo_mod.ms", "use std.jsn\nfn main() {}\n");
    assert!(
        d_mod
            .iter()
            .any(|d| d.code == "E219" && d.hint.as_deref().is_some_and(|h| h.contains("std.json"))),
        "expected std.json suggestion, got {:?}",
        d_mod
    );

    // 2. Typos in ident, function, module function, struct field, enum variant
    let src = r#"use std.str

type Point {
    x: i32
    y: i32
}

enum State {
    Idle
    Running
}

fn main() {
    let counter = 10
    prnt(countr)
    let s = str.trm(" hi ")
    let p = Point { x: 1, yy: 2 }
    let st = State.Runing()
}
"#;
    let diags = check_source("typo.ms", src);
    assert!(
        diags
            .iter()
            .any(|d| d.hint.as_deref() == Some("did you mean `counter`?"))
    );
    assert!(
        diags
            .iter()
            .any(|d| d.hint.as_deref() == Some("did you mean `print`?"))
    );
    assert!(
        diags
            .iter()
            .any(|d| d.hint.as_deref() == Some("did you mean `str.trim`?"))
    );
    assert!(
        diags
            .iter()
            .any(|d| d.hint.as_deref() == Some("did you mean `y`?"))
    );
    assert!(
        diags
            .iter()
            .any(|d| d.hint.as_deref() == Some("did you mean `State.Running`?"))
    );

    // 3. Source-snippet caret rendering
    let mut sources = std::collections::HashMap::new();
    sources.insert("typo.ms".to_string(), src.to_string());
    let rendered = minst::diagnostic::format_diagnostics_text_with_sources(&diags, &sources);
    assert!(rendered.contains("15 |     prnt(countr)"), "{}", rendered);
    assert!(rendered.contains("^~~~"), "{}", rendered);
}

#[test]
fn lsp_stdio_observes_lifecycle_errors_and_response_boundaries() {
    use std::io::Write;
    use std::process::Stdio;

    fn replay(messages: &[&str]) -> (i32, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_minst"))
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for body in messages {
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
        drop(input);
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    }

    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
    let open = r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///ignored.ms","text":"fn broken("}}}"#;
    let hover = r#"{"jsonrpc":"2.0","id":"호버","method":"textDocument/hover","params":{}}"#;
    let shutdown = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    let (code, out) = replay(&[
        open,
        hover,
        init,
        init,
        "{",
        hover,
        r#"{"jsonrpc":"2.0","id":3,"method":"unknown"}"#,
        r#"{"jsonrpc":"2.0","method":"unknown"}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":null}"#,
        r#"{"jsonrpc":"2.0","id":5,"error":{"code":1,"message":"ignore"}}"#,
        shutdown,
        open,
        hover,
        exit,
    ]);
    assert_eq!(code, 0);
    let replies: Vec<_> = out
        .split("Content-Length: ")
        .skip(1)
        .map(|frame| {
            let (size, body) = frame.split_once("\r\n\r\n").unwrap();
            assert_eq!(size.parse::<usize>().unwrap(), body.len());
            body
        })
        .collect();
    assert_eq!(replies.len(), 8, "{out}");
    for (n, id, code) in [
        (0, r#""호버""#, -32002),
        (2, "1", -32600),
        (3, "null", -32700),
        (4, r#""호버""#, -32602),
        (5, "3", -32601),
        (7, r#""호버""#, -32600),
    ] {
        assert!(
            replies[n].contains(&format!(r#""id":{id},"error":{{"code":{code},"#)),
            "{out}"
        );
        assert!(!replies[n].contains("\"result\""));
    }
    assert!(replies[1].contains("\"capabilities\""));
    assert!(replies[6].contains(r#""id":2,"result":null"#));
    assert_eq!(replay(&[init, exit]).0, 1);
}

#[test]
fn lsp_server_handles_diagnostics_hover_completion_definition_symbols() {
    use std::io::Cursor;

    fn frame(body: &str) -> String {
        format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
    }

    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("minst_lsp_test_{}", pid));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let helper_path = dir.join("helper.ms");
    fs::write(
        &helper_path,
        "pub fn double(n: i32) -> i32 {\n    return n * 2\n}\n",
    )
    .unwrap();
    let main_path = dir.join("main.ms");
    let main_uri = {
        let slash = main_path.to_string_lossy().replace('\\', "/");
        if slash.starts_with('/') {
            format!("file://{}", slash)
        } else {
            // Exercise VS Code's percent-encoded drive colon form (`file:///c%3A/...`) on Windows too.
            let encoded = if slash.len() >= 2 && slash.as_bytes()[1] == b':' {
                format!("{}%3A{}", &slash[..1], &slash[2..])
            } else {
                slash
            };
            format!("file:///{}", encoded)
        }
    };
    let main_uri_json = minst::diagnostic::json_escape(&main_uri);

    let buggy_src = "use std.str\nuse helper\nfn main() {\n    prnt(1)\n}\n";
    let clean_src = "use std.str\nuse std.json\nuse helper\n\ntype Box<T> {\n    val: T\n}\n\nfn greet(name: str) -> str {\n    return str.trim(name)\n}\n\nfn main() {\n    let s = greet(\"hi\")\n    let d = helper.double(2)\n    let _ = json.\n}\n\ntest \"box test\" {\n    let b = Box<i32> { val: 1 }\n    assert b.val == 1\n}\n";

    let mut input = String::new();
    input.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    ));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{},"languageId":"minst","version":1,"text":{}}}}}}}"#,
        main_uri_json,
        minst::diagnostic::json_escape(buggy_src)
    )));
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":{},"version":2}},"contentChanges":[{{"text":{}}}]}}}}"#,
        main_uri_json,
        minst::diagnostic::json_escape(clean_src)
    )));
    // Hover over `str.trim` on line 9 (0-based), col 16
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{{"textDocument":{{"uri":{}}},"position":{{"line":9,"character":16}}}}}}"#,
        main_uri_json
    )));
    // Hover over generic `Box` on line 19 (0-based), col 13
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":7,"method":"textDocument/hover","params":{{"textDocument":{{"uri":{}}},"position":{{"line":19,"character":13}}}}}}"#,
        main_uri_json
    )));
    // Completion after `json.` on line 15 (0-based), col 17
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{{"textDocument":{{"uri":{}}},"position":{{"line":15,"character":17}}}}}}"#,
        main_uri_json
    )));
    // Completion after `use std.` on line 0, col 8
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":8,"method":"textDocument/completion","params":{{"textDocument":{{"uri":{}}},"position":{{"line":0,"character":8}}}}}}"#,
        main_uri_json
    )));
    // Definition of `helper.double` on line 14 (0-based), col 20
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":4,"method":"textDocument/definition","params":{{"textDocument":{{"uri":{}}},"position":{{"line":14,"character":20}}}}}}"#,
        main_uri_json
    )));
    // Document symbols
    input.push_str(&frame(&format!(
        r#"{{"jsonrpc":"2.0","id":5,"method":"textDocument/documentSymbol","params":{{"textDocument":{{"uri":{}}}}}}}"#,
        main_uri_json
    )));
    input.push_str(&frame(
        r#"{"jsonrpc":"2.0","id":6,"method":"shutdown","params":null}"#,
    ));
    input.push_str(&frame(r#"{"jsonrpc":"2.0","method":"exit","params":null}"#));

    let mut reader = Cursor::new(input.into_bytes());
    let mut out_bytes = Vec::new();
    minst::lsp::run_server(&mut reader, &mut out_bytes).expect("lsp server run");
    let _ = fs::remove_dir_all(&dir);

    let out = String::from_utf8(out_bytes).unwrap();
    // 1. Initialize response with capabilities
    assert!(
        out.contains("\"minst-lsp\""),
        "missing serverInfo:\n{}",
        out
    );
    assert!(out.contains("\"hoverProvider\":true"));
    // 2. Live diagnostic on didOpen (`prnt` -> E206 + hint `print`)
    assert!(
        out.contains("\"code\":\"E206\""),
        "missing E206 diag:\n{}",
        out
    );
    assert!(
        out.contains("did you mean `print`?"),
        "missing hint:\n{}",
        out
    );
    // 3. Hover on `str.trim` and generic `Box<T>` returns exact signatures
    assert!(
        out.contains("pub fn trim(s: str) -> str"),
        "missing hover signature:\n{}",
        out
    );
    assert!(
        out.contains("type Box<T> {"),
        "missing generic Box<T> hover:\n{}",
        out
    );
    // 4. Completion on `json.` and `use std.` includes Tier 3 modules
    assert!(out.contains("\"label\":\"stringify_pretty\""), "{}", out);
    assert!(out.contains("\"label\":\"parse\""), "{}", out);
    assert!(out.contains("\"label\":\"compress\""), "{}", out);
    assert!(out.contains("\"label\":\"cli\""), "{}", out);
    assert!(out.contains("\"label\":\"net\""), "{}", out);
    // 5. Cross-file definition jump into helper.ms (valid RFC 8089 file:// URI, no verbatim prefix or backslashes)
    assert!(
        out.contains("helper.ms"),
        "missing helper.ms definition:\n{}",
        out
    );
    assert!(
        !out.contains(r"\\?\") && !out.contains("file:///\\\\"),
        "definition URI must not contain Windows verbatim prefix:\n{}",
        out
    );
    // 6. Document symbols include `Box`, `greet`, `test "box test"`
    assert!(out.contains("\"name\":\"Box\""), "{}", out);
    assert!(out.contains("\"name\":\"greet\""), "{}", out);
    assert!(out.contains("test \\\"box test\\\""), "{}", out);
}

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

    // Exercise the final, non-doubling allocation and one byte over the
    // limit without reserving hundreds of MiB on each CI worker.
    let fixture = r#"
use std.compress as c
use std.str
fn main()->Result<(),str> {
    let data = str.to_bytes(str.repeat("a", 1000))
    let larger = str.to_bytes(str.repeat("b", 1001))
    assert c.inflate(c.deflate(data)?)? == data
    assert c.zlib_decompress(c.zlib_compress(data)?)? == data
    assert c.inflate(c.deflate(larger)?) == err("decompression failed")
    assert c.zlib_decompress(c.zlib_compress(larger)?) == err("decompression failed")
    return ok(())
}
"#;
    let ir = instrumented("inflate_cap.ms", fixture);
    let capped = ir.replace("i64 268435456", "i64 1000");
    assert!(ir != capped);
    for level in ["O0", "O2"] {
        let out = run_verified_ir(&capped, level);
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
    let (stdout, _) = compile_and_run("extensions.ms", include_str!("../examples/extensions.ms"));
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

fn expect_syntax_diagnostic(code: &str, source: &str) {
    let diagnostics = check_source("review.ms", source);
    assert!(
        diagnostics.iter().any(|d| d.code == code),
        "expected {code}: {source}\n{diagnostics:?}"
    );
    assert!(compile_to_llvm_ir("review.ms", source).llvm_ir.is_none());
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
    let (stdout, ir) = compile_and_run("syntax.ms", include_str!("../examples/syntax.ms"));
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

#[test]
fn optional_fallback_and_refutable_let_are_lazy_and_scoped() {
    let source = r#"
use std.list
extern fn __minst_live_alloc_count() -> i64
enum Message { Text(str), Empty }
fn bump(mut n: i32) -> str {
    n += 1
    return "fallback {n}"
}
fn describe(m: Message) -> str {
    let Message.Text(s) = m else { return "empty" }
    return s
}
fn nested(x: i32??) -> i32? { return some((x?)?) }
fn test_parse(input: str) -> str {
    let ok(n) = parse<i32>(input) else { return "bad" }
    return "parsed {n}"
}
fn run() {
    var n = 0
    var a = some("hit {1}")
    let b: str? = none
    assert a ?? bump(mut n) == "hit 1"
    assert n == 0
    assert b ?? b ?? bump(mut n) == "fallback 1"
    assert n == 1
    let some(x) = a else { return }
    a = none
    assert x == "hit 1"
    let text = ["item {n}"] |> list.first ?? "empty"
    assert text == "item 1"
    assert describe(Message.Text("item {n}")) == "item 1"
    assert describe(Message.Empty) == "empty"
    assert test_parse("7") == "parsed 7" && test_parse("xx") == "bad"
    var total = 0
    for word in ["1", "skip", "2"] {
        let ok(v) = parse<i32>(word) else { continue }
        total += v
    }
    assert total == 3
    loop {
        let some(value) = a else { break }
        assert false
    }
    let opt: i32?? = some(some(5))
    let some(some(inner)) = opt else { return }
    assert inner == 5 && nested(opt) == some(5)
}
fn main() {
    let n = __minst_live_alloc_count()
    for i in 0..20 { run() }
    assert n == __minst_live_alloc_count()
}
"#;
    compile_and_run("optional.ms", source);
    for line in [
        "let some(x) = some(1) else { print(1) }",
        "let ok(x) = some(1) else { return }",
        "let n = some(3) ?? false",
        "let n = 2 ?? 3",
        "let n = parse<i32>(\"1\") ?? 0",
    ] {
        let errors = check_source("bad.ms", &format!("fn main() {{ {line} }}"));
        assert!(
            errors.iter().any(|d| d.code == "E207"),
            "{line}: {errors:?}"
        );
    }
}

#[test]
fn moves_follow_break_continue_zero_iteration_and_return_paths() {
    let pre = "fn use_it(take x: [i32]) -> bool { return true }\nfn main() {\nvar xs = [1]\nlet flag = true\n";
    for body in [
        "loop { if flag { use_it(take xs)\nbreak }\nbreak }",
        "while flag { use_it(take xs)\ncontinue }",
        "while use_it(take xs) { continue }",
        "for i in 0..2 { let some(n) = some(i) else { use_it(take xs)\nbreak } }",
        "use_it(take xs)\nfor _ in 0..0 { xs = [1] }",
        "loop { loop { use_it(take xs)\nbreak }\nbreak }",
        "let maybe = some(true)\nlet v = maybe ?? use_it(take xs)",
    ] {
        let errors = check_source("bad_moves.ms", &format!("{pre}{body}\nprint(len(xs))\n}}"));
        assert!(
            errors.iter().any(|d| d.code == "E215"),
            "{body}: {errors:?}"
        );
    }
    for body in [
        "use_it(take xs)\nloop { xs = [1]\nbreak }",
        "for i in 0..1 { use_it(take xs)\nxs = [1]\ncontinue }",
        "for i in 0..1 { if !flag { use_it(take xs)\nreturn } }",
        "if flag { use_it(take xs)\nxs = [1] } else { xs = [2] }",
    ] {
        compile_and_run(
            "good_moves.ms",
            &format!("{pre}{body}\nassert len(xs) == 1\n}}"),
        );
    }
}

#[test]
fn loop_exits_inside_expressions_reach_the_correct_target() {
    let exit = "match flag {true => break, false => 1}";
    for body in [
        format!("let n = {exit}"),
        format!("return {exit}"),
        format!("print({exit})"),
        format!("print(\"{{{exit}}}\")"),
        format!("for i in [1, {exit}] {{}}"),
        "while match flag {true => break, false => false} { break }".into(),
        "if flag && match flag {true => break, false => true} {return 8}".into(),
        "let n = maybe ?? match flag {true => break, false => 1}".into(),
    ] {
        for head in ["loop", "while true"] {
            assert_rejected(
                &format!("fn bad(flag:bool, maybe:i32?)->i32 {{ {head} {{ {body} }} }}"),
                "E221",
            );
        }
    }
    assert_rejected(
        &format!(
            "fn bad(flag:bool, maybe:i32?) {{ let some(n) = maybe else {{loop {{let x={exit}}}}} }}"
        ),
        "E207",
    );
    for body in [
        "let n = match flag {true => continue, false => 1}",
        "for i in [match flag {true => continue, false => 1}] {}",
    ] {
        assert_rejected(
            &format!(
                "fn test_it(take xs:[i32])->bool {{return true}}\nfn bad(flag:bool) {{let xs=[1]\nwhile test_it(take xs) {{ {body}\nreturn }} }}"
            ),
            "E215",
        );
    }
    assert_ownership_modes(
        "expression_exits.ms",
        r#"
extern fn __minst_live_alloc_count() -> i64
type Resource : Drop {
    id: i32
    fn drop(mut self) { print(self.id) }
}

fn pair(take r: Resource, n: i32) -> i32 { return n }

fn branch(flag: bool) -> i32 {
    loop {
        return pair(Resource { id: 7 }, match flag { true => break, false => 9 })
    }
    return 4
}

fn nested(flag: bool) -> i32 {
    loop {
        while match flag { true => break, false => false } { break }
        return 6
    }
    return 3
}

fn once(take input: [i32]) -> bool { return len(input) > 0 }

fn stop() {
    let xs = [1]
    while once(take xs) {
        for n in 0..2 { continue }
        return
    }
}

fn all_return(flag: bool) -> i32 {
    let ignored: i32 = match flag { true => return 1, false => return 2 }
}

fn forever() -> i32 {
    loop {
        loop { break }
        return 8
        break
    }
}

fn main() {
    assert branch(true) == 4
    assert branch(false) == 9
    assert nested(true) == 3
    assert nested(false) == 6
    stop()
    assert all_return(true) == 1
    assert all_return(false) == 2
    assert forever() == 8
    assert __minst_live_alloc_count() == 0
}
"#,
        "7\n7\n",
    );
}

#[test]
fn moves_join_only_reachable_operands_and_allow_empty_collections() {
    let reset = "match flag { true=>{xs=[2]}, false=>{xs=[3]} }";
    for body in [
        format!("flag && yes({reset})"),
        format!("flag || yes({reset})"),
        format!("maybe ?? yes({reset})"),
        format!("q?.check({reset})"),
        "map(empty, (i)=>{xs=[i]\nreturn i})".into(),
        "filter(empty, (i)=>{xs=[i]\nreturn true})".into(),
        "fold(empty, 0, (a,i)=>{xs=[i]\nreturn a})".into(),
        "any(empty, (i)=>{xs=[i]\nreturn true})".into(),
    ] {
        let source = format!(
            r#"fn consume(take xs:[i32]) {{}}
fn yes(n:())->bool {{return true}}
type Q {{ fn check(self,n:())->bool {{return true}} }}
fn bad(flag:bool, empty:[i32], maybe:bool?, q:Q?) {{
    var xs = [1]
    consume(take xs)
    let y = {body}
    print(xs)
}}"#
        );
        assert_rejected(&source, "E215");
    }
    assert_ownership_modes(
        "reachable_operands.ms",
        r#"
extern fn __minst_live_alloc_count() -> i64
fn called(take xs: [i32]) -> bool { return len(xs) > 0 }
fn yes(n: ()) -> bool { return true }
fn probe(flag: bool) {
    let xs = [1, 2]
    let n = match flag {
        true => match called(take xs) { true => return, false => return }
        false => 9
    }
    assert n == 9
    assert xs == [1, 2]
}

type Q {
    fn check(self, n: ()) -> bool { return true }
}

fn action(flag: bool) {
    var xs = [1]
    assert called(take xs)
    let q = tap(7, (i) => { xs = [i] })
    assert xs == [7] && q == 7
    tap(1, (i) => { assert called(take xs) })
    ((n: i32) => { xs = [n] })(3)
    assert xs == [3]
    assert true || called(take xs)
    assert !(false && called(take xs))
    assert some(true) ?? called(take xs)
    assert called(take xs)
    assert none ?? yes(match flag { true => { xs = [8] }, false => { xs = [9] } })
    assert called(take xs)
    assert some(Q {})?.check(match flag { true => { xs = [6] }, false => { xs = [5] } }) ?? false
    assert called(take xs)
    let y = tap(1, (i) => {
            if flag {
                xs = [4]
                return
            }
            xs = [7]
            return
        })
    assert xs[0] == if flag { 4 } else { 7 }
}

fn main() {
    probe(true)
    probe(false)
    action(true)
    action(false)
    assert __minst_live_alloc_count() == 0
}
"#,
        "",
    );
}

#[test]
fn dead_jumps_do_not_move_live_owners_out_of_loops_and_callbacks() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
fn consume(take xs: [i32]) {}
fn probe(flag: bool) {
    let xs = [4]
    loop {
        let a = false && match flag {
            true => {
                consume(take xs)
                break
            }
            false => false
        }
        let b = true || match flag {
            true => {
                consume(take xs)
                continue
            }
            false => false
        }
        if flag { break } else { break }
        consume(take xs)
        break
    }
    tap(1, (i) => {
        let c = some(true) ?? match flag {
            true => {
                consume(take xs)
                return
            }
            false => false
        }
        return
        consume(take xs)
        return
    })
    let out = map([1, 2], (i) => {
        let d = true || match flag {
            true => {
                consume(take xs)
                return false
            }
            false => false
        }
        return d
    })
    assert out == [true, true] && xs == [4]
}
fn main() {
    probe(true)
    probe(false)
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("dead_jumps.ms", src, "");
    for (constant, conditional) in [
        ("false &&", "flag &&"),
        ("b = true ||", "b = flag ||"),
        ("some(true) ??", "get([true], 0) ??"),
        ("d = true ||", "d = flag ||"),
    ] {
        assert_rejected(&src.replace(constant, conditional), "E215");
    }
    assert_rejected("fn main() { let x = false && 42 }", "E207");
}

#[test]
fn workers_share_reads_not_mutable_captures() {
    for body in [
        "total += 1",
        "xs.push(1)",
        "xs[0] = 42",
        "xs = [9]",
        "clear(mut xs)",
        "consume(take xs)",
        "print(resource.id)",
    ] {
        let source = format!(
            r#"use std.thread
type Resource : Drop {{ id: i32
    fn drop(mut self) {{}}
}}
fn clear(mut xs: [i32]) {{ xs.clear() }}
fn consume(take xs: [i32]) {{}}
fn main() {{
    var total = 0
    var xs = [1]
    let resource = Resource {{ id: 1 }}
    thread.parallel_for(0, 8, 1, (i) => {{ {body} }})
}}"#
        );
        let out = compile_to_llvm_ir("worker.ms", &source);
        assert!(
            out.llvm_ir.is_none() && out.diagnostics.iter().any(|d| d.code == "E214"),
            "{body}: {:?}",
            out.diagnostics
        );
    }
    let src = r#"
use std.thread as t
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let n = t.AtomicI64.new(0)
    var values = [1, 2, 3, 4]
    for run in 0..20 {
        t.parallel_for_2d(0, 0, 4, 32, (x, y) => {
            var local = [values[x]]
            local.push(1)
            n.fetch_add(local[0] as i64)
        })
    }
    values.clear()
    assert n.load() == 6400
}
fn main() {
    t.init_pool(4)
    let count = __minst_live_alloc_count()
    exercise()
    t.shutdown_pool()
    assert __minst_live_alloc_count() == count
}
"#;
    compile_and_run("worker_stress.ms", src);
}

#[test]
fn nested_resource_storage_consumes_once_and_copies_keep_independent_storage() {
    let declarations = r#"
extern fn __minst_live_alloc_count() -> i64
type G : Drop {
    id: i32
    name: str
    fn drop(mut self) { print(self.id) }
}
type Box<T> { inner: T }
enum E { Wrap(G), Empty }
fn make(id: i32) -> G { return G { id, name: "name {id}" } }
fn consume(take g: G) { assert !is_empty(g.name) }
fn fail() -> Result<i32, str> { return err("bad {0}") }
fn attempt() -> Result<i32, str> {
    let temp = make(9)
    let n = fail()?
    return ok(n)
}
"#;
    let valid = r#"
fn exercise() {
    var groups: [[G]] = []
    let a = make(1)
    groups.push([a])
    let some(row) = groups.pop() else { return }
    assert row[0].id == 1
    groups.clear()
    var m = Map<str, G>.new()
    let g = make(2)
    m.insert("key", g)
    m.insert("key", make(3))
    m.remove("key")
    let b = make(4)
    let boxed = Box<G> { inner: b }
    let c = make(5)
    let tagged = E.Wrap(c)
    let d = make(6)
    let opt = some(d)
    var e = make(7)
    e = make(8)
    match attempt() {
        ok(_) => assert false
        err(_) => {}
    }
    let some(last) = some(make(10)) else { return }
    consume(take last)
    var rows = [["hello {1}"], ["world {2}"]]
    let copy = rows[0]
    rows[0] = ["ok"]
    let popped = rows.pop()
    rows.clear()
    assert copy[0] == "hello 1"
    assert popped == some(["world 2"])
}
fn main() {
    let count = __minst_live_alloc_count()
    exercise()
    assert count == __minst_live_alloc_count()
}
"#;
    let (stdout, _) = compile_and_run("nested_drop.ms", &format!("{declarations}{valid}"));
    let mut ids: Vec<i32> = stdout.lines().map(|x| x.parse().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, (1..=10).collect::<Vec<_>>());
    for line in [
        "let b = some(a)",
        "let b = [a]",
        "let b = E.Wrap(a)",
        "let b = Box<G> { inner: a }",
        "var b: [G] = []\nb.push(a)",
        "var m = Map<str, G>.new()\nm.insert(\"key\", a)",
        "var b = make(2)\nb = a",
    ] {
        let src = format!("{declarations}\nfn main() {{\nlet a = make(1)\n{line}\nprint(a.id)\n}}");
        assert!(
            check_source("bad_store.ms", &src)
                .iter()
                .any(|d| d.code == "E215"),
            "{line}"
        );
    }
}

fn run_verified_ir(ir: &str, level: &str) -> std::process::Output {
    with_verified_binary(ir, level, |bin| Command::new(bin).output().unwrap())
}

fn with_verified_binary<T>(ir: &str, level: &str, run: impl FnOnce(&std::path::Path) -> T) -> T {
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

#[test]
fn read_line_strips_only_lf_and_crlf_and_keeps_the_buffered_tail() {
    use std::io::Write;
    use std::process::Stdio;
    let source = r##"
use std.io
fn main() -> Result<(), str> {
    let first = io.read_line() ?? "EOF"
    let rest = io.read_all()?
    assert io.read_line() == none
    io.write(first)
    io.write("#")
    io.write(rest)
    return ok(())
}
"##;
    let plain = compile_to_llvm_ir("end.ms", source).llvm_ir.unwrap();
    let checked = instrumented("end.ms", source);
    for ir in [&plain, &checked] {
        for level in ["O0", "O2"] {
            with_verified_binary(ir, level, |bin| {
                let boundary = "x".repeat(4095);
                for (input, expected) in [
                    ("", "EOF#"),
                    ("\n", "#"),
                    ("\r", "\r#"),
                    ("a\0\r", "a\0\r#"),
                    ("한\r\r\ntail\r", "한\r#tail\r"),
                    (&format!("{boundary}\r"), &format!("{boundary}\r#")),
                    (&format!("{boundary}\r\nx"), &format!("{boundary}#x")),
                ] {
                    let mut child = Command::new(bin)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                        .unwrap();
                    child
                        .stdin
                        .take()
                        .unwrap()
                        .write_all(input.as_bytes())
                        .unwrap();
                    let out = child.wait_with_output().unwrap();
                    assert!(out.status.success(), "{out:?}");
                    assert_eq!(out.stdout, expected.as_bytes());
                }
            });
        }
    }
}

#[test]
fn allocation_arithmetic_and_injected_failures_exit_before_access() {
    let ir = compile_to_llvm_ir("fail.ms", "fn main() { var xs = [1]\nxs.push(2) }")
        .llvm_ir
        .unwrap();
    let entry = "define dso_local i32 @minst_main() nounwind {\nentry:";
    for (needle, substitute) in [
        (
            "%p = call ptr @lml_alloc(i64 %n)",
            "%p = inttoptr i64 0 to ptr".to_owned(),
        ),
        (
            "%p = call ptr @lml_realloc(ptr %old, i64 %size)",
            "%p = inttoptr i64 0 to ptr".to_owned(),
        ),
        (
            entry,
            format!(
                "{entry}\n  %over = call i64 @__minst_size_mul(i64 4611686018427387904, i64 4)"
            ),
        ),
        (
            entry,
            format!(
                "{entry}\n  %over = call i64 @__minst_size_add(i64 9223372036854775807, i64 1)"
            ),
        ),
    ] {
        assert!(ir.contains(needle));
        let run = run_verified_ir(&ir.replacen(needle, &substitute, 1), "O2");
        assert_eq!(run.status.code(), Some(71), "{substitute}");
    }
}

#[test]
fn optimized_builds_agree_on_ownership_and_failure_paths() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
type Guard : Drop {
    id: i32
    fn drop(mut self) { print("drop {self.id}") }
}
fn evaluate(take g: Guard, input: [str]) -> Result<i32, str> {
    let values = input |> try_map(parse<i32>)?
    var data = Map<str, [i32]>.new()
    data.insert("group {g.id}", values)
    var total = 0
    for k, xs in data {
        for i, n in xs {
            assert n == xs[i]
            total += n
        }
    }
    return ok(total)
}
fn main() {
    let count = __minst_live_alloc_count()
    let a = Guard { id: 1 }
    let b = Guard { id: 2 }
    assert evaluate(take a, ["10", "20"]) == ok(30)
    match evaluate(take b, ["10", "bad"]) {
        ok(_) => assert false
        err(_) => print("error")
    }
    assert count == __minst_live_alloc_count()
}
"#;
    let ir = compile_to_llvm_ir("optimized.ms", src).llvm_ir.unwrap();
    for level in ["O0", "O1", "O2", "O3", "Oz"] {
        let out = run_verified_ir(&ir, level);
        assert!(out.status.success(), "{level}: {out:?}");
        assert_eq!(out.stdout, b"drop 1\ndrop 2\nerror\n", "{level}");
    }
}

#[test]
fn audio_retains_a_snapshot_until_stop_and_cleans_failed_start() {
    let src = r#"
use std.audio
extern fn __minst_live_alloc_count() -> i64
fn run() {
    var samples: [i16] = [314, 15]
    match audio.Playback.loop_pcm(samples, 1, 1) {
        ok(_) => assert false
        err(_) => {}
    }
    let ok(playback) = audio.Playback.loop_pcm(samples, 48000, 1) else {
        assert false
        return
    }
    samples[0] = 0
    samples.clear()
}
fn main() {
    let baseline = __minst_live_alloc_count()
    run()
    assert __minst_live_alloc_count() == baseline
}
"#;
    // Simulate a backend retaining a callback and invoking it only during stop,
    // after the caller changed and released the input. No device is touched.
    let ir = compile_to_llvm_ir("mock_audio.ms", src)
        .llvm_ir
        .unwrap()
        .replace("@lml_audio_start(", "@test_audio_start(")
        .replace("@lml_audio_stop(", "@test_audio_stop(")
        .replace(
            "declare ptr @test_audio_start(ptr, ptr, i32, i32) nounwind",
            r#"
@test_cb = internal global ptr null
define internal ptr @test_audio_start(ptr %cb, ptr %ctx, i32 %rate, i32 %ch) nounwind {
entry:
  store ptr %cb, ptr @test_cb
  %bad = icmp eq i32 %rate, 1
  %device = select i1 %bad, ptr null, ptr %ctx
  ret ptr %device
}"#,
        )
        .replace(
            "declare void @test_audio_stop(ptr) nounwind",
            r#"
define internal void @test_audio_stop(ptr %ctx) nounwind {
entry:
  %sample = alloca i16
  %cb = load ptr, ptr @test_cb
  call void %cb(ptr %ctx, ptr %sample, i32 1, i32 48000, i32 1)
  %v = load i16, ptr %sample
  %ok = icmp eq i16 %v, 314
  br i1 %ok, label %done, label %fail
fail:
  call void @lml_exit(i32 70)
  unreachable
done:
  ret void
}"#,
        );
    assert!(ir.contains("define internal void @test_audio_stop"));
    let out = run_verified_ir(&ir, "O2");
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn last_uses_map_reuse_and_internal_views_preserve_observable_values() {
    let source = r#"
use std.str
extern fn __minst_live_alloc_count() -> i64
fn last_use() -> [i32] {
    let source = [1, 2, 3]
    var target = source
    target.push(4)
    return target
}
fn preserve(flag: bool) -> [i32] {
    let source = [1, 2, 3]
    var target = source
    target.clear()
    if flag { return source }
    return target
}
fn fused() -> [i32] {
    return [1, 2, 3] |> map((x) => x + 1) |> map((y) => y * 2)
}
fn parsed(s: str) -> Result<i64, str> {
    return parse<i64>(str.slice(s, 1, 3) ?? "")
}
fn owned(s: str) -> str { return str.slice(s, 1, 3) ?? "" }
fn exercise() {
    assert last_use() == [1, 2, 3, 4]
    assert preserve(true) == [1, 2, 3]
    assert is_empty(preserve(false))
    let count = __minst_live_alloc_count()
    let values = fused()
    assert __minst_live_alloc_count() == count + 1
    assert values == [4, 6, 8]
    var changed = values |> map((x) => x * 2)
    changed[0] = 0
    assert values[0] == 4
    let wide = [1, 2] |> map((x) => x as i64)
    assert wide[1] == 2
    let views = ["a {1}", "b {2}"] |> map((s) => s)
    assert views[0] == "a 1"
    var calls = 0
    let eager = [1, 2] |> map((x) => {
        calls += 1
        return x
    }) |> map((n) => {
        assert calls == 2
        return n + 1
    })
    assert eager[1] == 3
    let src = "x{42}9"
    assert parsed(src) == ok(42)
    assert owned(src) == "42"
    assert parse<f64>(str.slice("x1.29", 1, 4) ?? "") == ok(1.2)
    match parsed("") { ok(_) => assert false
        err(_) => {} }
    match parse<i64>(str.slice(src, 3, 1) ?? "") { ok(_) => assert false
        err(_) => {} }
}
fn main() {
    let count = __minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count() == count
}
"#;
    let (_, ir) = compile_and_run("optimizations.ms", source);
    let body = |name: &str| ir_body(&ir, &format!("minst_fn_{name}"));
    assert!(!body("last_use").contains("@__minst_clone_"));
    assert!(body("preserve").contains("@__minst_clone_"));
    assert_eq!(
        body("fused")
            .lines()
            .filter(|l| l.starts_with("map.cond."))
            .count(),
        1
    );
    assert!(!body("fused").contains("@__minst_realloc"));
    assert!(body("parsed").contains("@__minst_byte_view("));
    assert!(!body("owned").contains("@__minst_byte_view("));
}

#[test]
fn exact_map_output_owns_each_result_across_callback_returns_and_growth() {
    assert_ownership_modes(
        "map_owners.ms",
        r#"
extern fn __minst_live_alloc_count() -> i64
type Token : Drop {
    text: str
    fn drop(mut self) { print(self.text) }
}
fn labels(xs: [i32?]) -> [Token?] {
    return map(xs, (x) => some(Token { text: "v{x?}" }))
}
fn exercise() {
    let empty: [i32?] = []
    assert is_empty(labels(empty))
    let xs = [some(1), none, some(3)]
    var ys = labels(xs)
    assert len(ys) == 3
    assert xs[2] == some(3)
    ys.push(some(Token { text: "v{4}" }))
    ys.clear()
    let narrow: [i16?] = map([1, 2, 3, 4, 5], (i) => some(i as i16))
    assert narrow[4] == some(5)
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert before == __minst_live_alloc_count()
}
"#,
        "v1\nv3\nv4\n",
    );
}

#[test]
fn diverging_operands_preserve_ssa_and_skip_later_effects() {
    assert_ownership_modes(
        "exits.ms",
        r#"extern fn __minst_live_alloc_count()->i64
type Guard:Drop { tag:i32
    fn drop(mut self) { print(self.tag) }
}
fn unexpected()->i32 { assert false
    return 0 }
fn sink<T>(v:T, n:i32) { assert false }
fn leave(flag:bool) {
    let g=Guard{tag:1}
    sink<[str]>(match flag {true=>{return},false=>{return}}, if flag {unexpected()} else {0})
}
fn exercise() {
    leave(true)
    for i in 0..3 {
        let g=Guard{tag:i+2}
        sink<Result<str?,i32>>(ok(some("x"+"y"+(match i {0=>{continue},_=>{break}}))), if true {unexpected()} else {0})
    }
    let values = [0,1] |> map((n)=>{
        sink<f32>(0.5+(match n {0=>{return 10},_=>{return 20}}), if true {unexpected()} else {0})
    })
    assert values==[10,20]
}
fn main() {
    let live=__minst_live_alloc_count()
    exercise()
    assert __minst_live_alloc_count()==live
}"#,
        "1\n2\n3\n",
    );
}

#[test]
fn fused_slice_parse_keeps_its_source_until_the_last_bound() {
    assert_ownership_modes(
        "slice_lifetime.ms",
        r#"use std.str
extern fn __minst_live_alloc_count()->i64
type Owner:Drop { text:str
    fn drop(mut self) { print("drop") }
}
fn first()->usize { print("index")
    return 0 }
fn integer(i:usize?)->i64? {
    let offsets:[usize]=[0,2]
    let ok(n)=parse<i64>(str.slice("1{2}",offsets[i?],offsets[1]) ?? "") else {return none}
    return some(n)
}
fn decimal(i:usize?)->f64? {
    let offsets:[usize]=[0,2]
    let ok(n)=parse<f64>(str.slice(Owner{text:"1{2}"}.text,offsets[first()],offsets[i?]) ?? "") else {return none}
    return some(n)
}
fn main(){
    let live=__minst_live_alloc_count()
    assert integer(none)==none
    assert integer(some(0))==some(12)
    assert decimal(none)==none
    assert decimal(some(1))==some(12.0)
    assert __minst_live_alloc_count()==live
}"#,
        "index\ndrop\nindex\ndrop\n",
    );
}

#[test]
fn callback_holes_debug_labels_record_updates_and_checked_zip() {
    let source = r#"
use std.str
use std.list

extern fn __minst_live_alloc_count() -> i64

type Row {
    name: str
    values: [str]
    n: i32
}

type Config<T> {
    value: T
    index: usize
}

fn add(x: i32, y: i32) -> i32 { return x + y }

fn next(mut n: i32) -> i32 {
    n += 1
    return n
}

fn make(mut calls: i32) -> Row {
    let n = next(mut calls)
    return Row { name: "row {n}", values: ["first {n}"], n }
}

fn update(row: Row) -> Result<Row, str> {
    return ok(Row { ..row, name: "new {1}", n: parse<i32>("bad")? })
}

fn run() {
    var calls = 0
    let row = make(mut calls)
    var other = Row { ..row, name: "updated {calls}" }
    other.values.clear()
    assert len(row.values) == 1 && row.name == "row 1"
    let changed = Row { ..make(mut calls), n: 42 }
    assert calls == 2 && changed.name == "row 2" && changed.n == 42
    let config = Config<str> { value: "abc", index: 0 }
    let edited = Config<str> { ..config, index: 5 }
    assert edited.index == 5 && edited.value == "abc"
    match update(row) {
        ok(_) => assert false
        err(_) => {}
    }
    let names = ["Ann", "Bob", "Ada"] |> filter(str.starts_with(_, "A"))
    assert names == ["Ann", "Ada"]
    let xs = [1, 2] |> map(add(10, _))
    assert xs == [11, 12]
    assert 5 |> add(10, _) == 15
    assert map(xs, add(_, 10)) == [21, 22]
    assert "{next(mut calls)=}" == "next(mut calls)=3"
    assert calls == 3
    assert "{calls=}, {len(names)=}" == "calls=3, len(names)=2"
    assert "{calls == 3}" == "true"
    assert "{calls >= 3=}" == "calls >= 3=true"
    assert "\{calls=\}" == "\{calls=\}"
    let ok(pairs) = names |> list.zip(xs) else {
        assert false
        return
    }
    assert pairs[0].first == "Ann" && pairs[1].second == 12
    let empty: [str] = []
    match list.zip(empty, empty) {
        ok(z) => assert is_empty(z)
        err(_) => assert false
    }
    match list.zip(names, [1]) {
        ok(_) => assert false
        err(e) => assert e == "zip length mismatch"
    }
}

fn main() {
    let baseline = __minst_live_alloc_count()
    for i in 0..12 { run() }
    assert baseline == __minst_live_alloc_count()
}
"#;
    let formatted = minst::fmt::format_source("sugar.ms", source).unwrap();
    assert_eq!(
        formatted,
        minst::fmt::format_source("sugar.ms", &formatted).unwrap()
    );
    compile_and_run("sugar.ms", &formatted);
    let pre = r#"
type Row { age: i32 }
type Other { age: i32 }
type Guard : Drop { n: i32
    fn drop(mut self) {}
}
fn add(a: i32, b: i32) -> i32 { return a + b }
fn main() {
    let row = Row { age: 1 }
    let g = Guard { n: 1 }
"#;
    for (expr, code) in [
        ("[1] |> map(add(_, _))", "E210"),
        ("[1] |> map(add(mut _, 1))", "E210"),
        ("Row { ..row, age: 1, age: 2 }", "E208"),
        ("Row { ..row, missing: 2 }", "E208"),
        ("Row { ..row, age: false }", "E207"),
        ("Other { ..row, age: 2 }", "E207"),
        ("Guard { ..g, n: 2 }", "E215"),
    ] {
        let out = compile_to_llvm_ir(
            "sugar_negative.ms",
            &format!("{pre}let result = {expr}\n}}"),
        );
        assert!(
            out.llvm_ir.is_none() && out.diagnostics.iter().any(|d| d.code == code),
            "{expr}: {:?}",
            out.diagnostics
        );
    }
}

#[test]
fn pending_aggregate_obligations_survive_nested_propagation() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
type Row { a: str, b: str }
type Guard : Drop { id: i32
    fn drop(mut self) { print(self.id) }
}
enum Pair { Both(str, str) }
fn missing() -> str? { return none }
fn failed() -> Result<str, str> { return err("fail {4}") }
fn exercise(i: i32) -> str? {
    if i == 0 { let a = ["temp {i}", missing()?] }
    if i == 1 { let r = Row { a: "first {i}", b: missing()? } }
    if i == 2 {
        var m = Map<str, str>.new()
        m.insert("key {i}", missing()?)
    }
    if i == 3 { let t = "value {i}: {missing()?}" }
    if i == 4 { let p = Pair.Both("x {i}", missing()?) }
    return none
}
fn guard() -> Result<str, str> {
    let first = Guard { id: 9 }
    let values = [first, Guard { id: len(failed()?) as i32 }]
    return ok("ok")
}
fn main() {
    let base = __minst_live_alloc_count()
    for i in 0..15 { exercise(i % 5) }
    guard()
    assert __minst_live_alloc_count() == base
}
"#;
    let (out, ir) = compile_and_run("pending.ms", source);
    assert_eq!(out, "9\n");
    let opt = run_verified_ir(&ir, "O2");
    assert!(opt.status.success());
    assert_eq!(opt.stdout, out.as_bytes());
}

#[test]
fn partial_seeds_must_match_every_fold_input_and_output() {
    let pre = r#"
fn bad<T>(x: T?, n: i32) -> str? { return some("x") }
fn wrong(xs: [i32], n: i32) -> [str] { return ["x"] }
fn check(n: i32) {}
"#;
    for expr in [
        "fold([1], none, (a: i32?, n) => some(\"x\"))",
        "fold([], none, (a: i32?, n: i32) => some(\"x\"))",
        "fold([1], none, bad<i32>)",
        "fold([1], [], wrong)",
        "fold([1], err(\"x\"), (a: Result<i32,str>, n) => ok(\"x\"))",
        "fold([1], none, (a, n) => {let b: i32 = a\nreturn some(n)})",
        "fold([1], [], (a, n) => {check(a)\nreturn [n]})",
        "fold([1], none, (a: bool, n) => some(n))",
        "fold([1], none, (a: i32?, n) => {if n > 0 {return none}\nreturn some(\"x\")})",
    ] {
        assert_rejected(&format!("{pre}fn main() {{ let x = {expr} }}"), "E207");
    }
    for expr in [
        "fold([1], 256, (a: u8, n) => a)",
        "fold([1], 0, (a: u8, n) => 256)",
        "((x: u8) => x)(256)",
        "tap([256], (xs: [u8]) => {})",
    ] {
        assert_rejected(&format!("fn main() {{ let x = {expr} }}"), "E225");
    }
    for expr in [
        "((x: u8) => x)(n)",
        "tap(n, (x: u8) => {})",
        "map([n], (x: u8) => x)",
        "fold([n], n, (a: u8, i) => a)",
    ] {
        assert_rejected(
            &format!("fn main() {{ let n = 1\nlet x = {expr} }}"),
            "E207",
        );
    }
}

#[test]
fn callback_parameters_resolve_direct_arguments_once_and_keep_reducer_layouts() {
    let dir = std::env::temp_dir().join(format!("minst_callback_context_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("steps.ms"),
        r#"pub fn inspect(xs:[u8]) { assert len(xs) == 0 }
pub fn next<T>(a:T?, n:T) -> T? { return some(n) }
pub fn wrong(a:i32?, n:i32) -> str? { return none }
"#,
    )
    .unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    let bad = "use steps\nfn main(){let v=fold([1], none, steps.wrong)}";
    assert!(check_source(file, bad).iter().any(|d| d.code == "E207"));
    assert!(compile_to_llvm_ir(file, bad).llvm_ir.is_none());
    let src = r#"
use steps
extern fn __minst_live_alloc_count() -> i64
fn check<T>(x: T?) { assert x == none }
fn bump(mut count: i32) -> str {
    count += 1
    return "x{count}"
}
fn work() {
    let a = ((n: i32?) => n)(none)
    assert a == none
    assert ((n: u8) => n)(255) == 255
    assert ((xs: [str]) => len(xs))([]) == 0
    let r = ((x: Result<i32,str>) => x)(err("x" + "y"))
    assert r == err("xy")
    assert tap(none, check<i32>) == none
    assert is_empty(tap([], steps.inspect))
    assert tap([255], (xs: [u8]) => { assert xs[0] == 255 }) == [255]
    var calls = 0
    let kept = tap(some(bump(mut calls)), (x: str?) => { assert x == some("x1") })
    assert calls == 1 && kept == some("x1")
    let empty: [i32] = []
    assert fold(empty, none, (a: str?, n) => some("x{n}")) == none
    assert fold([1,2], none, steps.next) == some(2)
    assert fold([1,2], none, (a: i32?, n) => some((a ?? 0) + n)) == some(3)
    assert fold([1], some(2), (a, n) => none) == none
    assert fold([1], ok(1), (a: Result<i32,str>, n) => err("n{n}")) == err("n1")
    assert fold([1], 255, (a: u8, n) => a + 1) == 0
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(file, src, "");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn exact_types_and_callback_paths_are_checked_before_lowering() {
    for (code, src) in [
        ("E207", "fn main() { let x: i32 = 300\nlet small: u8 = x }"),
        ("E207", "fn f(x: i32?) -> i64? { return x }"),
        ("E207", "fn f(x: [i32]) -> [i64] { return x }"),
        ("E207", "fn f(x: f64) -> f32 { return x }"),
        ("E207", "fn f(x: i32) -> Result<i64,str> { return ok(x) }"),
        (
            "E207",
            "fn f(x: Map<str,i64>) {}\nfn main(){ let m=Map<str,i32>.new()\nf(m) }",
        ),
        (
            "E207",
            "fn main(){ let z = [1] |> map((x: str) => len(x)) }",
        ),
        (
            "E207",
            "fn main(){ let z = [1] |> tap((x) => { return 2 }) }",
        ),
        (
            "E207",
            "fn main(){ let z = [1] |> map((x) => { if x>0 { return 2 }\nreturn false }) }",
        ),
        (
            "E221",
            "fn main(){ let z = [1] |> map((x) => { if x>0 { return 2 } }) }",
        ),
    ] {
        let diagnostics = check_source("invalid.ms", src);
        assert!(
            diagnostics.iter().any(|d| d.code == code),
            "{src}: {diagnostics:?}"
        );
        assert!(compile_to_llvm_ir("invalid.ms", src).llvm_ir.is_none());
    }
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
fn run() {
    let x: i64 = 4294967296
    assert 2 + x == 4294967298
    let a = [1,x]
    assert a[1] == x
    let small: u8 = 7
    let wide: i32 = small as i32
    assert wide == 7
    let valid = ["1", "2"] |> try_map((s) => { return parse<i32>(s) })
    let ok(ints) = valid else { return }
    let kept = ints |> filter_map((n) => { if n == 1 { return none }
        return some(n) })
    assert kept == [2]
    let failed = ["1", "no"] |> try_map((s) => {
        let tmp = "copy {s}"
        let n = parse<i32>(s)?
        return ok("{n} {tmp}")
    })
    match failed { ok(xs) => print("unexpected"), err(msg) => print("caught") }
}
fn main() {
    let base = __minst_live_alloc_count()
    run()
    assert base == __minst_live_alloc_count()
}
"#;
    assert_eq!(compile_and_run("callbacks.ms", source).0, "caught\n");
}

#[test]
fn typed_last_use_pattern_snapshot_and_read_only_tap() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
fn observe(input: [i32]) { assert len(input)==2 }
fn observe_only(input: [i32]) -> usize { return input |> tap(observe) |> len }
fn run() {
    let base = __minst_live_alloc_count()
    let a = [1, 2]
    let b: [i32] = a
    assert __minst_live_alloc_count()==base+1
    assert observe_only(b)==2
    let input = some([3, 4])
    let some(items) = input else { return }
    assert __minst_live_alloc_count()==base+2
    assert items[1]==4
    var original = some([1,2])
    let some(snapshot) = original else { return }
    original = some([7,8])
    assert snapshot[0]==1
    var copy = b |> tap(observe)
    copy.clear()
    assert len(b)==2
}
fn main() {
    let base = __minst_live_alloc_count()
    run()
    assert base == __minst_live_alloc_count()
}
"#;
    let (_, ir) = compile_and_run("last_use.ms", src);
    let body = ir
        .split("@minst_fn_observe_only(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert!(!body.contains("call %MinstList @__minst_clone"));
}

#[test]
fn type_arguments_and_adjacent_comparisons_keep_their_argument_boundaries() {
    // Standalone formatting cannot assume it can read imported modules.
    let formatted = minst::fmt::format_source(
        "stdin.ms",
        r#"
use missing as d
fn main() {
    print(p.n < d.MIN,d.MAX > (n))
    print(p.select<d.item,d.item>(x))
}
"#,
    )
    .unwrap();
    assert!(formatted.contains("p.n < d.MIN, d.MAX > (n)"));
    assert!(formatted.contains("p.select<d.item, d.item>(x)"));
    assert_eq!(
        minst::fmt::format_source("stdin.ms", &formatted).unwrap(),
        formatted
    );
    for (ty, code) in [("Missing", "E206"), ("missing.item", "E217")] {
        let errors = check_source(
            "type_args.ms",
            &format!("fn first<t,u>(x:t,y:u)->t{{return x}}\nfn main(){{first<{ty},i32>(1,2)}}"),
        );
        assert!(errors.iter().any(|error| error.code == code), "{errors:?}");
    }
    let root = std::env::temp_dir().join(format!("minst_angles_{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("data.ms"),
        r#"
pub type item { pub n: i32 }
pub type Pick {
    pub n: i32
    pub fn select<t, u>(self, x: t) -> t { return x }
    pub fn choose<t, u>(self, x: t, y: u) -> t { return x }
}
pub const MIN: i32 = 2
pub const MAX: i32 = 3
pub const lower: i32 = 2
pub fn make() -> Pick { return Pick { n: 1 } }
pub fn left<t, u>(x: t, y: u) -> t { return x }
"#,
    )
    .unwrap();
    assert_ownership_modes(
        root.join("type_angles.ms").to_str().unwrap(),
        r#"
use data as d
type Unrelated { choose: i32, select: i32 }
type lo { n: i32 }
type hi { n: i32 }
type Limits { low: i32, high: i32, n: i32 }
type Local { item: i32 }
fn both(a:bool,b:bool)->bool { return a && b }
fn other<t,u>(x:t,y:u)->t { return x }
fn id<t>(value: t) -> t { return value }
fn forward<a, b>(x: a, y: b) -> a { return first<a, b>(x, y) }
fn display<a, b>(x: a, y: b) -> str { return "{first<a, b>(x, y)}" }
fn probe(lo: i32?, hi: i32?) -> bool? {
    let n = 1
    print(n < lo?, hi? > (n))
    return some(true)
}
fn main() {
    let n = 1
    let lo = 2
    let hi = 3
    print(n<lo,hi>(n))
    let other = n
    print(other < LOW, HIGH > (n))
    let bounds = Limits { low: lo, high: hi, n }
    print(bounds.n < d.MIN, d.MAX > (n))
    print(bounds.n < bounds.low, bounds.high > (n))
    if true {
        let d = Local { item: 2 }
        assert both(bounds.n < d.item, d.item > (n))
    }
    let item = d.item { n }
    let pick = d.make()
    print(pick.n < d.MIN, d.MAX > (n))
    print(d.make().n<d.lower,d.MAX>(n))
    print(d.MIN < d.MAX, d.MIN > (n))
    print(pick.select<d.item,d.item>(item).n)
    print(d.left<d.item, d.item>(item, item).n, pick.choose<d.item, d.item>(item, item).n)
    assert probe(some(lo), some(hi)) ?? false
    let p = row { value: 42 }
    print(id<row>(p).value, forward<row,row>(p,p).value)
    print(display<i32,str>(n, "a" + "b"))
}
type row { value: i32 }
const LOW: i32 = 2
const HIGH: i32 = 3
fn first<a, b>(x: a, y: b) -> a { return x }
"#,
        "true true\ntrue true\ntrue true\ntrue true\ntrue true\ntrue true\ntrue true\n1\n1 1\ntrue true\n42 42\n1\n",
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn scoped_values_disambiguate_angle_lists_without_whitespace_rules() {
    let source = r#"
type limit { n:i32 }
type Row {
    n:i32
    fn pick<t,u>(self, x:t)->t { return x }
    fn test_n(self,limit:i32)->bool { return both(self.n<limit,limit>(self.n)) }
}
trait Noise { fn n<t,u>(self, x:t)->t }
type Other { fn n<t,u>(self, x:t)->t { return x } }
fn lo<t,u>(x:t)->t { return x }
fn both(a:bool, b:bool)->bool { return a && b }
fn compare(p:Row, limit:i32)->bool { return both(p.n<limit,limit>(p.n)) }
fn main() {
    let p=Row{n:1}
    let x=limit{n:5}
    if true {
        let limit=2
        let lo=1
        print(p.n < limit, limit > (p.n))
        print(p.n<limit,limit>(p.n))
        print(lo < limit, limit > (lo))
        print(lo<limit,limit>(lo))
        print((p.n < limit), limit > (p.n))
        print((lo<limit,limit>)(x).n)
        print(p.pick < limit, limit > (x).n)
        print("{both(p.n<limit,limit>(p.n))}")
    }
    print(lo<limit,limit>(x).n,compare(p,2))
    assert p.test_n(2)
    for limit in [2] { assert both(p.n<limit,limit>(p.n)) }
    match some(2) {
        some(limit) => assert both(p.n < limit, limit > (p.n))
        none => return
    }
    assert ((limit:i32)=>both(p.n<limit,limit>(p.n)))(2)
    let some(limit)=some(2) else { return }
    assert both(p.n<limit,limit>(p.n))
}
"#;
    let expected = "true true\ntrue true\ntrue true\ntrue true\ntrue true\n5\n5\ntrue\n5 true\n";
    assert_eq!(compile_and_run("scoped_angles.ms", source).0, expected);
    assert_ownership_modes("scoped_angles.ms", source, expected);
}

#[test]
fn inferred_receivers_disambiguate_fields_and_generic_methods_by_type() {
    let source = r#"
type limit { n:i32 }
type Row { n:i32 }
type Box { inner:Row }
type Other {
    n:i32
    fn n<a,b>(self,x:a)->a { return x }
    fn valid<a,b>(self,x:a)->bool { return true }
}
fn make()->Row { return Row { n:1 } }
fn tree()->Box { return Box {inner:make()} }
fn rows()->[Row] { return [make()] }
fn copy<t>(x:t)->t { return x }
fn both(a:bool,b:bool)->bool { return a && b }
fn gate<t>(a:bool,b:bool,x:t)->t { assert a && b
    return x }
fn choose(x:bool,a:bool,b:bool)->bool { return x && a && b }
fn main() {
    let limit=2
    let x=limit{n:7}
    let p=make()
    let b=tree()
    let r=rows()
    print(p.n<limit,limit>(p.n))
    print(b.inner.n < limit, limit > (b.inner.n))
    print(r[0].n<limit,limit>(p.n))
    print("{both(copy(p).n<limit,limit>(p.n))}")
    let other=copy(Other{n:1})
    print(other.n<limit,limit>(x).n)
    print((other.n < limit), limit > (other.n))
    let i32=2
    print(make().n < i32, i32 > (p.n))
    assert both(p.n < u8, u8 > (p.n))
    print(other.n<i32,i32>(7))
    let m=gate(p.n<limit,limit>(p.n),other)
    let row=gate(p.n<limit,limit>(p.n),p)
    // Both arguments could occupy two bool slots. Only row.n is a field.
    print(choose(m.valid<limit,limit>(x),row.n<limit,limit>(p.n)))
}
const u8:i32=2
"#;
    let expected = "true true\ntrue true\ntrue true\ntrue\n7\ntrue true\ntrue true\n7\ntrue\n";
    assert_eq!(compile_and_run("inferred_angles.ms", source).0, expected);
    assert_ownership_modes("inferred_angles.ms", source, expected);
}

#[test]
fn record_literals_and_control_flow_blocks_are_independent_of_name_case() {
    assert_ownership_modes(
        "lowercase_records.ms",
        r#"
type row<T> { value: T }
type _flag { active: bool }
type empty {}
fn main() {
    let value = "a" + "b"
    let explicit = row<str> { value }
    let first = row { value }
    let updated = row { ..first, value: "ok" }
    assert first == explicit
    assert first.value == "ab"
    assert updated.value == "ok"
    let active = true
    let check = _flag { active }
    if active |> (x) => x {}
    if check |> (x) => x.active { print(updated.value) }
    if active |> (x) => _flag { active: x }.active { print(first.value) }
    for x in [1, 2] |> (xs) => xs { assert x > 0 }
    assert empty {} == empty {}
}
"#,
        "ok\nab\n",
    );
}

#[test]
fn optional_generic_methods_keep_type_arguments_and_skip_absent_calls() {
    assert_ownership_modes(
        "optional_generic.ms",
        r#"
type Probe {
    fn echo<T>(self, value: T) -> T { return value }
    fn width<T>(self) -> usize { return size_of<T>() }
}
fn tick(mut n: i32) -> u8 {
    n += 1
    return n as u8
}
fn main() {
    let yes = some(Probe {})
    let no: Probe? = none
    var n = 0
    assert no?.echo<u8>(tick(mut n)) == none
    assert yes?.echo<u8>(tick(mut n)) == some(1)
    assert n == 1
    assert yes?.width<i64>() == some(8)
    assert yes?.echo<str?>(some("a" + "b")) == some("ab")
    let m = Map<str, i32>.new()
    let some(copy) = yes?.echo<Map<str, i32>>(m) else { return }
    print(len(copy))
}
"#,
        "0\n",
    );
    let diagnostics = check_source(
        "optional_mut.ms",
        "type P { fn set<T>(mut self, x:T)->T{return x} }\nfn main(){let p=some(P {})\nlet _=p?.set<i32>(1)}",
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "E201" && d.message.contains("`?.`")),
        "{diagnostics:?}"
    );
}

#[test]
fn optional_chains_and_callback_holes_are_lazy_and_distinct_from_propagation() {
    let source = r#"use std.cli
extern fn __minst_live_alloc_count() -> i64

type Address { city: str }

type User {
    name: str
    age: i32
    address: Address?
    fn greet(self, n: i32) -> str { return "{self.name} {n}" }
}

fn count(mut n: i32) -> i32 {
    n += 1
    return n
}

fn explicit(u: User?) -> str? { return some((u?).name) }

fn nested(x: i32??) -> i32? { return some((x?)?) }

fn run(n: i32) {
    let a = User { name: "J {n}", age: 20, address: some(Address { city: "C {n}" }) }
    let b = User { name: "B {n}", age: 13, address: none }
    let yes = some(a)
    let no: User? = none
    var c = 0
    assert no?.greet(count(mut c)) ?? "--" == "--"
    assert c == 0
    assert some(a)?.greet(count(mut c)) ?? "--" == "J {n} 1"
    assert yes?.address?.city ?? "empty" == "C {n}"
    assert some(b)?.address?.city ?? "empty" == "empty"
    assert no?.address?.city ?? "empty" == "empty"
    assert explicit(yes) ?? "--" == "J {n}"
    let nothing: i32? = none
    let num = nothing
        ?? (1 + 2)
    assert num == 3
    let port = cli.parse(["app", "--port=ok"]).option("port") ?? "default"
    assert port == "ok"
    let names = [a, b] |> filter(_.age >= 18) |> map(_.name) |> filter(!is_empty(_))
    assert len(names) == 1 && names[0] == "J {n}"
    let nums = [1, 2, 3] |> map(_ * 2) |> filter(_ > 2)
    assert nums[1] == 6 && any(nums, _ == 4)
}

fn main() {
    let n = __minst_live_alloc_count()
    for i in 0..16 { run(i) }
    assert n == __minst_live_alloc_count()
    print("ok")
}
"#;
    let formatted = minst::fmt::format_source("optional.ms", source).unwrap();
    assert!(formatted.contains("i32??") && formatted.contains("yes?.address?.city ??"));
    assert_eq!(
        minst::fmt::format_source("optional.ms", &formatted).unwrap(),
        formatted
    );
    assert_eq!(compile_and_run("optional.ms", &formatted).0, "ok\n");
    for expr in [
        "map([1], _ + _)",
        "some(1) orelse 0",
        "parse<i32>(\"1\")?.name",
        "[1] |> fold(0, _ + _)",
        "some(1)?.missing",
        "cli.parse([\"app\"]).option_or(\"x\",\"fallback\")",
    ] {
        let code = format!("use std.cli\nfn main() {{let x = {expr} }}");
        assert!(!check_source("bad.ms", &code).is_empty(), "{expr}");
    }
}

#[test]
fn get_owns_its_result_and_distinguishes_missing_entries() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
fn probe(n: i32) {
    var xs = [["owned {n}"]]
    var m = Map<str, [str]>.new()
    m.insert("key {n}", ["copied {n}"])
    let from_list = xs |> get(0)
    let from_map = get(m, "key {n}")
    xs.clear()
    m.clear()
    assert get(xs, 0) == none
    assert get(m, "key {n}") == none
    assert get(["temp {n}"], 0) == some("temp {n}")
    assert get([1], 18446744073709551615) == none
    let some(a) = from_list else { assert false
        return }
    let some(b) = from_map else { assert false
        return }
    assert a[0] == "owned {n}" && b[0] == "copied {n}"
}
fn main() {
    let start = __minst_live_alloc_count()
    for n in 0..24 { probe(n) }
    assert start == __minst_live_alloc_count()
}
"#;
    compile_and_run("get.ms", source);
    for call in [
        "list.get(xs, 0)",
        "m.get(1)",
        "get(xs, -1)",
        "get(xs, n)",
        "get(\"abc\",0)",
        "get(m, true)",
    ] {
        let src = format!(
            "use std.list\nfn main() {{ let xs=[1]\nlet n=0\nlet m=Map<i32,str>.new()\nlet a={call} }}"
        );
        assert!(!check_source("bad-get.ms", &src).is_empty(), "{call}");
    }
}

#[test]
fn reject_invalid_utf8_and_keep_unicode_boundaries_through_formatting_and_io() {
    let path = std::env::temp_dir().join(format!("minst_invalid_utf8_{}.bin", std::process::id()));
    let source = r#"use std.str
use std.cli
use std.compress
use std.fs
use std.json

extern fn __minst_live_alloc_count() -> i64

fn reject(bs: [u8]) {
    assert !str.is_valid_utf8(bs)
    assert str.from_bytes(bs) == err("invalid UTF-8")
}

fn check() -> Result<(), str> {
    reject([255])
    reject([0x80])
    reject([0xc0, 0x80])
    reject([0xe0, 0x80, 0x80])
    reject([0xed, 0xa0, 0x80])
    reject([0xf4, 0x90, 0x80, 0x80])
    reject([0xf0, 0x9f, 0x9a])
    reject([97, 0, 255])
    let data: [u8] = [97, 0, 239, 191, 189]
    assert str.is_valid_utf8(data)
    let decoded = str.from_bytes(data)?
    assert !str.is_c_string(decoded)
    assert str.to_bytes(decoded) == data
    assert str.from_bytes([])? == ""
    let surrogate: u32 = 0xd800
    assert (surrogate as char) == '�'
    let s = "한🚀é"
    assert str.slice(s, 0, 1) == none
    assert str.slice(s, 1, 1) == none
    assert str.slice(s, 0, 10) == none
    assert str.slice(s, 3, 0) == none
    assert str.slice(s, 3, 7) == some("🚀")
    assert str.slice(s, 9, 9) == some("")
    assert str.slice("", 0, 0) == some("")
    assert str.split(s, "") == ["한", "🚀", "é"]
    assert str.split("", "") == []
    let opts = cli.parse(["app", "-한🚀"])
    assert opts.has_flag("한") && opts.has_flag("🚀")
    let invalid: [u8] = [255]
    let gz = compress.gzip_compress(invalid)?
    assert compress.gzip_decompress_text(gz) == err("invalid UTF-8")
    assert compress.gzip_decompress(gz)? == invalid
    assert json.as_str(json.parse("\"한\"")?) == some("한")
    match parse<i64>(str.slice("42", 0, 3) ?? "") {
        ok(_) => assert false
        err(_) => {}
    }
    return ok(())
}

fn file(path: str) -> Result<(), str> {
    fs.write_bytes(path, [255])?
    assert fs.read_text(path) == err("invalid UTF-8")
    let f = fs.File.open_read(path)?
    assert f.read_text(1) == err("invalid UTF-8")
    return ok(())
}

fn main() -> Result<(), str> {
    let before = __minst_live_alloc_count()
    for i in 0..8 { check()? }
    file("__BAD_FILE__")?
    assert __minst_live_alloc_count() == before
    print("ok")
    return ok(())
}
"#
    .replace("__BAD_FILE__", &path.to_string_lossy().replace('\\', "/"));
    let formatted = minst::fmt::format_source("utf8.ms", &source).unwrap();
    assert_eq!(
        minst::fmt::format_source("utf8.ms", &formatted).unwrap(),
        formatted
    );
    let (out, _) = compile_and_run("utf8.ms", &formatted);
    assert_eq!(out, "ok\n");
    assert_eq!(fs::read(&path).unwrap(), [255]);
    fs::remove_file(path).unwrap();
    assert!(
        !check_source(
            "utf8bad.ms",
            "use std.str\nfn main() {assert str.is_valid_utf8(\"text\")} "
        )
        .is_empty()
    );
}

// Differential checks: LLVM's verifier alone cannot detect a valid but wrong
// calculation, a skipped destructor, or an exit into the wrong function.
fn assert_native_pair(name: &str, source: &str, expected: &str) {
    let (out, ir) = compile_and_run(name, source);
    assert_eq!(out, expected, "O0: {name}");
    let opt = run_verified_ir(&ir, "O2");
    assert!(opt.status.success(), "O2: {name}: {:?}", opt.stderr);
    assert_eq!(opt.stdout, expected.as_bytes(), "O2: {name}");
}

#[test]
fn casts_apply_after_arithmetic_and_nan_inequality_negates_equality() {
    assert_native_pair(
        "width.ms",
        r#"
fn divide(d: i32) -> u8 { return (300 / d) as u8 }
fn local(d: i32) -> u8 { let v = 300 / d
    return v as u8 }
fn main() {
    print("{divide(2)},{local(2)}")
    assert divide(-2) == local(-2)
    assert divide(-2) == 106
    assert ((-9 / 2) as u64) == 18446744073709551612
    let f: f32 = 0.0
    let d: f64 = 0.0
    let x = f / f
    let y = d / d
    assert x != x && !(x == x)
    assert y != y && !(y == y)
    assert [x] != [x] && [y] != [y]
    assert f == -f && !(d != -d)
    assert 2.0 != 3.0
}
"#,
        "150,150\n",
    );
}

#[test]
fn pending_receivers_index_and_fold_cleanup_on_success_or_propagation() {
    assert_native_pair(
        "exit.ms",
        r#"
extern fn __minst_live_alloc_count() -> i64
type Guard : Drop {
    id: i32
    text: str
    fn echo(self, x: i32) -> i32 { return x }
    fn drop(mut self) { print(self.id) }
}
fn call(id: i32, input: i32?) -> i32? {
    return some(Guard { id, text: "value {id}" }.echo(input?))
}
fn index(n: i32, i: usize?) -> str? { return some(["item {n}"][i?]) }
fn borrow(xs: [str], i: usize?) -> str? { return some(xs[i?]) }
fn init(n: i32) -> Result<i32, str> {
    if n > 0 { return ok(n) }
    return err("bad {n}")
}
fn fold_values(n: i32) -> Result<i32, str> {
    return ok(fold([1, 2, n], init(n)?, (s, v) => s + v))
}
fn exercise(n: i32) {
    let xs = ["kept {n}"]
    let zero: usize = 0
    let _ = borrow(xs, none)
    assert borrow(xs, some(zero)) == some("kept {n}")
    let _ = index(n, none)
    assert index(n, some(zero)) == some("item {n}")
    let _ = fold_values(0)
    let ok(value) = fold_values(2) else { print("failed")
        return }
    assert value == 7
}
fn main() {
    let base = __minst_live_alloc_count()
    let _ = call(1, some(42))
    let _ = call(2, none)
    print(3)
    for i in 0..12 { exercise(i) }
    assert __minst_live_alloc_count() == base
}
"#,
        "1\n2\n3\n",
    );
}

fn assert_rejected(source: &str, code: &str) {
    let diags = check_source("reject.ms", source);
    assert!(diags.iter().any(|d| d.code == code), "{source}: {diags:?}");
    assert!(
        compile_to_llvm_ir("reject.ms", source).llvm_ir.is_none(),
        "{source}"
    );
}

#[test]
fn owner_and_method_arguments_are_substituted_simultaneously() {
    let dir = std::env::temp_dir().join(format!("minst_method_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("holder.ms"),
        r#"pub type Box<T> {
    pub value: T
    pub fn pick<U>(self, other: U) -> T { return self.value }
    pub fn take_last<U>(self, other: U) -> [T] { return [self.value] }
    pub fn second<U>(self, first: T, extra: U) -> U { return extra }
    pub fn choose<U>(first: T, extra: U) -> T { return first }
}"#,
    )
    .unwrap();
    let file = dir.join("main.ms");
    let name = file.to_str().unwrap();
    let src = r#"use holder as h
fn read<U>(b: h.Box<U>, x: U) -> U {
    assert b.second(x, 3) == 3
    assert b.take_last<i32>(4)[0] == x
    assert h.Box<U>.choose(x, 9) == x
    return b.pick(3)
}
fn main() { print(read(h.Box { value: "a{2}" }, "a2")) }"#;
    assert_ownership_modes(name, src, "a2\n");
    let invalid = src.replace("x: U) -> U", "x: U) -> i32");
    let result = compile_to_llvm_ir(name, &invalid);
    assert!(result.diagnostics.iter().any(|d| d.code == "E207"));
    assert!(result.llvm_ir.is_none());
    assert_ownership_modes(
        name,
        r#"use holder as h
type U { id: i32 }
fn main() {
    let b = h.Box { value: U { id: 42 } }
    print(b.pick(3).id)
}"#,
        "42\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn map_constructor_context_respects_value_and_module_resolution() {
    let dir = std::env::temp_dir().join(format!("minst_map_alias_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("factory.ms"), "pub fn new()->i32 {return 7}").unwrap();
    let path = dir.join("main.ms");
    let file = path.to_str().unwrap();
    assert_ownership_modes(
        file,
        r#"use factory as Map
type Factory { fn new(self) -> i32 { return 42 } }
fn main() {
    print(Map.new())
    if true {
        let Map = Factory {}
        for n in [Map.new()] { print(n) }
        assert [Map.new()][0] == 42
        assert len([Map.new()]) == 1
    }
    print([Map.new()][0])
    let m = Map<str, i32>.new()
    assert is_empty(m)
}"#,
        "7\n42\n7\n",
    );
    let invalid = "use factory as Map\nfn main() { let x: Map<str,i32> = Map.new() }";
    assert!(check_source(file, invalid).iter().any(|d| d.code == "E207"));
    assert!(compile_to_llvm_ir(file, invalid).llvm_ir.is_none());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn deferred_parse_context_survives_generic_consumers() {
    let defs = r#"fn exercise<T>(s: str, base: Result<T,str>, expected: T) {
    for r in [base, parse(s)] {
        assert r == ok(expected)
    }
    let ok(r) = if false { base } else { parse(s) } else { return }
    assert r == expected
    assert len([base, parse(s)]) == 2
    assert [base, parse(s)][1] == ok(expected)
}"#;
    assert_rejected(
        &format!(
            r#"{defs}
fn main() {{ exercise<str>("1", ok("1"), "1") }}"#
        ),
        "E207",
    );
    let src = format!(
        r#"{defs}
fn main() {{
    exercise<i32>("42", ok(42), 42)
    exercise<bool>("true", ok(true), true)
    print("done")
}}"#
    );
    assert_ownership_modes("deferred_parse.ms", &src, "done\n");
}

#[test]
fn generic_parse_checks_each_instantiation_before_lowering() {
    let defs = r#"
type Reader<T> {
    fn read(s: str) -> Result<T, str> { return parse(s) }
}
fn many<T>(xs: [str]) -> Result<[T], str> { return try_map(xs, parse<T>) }
fn relay<U>(s: str) -> Result<U, str> { return Reader<U>.read(s) }
"#;
    for (bad, code) in [
        ("relay<char>(\"x\")", "E207"),
        ("Reader<[i32]>.read(\"1\")", "E207"),
        ("many<str>([])", "E213"),
        ("many<i32?>([\"1\"])", "E213"),
    ] {
        assert_rejected(
            &format!("{defs}\nfn main() {{ let _ = many<i64>([])\nlet _ = {bad} }}"),
            code,
        );
    }
    let src = format!(
        r#"{defs}
fn main() -> Result<(), str> {{
    assert relay<bool>("true")?
    assert relay<f64>("1.5")? == 1.5
    assert many<u8>(["1","255"])? == [1,255]
    print(relay<i32>("-12")?)
    return ok(())
}}"#
    );
    assert_ownership_modes("parse_targets.ms", &src, "-12\n");
}

#[test]
fn generic_parameters_are_rigid_and_arguments_checked_after_substitution() {
    for invalid in [
        "fn narrow<T: Numeric>(x: T) -> u8 { return x }",
        "fn change<T, U>(x: T) -> U { return x }",
        "fn change<T>(x: [T]) -> [u8] { return x }",
        "fn change<T>(x: i32) -> T { return x }",
    ] {
        assert_rejected(invalid, "E207");
    }
    for expr in [
        "echo<u8>(300)",
        "echo<u8>(-1)",
        "echo<[u8]>([300])",
        "echo<u8?>(some(300))",
    ] {
        assert_rejected(
            &format!("fn echo<T>(x: T) -> T {{ return x }}\nfn main() {{ let v = {expr} }}"),
            "E225",
        );
    }
    for stmt in [
        "xs.push(300)",
        "m.insert(300, 1)",
        "m.insert(1, -1)",
        "m.remove(300)",
        "let bad = get(m, 300)",
    ] {
        assert_rejected(
            &format!("fn main() {{var xs: [u8] = []\nvar m=Map<u8, u8>.new()\n{stmt}\n}}"),
            "E225",
        );
    }
    assert_native_pair(
        "rigid.ms",
        r#"
fn echo<T>(x:T) -> T { return x }
fn relay<T: Numeric>(x:T) -> T { return echo<T>(x) }
fn main() {
    assert echo<u8>(255) == 255
    assert echo<u8?>(none) == none
    print(relay<i64>(300))
}
"#,
        "300\n",
    );
}

#[test]
fn implicit_and_explicit_callback_returns_propagate_locally() {
    assert_native_pair(
        "callbacks.ms",
        r#"
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let n: i32? = none
    let values = [some(1), n, some(2)]
    let short = values |> filter_map((x) => some(x?))
    let block = values |> filter_map((x) => { return some(x?) })
    assert short == block && short == [1, 2]
    let result = ["1", "bad", "2"] |> try_map((s) => ok(parse<i32>(s)? + 1))
    match result { ok(xs) => print("unexpected"), err(e) => print("caught") }
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert before == __minst_live_alloc_count()
    print("done")
}
"#,
        "caught\ndone\n",
    );
    assert_rejected("fn main(){let x = [some(1)] |> map((x) => x? + 1)}", "E207");
}

#[test]
fn invalid_values_stop_in_the_checker_before_emission() {
    for stmt in [
        "let n = xs[1.1]",
        "xs[false] = 22",
        "xs[1.1] = 22",
        "let n = xs[false]",
        "let n = 1[0]",
        "let n = xs[none]",
        "let n = xs[\"a\"]",
        "let n = \"abc\" as i32",
        "let n = xs as u32",
        "let n = 2 as str",
        "let n = 1.0 as bool",
        "let n = '1' as f32",
        "let n = 0..4",
        "let n = none",
        "let n = []",
        "let n = ok(2)",
    ] {
        assert_rejected(&format!("fn main() {{var xs=[5,6]\n{stmt}\n}}"), "E207");
    }
    assert_rejected(
        "type A { x:i32 }\nfn main(){ let a=A{x:1}\nprint(a.missing) }",
        "E208",
    );
    assert_rejected("fn main(){let xs=[2]\nlet z=xs.missing}", "E208");
    assert_native_pair(
        "casts.ms",
        r#"
fn narrow<T: Numeric>(v:T)->u8 { return v as u8 }
fn main() {
    let v: i32? = none
    let xs: [str] = []
    let r: Result<i32, str> = ok(23)
    var a = [0, 1]
    let i: u16 = 1
    a[i] = (true as i32) + 5
    assert (97 as char) == 'a'
    assert ('a' as i32) == 97
    assert (0 as bool) == false
    assert narrow(300) == 44
    print(a[i])
}
"#,
        "6\n",
    );
}

#[test]
fn generated_symbols_cannot_collide_with_source_names_or_module_separators() {
    let dir = std::env::temp_dir().join(format!("minst_symbol_names_{}", std::process::id()));
    fs::create_dir_all(dir.join("a")).unwrap();
    for (path, k) in [("a_b.ms", 5), ("a/b.ms", 7)] {
        fs::write(
            dir.join(path),
            format!("pub fn value() -> i32 {{return {k}}}"),
        )
        .unwrap();
    }
    let source = r#"use a_b as flat
use a.b as tree
fn main_impl() -> i32 { return 1 }
fn echo<T>(x:T) -> T { return x }
fn echo__i32(x:i32) -> i32 { return x+1 }
type Box<T> { value: T }
type Box__i32 { text: str }
type List_i32 { n: i32 }
type A { fn x__y(self) -> i32 { return 2 } }
type A__x { fn y(self) -> i32 { return 3 } }
fn main() -> Result<(),str> {
    let obj = Box<i32> { value: 9 }
    let other = Box__i32 { text: "ok" }
    let a = A {}
    let b = A__x {}
    let c = List_i32 { n: 8 }
    assert a.x__y() == 2 && b.y() == 3
    assert echo(c).n == 8
    assert echo([8]) == [8]
    assert obj.value == 9 && other.text == "ok"
    print("{main_impl()},{echo<i32>(4)},{echo__i32(4)},{flat.value()},{tree.value()}")
    return ok(())
}
"#;
    assert_native_pair(dir.join("main.ms").to_str().unwrap(), source, "1,4,5,5,7\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn generic_module_views_preserve_shared_transitive_declarations() {
    let dir = std::env::temp_dir().join(format!("minst_graph_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("leaf.ms"), "pub type Box<T> { pub value: T }").unwrap();
    fs::write(
        dir.join("left.ms"),
        "use leaf as l\npub fn wrap<T>(x:T) -> l.Box<T> { return l.Box { value:x } }",
    )
    .unwrap();
    fs::write(
        dir.join("right.ms"),
        "use leaf as r\npub fn unwrap<T>(box:r.Box<T>) -> T { return box.value }",
    )
    .unwrap();
    fs::write(dir.join("side.ms"), "pub fn echo<T>(x:T)->T { return x }").unwrap();
    let entry = dir.join("main.ms");
    let src = r#"use right
use side
use left
fn main() {
    let box = left.wrap(side.echo("answer {42}"))
    print(right.unwrap(box))
}"#;
    assert_ownership_modes(entry.to_str().unwrap(), src, "answer 42\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nominal_types_follow_their_module_not_the_last_path_component() {
    let dir = std::env::temp_dir().join(format!("minst_nominal_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["a.ms", "b.ms"] {
        fs::write(
            dir.join(name),
            r#"
pub type Id { pub val: i32
    pub fn same(self, other: Id) -> bool { return self.val == other.val }
}
pub type Outer { pub inner: Id }
pub type Holder<T> { pub value: T }
pub enum Tag { One, Two }
pub fn make(n: i32) -> Id { return Id { val: n } }
pub fn read(x: Id) -> i32 { return x.val }
pub fn identity<T>(x: T) -> T { return x }
pub fn unbox<T>(h: Holder<T>) -> T { return h.value }
"#,
        )
        .unwrap();
    }
    fs::write(
        dir.join("proxy.ms"),
        r#"use a as underlying
pub fn make() -> underlying.Id { return underlying.make(7) }
pub fn read(x: underlying.Id) -> i32 { return underlying.read(x) }
"#,
    )
    .unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    let prefix = r#"use a as left
use a as also
use b
use proxy
type Id { val: i32 }
fn read_b(x: b.Id) -> i32 { return x.val }
fn main() {
    let x = left.make(5)
    let y = b.make(6)
"#;
    for (code, stmt) in [
        ("E207", "print(read_b(x))"),
        ("E207", "print(b.read(x))"),
        ("E207", "print(x.same(y))"),
        ("E207", "let h: [b.Id?] = [some(x)]"),
        (
            "E207",
            "let h: left.Holder<b.Id> = left.Holder<left.Id> { value: x }",
        ),
        ("E207", "let h = left.Outer { inner: y }"),
        ("E207", "let t: b.Tag = left.Tag.One"),
        ("E207", "let n: Id = x"),
        ("E207", "let n = proxy.read(y)"),
        ("E212", "let h: left.Holder = left.Holder<i32> { value: 1 }"),
        (
            "E212",
            "let h: left.Holder<i32,str> = left.Holder<i32> { value: 1 }",
        ),
    ] {
        let src = format!("{prefix}{stmt}\n}}");
        let ds = check_source(file, &src);
        assert!(ds.iter().any(|d| d.code == code), "{stmt}: {ds:?}");
        assert!(compile_to_llvm_ir(file, &src).llvm_ir.is_none());
    }
    let src = format!(
        "{prefix}{}",
        r#"
    let x2: also.Id = x
    assert x.same(x2)
    let clone_id = also.Id { ..x, val: 8 }
    let h = also.Holder<also.Id> { value: x }
    let o = left.Outer { inner: x2 }
    let local = left.identity(Id { val: 2 })
    assert local.val == 2
    assert left.read(o.inner) == 5
    assert left.unbox(h).val == 5
    assert proxy.read(x2) == 5
    assert read_b(y) == 6
    let t = left.Tag.One
    let n = match t { also.Tag.One => 1, also.Tag.Two => 2 }
    print(n + clone_id.val)
}
"#
    );
    assert_native_pair(file, &src, "9\n");
    assert_native_pair(
        file,
        "use proxy\nfn main(){let value=proxy.make()\nprint(proxy.read(value))}",
        "7\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn external_fields_require_pub_including_chain_update_and_assignment() {
    let dir = std::env::temp_dir().join(format!("minst_fields_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("private_fields.ms"),
        r#"
pub type Record<T> {
    hidden: T
    pub visible: i32
    pub fn reveal(self) -> T { return self.hidden }
}
pub fn make() -> Record<i32> {
    var local = Record<i32> { hidden: 1, visible: 2 }
    local.hidden = 42
    return Record<i32> { ..local, visible: 5 }
}
"#,
    )
    .unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    let prefix = "use private_fields as m\nfn main() {var x = m.make()\n";
    for stmt in [
        "print(x.hidden)",
        "x.hidden = 7",
        "x.hidden += 1",
        "print(m.make().hidden)",
        "let v = some(x)?.hidden",
        "let v = m.Record<i32> { hidden: 2, visible: 1 }",
        "let v = m.Record<i32> { ..x, hidden: 3 }",
        "let v = m.Record<i32> { ..x, visible: 4 }",
    ] {
        let src = format!("{prefix}{stmt}\n}}");
        let ds = check_source(file, &src);
        assert!(ds.iter().any(|d| d.code == "E216"), "{stmt}: {ds:?}");
        assert!(compile_to_llvm_ir(file, &src).llvm_ir.is_none());
    }
    assert_eq!(
        compile_and_run(
            file,
            &format!("{prefix}x.visible = 8\nprint(x.visible + x.reveal())\n}}")
        )
        .0,
        "50\n"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn assignments_and_mut_arguments_require_local_storage() {
    let pre = r#"
type Cell {
    n: i32
    fn bump(mut self) { self.n += 1 }
}
fn make() -> Cell { return Cell { n: 2 } }
fn items() -> [i32] { return [2] }
fn set(mut n: i32) { n = 3 }
enum State { Empty, Full(str) }
fn reset(mut s: State) { s = State.Empty }
"#;
    for stmt in [
        "3 = 4",
        "1 += 1",
        "make().n = 7",
        "items()[0] = 8",
        "State.Empty = State.Full(\"x\")",
        "set(mut 3)",
        "set(mut 1 + 2)",
        "set(mut make().n)",
        "set(mut items()[0])",
        "reset(mut State.Empty)",
    ] {
        assert_rejected(&format!("{pre}fn main() {{ {stmt} }}"), "E201");
    }
    assert_rejected("fn main() { missing = 4 }", "E206");
    assert_ownership_modes(
        "writable.ms",
        &format!(
            "{pre}{}",
            r#"
fn main() {
    make().bump()
    var cells = [make()]
    cells[0].n = 7
    set(mut cells[0].n)
    cells[0].bump()
    assert cells[0].n == 4
    var state = State.Full("a" + "b")
    reset(mut state)
    assert state == State.Empty
}"#
        ),
        "",
    );
}

#[test]
fn a_bare_variant_is_a_fresh_value_even_in_a_move_only_enum() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
type Guard : Drop {
    n: i32
    fn drop(mut self) { print(self.n) }
}
enum State { Empty, Full(Guard) }
fn empty() -> State { return State.Empty }
fn consume(take a: State, take b: State) {}
fn work() {
    consume(State.Empty, State.Empty)
    consume(take State.Empty, take State.Empty)
    let xs = [State.Empty, empty()]
    let State.Empty = State.Empty else { return }
    let opt = some(State.Empty)
    var value = State.Full(Guard { n: 42 })
    let prior = replace(mut value, State.Empty)
    consume(take prior, take value)
    assert len(xs) == 2
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("fresh_variants.ms", src, "42\n");
    let shadow = "enum State { Empty, Full(str) }\ntype Holder { Empty:State }\nfn eat(take s:State) {}\nfn main() { let State=Holder{Empty:State.Empty}\n";
    assert_rejected(&format!("{shadow}eat(State.Empty) }}"), "E203");
    assert_rejected(&format!("{shadow}eat(take State.Empty) }}"), "E215");
}

#[test]
fn checked_enum_construction_is_uniform_across_modules_and_substitution() {
    let dir = std::env::temp_dir().join(format!("minst_variant_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let defs = "pub enum B { V(u8), Missing }\npub enum G<T> { V(T), Missing }\n";
    fs::write(dir.join("model.ms"), defs).unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    for (prefix, ty) in [
        (defs, "B"),
        (defs, "G<u8>"),
        ("use model as m\n", "m.B"),
        ("use model as m\n", "m.G<u8>"),
    ] {
        for (expr, code) in [
            ("V", "E204"),
            ("V()", "E204"),
            ("V(n)", "E207"),
            ("V(none)", "E207"),
            ("V(300)", "E225"),
            ("V(1+2+300)", "E225"),
        ] {
            let src = format!("{prefix}fn main() {{\nlet n:i32=300\nlet x={ty}.{expr}\n}}");
            let ds = check_source(file, &src);
            assert!(ds.iter().any(|d| d.code == code), "{src}: {ds:?}");
            assert!(compile_to_llvm_ir(file, &src).llvm_ir.is_none());
        }
    }
    assert_native_pair(
        file,
        r#"use model as m
fn consume(take first:m.B, take second:m.B, take third:m.G<u8>) {}
fn main() {
    consume(m.B.Missing, m.B.Missing, m.G<u8>.Missing)
    let n:i32 = 300
    let x = m.B.V(n as u8)
    assert x != m.B.Missing
    let v = m.G<u8>.V(15)
    assert v != m.G<u8>.Missing
    match v {
        m.G.V(k) => print(k)
        m.G.Missing => print(0)
    }
}
"#,
        "15\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn literal_ranges_visit_both_operands_but_do_not_cross_casts() {
    for rhs in [
        "(1+2)+300",
        "1+(2+300)",
        "1+2+300",
        "(1+2)+(300+1)",
        "-(1+300)",
        "1+(2+-1)",
        "1+2+(600>>2)",
    ] {
        assert_rejected(&format!("fn main() {{let x:u8={rhs}}}"), "E225");
        assert_rejected(
            &format!("fn id<T>(x:T)->T {{return x}}\nfn main() {{let x=id<u8>({rhs})}}"),
            "E225",
        );
    }
    assert_native_pair(
        "widths.ms",
        r#"fn main(){
        let d:i32 = 2
        let small:u8 = (300/d) as u8
        let wide:u64 = 1+2+3000000000
        let min:i8 = -128
        assert min < 0 && wide == 3000000003
        print(small)
    }"#,
        "150\n",
    );
}

#[test]
fn all_explicit_type_references_require_visible_declarations() {
    for src in [
        "fn unused(x: Missing?) {}",
        "fn unused()->[Missing]{return []}",
        "type A<T> { item: Result<T, Missing> }",
        "enum A<T>{V(T, [Missing])}",
        "trait Job { fn run(self, x:Missing) }",
        "extern fn raw(x:Missing)",
        "fn main(){let x=Map<str,Missing>.new()}",
        "fn main(){let x=size_of<Missing>()}",
        "enum B<T>{Unit}\nfn main(){let v=B<Missing>.Unit}",
        "fn main(){let x:Missing?=none}",
    ] {
        assert_rejected(src, "E206");
    }
    assert_rejected("fn main(){let v:absent.Id?=none}", "E217");
    let dir = std::env::temp_dir().join(format!("minst_types_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("model.ms"),
        "type Hidden {v:i32}\nenum State { Idle }\npub type Box<T>{pub v:T}\n",
    )
    .unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    for (stmt, code) in [
        ("fn f(x:m.Hidden){}", "E216"),
        ("fn f(){let v:m.State?=none}", "E216"),
        ("fn f(){let v:m.Box<m.Hidden>?=none}", "E216"),
        ("fn f(){let v:m.Unknown?=none}", "E206"),
    ] {
        let src = format!("use model as m\n{stmt}");
        let ds = check_source(file, &src);
        assert!(ds.iter().any(|d| d.code == code), "{src}: {ds:?}");
        assert!(compile_to_llvm_ir(file, &src).llvm_ir.is_none());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unresolved_constructors_and_untyped_comparisons_stop_at_check() {
    for stmt in [
        "return none",
        "return err(2)",
        "return ok(1)",
        "return []",
        "let a:T=none\nreturn x",
    ] {
        assert_rejected(&format!("fn f<T>(x:T)->T {{ {stmt} }}"), "E207");
    }
    for e in [
        "1==none",
        "none==none",
        "none!=1",
        "[]==[]",
        "1 == err(2)",
        "ok(1)==1",
    ] {
        assert_rejected(&format!("fn main(){{print({e})}}"), "E207");
    }
    assert_native_pair(
        "resolved.ms",
        r#"fn empty<T>(x:T)->T? { return none }
fn main(){
    let x:i32?=empty(3)
    let y:Result<i32,str>=ok(4)
    assert none==x && x==none
    assert ok(4)==y && y!=err("bad")
    print(1)
}"#,
        "1\n",
    );
}

fn checked_roundtrip(source: &str, expected: &str) {
    let formatted = minst::fmt::format_source("roundtrip.ms", source).unwrap();
    assert_eq!(
        minst::fmt::format_source("roundtrip.ms", &formatted).unwrap(),
        formatted
    );
    assert_native_pair("roundtrip.ms", &formatted, expected);
}

#[test]
fn range_after_propagation_formats_in_one_pass() {
    checked_roundtrip(
        r#"type Row { n:i32 }
fn sum(first:i32?, row:Row?)->i32? {
    var total = row?.n ?? 0
    for i in first? ..= 4 { total+=i }
    for i in first? .. 4 { total+=i }
    for i in first? /* keep */ ..= 3 { total-=i }
    return some(total)
}
fn main() {
    assert sum(none, none) == none
    print(sum(some(2), some(Row{n:1})) ?? 0)
}"#,
        "10\n",
    );
    let source = "fn main(){ 1 |> prnit }";
    let diags = check_source("pipeline.ms", source);
    let unknown = diags.iter().find(|d| d.code == "E206").unwrap();
    assert_eq!(unknown.span.offset, source.find("prnit").unwrap());
    assert_eq!(unknown.span.len, "prnit".len());
}

#[test]
fn casts_are_scalars_and_match_arms_own_their_separators() {
    let source = r#"type Box<T> { item: T }
fn decode(v:i32?)->i32 {
    match v { some(n)=>return n, none=>return 0, }
}
fn stop(v:bool) {
    match v {true=>return, false=>assert !v}
}
fn main(){
    let x = 3
    let end:i64 = 4
    assert x as i64<4 && x as i64 < end
    assert x as i64<=end && x as i64>=3
    let b:Box<Box<i32>>=Box<Box<i32>>{item:Box<i32>{item:5}}
    let n=match true {true=>b.item.item, false=>0}
    for i in 0..4 {
        match i {0=>continue, 1=>assert true, 2=>break, _=>{assert false},}
    }
    stop(true)
    match n {5=>{print(decode(some(n)))}, _=>assert false}
}"#;
    checked_roundtrip(source, "5\n");
    assert_rejected("fn main(){let x=match true {true=>3 false=>4}}", "E114");
    assert_rejected("fn main(){match true {true=>{} false=>{}}}", "E114");
    assert_rejected("fn main(){return, print(1)}", "E114");
    assert_rejected("fn main(){let n=3\nprint(n as i64 < 4 < 5)}", "E125");
}

#[test]
fn callback_holes_can_propagate_and_member_chains_can_continue() {
    let source = r#"type Data { field:i32
    fn read(self)->i32{return self.field}
}
fn main(){
    let a=Data{field:7}
    let x=a
        .read()
    let y=some(a)
        ?.field
        ?? 0
    let absent:Data?=none
    let z=absent
        ?.read() ?? 3
    let xs=[some(1),none,some(2)]
    let fast=xs |> filter_map(some(_?))
    assert fast == filter_map(xs,(v)=>some(v?))
    assert fast == [1,2]
    assert fast |> map(_, _*2) == [2,4]
    print(x+y+z)
}"#;
    checked_roundtrip(source, "17\n");
    for code in [
        "[1] |> map(_)",
        "map([1],_)",
        "[1] |> map(_ + _)",
        "[1] |> map(if _ > 0 { 1 } else { 0 })",
    ] {
        assert_rejected(&format!("fn main(){{let x={code}}}"), "E210");
    }
}

#[test]
fn lint_discarded_result_calls_only_at_discard_sites() {
    let source = r#"
use std.str
type Job {
    fn run(self) -> Result<(), str> { return err("failed") }
}
fn check(s: str) -> Result<i32, str> { return parse<i32>(s) }
fn other() -> Result<(), i32> {
    check("bad")
    return ok(())
}
fn main() -> Result<(), str> {
    let job = Job {}
    job.run()
    "3" |> check
    str.from_bytes([65])
    match true {
        true => check("0")
        false => { let _ = check("x") }
    }
    let kept = check("8")
    let _ = check("bad")
    check("1")?
    match check("2") { ok(_) => {}, err(e) => return err(e) }
    let chosen = match true { true => check("8"), false => check("9") }
    assert chosen == kept
    let _ = other()
    return ok(())
}
"#;
    assert!(check_source("result_lint.ms", source).is_empty());
    let ds = minst::lint_source("result_lint.ms", source);
    assert_eq!(ds.len(), 5, "{ds:?}");
    for (i, d) in ds.iter().enumerate() {
        assert_eq!(d.code, "W206");
        assert_eq!(d.severity, minst::diagnostic::Severity::Warning);
        let hint = d.hint.as_deref().unwrap();
        assert_eq!(hint.contains("`?`"), i != 0);
        assert!(hint.contains("`let _"));
    }
    assert!(format_diagnostics_json(&ds).contains("\"ok\":true"));
    assert_ownership_modes("result_lint.ms", source, "");
}

#[test]
fn grouping_and_unused_expression_warnings_are_opt_in() {
    let source = r#"fn inc(x:i32)->i32{return x+1}
fn main(){
    let n=some(4) ?? 3 |> inc
    let m=(some(4) ?? 3) |> inc
    let z=some(4) ?? (3 |> inc)
    let c=some(5) ?? inc(1 |> inc)
    let d=5
        - 2
    let _=1+2
    inc(4)
    assert n==4 && m==5 && z==4 && c==5 && d==5
    print(n)
}"#;
    assert!(check_source("lint.ms", source).is_empty());
    let ds = minst::lint_source("lint.ms", source);
    assert_eq!(
        ds.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        ["W204", "W205"],
        "{ds:?}"
    );
    assert!(
        ds.iter()
            .all(|d| d.severity == minst::diagnostic::Severity::Warning && d.hint.is_some())
    );
    assert!(format_diagnostics_json(&ds).contains("\"ok\":true"));
    checked_roundtrip(source, "4\n");
}

#[test]
fn typed_branch_joins_work_in_functions_lambdas_and_match() {
    checked_roundtrip(
        r#"extern fn __minst_live_alloc_count() -> i64
fn validate(v:i32) -> Result<i32,str> {
    return if v>0 {ok(v)} else {err("bad {v}")}
}
fn compare(xs:[i32]) {
    let a=xs |> try_map(validate)
    let b=xs |> try_map((v)=>if v>0 {ok(v)} else {err("bad {v}")})
    let c=xs |> try_map((v)=>{return if v>0 {ok(v)} else {err("bad {v}")} })
    let d=xs |> try_map((v)=>match v>0 {false=>err("bad {v}"),true=>ok(v)})
    let e=xs |> try_map((v)=>{
        if v<0 {return err("bad {v}")}
        return if v==0 {err("bad {v}")} else {ok(v)}
    })
    assert a==b && b==c && c==d && d==e
}
fn scoped(i:i32){
    let local=if i==0 {err("bad {i}")} else {ok([i])}
    let second=match i {0=>err("bad {i}"),_=>ok([i])}
    assert local==second
    let nested=if i>0 {ok(i)} else if i==0 {err("zero")} else {ok(1)}
    if i==0 {assert nested==err("zero")}
    let opt=if i==0 {none} else {some("value {i}")}
    assert (opt==none)==(i==0)
    let words=["1", "2"] |> try_map((s)=>{
        let n=parse<i32>(s)?
        return if n>1 {ok(n)} else {ok(0)}
    })
    assert words==ok([0,2])
    compare([1,2,3])
    compare([1,0,3])
    compare([-1,2,3])
}
fn main(){
    let before=__minst_live_alloc_count()
    for i in 0..16 {scoped(i)}
    assert __minst_live_alloc_count()==before
    print(42)
}"#,
        "42\n",
    );
}

#[test]
fn fallback_infers_from_context_without_repeating_or_eagerly_evaluating_values() {
    checked_roundtrip(
        r#"fn bump(mut calls:i32)->i32 {
    calls+=1
    return 5
}
fn choose<T>(item:T)->T {return none ?? item}
fn main(){
    var calls=0
    let n=none ?? bump(mut calls)
    let m=some(7) ?? bump(mut calls)
    let fixed:u8=none ?? 5
    let wide:u64=none ?? 3000000000
    let typed:i32?=none ?? none
    let list:[i32]=none ?? []
    let early=none ?? some(2) ?? bump(mut calls)
    let value=none ?? if true {ok(1)} else {err("bad")}
    assert calls==1 && n==5 && m==7 && fixed==5
    assert choose("text")=="text" && choose(1)==1
    assert wide==3000000000 && typed==none && is_empty(list)
    assert early==2 && value==ok(1)
    let byte:u8=3
    let first=if true {2} else {byte}
    let second=if true {byte} else {2}
    assert first==2 && second==3
    print(none ?? 5)
}"#,
        "5\n",
    );
}

#[test]
fn incomplete_or_incompatible_branch_types_are_never_lowered() {
    for rhs in [
        "none ?? none",
        "1 ?? 2",
        "if true {ok(2)} else {ok(1)}",
        "[1] |> map((v)=>if v>0 {ok(v)} else {7})",
        "[1] |> map((v)=>if v>0 {none} else {7})",
        "[1] |> try_map((v)=>if v>0 {err(1)} else if v==0 {ok(true)} else {ok(1)})",
        "[1] |> try_map((v)=>if v>0 {ok(1)} else if v==0 {err(4)} else {err(\"oops\")})",
        "[1] |> try_map((v)=>match v {0=>ok(v), _=>ok(3)})",
    ] {
        assert_rejected(&format!("fn main(){{let n={rhs}}}"), "E207");
    }
    assert_rejected("fn main(){let n:u8=none ?? 300}", "E225");
    assert_rejected(
        "fn main(){let a:u8=5\nlet r=[1] |> map((v)=>if v>0 {300}else{a})}",
        "E225",
    );
    assert_rejected("fn main(){let a:i32=2\nlet n:u8=none ?? a}", "E207");
}

#[test]
fn value_match_requires_a_store_on_every_live_edge() {
    for arm in [
        "{}",
        "{ print(1) }",
        "assert true",
        "{ assert true }",
        "{ if flag { return 1 } }",
    ] {
        for arms in [
            format!("true => 7, false => {arm}"),
            format!("false => {arm}, true => 7"),
        ] {
            assert_rejected(
                &format!(
                    "fn f(flag: bool) -> i32 {{return match flag {{{arms}}}}}\nfn main() {{}}"
                ),
                "E207",
            );
        }
    }
    assert_native_pair(
        "flow.ms",
        r#"
fn pick(flag: bool) -> i32 {
    let n = match flag { true => 7, false => { return 5 } }
    return n
}
fn main() {
    match false { true => {}, false => assert true }
    for n in 0..6 {
        let value = match n { 0 => continue, 3 => break, _ => n }
        print(value)
    }
    print(pick(true))
    print(pick(false))
}
"#,
        "1\n2\n7\n5\n",
    );
}

#[test]
fn generic_bounds_hold_for_all_type_uses() {
    let decls =
        "pub type Slot<T: Numeric> { pub value: T }\npub enum Flag<T: Numeric> { Value(T) }\n";
    let dir = std::env::temp_dir().join(format!("minst_bounds_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("model.ms"), decls).unwrap();
    let file = dir.join("main.ms");
    let file = file.to_str().unwrap();
    for (prefix, ns) in [(decls, ""), ("use model as m\n", "m.")] {
        for body in [
            "fn main() {let x=$Slot<str>{value:\"s\"}}",
            "fn main() {let x=$Slot{value:\"s\"}}",
            "fn main() {let x:$Slot<str>?=none}",
            "fn main() {let x:$Flag<str>?=none}",
            "fn main() {print(size_of<$Slot<str>>())}",
            "fn main() {let x:Map<str,[$Flag<str>?]>=Map<str,[$Flag<str>?]>.new()}",
            "fn f<T>(x:$Slot<T>) {}\nfn main() {}",
            "type Bad { value: $Flag<str> }\nfn main() {}",
        ] {
            let src = format!("{prefix}{}", body.replace('$', ns));
            let ds = check_source(file, &src);
            assert!(ds.iter().any(|d| d.code == "E211"), "{src}: {ds:?}");
            assert!(compile_to_llvm_ir(file, &src).llvm_ir.is_none());
        }
    }
    assert_native_pair(
        file,
        r#"use model as m
fn get_value<T: Numeric>(x: m.Slot<T>) -> T { return x.value }
fn main() {
    let x = m.Slot<u8> { value: 42 }
    let y: m.Flag<i64>? = none
    assert y == none
    print(get_value(x))
}
"#,
        "42\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn resolved_widths_are_independent_of_consumers_and_operand_order() {
    for bad in [
        "print((if true { 257 } else { n }) == n)",
        "print(n == (if true { 257 } else { n }))",
        "print((match false { true => n, false => 300 }) as i32)",
        "print((if true { 1 + 2 + 300 } else { n }) as i64)",
        "print((if true { -1 } else { n }) as u64)",
        "print(\"value={if true { 300 } else { n }}\")",
        "let xs = [n, 300]",
        "print(get([300, n], 0) ?? 0)",
        "print([n, 1 + 2 + 300][1])",
        "for v in [300, n] { print(v) }",
        "print(get([small, 150], 1) ?? 0)",
        "let z = [1] |> map((v) => { if v > 0 { return 300 }\nreturn n })",
        "let z = [1] |> map((v) => { if v > 0 { return n }\nreturn 300 })",
        "let z = if true { ok(300) } else if false { ok(n) } else { err(5) }",
    ] {
        let src = format!("fn main() {{\nlet n: u8 = 1\nlet small: i8 = 0\n{bad}\n}}");
        assert_rejected(&src, "E225");
    }
    assert_native_pair(
        "width_joins.ms",
        r#"
fn main() {
    let n: u8 = 1
    let v: i8 = 0
    assert [v, -128][1] == -128
    assert (if true {255} else {n}) as i32 == 255
    assert (if true {300 as u8} else {n}) as i32 == 44
    let wide: [u64] = [4294967296, 2]
    assert wide[0] == 4294967296
    let d: i32 = 2
    assert (300 / d) as u8 == 150
    print(get([255, n], 0) ?? 0)
}
"#,
        "255\n",
    );
}

#[test]
fn constructor_joins_reach_the_first_list_element_without_replaying_effects() {
    assert_native_pair(
        "typed_lists.ms",
        r#"
extern fn __minst_live_alloc_count() -> i64
fn once(mut calls: i32) -> i32 {
    calls += 1
    return 4
}
fn head<T>(x: T) -> T? { return [none, some(x)][1] }
fn run(i: i32) {
    var calls = 0
    let list = [none, some(once(mut calls))]
    assert calls == 1
    assert list == [none, some(4)]
    assert len([none, some(4)]) == 2
    assert get([none, some(4)], 1) == some(some(4))
    assert [some(4), none][1] == none
    let matrix = [[], [i]]
    assert matrix[1][0] == i
    let answers = [err("bad {i}"), ok(i)]
    assert answers[1] == ok(i)
    assert head("item {i}") == some("item {i}")
    assert head(i) == some(i)
    let result = map([], (v: i32) => v + 1)
    assert len(result) == 0
    let last = fold([1, 2], none, (x, y) => some(y))
    assert last == some(2)
}
fn main() {
    let base = __minst_live_alloc_count()
    for i in 0..12 { run(i) }
    assert base == __minst_live_alloc_count()
    print(42)
}
"#,
        "42\n",
    );
}

#[test]
fn unresolved_values_do_not_reach_llvm() {
    for bad in [
        "none",
        "none ?? none",
        "none ?? []",
        "ok(1)",
        "err(2)",
        "some(none)",
        "[]",
        "print(\"value={none}\")",
        "match none { none => {}, some(x) => {} }",
        "match true { true => none, false => {} }",
        "map([], (i) => i)",
        "let x = [none, none]",
        "let x = [none, some(1), some(false)]",
        "let x = [ok(1), err(2), err(false)]",
    ] {
        assert_rejected(&format!("fn main() {{\n{bad}\n}}"), "E207");
    }
}

#[test]
fn named_values_constrain_all_callback_paths_and_nested_results() {
    assert_native_pair(
        "returns.ms",
        r#"
fn main() {
    let n: u8 = 1
    let xs = [0, 1]
    let a = xs |> map((v) => if v > 0 { 2 } else { n })
    let b = xs |> map((v) => { if v > 0 { return 2 }
        return n })
    let c = xs |> map((v) => { if v == 0 { return n }
        return 2 })
    let d = xs |> map((v) => match v { 0 => n, _ => 2 })
    let first = if true { ok(n) } else if false { ok(2) } else { err("bad") }
    let second = if true { ok(1) } else if false { ok(n) } else { err("bad") }
    let out: [u8] = [1, 2]
    assert a == out && b == out && c == out && d == out
    assert first == second
    print(b[1])
}
"#,
        "2\n",
    );
    for value in ["return m", "return -1 as i32"] {
        assert_rejected(
            &format!(
                "fn main() {{let n:u8=1\nlet m:i32=2\nlet x=[1] |> map((v)=>{{if v>0 {{return n}}\n{value}}})}}"
            ),
            "E207",
        );
    }
}

#[test]
fn unresolved_parse_and_callable_values_stop_before_ir() {
    for bad in [
        "parse(\"42\")",
        "parse<i32>(1)",
        "let p: Result<str,str> = parse(\"42\")",
        "let p: Result<i32,i32> = parse(\"42\")",
        "let f=(n:i32)=>n+1",
        "(n:i32)=>n+1",
        "let f=print",
        "let f=str.trim",
        "let xs=map([\"4\"], parse)",
    ] {
        assert_rejected(&format!("use std.str\nfn main() {{\n{bad}\n}}"), "E207");
    }
    assert_native_pair(
        "parse_context.ms",
        r#"use std.str
fn main() {
    let n: Result<i32, str> = parse("42")
    let xs = [" 42 "] |> map(str.trim) |> map(parse<i32>)
    assert n == xs[0]
    print(41 |> (x) => x + 1)
}"#,
        "42\n",
    );
}

#[test]
fn json_floats_roundtrip_through_both_codecs_and_a_host_parser() {
    let samples = [
        0.0,
        -0.0,
        1.0,
        -42.0,
        0.12345678912345678,
        1.234_567_891_234_568e-7,
        1.0000000000000002,
        1e-307,
        1e-320,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        -f64::MAX,
        9007199254740991.0,
        9007199254740992.0,
    ];
    let mut src = String::from(
        r#"use std.json
extern fn __minst_live_alloc_count() -> i64
fn show(x:f64) {
    let v = json.Value.Float(x)
    let encoded = json.stringify(v)
    assert encoded == json.stringify_pretty(v,2)
    assert json.parse(encoded) == ok(v)
    print(encoded)
}
fn main() {
    let before = __minst_live_alloc_count()
    let z=0.0
    assert json.stringify(json.Value.Float(z/z)) == "null"
    assert json.stringify(json.Value.Float(1.0/z)) == "null"
"#,
    );
    for x in samples {
        src.push_str(&format!("    show({x:?})\n"));
    }
    src.push_str("    assert before == __minst_live_alloc_count()\n}\n");
    let (text, ir) = compile_and_run("decimal.ms", &src);
    assert_eq!(text.lines().count(), samples.len());
    for (s, x) in text.lines().zip(samples) {
        assert_eq!(
            s.parse::<f64>().unwrap().to_bits(),
            x.to_bits(),
            "{x} -> {s}"
        );
    }
    let opt = run_verified_ir(&ir, "O2");
    assert!(opt.status.success());
    assert_eq!(opt.stdout, text.as_bytes());
}

#[test]
fn lsp_scopes_references_and_edits_to_one_parameter_declaration() {
    let mut frames = Vec::new();
    let mut send = |body: String| {
        frames.extend_from_slice(
            format!("Content-Length: {}\r\n\r\n{}", body.len(), body).as_bytes(),
        );
    };
    send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.into());
    send(r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///a.ms","text":"fn a(n:i32)->i32 { return n+1 }\nfn b(n:i32)->i32 { return n+2 }\nfn main(){ print(a(1)+b(2)) }"}}}"#.into());
    for (id, method) in [
        (2, "references"),
        (3, "prepareRename"),
        (4, "rename"),
        (5, "hover"),
    ] {
        send(format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"textDocument/{method}","params":{{"textDocument":{{"uri":"file:///a.ms"}},"position":{{"line":0,"character":5}},"context":{{"includeDeclaration":true}},"newName":"a_value"}}}}"#
        ));
    }
    let mut out = vec![];
    minst::lsp::run_server(&mut std::io::Cursor::new(frames), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let answer = |id| {
        text.split("Content-Length: ")
            .find(|s| s.contains(&format!("\"id\":{id},")))
            .unwrap()
    };
    assert_eq!(answer(3).matches("\"placeholder\":\"n\"").count(), 1);
    assert_eq!(answer(4).matches("\"newText\":\"a_value\"").count(), 2);
    assert!(answer(5).contains("n: i32"), "{}", answer(5));
    for id in [2, 4] {
        let response = answer(id);
        assert_eq!(response.matches("\"start\":").count(), 2);
        assert!(response.contains(r#""start":{"line":0,"character":5}"#));
        assert!(response.contains(r#""start":{"line":0,"character":26}"#));
        assert!(!response.contains("\"line\":1"));
    }
}

#[test]
fn bom_formatter_edits_preserve_suffixes_and_member_projections() {
    let plain = r#"type Box { text: str }
fn main(){
 let text = "한🚀"
 let x:Result<i32,str>=ok(3)
 let y:i32??=some(some(5))
 print(Box {text:text}.text)
 assert x == ok(3)
 assert ((y ?? none) ?? 0) == 5
}
"#;
    let source = format!("\u{feff}{}", plain.replace('\n', "\r\n"));
    let fmt = |s| minst::fmt::format_source("bom.ms", s).unwrap();
    let canonical = fmt(&source);
    assert_eq!(canonical, fmt(plain));
    assert_eq!(canonical, fmt(&canonical));
    assert!(canonical.contains("Box { text }.text"));
    assert!(canonical.contains("i32?? ="));
    for src in [&source, &canonical] {
        let (out, _) = compile_and_run("bom.ms", src);
        assert_eq!(out, "한🚀\n");
    }
}

#[test]
fn formatter_preserves_propagation_before_optional_access_and_ordered_edits() {
    let source = r#"type P { n: i32 }
fn id<T>(v: T) -> T { return v }
fn lookup(x: P??) -> i32? {
    return x? ?.n
}
fn main(){
    let n = 7
    let pair:Result<Result<P,str>,Result<i32,str>>=ok(ok(P{n:n}))
    let both:P??=some(some(P{n: /* keep */ n}))
    assert pair == ok(ok(P{n:n}))
    assert lookup(both) == some(7)
    assert lookup(some(none)) == none
    assert lookup(none) == none
    let other:Result<P,str>=ok(P{n:n})
    let missing:i32??=none
    let kept = id /* generic */ <Result<P,str> >(other)
    assert kept == other
    assert n < n + 1
    assert (n >> 1) >= 3
    assert other == ok(P{n})
    assert missing == none
}"#;
    let formatted = minst::fmt::format_source("boundaries.ms", source).unwrap();
    for expected in [
        "x? ?.n",
        "P?? = some",
        "i32?? = none",
        "P { n }",
        "/* keep */",
        "id /* generic */ <Result<P, str>>(other)",
        "n < n + 1",
        "(n >> 1) >= 3",
        ">> = ok",
        "str> = ok",
    ] {
        assert!(formatted.contains(expected), "{expected} in {formatted}");
    }
    assert_ownership_modes("boundaries.ms", source, "");
}

#[test]
fn rng_ranges_match_reference_across_word_sizes() {
    // Compare with an independent, wider calculation over the very same PCG
    // words. Check the next raw word as well, including after rejection.
    let ranges = [
        (7i64, -4i64),
        (3, 3),
        (3, 4),
        (-5, 5),
        (i64::MIN, i64::MIN + 17),
        (-2_147_483_648, 2_147_483_647),
        (-2_147_483_648, 2_147_483_648),
        (0, 4_294_967_297),
        (i64::MIN, 1),
        (-11_000_000_000, 23_000_000_000),
        (i64::MAX - 9_000_000_000, i64::MAX),
        (i64::MIN, i64::MAX),
    ];
    let mut source = String::from(
        r#"use std.rand
fn sample(lo: i64, hi: i64) {
    var r = rand.Rng.seeded(7)
    for i in 0..24 {
        print(r.next_range(lo, hi))
    }
    print(r.next_u32())
}
fn main() {
    var raw = rand.Rng.seeded(7)
    for i in 0..256 {
        print(raw.next_u32())
    }
"#,
    );
    for (lo, hi) in ranges {
        source.push_str(&format!("    sample({lo}, {hi})\n"));
    }
    source.push_str("}\n");
    let (out, ir) = compile_and_run("rng_full_range.ms", &source);
    let mut lines = out.lines().map(|n| n.parse::<i128>().unwrap());
    let words: Vec<_> = lines.by_ref().take(256).collect();
    let mut discarded = 0;
    for (lo, hi) in ranges {
        let width = i128::from(hi) - i128::from(lo);
        let mut raw = words.iter().copied();
        for _ in 0..24 {
            let mut expected = i128::from(lo);
            if width > 1 {
                let bits = if width <= 1i128 << 32 { 32 } else { 64 };
                let cutoff = (1i128 << bits) % width;
                loop {
                    let mut x = raw.next().unwrap();
                    if bits == 64 {
                        x = (x << 32) | raw.next().unwrap();
                    }
                    if x >= cutoff {
                        expected += x % width;
                        break;
                    }
                    discarded += 1;
                }
            }
            assert_eq!(lines.next(), Some(expected), "[{lo}, {hi})");
        }
        assert_eq!(lines.next(), raw.next(), "stream position for [{lo}, {hi})");
    }
    assert!(discarded > 0);
    assert_eq!(lines.next(), None);
    let opt = run_verified_ir(&ir, "O2");
    assert!(opt.status.success());
    assert_eq!(opt.stdout, out.as_bytes());
}

#[test]
fn adjacent_optional_16_bit_list_stores_survive_full_lto() {
    let source = r#"
extern fn __minst_live_alloc_count() -> i64
fn exercise() {
    let v: i16 = 32766
    print((get([some(v), some(-32768)], 1) ?? none) ?? v)
    let u: u16 = 65534
    print((get([some(u), some(65535)], 1) ?? none) ?? u)
    var values: [i16?] = []
    values.push(some(v))
    values.push(some(-32768))
    print(values[1] ?? 0)
    values[0] = some(-23)
    values[1] = none
    print(values[0] ?? 0)
    print(values[1] ?? 51)
    let missing = [none, some(u), some(500), none]
    print(missing[1] ?? 0)
    print(missing[3] ?? 456)
}
fn main() {
    let before = __minst_live_alloc_count()
    exercise()
    assert before == __minst_live_alloc_count()
}
"#;
    let (out, ir) = compile_and_run("optional16.ms", source);
    assert_eq!(out, "-32768\n65535\n-32768\n-23\n51\n65534\n456\n");
    for level in ["O1", "O2", "O3", "Oz"] {
        let result = run_verified_ir(&ir, level);
        assert!(result.status.success(), "{level}: {result:?}");
        assert_eq!(result.stdout, out.as_bytes(), "{level}");
    }
}

#[test]
fn both_structural_operands_use_the_same_checked_representation() {
    for (ty, bad) in [
        ("i8", "129"),
        ("u8", "257"),
        ("i16", "65537"),
        ("u16", "65537"),
    ] {
        for container in ["some(@)", "[@]", "[some(@)]", "some([@])", "[[some(@)]]"] {
            let fixed = container.replace('@', "n");
            let large = container.replace('@', bad);
            for op in ["==", "!="] {
                for (left, right) in [(&fixed, &large), (&large, &fixed)] {
                    assert_rejected(
                        &format!("fn main() {{\nlet n: {ty} = 1\nprint({left} {op} {right})\n}}"),
                        "E225",
                    );
                }
            }
        }
    }
    assert_rejected("fn main() { let n: u8 = !257 }", "E225");
    assert_native_pair(
        "width_eq.ms",
        r#"
fn main() {
    let n: u8 = 255
    let lo: i16 = -32768
    assert [some(n)] == [some(255)]
    assert some([255]) == some([n])
    assert some(n) != some(257 as u8)
    assert [[lo]] == [[-32768]]
    assert [some(0)] != [some(lo)]
    let v: u8? = none
    assert none == v && v == none
    if some(n) == some(255) { print(7) }
}
"#,
        "7\n",
    );
}

#[test]
fn casts_use_the_exact_token_before_float_and_character_conversion() {
    let mut s = String::from("fn main() {\n");
    for (i, literal) in [
        "65",
        "0xD800",
        "1114111",
        "2147483648",
        "4294967296",
        "0x100000041",
        "18446744073709551615",
    ]
    .iter()
    .enumerate()
    {
        s.push_str(&format!("let v{i}: u64 = {literal}\n"));
        for target in ["f32", "f64", "char", "u8", "i64", "bool"] {
            s.push_str(&format!(
                "assert ({literal} as {target}) == (v{i} as {target})\n"
            ));
        }
    }
    s.push_str(
        r#"
    assert (0x100000041 as char) == '�'
    assert (4294967296 as f64) == 4294967296.0
    assert ((-4294967296) as f64) == -4294967296.0
    assert (300 as u8) == 44
    print((300 / 2) as u8)
}
"#,
    );
    assert_native_pair("casts.ms", &s, "150\n");
}

#[test]
fn complement_rejects_aggregates_unit_and_weak_bounds() {
    for (value, binding) in [
        ("[1]", ""),
        ("some(1)", ""),
        ("()", ""),
        ("1.0", ""),
        ("'x'", ""),
        ("ok(3)", ": Result<i32,str>"),
        ("Map<str,i32>.new()", ""),
        ("Box<i32> { v: 2 }", ""),
        ("none", ": i32?"),
    ] {
        assert_rejected(
            &format!(
                "type Box<T> {{ v: T }}\nfn main() {{\nlet a{binding} = {value}\nprint(!a)\n}}"
            ),
            "E207",
        );
    }
    for expr in ["!()", "!some(1)", "![1]", "!none", "!ok(1)", "!![2]"] {
        assert_rejected(&format!("fn main() {{ print({expr}) }}"), "E207");
    }
    assert_rejected("fn inv<T: Numeric>(x:T) -> T { return !x }", "E207");
    assert_native_pair(
        "complement.ms",
        "fn main() {\nlet x:u8 = 3\nassert !x == 252\nassert !false\nprint(!0)\n}",
        "-1\n",
    );
}

#[test]
fn generic_binders_validate_unused_declarations_and_keep_forward_traits() {
    for (params, code) in [("T: UndefinedBound", "E207"), ("T, T", "E200")] {
        for decl in [
            "fn f<@>(v:T) -> T { return v }",
            "type X<@> { v:T }",
            "enum Y<@> { V(T) }",
            "trait Z<@> {}",
            "trait Z<@> { fn f(self, v:T) }",
            "type A { fn f<@>(self, v:T) {} }",
        ] {
            assert_rejected(&decl.replace('@', params), code);
        }
    }
    assert_rejected("type Wrap<T> { fn f<T>(self, v:T) {} }", "E200");
    let src = "type X<T: Later> { v:T }\nenum Y<T: Numeric> { V(T) }\ntrait Z<T: Later> {}\ntrait Later {}\nfn main() {}";
    assert!(check_source("forward.ms", src).is_empty());
}

#[test]
fn generic_calls_use_all_evidence_without_reordering_arguments() {
    let def = "fn pick<T>(x:T, y:T) -> T { return x }\n";
    for call in [
        "pick(300,n)",
        "pick(n,300)",
        "pick([300],[n])",
        "pick(some(n),some(300))",
        "pick<u8>(300,1)",
    ] {
        assert_rejected(
            &format!("{def}fn main() {{\nlet n:u8 = 1\nprint({call})\n}}"),
            "E225",
        );
    }
    for call in [
        "pick(x,y)",
        "pick(y,x)",
        "pick([x],[y])",
        "pick(some(y),some(x))",
    ] {
        assert_rejected(
            &format!("{def}fn main() {{\nlet x:u8=1\nlet y:i32=1\nprint({call})\n}}"),
            "E207",
        );
    }
    assert_native_pair(
        "order.ms",
        &format!(
            "{def}{}",
            r#"
type Duo<T> { a:T, b:T }
fn mixed<T>(x:T, ys:[T]) -> T { return x }
fn mark(i: i32) -> u8 { print(i)
    return i as u8 }
fn main() {
    let n: u8 = 2
    let wide: i64 = 3
    let y: u8 = pick(1,n)
    assert y == 1 && pick(n,1) == n
    assert pick([1],[n]) == [1]
    assert pick(some(1),some(n)) == some(1)
    assert pick(3000000000,wide) == 3000000000
    assert pick<u8>(1,n) == 1
    assert mixed(1,[n]) == 1
    let pair = Duo { a:1, b:n }
    assert pair.a == 1
    print(pick(mark(3),mark(4)))
}
"#
        ),
        "3\n4\n3\n",
    );
}

#[test]
fn directory_and_filtered_discovery_never_skip_failing_test_headers() {
    let dir = std::env::temp_dir().join(format!("minst_discovery_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.ms");
    let contents = [
        "\u{feff}test ",
        "test ",
        "test\t",
        "test    ",
        "test \t ",
        "/*head*/ test ",
        "test /*comment*/ ",
        "test",
    ]
    .iter()
    .enumerate()
    .map(|(i, h)| format!("{h}\"detect{i}\" {{ assert false }}\n"))
    .collect::<String>();
    fs::write(&bad, contents).unwrap();
    fs::write(dir.join("neighbor.ms"), "test \"pass\" { assert true }").unwrap();
    fs::write(
        dir.join("decoy.ms"),
        "// test \"hidden\" {}\nfn text() -> str { return \"test\" }",
    )
    .unwrap();
    for (path, filter, passed) in [(&bad, false, 0), (&dir, false, 1), (&dir, true, 0)] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_minst"));
        cmd.arg("test").arg(path).args(["--format", "json"]);
        if filter {
            cmd.args(["--filter", "detect"]);
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!out.status.success());
        assert!(
            text.contains(&format!("\"passed\":{passed},\"failed\":8")),
            "{text}"
        );
        for i in 0..8 {
            assert!(text.contains(&format!("detect{i}")), "{text}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn live_modules_refresh_consumers_across_open_change_save_close() {
    use minst::diagnostic::json_escape;
    let dir = std::env::temp_dir().join(format!("minst overlay live {}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dep.ms");
    let disk = "pub fn saved() -> i32 { return 41 }\n";
    fs::write(&path, disk).unwrap();
    let slash = dir.to_string_lossy().replace('\\', "/").replace(' ', "%20");
    let base = format!(
        "file://{}{}",
        if slash.starts_with('/') { "" } else { "/" },
        slash
    );
    let dep = format!("{base}/./dep.ms");
    let app = format!("{base}/app.ms");
    let src = "use dep\r\nfn main() {\r\n    print(dep.fresh())\r\n}\r\n";
    let fresh = "// changed\r\n/*🚀*/ pub fn fresh()->i32 {return 42}\r\n";
    let shifted = format!("\r\n{fresh}");
    let initialize = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#;
    let mut frames = format!("Content-Length: {}\r\n\r\n{initialize}", initialize.len());
    let mut send = |method: &str, args: String, id: usize| {
        let extra = if id == 0 {
            String::new()
        } else {
            format!(",\"id\":{id}")
        };
        let body = format!(
            r#"{{"jsonrpc":"2.0"{extra},"method":"textDocument/{method}","params":{args}}}"#
        );
        frames.push_str(&format!("Content-Length: {}\r\n\r\n{}", body.len(), body));
    };
    let open = |uri: &str, text: &str| {
        format!(
            r#"{{"textDocument":{{"uri":"{uri}","text":{},"version":1}}}}"#,
            json_escape(text)
        )
    };
    let request = |col| {
        format!(r#"{{"textDocument":{{"uri":"{app}"}},"position":{{"line":2,"character":{col}}}}}"#)
    };
    let change = |v, text: &str| {
        format!(
            r#"{{"textDocument":{{"uri":"{dep}","version":{v}}},"contentChanges":[{{"text":{}}}]}}"#,
            json_escape(text)
        )
    };
    send("didOpen", open(&app, src), 0);
    send("didOpen", open(&dep, fresh), 0);
    send("definition", request(15), 1);
    send("hover", request(15), 2);
    send("completion", request(14), 3);
    send("signatureHelp", request(20), 4);
    send(
        "didChange",
        change(2, &shifted).replace("/./dep.ms", "/dep.ms"),
        0,
    );
    send("definition", request(15), 5);
    send("didChange", change(3, disk), 0);
    send("hover", request(15), 6);
    send(
        "didSave",
        format!(
            r#"{{"textDocument":{{"uri":"{dep}"}},"text":{}}}"#,
            json_escape(fresh)
        ),
        0,
    );
    send("definition", request(15), 7);
    let reopened = format!("{base}/dep.ms");
    send("didOpen", open(&reopened, &shifted), 0);
    send("definition", request(15), 9);
    send("signatureHelp", request(20), 10);
    send(
        "didClose",
        format!(r#"{{"textDocument":{{"uri":"{dep}"}}}}"#),
        0,
    );
    send("completion", request(14), 8);
    let mut out = Vec::new();
    minst::lsp::run_server(&mut std::io::Cursor::new(frames), &mut out).unwrap();
    let wire = String::from_utf8(out).unwrap();
    let messages: Vec<_> = wire.split("Content-Length: ").skip(1).collect();
    let answer = |n| {
        *messages
            .iter()
            .find(|m| m.contains(&format!("\"id\":{n},")))
            .unwrap()
    };
    for (n, line) in [(1, 1), (5, 2), (7, 1)] {
        assert!(answer(n).contains(&dep), "{}", answer(n));
        assert!(
            answer(n).contains(&format!(r#""start":{{"line":{line},"character":14}}"#)),
            "{}",
            answer(n)
        );
    }
    for n in [2, 3, 4] {
        assert!(answer(n).contains("fresh"), "{}", answer(n));
    }
    assert!(!answer(3).contains("saved"));
    assert!(answer(6).contains("\"result\":null"));
    assert!(answer(8).contains("saved") && !answer(8).contains("fresh"));
    assert!(
        answer(9).contains(&reopened) && answer(9).contains(r#""start":{"line":2,"character":14}"#)
    );
    assert!(answer(10).contains("fresh"));
    let failed: Vec<_> = messages
        .iter()
        .filter(|m| m.contains("publishDiagnostics") && m.contains(&app))
        .map(|m| m.contains("E206"))
        .collect();
    assert_eq!(
        failed,
        [true, false, false, true, false, false, true],
        "{wire}"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), disk);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn negative_tokens_use_their_final_width_across_consumers() {
    assert_native_pair(
        "signed_contexts.ms",
        r#"fn first<T>(a: T, b: T) -> T { return a }
fn main() {
    let low: i8 = -128
    let wide: i64 = -4294967297
    let decimal: f32 = -0.25
    assert first(-128, low) == low
    assert [some(wide)] == [some(-4294967297)]
    assert some([-0.25]) == some([decimal])
    assert ((-9223372036854775808) as f64) < -4294967297.0
    var sum: i64 = 0
    for x in -4294967299..wide { sum += x }
    print(sum)
}"#,
        "-8589934597\n",
    );
    assert_rejected("fn main() { let x:i8 = -129 }", "E225");
}

#[test]
fn json_validation_matches_decoding_and_drops_both_results() {
    let program = r#"use std.json
extern fn __minst_live_alloc_count() -> i64

fn decoded(text: str) -> bool {
    return match json.parse(text) {
        ok(_) => true
        err(_) => false
    }
}

fn main() {
    let good = ["\"\\ud83D\\uDE80\"", "\"\\\\uD800\"", "\"🚀\"", "\"\\u0000\"", "\{\"x\":[true,null,12.5]\}", "__AT_LIMIT__"]
    let bad = ["\"\\uD83D\"", "\"\\uDE80\"", "\"\\uD83D\\u0041\"", "\{\"\\uD800\":1\}", "[\"\\udfff\"]", "__OVER_LIMIT__", "[1,]", "null true"]
    let before = __minst_live_alloc_count()
    for i in 0..4 {
        for text in good {
            assert decoded(text) && json.is_valid(text)
        }
        for text in bad {
            assert !decoded(text) && !json.is_valid(text)
        }
        for text in ["1e+9999", "-1e-9999", "18446744073709551616"] {
            assert json.is_valid(text) == decoded(text)
        }
        assert json.get_raw("\{\"x\":42\}", "x") == some("42")
        assert __minst_live_alloc_count() == before
    }
    print("validated")
}"#
        .replace("__AT_LIMIT__", &format!("{}0{}", "[".repeat(64), "]".repeat(64)))
        .replace("__OVER_LIMIT__", &format!("{}0{}", "[".repeat(65), "]".repeat(65)));
    assert_native_pair("json_validation.ms", &program, "validated\n");
}

#[test]
fn arithmetic_keeps_fixed_evidence_through_branches_in_either_order() {
    assert_ownership_modes(
        "width_joins.ms",
        r#"use std.math
fn pick<T>(a:T, b:T)->T { return b }
fn mark(n:i32)->bool { print(n)
    return true }
fn main() {
    let n:u8=254
    assert pick(1, (if mark(1) { n } else { 0 }) + 2) == 0
    assert pick((none ?? n) + 2, 1) == 1
    assert math.checked_add(1, 1 + (if mark(2) { n } else { 1 })) == none
    let xs = [1, !(none ?? n), 1 + (match n { 0=>1, _=>n })]
    assert xs == [1, 1, 255]
    let f:f32=16777216.0
    let ys = [0.0, (if true {f} else {0.0}) + 1.0]
    assert ys[1] == f
    let zs = [0,1] |> map((i)=>{ if i==0 { return 1 }
        return (none ?? n) + 2 })
    assert zs == [1,0]
}"#,
        "1\n2\n",
    );
}

#[test]
fn context_does_not_license_invalid_operators_or_unknown_record_constructors() {
    for (ty, init) in [
        ("i32?", "none"),
        ("[i32]", "[]"),
        ("Result<i32,str>", "ok(1)"),
        ("Result<i32,str>", "err(\"x\")"),
        ("Map<i32,i32>", "Map.new()"),
    ] {
        assert_rejected(&format!("fn main() {{ let a:{ty} = -{init} }}"), "E207");
        for op in ["+=", "-=", "<<="] {
            assert_rejected(
                &format!("fn main() {{ var a:{ty} = {init}\na {op} {init} }}"),
                "E207",
            );
        }
    }
    for use_site in [
        "let v = missing.Box{a:1}",
        "let v:Pair = missing.Box{a:1}",
        "show(missing.Box{a:1,b:2})",
        "let v:Pair = missing.Box{..Pair{a:1,b:2}, a:3}",
    ] {
        let source =
            format!("type Pair {{a:i32,b:i32}}\nfn show(v:Pair){{}}\nfn main(){{ {use_site} }}");
        assert_rejected(&source, "E206");
    }
    let ds = check_source("missing.ms", "fn main(){let v = fs.File{} }");
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code, "E217");
}

#[test]
fn generic_wrappers_keep_evidence_across_branches_and_defaults() {
    let defs = r#"fn choose<T>(x: T?, y: T) -> T { return x ?? y }
fn reversed<T>(y: T, x: T?) -> T { return x ?? y }
fn head<T>(xs: [T], y: T) -> T { return get(xs, 0) ?? y }
fn mark(n: i32) -> bool { print(n)
return true }"#;
    let src = format!(
        "{defs}\n{}",
        r#"fn main() {
    let n: u8 = 12
    assert choose(if mark(1) { some(7) } else { some(6) }, n) == 7
    assert reversed(n, if mark(2) { some(8) } else { some(7) }) == 8
    assert choose(none ?? some(6), n) == 6
    assert reversed(n, none ?? some(5)) == 5
    assert head(match n { 12 => [1], _ => [2] }, n) == 1
    assert head(none ?? [3], n) == 3
}"#
    );
    assert_native_pair("wrapped_join.ms", &src, "1\n2\n");
    for (call, error) in [
        ("choose(none ?? some(256), n)", "E225"),
        ("reversed(n, if true { some(2) } else { some(-1) })", "E225"),
        ("head(if true { [v] } else { [1] }, n)", "E207"),
        ("reversed(n, none ?? some(v))", "E207"),
    ] {
        assert_rejected(
            &format!("{defs}\nfn main() {{\nlet n:u8=1\nlet v:i32=1\nprint({call})\n}}"),
            error,
        );
    }
}

#[test]
fn worker_capabilities_follow_fields_modules_and_specializations() {
    for (ty, cause) in [
        ("win.Window", "std.window.Window"),
        ("audio.Playback", "std.audio.Playback"),
        ("AtomicI64", "Drop resource"),
    ] {
        let source = format!(
            r#"
use std.thread as t
use std.window as win
use std.audio
type AtomicI64 : Drop {{ x: i64
    fn drop(mut self) {{}}
}}
type Box<T> {{ payload: T }}
enum Node<T> {{ Branch([Node<T>]), Leaf(T) }}
type State {{ value: Box<Node<Map<str, Result<i32, [{ty}?]>>>> }}
fn inspect(state: State) {{
    t.parallel_for(0, 2, 1, (i) => print(state))
}}
fn main() {{}}
"#
        );
        let out = compile_to_llvm_ir("capture.ms", &source);
        assert!(
            out.llvm_ir.is_none()
                && out.diagnostics.iter().any(|d| d.code == "E214"
                    && d.message
                        .contains("state.value.payload.Leaf.0.value.err[]?")
                    && d.message.contains(cause)),
            "{:?}",
            out.diagnostics
        );
    }
    for (body, code) in [
        ("t.parallel_for(0, 1, 1, (i) => print(x))", "E214"),
        (
            "t.parallel_for(0, 1, 1, (i) => print(t.AtomicI64.new(0).addr))",
            "E216",
        ),
        ("t.parallel_for(false, 1, 1, (i) => print(i))", "E207"),
        (
            "var ys = [1]\nt.parallel_for(0, 1, 1, (i) => { var a = [2]\nreplace(mut a, take ys) })",
            "E214",
        ),
        (
            "var ys = [1]\nt.parallel_for_2d(0,0,1,1,(i,j) => { var a = [2]\nswap(mut a, mut ys) })",
            "E214",
        ),
        ("t.parallel_for(0, 1, 1, take (i) => print(i))", "E203"),
    ] {
        let source =
            format!("use std.thread as t\nfn inspect<T>(x: T) {{ {body} }}\nfn main() {{}}\n");
        let errors = check_source("generic_worker.ms", &source);
        assert!(errors.iter().any(|d| d.code == code), "{body}: {errors:?}");
    }
    // The caller does not import std.window. Even a private field in an
    // imported type must contribute its actual module's thread affinity.
    let dir = std::env::temp_dir().join(format!("minst_caps_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("model.ms"),
        "use std.window as w\npub type State { handle: w.Window? }\n",
    )
    .unwrap();
    let errors = check_source(
        dir.join("entry.ms").to_str().unwrap(),
        "use model as m\nuse std.thread as t\nfn inspect(x: m.State) { t.parallel_for_2d(0,0,1,1,(i,j) => print(x)) }\nfn main() {}\n",
    );
    fs::remove_dir_all(dir).unwrap();
    assert!(
        errors.iter().any(|d| d.code == "E214"
            && d.message.contains("x.handle?")
            && d.message.contains("std.window.Window")),
        "{errors:?}"
    );
    let src = r#"
use std.thread as t
type Counter<T> { value: T }
fn run<T: Copy>(x: T) {
    let unused = [5]
    let c = Counter<t.AtomicI64> { value: t.AtomicI64.new(0) }
    t.parallel_for(0, 8, 1, (i) => {
        let local = i + 1
        t.parallel_for(0, 2, 1, (j) => {
            assert x == x
            c.value.fetch_add(local)
        })
    })
    assert c.value.load() == 72
    assert unused[0] == 5
}
fn main() {
    t.init_pool(4)
    run(4)
    t.shutdown_pool()
}
"#;
    compile_and_run("nested_worker.ms", src);
}

const EXCHANGES: &str = r#"
use std.str
extern fn __minst_live_alloc_count() -> i64
type Pair<T> { a: T, b: T }
type Handle : Drop {
    id: i32
    fn drop(mut self) { print(self.id) }
}
fn change<T>(mut target: T, take value: T) -> T {
    return replace(mut target, take value)
}
fn index(mut calls: i32) -> usize {
    calls += 1
    return 0
}
fn failed(mut xs: [str], input: str?) -> str? {
    let old = replace(mut xs[0], input?)
    return some(old)
}
fn work() {
    var xs = ["a" + "b"]
    var ys = ["c" + "d"]
    var calls = 0
    swap(mut xs[index(mut calls)], mut ys[0])
    assert calls == 1 && xs == ["cd"] && ys == ["ab"]
    assert failed(mut xs, none) == none
    assert xs[0] == "cd"
    let zs = ["x" + "y"]
    let old = change(mut xs, take zs)
    assert old == ["cd"] && xs == ["xy"]
    assert replace(mut xs, []) == ["xy"]
    var p = Pair<Handle> { a: Handle { id: 1 }, b: Handle { id: 2 } }
    swap(mut p.a, mut p.b)
    let next = Handle { id: 3 }
    let h = replace(mut p.b, take next)
    assert h.id == 1 && p.a.id == 2 && p.b.id == 3
    replace(mut p.a, Handle { id: 4 })
    var before = [1]
    var after = [2]
    let first = replace(mut before, take after)
    after = [3]
    assert first == [1] && before == [2] && after == [3]
    var small: u8 = 7
    assert replace(mut small, 255) == 7 && small == 255
    let pair = Pair<u8> { a: 4, b: 9 }
    assert replace(mut small, pair.a) == 255 && small == 4
    var maybe: i16? = some(2)
    assert replace(mut maybe, none) == some(2)
    assert str.replace("aba", "a", "z") == "zbz"
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;

#[test]
fn exchange_preserves_ownership_and_commits_only_on_success() {
    let (out, ir) = compile_and_run("exchange.ms", EXCHANGES);
    assert!(out == "2\n1\n3\n4\n" || out == "2\n1\n4\n3\n", "{out}");
    let opt = run_verified_ir(&ir, "O2");
    assert!(opt.status.success());
    assert_eq!(opt.stdout, out.as_bytes());
}

#[test]
fn exchange_checks_exclusivity_types_and_argument_modes() {
    for (stmt, code) in [
        ("swap(mut x, mut x)", "E214"),
        ("swap(mut x[0], mut x[1])", "E214"),
        ("replace(mut x, take x)", "E214"),
        ("replace(mut x, y)", "E203"),
        ("replace(mut x, take y)\nprint(y)", "E215"),
        ("replace(mut x, replace(mut x, []))", "E214"),
        ("replace(mut x, wrong)", "E207"),
        ("swap(mut x, mut wrong)", "E207"),
        ("swap(x, mut y)", "E203"),
        ("swap(mut x, mut [1])", "E201"),
        ("replace(mut fixed, [])", "E201"),
        ("replace(mut [1], [2])", "E201"),
        ("swap(mut x)", "E204"),
        ("replace<i32>(mut x[0], 1)", "E212"),
        ("var n: u8 = 0\nreplace(mut n, 256)", "E225"),
    ] {
        let src = format!(
            "fn main() {{\nvar x = [1,2]\nvar y = [3]\nlet fixed = [1]\nvar wrong = 2\n{stmt}\n}}"
        );
        let result = compile_to_llvm_ir("bad_exchange.ms", &src);
        assert!(
            result.llvm_ir.is_none() && result.diagnostics.iter().any(|d| d.code == code),
            "{stmt}: {:?}",
            result.diagnostics
        );
    }
}

fn instrumented(name: &str, source: &str) -> String {
    let result = minst::CompileOptions { memory_check: true }.compile(name, source);
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    result.llvm_ir.unwrap()
}

#[test]
fn memory_check_preserves_layout_results_and_exchange_ownership() {
    let src = r#"use std.compress
use std.thread as t
extern fn __minst_live_alloc_count() -> i64
type Guard<T> : Drop {
    value: T
    fn drop(mut self) { print(self.value) }
}
enum E { Empty, Live(Guard<i32>) }
fn exercise() -> Result<(), str> {
    let prefix: [u8] = [9, 12, 17, 129, 255]
    var bytes = compress.inflate(compress.deflate(prefix)?)?
    assert bytes == prefix
    for i in 0..80 { bytes.push(i as u8) }
    assert bytes[84] == 79
    var map = Map<str, [u8]>.new()
    map.insert("k" + "ey", bytes)
    assert contains(map, "key")
    let guard = Guard<i32> { value: 42 }
    let xs = [some(guard)]
    assert len(xs) == 1
    let counter = t.AtomicI64.new(0)
    t.init_pool(4)
    t.parallel_for(0, 256, 1, (i) => {
        var local = [i]
        local.push(i)
        counter.fetch_add(local[1])
    })
    t.shutdown_pool()
    assert counter.load() == 32640
    return ok(())
}
fn main() -> Result<(), str> {
    print(size_of<Guard<i32>>())
    print(size_of<Result<E?, str>>())
    exercise()?
    assert __minst_live_alloc_count() == 0
    return ok(())
}"#;
    let external = "type H : Drop { n: i32\nfn drop(mut self) {} }\nextern fn pass(h: H)\nfn main() { let h = H { n: 9 }\npass(h) }";
    let blocked = minst::CompileOptions { memory_check: true }.compile("ffi.ms", external);
    assert!(
        blocked.llvm_ir.is_none() && blocked.diagnostics.iter().any(|e| e.code == "E304"),
        "{:?}",
        blocked.diagnostics
    );
    for program in [src, EXCHANGES] {
        let (output, normal) = compile_and_run("audit.ms", program);
        assert!(
            !normal.contains("@mc.")
                && !normal.contains("%mc.")
                && !normal.contains("memory error[")
        );
        let checked = instrumented("audit.ms", program);
        assert!(checked.contains("@mc.finish()"));
        for level in ["O0", "O2"] {
            let run = run_verified_ir(&checked, level);
            assert!(
                run.status.success(),
                "{level}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(run.stdout, output.as_bytes());
        }
    }
}

#[test]
fn memory_check_reports_injected_lowering_faults_before_reuse() {
    // Break a real, otherwise valid transfer in the generated IR. No unchecked
    // memory API or special fault-injection hooks are exposed to user programs.
    let ir = instrumented(
        "ownership.ms",
        "fn drain(take a: [i32]) { assert a[0] == 5 }\nfn main() {\n    let xs = [5]\n    drain(take xs)\n}",
    );
    let body = ir.split_once("define void @minst_fn_main()").unwrap().1;
    let line = |needle: &str| body.lines().find(|l| l.contains(needle)).unwrap();
    let drain = line("call void @minst_fn_drain(");
    let take = line("call void @mc.move(");
    let release = line("call void @__minst_free(ptr ");
    let access = body
        .lines()
        .filter(|l| l.contains("call void @mc.access(") && l.contains("@mc.msg.read"))
        .nth(1)
        .unwrap();
    let key = access
        .split_once("(ptr ")
        .unwrap()
        .1
        .split_once(',')
        .unwrap()
        .0;
    for (code, from, to) in [
        ("M001", drain, String::new()),
        ("M002", release, format!("{release}\n{release}")),
        (
            "M003",
            access,
            format!("  call void @__minst_free(ptr {key})\n{access}"),
        ),
        ("M004", take, format!("{take}\n{take}")),
    ] {
        let broken = ir.replace(body, &body.replacen(from, &to, 1));
        let result = run_verified_ir(&broken, "O2");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(72), "{code}: {stderr}");
        assert!(
            stderr.contains(&format!("memory error[{code}]"))
                && stderr.contains("checked at ownership.ms:"),
            "{stderr}"
        );
        if code != "M004" {
            assert!(
                stderr.contains("#1") && stderr.contains("created at ownership.ms:3:"),
                "{stderr}"
            );
        }
        if matches!(code, "M002" | "M003") {
            assert!(stderr.contains("released at ownership.ms:"), "{stderr}");
        }
    }
}

const FOREIGN_LIST: &str = r#"
extern fn native_test() -> i32
extern fn __minst_live_alloc_count() -> i64

fn bump(mut data: [i32]) { data[0] += 1 }
fn total(xs: [i32]) -> i32 {
    var n = 0
    for x in xs { n += x }
    return n
}
fn main() {
    print(native_test())
    assert __minst_live_alloc_count() == 0
}
"#;

// Use the same native host in both modes. The host owns stack storage and
// lends two overlapping arrays with distinct lengths, just as a GUI can
// lend a whole pixel plane and a prefix to separate synchronous calls.
fn native_list_host(checked: bool, exercise: &str) -> String {
    let ir = if checked {
        instrumented("native_list.ms", FOREIGN_LIST)
    } else {
        compile_to_llvm_ir("native_list.ms", FOREIGN_LIST)
            .llvm_ir
            .unwrap()
    };
    let host = format!(
        r#"define i32 @native_test() nounwind {{
entry:
  %data = alloca [2 x i32], align 4
  %whole = alloca %MinstList, align 8
  %prefix = alloca %MinstList, align 8
  %empty = alloca %MinstList, align 8
  store [2 x i32] [i32 10, i32 20], ptr %data, align 4
  store %MinstList zeroinitializer, ptr %empty, align 8
  %a = insertvalue %MinstList zeroinitializer, ptr %data, 0
  %b = insertvalue %MinstList %a, i64 2, 1
  %c = insertvalue %MinstList %b, i64 2, 2
  store %MinstList %c, ptr %whole, align 8
  %d = insertvalue %MinstList %a, i64 1, 1
  %e = insertvalue %MinstList %d, i64 1, 2
  store %MinstList %e, ptr %prefix, align 8
  %first = call i64 @__minst_begin_list_borrow(ptr %whole)
  {exercise}
  ret i32 42
}}"#
    );
    ir.replace("declare i32 @native_test() nounwind", &host)
}

#[test]
fn memory_check_scopes_native_lists_across_returns_and_address_reuse() {
    let exercise = r#"%second = call i64 @__minst_begin_list_borrow(ptr %prefix)
  %a0 = call i32 @minst_fn_total(ptr %whole)
  call void @__minst_end_list_borrow(ptr %whole, i64 %first)
  %a1 = call i32 @minst_fn_total(ptr %prefix)
  call void @__minst_end_list_borrow(ptr %prefix, i64 %second)
  %again = call i64 @__minst_begin_list_borrow(ptr %whole)
  call void @minst_fn_bump(ptr %whole)
  call void @__minst_end_list_borrow(ptr %whole, i64 %again)
  %value = load i32, ptr %data, align 4
  %nil = call i64 @__minst_begin_list_borrow(ptr %empty)
  %zero = call i32 @minst_fn_total(ptr %empty)
  call void @__minst_end_list_borrow(ptr %empty, i64 %nil)
  %heap = call ptr @__minst_alloc(i64 8)
  store [2 x i32] [i32 3, i32 4], ptr %heap, align 4
  %managed = insertvalue %MinstList %c, ptr %heap, 0
  store %MinstList %managed, ptr %whole, align 8
  %token = call i64 @__minst_begin_list_borrow(ptr %whole)
  %v1 = call i32 @minst_fn_total(ptr %whole)
  call void @__minst_end_list_borrow(ptr %whole, i64 %token)
  %v2 = call i32 @minst_fn_total(ptr %whole)
  call void @__minst_free(ptr %heap)
  %sum = add i32 %a0, %a1
  %subtotal = add i32 %sum, %value
  %both = add i32 %v1, %v2
  %combined = add i32 %subtotal, %both
  %result = add i32 %combined, %zero
  %ok = icmp eq i32 %result, 65
  br i1 %ok, label %done, label %bad
bad:
  ret i32 -1
done:"#;
    for checked in [false, true] {
        let ir = native_list_host(checked, exercise);
        assert_eq!(ir.contains("@mc.borrows"), checked);
        minst::lml::lint_ir(&ir).unwrap();
        for level in ["O0", "O2"] {
            let run = run_verified_ir(&ir, level);
            assert!(
                run.status.success(),
                "{level} checked={checked}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(run.stdout, b"42\n");
        }
    }
}

#[test]
fn memory_check_active_list_access_does_not_walk_quarantined_owners() {
    // Count actual probes of this base's owner bucket. No wall-clock threshold
    // or assumption about the allocator's choice of colliding addresses.
    let exercise = r#"call void @mc.enter()
  %watched = call ptr @mc.owner.bucket(ptr %data)
  call void @mc.leave()
  store ptr %watched, ptr @probe.bucket
  call void @minst_fn_bump(ptr %whole)
  %total = call i32 @minst_fn_total(ptr %whole)
  %count = load i32, ptr @probe.count
  store ptr null, ptr @probe.bucket
  call void @__minst_end_list_borrow(ptr %whole, i64 %first)
  %fast = icmp eq i32 %count, 0
  %correct = icmp eq i32 %total, 31
  %ok = and i1 %fast, %correct
  br i1 %ok, label %done, label %bad
bad:
  ret i32 -1
done:"#;
    let ir = native_list_host(true, exercise);
    let start = "define internal ptr @mc.find(ptr %bucket, ptr %key) nounwind {\nentry:";
    assert!(ir.contains(start));
    let counter = format!(
        r#"@probe.bucket = internal global ptr null
@probe.count = internal global i32 0
{start}
  %target = load ptr, ptr @probe.bucket
  %hit_owner = icmp eq ptr %bucket, %target
  %inc = zext i1 %hit_owner to i32
  %old = load i32, ptr @probe.count
  %count = add i32 %old, %inc
  store i32 %count, ptr @probe.count"#
    );
    let probed = ir.replacen(start, &counter, 1);
    minst::lml::lint_ir(&probed).unwrap();
    let result = run_verified_ir(&probed, "O2");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"42\n");
}

// Keep a real foreign loan, a managed loan, a live Drop token and a retired
// allocation across two index expansions. Tests exercise the resulting table
// rather than depending on elapsed time or allocator-specific collisions.
fn grown_owner_host(after: &str) -> String {
    let exercise = format!(
        r#"%live = call ptr @__minst_alloc(i64 8)
  store [2 x i32] [i32 10, i32 20], ptr %live, align 4
  %managed = insertvalue %MinstList %c, ptr %live, 0
  store %MinstList %managed, ptr %prefix
  %token = call i64 @__minst_begin_list_borrow(ptr %prefix)
  %resource = call ptr @mc.register(ptr null, i64 0, ptr @mc.msg.default)
  %dead = call ptr @__minst_alloc(i64 8)
  call void @__minst_free(ptr %dead)
  br label %grow
grow:
  %i = phi i32 [ 0, %entry ], [ %next, %grow ]
  %p = call ptr @__minst_alloc(i64 8)
  call void @__minst_free(ptr %p)
  %next = add i32 %i, 1
  %more = icmp ult i32 %next, 32768
  br i1 %more, label %grow, label %inspect
inspect:
  call void @mc.enter()
  %entries = load i64, ptr @mc.entries
  %capacity = load i64, ptr @mc.capacity
  call void @mc.leave()
  %covered = icmp uge i64 %capacity, %entries
  %owners = icmp eq i64 %entries, 32771
  %valid = and i1 %covered, %owners
  br i1 %valid, label %probe, label %bad
bad:
  ret i32 -1
probe:
  call void @minst_fn_bump(ptr %whole)
  call void @minst_fn_bump(ptr %prefix)
  call void @__minst_end_list_borrow(ptr %whole, i64 %first)
  call void @__minst_end_list_borrow(ptr %prefix, i64 %token)
  %total = call i32 @minst_fn_total(ptr %prefix)
  %foreign = load i32, ptr %data
  %ok1 = icmp eq i32 %total, 31
  %ok2 = icmp eq i32 %foreign, 11
  %ok = and i1 %ok1, %ok2
  br i1 %ok, label %checked, label %bad
checked:
  call i64 @mc.check(ptr %resource, ptr @mc.msg.drop, i1 true, i1 true)
  {after}"#
    );
    native_list_host(true, &exercise)
}

#[test]
fn memory_check_preserves_owners_tokens_and_borrows_when_growing() {
    let ir = grown_owner_host(
        r#"call void @__minst_free(ptr %live)
  call void @mc.finish()
  %again = call ptr @__minst_alloc(i64 16)
  call void @__minst_free(ptr %again)"#,
    );
    minst::lml::lint_ir(&ir).unwrap();
    for opt in ["O0", "O2"] {
        let run = run_verified_ir(&ir, opt);
        assert!(
            run.status.success(),
            "{opt}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"42\n");
    }
}

#[test]
fn memory_check_preserves_diagnostics_across_quarantine_growth() {
    let faults = [
        ("M001", "call void @mc.finish()"),
        ("M002", "call void @__minst_free(ptr %dead)"),
        (
            "M003",
            "call void @mc.access(ptr %dead, ptr @mc.msg.read, i64 2)",
        ),
        (
            "M004",
            "call void @__minst_track_ext_alloc(ptr %dead, i64 8)",
        ),
        (
            "M005",
            "call i64 @mc.check(ptr %resource, ptr @mc.msg.drop, i1 true, i1 true)",
        ),
        (
            "M006",
            r#"%view = insertvalue %MinstList %c, ptr %dead, 0
  store %MinstList %view, ptr %whole
  call i64 @__minst_begin_list_borrow(ptr %whole)"#,
        ),
    ];
    for (code, after) in faults {
        let run = run_verified_ir(&grown_owner_host(after), "O2");
        let err = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(72), "{code}: {err}");
        assert!(
            err.contains(&format!("memory error[{code}]"))
                && err.contains("created at native_list.ms:")
                && err.contains("checked at native_list.ms:"),
            "{code}: {err}"
        );
        if code != "M001" {
            assert!(err.contains("released at native_list.ms:"), "{code}: {err}");
        }
    }
}

#[test]
fn memory_check_workers_can_borrow_the_same_read_only_storage() {
    let source = r#"use std.thread as t
extern fn native_read() -> i32
extern fn __minst_live_alloc_count() -> i64
fn sum(xs: [i32]) -> i32 { return xs[0] + xs[1] }
fn main() {
    t.init_pool(4)
    t.parallel_for(0, 32769, 32, (i) => {
        assert native_read() == 42
    })
    t.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}"#;
    let host = r#"@shared_input = private constant [2 x i32] [i32 17, i32 25]
define i32 @native_read() nounwind {
entry:
  %slot = alloca %MinstList, align 8
  store %MinstList { ptr @shared_input, i64 2, i64 2 }, ptr %slot, align 8
  %id = call i64 @__minst_begin_list_borrow(ptr %slot)
  %owner = call ptr @__minst_alloc(i64 8)
  %value = call i32 @minst_fn_sum(ptr %slot)
  call void @__minst_free(ptr %owner)
  call void @__minst_end_list_borrow(ptr %slot, i64 %id)
  ret i32 %value
}"#;
    let ir = instrumented("native_shared.ms", source)
        .replace("declare i32 @native_read() nounwind", host);
    minst::lml::lint_ir(&ir).unwrap();
    let run = run_verified_ir(&ir, "O2");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn memory_check_rejects_foreign_list_lifetime_and_ownership_errors() {
    let close = "call void @__minst_end_list_borrow(ptr %whole, i64 %first)";
    let read = "call i32 @minst_fn_total(ptr %whole)";
    let begin = "call i64 @__minst_begin_list_borrow(ptr %whole)";
    let begin_empty = "call i64 @__minst_begin_list_borrow(ptr %empty)";
    let close_empty = "call void @__minst_end_list_borrow(ptr %empty, i64 %nil)";
    let heap = format!(
        "{close}
  %heap = call ptr @__minst_alloc(i64 8)
  %view = insertvalue %MinstList %c, ptr %heap, 0
  store %MinstList %view, ptr %whole"
    );
    let free_heap = "call void @__minst_free(ptr %heap)";
    let invalid_view = |data: &str, len: i64, cap: i64| {
        format!(
            "{close}
  %ptr = insertvalue %MinstList zeroinitializer, ptr {data}, 0
  %len = insertvalue %MinstList %ptr, i64 {len}, 1
  %cap = insertvalue %MinstList %len, i64 {cap}, 2
  store %MinstList %cap, ptr %whole
  {begin}"
        )
    };
    let cases = [
        ("M006", "unclosed", String::new()),
        ("M006", "duplicate end", format!("{close}\n  {close}")),
        (
            "M006",
            "duplicate empty end",
            format!("{close}\n  %nil = {begin_empty}\n  {close_empty}\n  {close_empty}"),
        ),
        (
            "M006",
            "stale token",
            format!("{close}\n  %new = {begin}\n  {close}"),
        ),
        (
            "M006",
            "descriptor replaced",
            format!("store %MinstList %e, ptr %whole\n  {close}"),
        ),
        (
            "M006",
            "wrong descriptor",
            r#"store %MinstList %c, ptr %prefix
  call void @__minst_end_list_borrow(ptr %prefix, i64 %first)"#
                .into(),
        ),
        (
            "M006",
            "missing descriptor",
            "call i64 @__minst_begin_list_borrow(ptr null)".into(),
        ),
        ("M006", "null storage", invalid_view("null", 1, 1)),
        ("M006", "spare capacity", invalid_view("%data", 2, 3)),
        ("M006", "negative length", invalid_view("%data", -1, -1)),
        (
            "M006",
            "dead managed storage",
            format!("{heap}\n  {free_heap}\n  {begin}"),
        ),
        ("M003", "after end", format!("{close}\n  {read}")),
        (
            "M003",
            "only prefix live",
            format!(
                "%second = call i64 @__minst_begin_list_borrow(ptr %prefix)\n  {close}\n  {read}"
            ),
        ),
        ("M002", "free", "call void @__minst_free(ptr %data)".into()),
        (
            "M002",
            "resize",
            "call ptr @__minst_realloc(ptr %data, i64 16)".into(),
        ),
        (
            "M004",
            "adopt",
            "call void @__minst_track_ext_alloc(ptr %data, i64 8)".into(),
        ),
        (
            "M002",
            "release owner while borrowed",
            format!("{heap}\n  %id = {begin}\n  {free_heap}"),
        ),
    ];
    for (code, name, exercise) in cases {
        let run = run_verified_ir(&native_list_host(true, &exercise), "O2");
        let err = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(72), "{name}: {err}");
        assert!(
            err.contains(&format!("memory error[{code}]"))
                && err.contains("checked at native_list.ms:"),
            "{name}: {err}"
        );
    }
}

#[test]
fn memory_check_cli_rejects_manual_drop_and_tracks_valid_destructors() {
    let dir = std::env::temp_dir().join(format!("minst_mc_cli_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = r#"type Guard : Drop {
    n: i32
    fn drop(mut self) { print(self.n) }
}
fn main() {
    var g = Guard { n: 5 }
    g.drop()
}
test "healthy" { let g = Guard { n: 8 } }
"#;
    let cli = |cmd: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_minst"))
            .current_dir(&dir)
            .args([cmd, "--memory-check", "guard.ms"])
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(dir.join("guard.ms"), source).unwrap();
    let invalid = cli("run", &[]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("error[E215]"));
    fs::write(dir.join("guard.ms"), source.replace("g.drop()", "")).unwrap();
    assert!(cli("emit", &["-o", "guard.ll"]).status.success());
    let ir = fs::read_to_string(dir.join("guard.ll")).unwrap();
    assert!(ir.contains("@mc.register"));
    let name = format!("guard_checked{}", std::env::consts::EXE_SUFFIX);
    assert!(cli("build", &["-O2", "-o", &name]).status.success());
    for run in [
        cli("run", &[]),
        Command::new(dir.join(&name)).output().unwrap(),
    ] {
        assert!(run.status.success(), "{:?}", run.stderr);
        assert_eq!(run.stdout, b"5\n");
    }
    let tests = cli("test", &["--format", "json"]);
    assert!(tests.status.success());
    assert!(String::from_utf8_lossy(&tests.stdout).contains("\"passed\":1,\"failed\":0"));
    assert!(cli("test", &["--filter", "healthy"]).status.success());

    // Exercise both M005 paths by injecting faults into an otherwise valid
    // program. Neither operation is expressible at the source level.
    let check = ir
        .lines()
        .find(|l| l.contains("ptr @mc.msg.drop, i1 true, i1 true"))
        .unwrap();
    for replacement in [String::new(), format!("{check}\n{check}")] {
        let run = run_verified_ir(&ir.replacen(check, &replacement, 1), "O2");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(72), "{stderr}");
        for part in ["M005", "#1 type: Guard", "created at guard.ms:6:"] {
            assert!(stderr.contains(part), "{stderr}");
        }
        if !replacement.is_empty() {
            assert!(stderr.contains("released at guard.ms:"), "{stderr}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_automatic_destructors_are_reserved() {
    for src in [
        "type R<T>: Drop { x:T\nfn drop(mut self){} }\nfn f(mut x:R<str>) { x.drop() }",
        "type R: Drop { fn drop(mut self) { self.drop() } }",
        "use std.thread as t\nfn main() { var a=t.AtomicI64.new(3)\na.drop() }",
        "use std.fs\nfn x(mut f:fs.File) { f.drop() }",
    ] {
        assert_rejected(src, "E215");
    }
    assert_rejected("type R: Drop { fn drop<T>(mut self) {} }", "E207");
    assert_rejected(
        "trait Manual { fn drop(mut self) }\ntype R: Drop, Manual { fn drop(mut self) {} }",
        "E207",
    );
    assert_ownership_modes(
        "ordinary.ms",
        r#"
trait Manual { fn drop(mut self) }
type Counter: Manual { n:i32
    fn drop(mut self) { self.n -= 1 }
}
type Handle: Drop { n:i32
    fn close(mut self) { self.n = 0 }
    fn drop(mut self) { print(self.n) }
}
fn call<T:Manual>(mut c:T) { c.drop() }
fn main() {
    var c=Counter { n:3 }
    c.drop()
    call(mut c)
    print(c.n)
    var h=Handle { n:42 }
    h.close()
}
"#,
        "1\n0\n",
    );
}

#[test]
fn unapplied_trait_parameters_cannot_capture_owner_or_caller_types() {
    let decl = "trait Give<T> { fn give(self) -> T }";
    for reference in [
        "type Box<T>: Give { value:T\nfn give(self)->T {return self.value} }",
        "type Box<U>: Give { value:U\nfn give(self)->U {return self.value} }",
        "fn read<T:Give>(x:T)->T { return x.give() }",
        "fn read<X:Give,T>(x:X, fallback:T)->T { return x.give() }",
        "enum Item<X:Give> { Value(X) }",
        "trait Outer { fn accept<X:Give>(self, x:X) }",
    ] {
        assert_rejected(&format!("{reference}\n{decl}"), "E212");
    }
    let rejected = format!(
        "{decl}\ntype Box<T>:Give {{value:T\nfn give(self)->T {{return self.value}}}}\n\
         fn read<T:Give>(x:T)->T {{ return x.give() }}\n\
         fn main() {{ print(read(Box {{ value:7 }}).value) }}"
    );
    assert_rejected(&rejected, "E212");
    assert_ownership_modes(
        "generic_method.ms",
        r#"
trait Pass { fn pass<T>(self, take item:T)->T }
type Forward:Pass { fn pass<U>(self, take item:U)->U { return item } }
type Token:Drop { n:i32
    fn drop(mut self) { print(self.n) }
}
fn apply<X:Pass,T>(x:X, take item:T)->T { return x.pass(take item) }
fn main() { let token = apply(Forward {}, Token {n:7})
    print(token.n + 1)
}
"#,
        "8\n7\n",
    );
}

#[test]
fn trait_implementations_agree_on_modes_types_and_generic_binders() {
    for decl in [
        "fn f(self, n:i32) -> str { return \"z\" }",
        "fn f(self, n:u32) -> i32 { return 1 }",
        "fn f(self, take n:i32) -> i32 { return n }",
        "fn f(self, mut n:i32) -> i32 { return n }",
        "fn f<T>(self, n:i32) -> i32 { return n }",
    ] {
        assert_rejected(
            &format!("trait F {{ fn f(self, n:i32) -> i32 }}\ntype S : F {{ {decl} }}"),
            "E207",
        );
    }
    assert_rejected(
        "trait F { fn f<T>(self, n:T) }\ntype S:F { fn f<U:Copy>(self, n:U){} }",
        "E207",
    );
    assert_rejected("trait Drop {}", "E200");
    assert_rejected("trait F { fn f(self)\nfn f(self,n:i32) }", "E200");
    assert_rejected("trait F { fn f(self) {} }", "E207");
    assert_native_pair(
        "trait_types.ms",
        r#"
trait Mirror {
    fn mirror<A: Copy>(self, x:[A]) -> [A]
    fn ping(self)
}
type Echo: Mirror {
    fn mirror<B: Copy>(self, x:[B]) -> [B] { return x }
    fn ping(self) -> () {}
}
fn run<T: Mirror>(e:T) {
    e.ping()
    assert e.mirror([1, 2]) == [1, 2]
}
fn main() { run(Echo {}) }
"#,
        "",
    );
}

fn assert_ownership_modes(name: &str, source: &str, stdout: &str) {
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

#[test]
fn wrapped_returns_preserve_borrowed_data_captures_and_drop_order() {
    let src = r#"
use std.str
use std.thread as t

extern fn __minst_live_alloc_count() -> i64

type Box { names: [str] }

type Tag : Drop {
    label: str
    fn drop(mut self) { print(self.label) }
}

fn maybe<T>(take x: T) -> T? { return some(x) }

fn checked<T>(take x: T, flag: bool) -> Result<T?, T> {
    if flag { return ok(some(x)) }
    return err(x)
}

fn peek(x: [str]) -> [str]? { return some(x) }

fn peek_mut(mut x: [str]) -> Result<[str], str> { return ok(x) }

fn field(take x: Box) -> [str]? { return some(x.names) }

fn repeated(take x: str) -> [str?] {
    let xs = map([1, 2, 3], (n) => { return some(x) })
    assert xs == t.parallel_generate(3, (n) => { return some(x) })
    assert xs == t.parallel_map([1, 2, 3], (n) => { return some(x) })
    assert x == "a1"
    return xs
}

fn maybe_guard(take x: Tag) -> Tag? { return some(x) }

fn check() {
    let vals = t.parallel_generate(53, (i) => "a{i}")
    assert checked(clone(vals), true) == ok(some(vals))
    assert checked(clone(vals), false) == err(vals)
    var xs = vals
    let old = peek(xs)
    let prev = peek_mut(mut xs)
    xs[0] = "new"
    assert prev == ok(vals)
    assert old == some(vals)
    assert field(Box { names: vals }) == some(vals)
    assert repeated("a{1}") == [some("a1"), some("a1"), some("a1")]
    let val = maybe_guard(Tag { label: str.repeat("p", 3) })
    let other = maybe(Tag { label: str.repeat("e", 3) })
}

fn main() {
    t.init_pool(4)
    check()
    t.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("return_payloads.ms", src, "eee\nppp\n");
}

#[test]
fn take_self_transfers_once_through_chains_traits_and_early_exits() {
    let src = r#"
extern fn __minst_live_alloc_count() -> i64
trait Finish { fn finish(take self, n: i32) -> i32 }
type Guard : Drop, Finish {
    id: i32
    data: [str]
    fn drop(mut self) { print(self.id) }
    fn again(take self) -> Guard { return self }
    fn finish(take self, n: i32) -> i32 { return self.id + n }
    fn pass(take self) -> Guard { return hand(take self) }
    fn early(take self, n: i32?) -> i32? { return some(self.id + n?) }
}
type Box<T> {
    item: T
    fn again(take self) -> Box<T> { return self }
}
fn hand(take x: Guard) -> Guard { return x }
fn done<T: Finish>(take x: T) -> i32 { return x.finish(1) }
fn make(n: i32) -> Guard { return Guard { id: n, data: ["x" + "y"] } }
fn maybe(n: i32?) -> i32? { return some(make(3).finish(n?)) }
fn named(n: i32?) -> i32? {
    let x = make(4)
    return some(x.finish(n?))
}
fn work() {
    var x = make(1)
    assert x.again().pass().finish(0) == 1
    x = make(2)
    assert done(take x) == 3
    assert maybe(none) == none
    assert maybe(some(4)) == some(7)
    assert named(none) == none
    assert make(5).early(none) == none
    let box = Box<[str]> { item: ["a" + "b"] }
    let other = clone(box).again()
    assert other.item == box.item
    assert box.again().item == ["ab"]
    let g = make(6)
    let once = ((n) => g)(0)
    assert once.finish(0) == 6
    let saved = make(7)
    let empty: [i32] = []
    let last = fold(empty, saved, (acc, n) => make(n))
    assert last.finish(0) == 7
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("take_self.ms", src, "1\n2\n3\n3\n4\n5\n6\n7\n");
}

#[test]
fn take_self_rejects_partial_borrowed_overlapping_and_repeated_moves() {
    let setup = r#"
type Job {
    label: str
    fn finish(take self) -> str { return self.label }
    fn with(take self, other: Job) -> str { return other.label }
    fn again(take self) -> Job { return self }
    fn new() -> Job { return Job { label: "job" } }
}
type Holder { job: Job }
"#;
    for (body, code) in [
        ("job.finish()\njob.finish()", "E215"),
        ("job.with(job)", "E214"),
        ("assert job.label == job.finish()", "E214"),
        ("job.with(job.again())", "E214"),
        ("let h = Holder { job }\nh.job.finish()", "E215"),
        ("let xs = [job]\nxs[0].finish()", "E215"),
        ("let opt = some(job)\nopt?.finish()", "E215"),
        ("if true { job.finish() }\nprint(job)", "E215"),
        ("for i in 0..2 { job.finish() }", "E215"),
        ("map([job], (j) => j.finish())", "E215"),
        (
            "map([1, 2], (i) => { if i > 1 { return job.finish() }\nreturn \"ok\" })",
            "E215",
        ),
        ("Job.finish()", "E203"),
        ("job.new()", "E203"),
    ] {
        let src = format!("{setup}\nfn main() {{ let job = Job.new()\n{body}\n}}");
        assert_rejected(&src, code);
    }
    for param in ["job", "mut job"] {
        assert_rejected(
            &format!("{setup}\nfn f({param}: Job) {{ job.finish() }}"),
            "E215",
        );
    }
    assert_rejected("fn bad(take self) {}", "E116");
    assert_rejected(
        "type R : Drop { fn drop(mut self) {}\nfn copy(self) -> R { return self } }",
        "E215",
    );
    assert_rejected(
        "trait End { fn end(take self) }\ntype T : End { fn end(self) {} }",
        "E207",
    );
    assert_rejected("type T : Drop { fn drop(take self) {} }", "E207");
    assert_rejected(
        "type T { x: i32\nfn edit(take self) { self.x = 1 } }",
        "E201",
    );
}

#[test]
fn receiver_runs_once_before_arguments_and_stays_borrowed() {
    let setup = r#"
type R {
    n: usize
    fn show(self, x: usize) { print(self.n + x) }
}
type Pair { a: R, b: R }
fn make(take xs: [i32]) -> R { return R { n: len(xs) } }
fn index(take xs: [i32]) -> usize { return 0 }
fn tick(mut r: R) -> usize { r.n += 1
    return r.n }
"#;
    for (line, code) in [
        ("make(take xs).show(len(xs))", "E215"),
        ("rs[index(take xs)].show(len(xs))", "E215"),
        ("r.show(tick(mut r))", "E214"),
    ] {
        assert_rejected(
            &format!(
                "{setup}\nfn main() {{ let xs = [1]\nvar r = R {{ n: 2 }}\nlet rs = [r]\n{line}\n}}"
            ),
            code,
        );
    }
    let src = format!(
        "{setup}\n{}",
        r#"
fn step(n: usize) -> usize { print(n)
    return n }
fn main() {
    var p = Pair { a: R { n: 3 }, b: R { n: 1 } }
    p.a.show(tick(mut p.b))
    let rs = [p.a]
    rs[step(0)].show(step(2))
}"#
    );
    assert_native_pair("receiver_order.ms", &src, "5\n0\n2\n5\n");
}

#[test]
fn parallel_generate_fills_ordered_slots_without_an_index_list() {
    let src = r#"
use std.thread as t
use std.math
extern fn __minst_live_alloc_count() -> i64
fn identity<T>(x: T) -> T { return x }
fn size(mut calls: i32) -> usize { calls += 1
    return 257 }
type Table { words: [str]
    fn expand(take self) -> [str] {
        return t.parallel_generate(5, (i) => self.words[i % len(self.words)])
    }
}
fn work() {
    let visits = t.AtomicI64.new(0)
    let empty = t.parallel_generate(0, (i) => visits.fetch_add(1))
    assert is_empty(empty) && visits.load() == 0
    var calls = 0
    let prefix = "t" + "ag"
    let values = t.parallel_generate(size(mut calls), (i) => {
        visits.fetch_add(1)
        return "{prefix}{i}"
    })
    assert visits.load() == 257 && calls == 1 && len(values) == 257
    for i, s in values { assert s == "tag{i}" }
    let table = Table { words: ["h" + "i", "x"] }
    assert table.expand() == ["hi", "x", "hi", "x", "hi"]
    let counters = t.parallel_generate(3, (i) => t.AtomicI64.new(i as i64))
    assert t.parallel_map(counters, (x) => x.load()) == [0, 1, 2]
    let grid = t.parallel_generate(5, (i) => t.parallel_generate(3, (j) => i * 3 + j))
    assert grid[4] == [12, 13, 14]
    let inputs = ["4", "bad", "5"]
    let results = t.parallel_generate(len(inputs), (i) => ok(parse<i32>(inputs[i])? + 1))
    match results[1] { ok(_) => { assert false }, err(_) => {} }
    match results[2] { ok(n) => { assert n == 6 }, err(_) => { assert false } }
    let opts = t.parallel_generate(3, (i) => some(math.checked_add(i as u8, 254)?))
    assert opts == [some(254), some(255), none]
}
fn main() {
    assert 1 |> t.parallel_generate(_ + 1) == [1]
    assert 3 |> t.parallel_generate(_, _ * 2) == [0, 2, 4]
    assert t.parallel_generate(3, identity) == [0, 1, 2]
    work()
    t.init_pool(4)
    work()
    t.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("generate.ms", src, "");
    for count in ["1 << 63", "1 << 62"] {
        let program =
            format!("use std.thread\nfn main() {{ thread.parallel_generate({count}, (i) => i) }}");
        let ir = compile_to_llvm_ir("oversize.ms", &program).llvm_ir.unwrap();
        let run = run_verified_ir(&ir, "O2");
        assert_eq!(run.status.code(), Some(71), "{count}");
    }
}

#[test]
fn parallel_map_preserves_order_ownership_and_callback_boundaries() {
    let src = r#"
use std.thread as t
use std.str
extern fn __minst_live_alloc_count() -> i64
fn identity<T>(x: T) -> T { return x }
fn mapped<T: Copy>(xs: [T]) -> [T] { return t.parallel_map(xs, identity) }
fn source(mut count: i32) -> [str] { count += 1
    return ["a" + "b", "c" + "d"] }
fn work() {
    let visits = t.AtomicI64.new(0)
    let prefix = "a" + "b"
    var xs: [i32] = []
    for i in 0..257 { xs.push(i as i32) }
    let out = xs |> t.parallel_map((x) => {
        visits.fetch_add(1)
        return "{prefix}{x}"
    })
    assert visits.load() == 257 && len(out) == len(xs)
    for i, s in out { assert s == "ab{i}" }
    let upper = out |> t.parallel_map(str.to_ascii_upper)
    assert upper[10] == "AB10" && out[10] == "ab10"
    let lengths = t.parallel_map(out, len)
    assert lengths[0] == 3
    assert [1, 2, 3] |> t.parallel_map(_, _ * 3) == [3, 6, 9]
    assert mapped(xs) == xs
    let counters = t.parallel_map([1, 2, 3], (i) => t.AtomicI64.new(i as i64))
    let values = t.parallel_map(counters, (x) => x.load())
    assert values == [1, 2, 3] && counters[2].load() == 3
    let nested = t.parallel_map(xs, (x) => t.parallel_map([1, 2], (y) => x + y))
    assert nested[102] == [103, 104]
    let empty = t.parallel_map([], (x: i32) => visits.fetch_add(1))
    assert is_empty(empty) && visits.load() == 257
    let opts = t.parallel_map([some(3), none], (x) => some(x? + 1))
    assert opts == [some(4), none]
    let results = ["3", "bad", "4"] |> t.parallel_map((s) => ok(parse<i32>(s)? + 1))
    assert len(results) == 3
    match results[1] { ok(_) => { assert false }, err(_) => {} }
    match results[2] { ok(n) => { assert n == 5 }, err(_) => { assert false } }
    var calls = 0
    var copies = t.parallel_map(source(mut calls), (s) => s)
    copies.push("ef")
    assert calls == 1 && copies == ["ab", "cd", "ef"]
}
fn main() {
    assert [7] |> t.parallel_map(_ + 1) == [8]
    t.init_pool(4)
    work()
    t.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}
"#;
    let ir = instrumented("ordered.ms", src);
    assert!(ir.contains("call void @lml_parallel_for("));
    assert_ownership_modes("ordered.ms", src, "");
}

#[test]
fn imported_take_self_can_borrow_its_fields_until_parallel_map_joins() {
    let dir = std::env::temp_dir().join(format!("minst_batch_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("jobs.ms"),
        r#"
use std.thread as t
pub fn duplicate<T>(take x: T) -> [T] { return [x, x] }
pub type Batch<T: Copy> {
    values: [T]
    counter: t.AtomicI64
    pub fn new(xs: [T]) -> Batch<T> {
        return Batch<T> { values: xs, counter: t.AtomicI64.new(0) }
    }
    pub fn finish(take self) -> [T] {
        let result = self.values |> t.parallel_map((n) => {
            self.counter.fetch_add(1)
            return n
        })
        assert self.counter.load() == len(result) as i64
        return result
    }
}
"#,
    )
    .unwrap();
    let file = dir.join("entry.ms");
    let source = r#"
use std.thread as pool
use jobs
extern fn __minst_live_alloc_count() -> i64
fn run() {
    let batch = jobs.Batch<i32>.new([1, 2, 3])
    assert batch.finish() == [1, 2, 3]
}
fn main() {
    pool.init_pool(4)
    run()
    pool.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes(file.to_str().unwrap(), source, "");
    let bad = source.replace(
        "assert batch.finish()",
        "batch.finish()\n    assert batch.finish()",
    );
    let errors = check_source(file.to_str().unwrap(), &bad);
    assert!(errors.iter().any(|d| d.code == "E215"), "{errors:?}");
    let bad = source.replace(
        "assert batch.finish() == [1, 2, 3]",
        "jobs.duplicate(take batch)",
    );
    let errors = check_source(file.to_str().unwrap(), &bad);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E215");
    assert!(errors[0].file.ends_with("jobs.ms"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn integer_bounds_allow_only_universally_representable_literals() {
    let src = r#"
use std.math
fn inc<T: Integer>(x: T) -> T? { return math.checked_add(1, x) }
fn span<T: Integer>(limit:T) -> T {
    var sum: T = 0
    for i in 0..limit {sum += i}
    return sum
}
fn first<T: Integer>(n:T) -> bool {return match n { 0=>false, 1=>true, _=>false }}
fn generic<T: Integer>(a:T) {
    let xs = [1, 2, 3, 4]
    assert xs[a] == 4
    assert a == 3
    assert a << 1 == 6
    assert !a == (a ^ !0)
    assert inc(a) == some(4)
    assert span(a) == 3
    assert first(a-2)
    assert !first(a-3)
    assert a as bool
    assert (true as T) == 1
    assert (65 as T) as char == 'A'
}
fn main(){
    generic(3 as u8)
    generic(3 as i8)
    generic(3 as u16)
    generic(3 as i16)
    generic(3 as i32)
    generic(3 as u32)
    generic(3 as i64)
    generic(3 as u64)
    generic(3 as usize)
    generic(3 as isize)
    assert inc(127 as i8) == none
    assert inc(255 as u8) == none
}
"#;
    assert_ownership_modes("generic_widths.ms", src, "");
    for invalid in [
        "fn f<T: Integer>(x:T)->T { return 128 }",
        "fn f<T: Integer>(x:T)->T { return -1 }",
        "fn f<T: Integer>(x:T) { for i in -1..x { print(i) } }",
        "fn f<T: Integer>(x:T) { match x { 128=>print(x), _=>{} } }",
        "fn f<T: Integer>(x:T) { let v: [T] = [x, -1] }",
        "fn f<T: Integer>(x:T) { print(x / (1 - 1)) }",
        "use std.math\nfn f<T: Integer>(x:T) { print(math.checked_add(x, 128)) }",
    ] {
        assert_rejected(invalid, "E225");
    }
    for invalid in [
        "fn f<T: Numeric>(x:T, xs:[i32])->i32 {return xs[x]}",
        "fn f<T: Numeric>(x:T) { for i in x..x {print(i)} }",
        "fn f<T: Numeric>(x:T)->bool {return x as bool}",
        "fn f<T: Integer>(x:T, n:i32)->T {return x + n}",
    ] {
        assert_rejected(invalid, "E207");
    }
}

#[test]
fn checked_integer_arithmetic_preserves_width_and_never_wraps_into_some() {
    use std::fmt::Write as _;

    let mut src = String::from(
        r#"
use std.math as m
fn area<T: Integer>(width: T, height: T, padding: T) -> T? {
    return m.checked_add(m.checked_mul(width, height)?, padding)
}
fn bound<T: Integer>(x: T, y: T) -> bool {
    return x <= y && (x & y) == x && x + y == y + x
}
fn main() {
    assert bound(1, 3)
    let width: usize = 6
    assert m.checked_mul(7, width) == some(42)
    assert width |> m.checked_mul(7) == some(42)
    assert area<u8>(255, 2, 1) == none
    assert area<i16>(256, 127, 256) == none
    assert area<usize>(20, 2, 2) == some(42)
    assert (255 as u8) + (1 as u8) == 0
"#,
    );
    for (ty, bits) in [("8", 8), ("16", 16), ("32", 32), ("64", 64), ("size", 64)] {
        let min = -(1i128 << (bits - 1));
        let max = -min - 1;
        let umax = (1i128 << bits) - 1;
        writeln!(
            src,
            r#"
    assert m.checked_add<i{ty}>({min}, -1) == none
    assert m.checked_add<i{ty}>({max}, 1) == none
    assert m.checked_add<i{ty}>({min}, {max}) == some(-1)
    assert m.checked_mul<i{ty}>({min}, -1) == none
    assert m.checked_mul<i{ty}>({min}, 1) == some({min})
    assert m.checked_mul<i{ty}>(-2, -3) == some(6)
    assert m.checked_add<u{ty}>({umax}, 1) == none
    assert m.checked_add<u{ty}>({umax}, 0) == some({umax})
    assert m.checked_mul<u{ty}>({umax}, 0) == some(0)
    assert m.checked_mul<u{ty}>({umax}, 2) == none"#
        )
        .unwrap();
    }
    src.push_str("\n}\n");
    assert_ownership_modes("checked_arithmetic.ms", &src, "");
    for (line, code) in [
        ("m.checked_add(true, false)", "E211"),
        ("m.checked_mul(1.0, 2.0)", "E211"),
        ("m.checked_add(1 as u32, 2 as i32)", "E207"),
        ("m.checked_mul<u8>(256, 0)", "E225"),
    ] {
        assert_rejected(&format!("use std.math as m\nfn main() {{ {line} }}"), code);
    }
    assert_rejected("type Fake: Integer {}", "E207");
}

#[test]
fn share_bound_permits_read_only_generic_workers_without_implying_send_or_copy() {
    let src = r#"
use std.thread as t
extern fn __minst_live_alloc_count() -> i64
type Batch<T: Share> {
    rows: [T]
    fn matches(self, target: T) -> [bool] {
        return t.parallel_map(self.rows, (value) => value == target)
    }
}
fn matches<T: Share>(xs: [T], target: T) -> [bool] {
    return t.parallel_map(xs, (value) => value == target)
}
fn forward<T: Share>(xs: [T?], target: T?) -> [bool] {
    return matches(xs, target)
}
fn from_copy<T: Copy>(xs: [T], target: T) -> [bool] {
    return matches(xs, target)
}
fn exercise() {
    let tags = ["hi" + "!", "한글"]
    assert matches(tags, "hi!") == [true, false]
    assert from_copy([1, 2], 2) == [false, true]
    assert forward([none, some(tags)], some(tags)) == [false, true]
    let batch = Batch { rows: [t.AtomicI64.new(4), t.AtomicI64.new(7)] }
    assert batch.matches(batch.rows[1]) == [false, true]
    assert batch.rows[0].load() == 4
}
fn main() {
    t.init_pool(3)
    exercise()
    t.shutdown_pool()
    assert __minst_live_alloc_count() == 0
}
"#;
    assert_ownership_modes("share.ms", src, "");
    for (source, code) in [
        ("trait Share {}", "E200"),
        ("type Fake: Share {}", "E207"),
        (
            "fn accepts<T: Share>(v:T) {}\nfn f<T>(v:T){ accepts(v) }",
            "E211",
        ),
        (
            "use std.fs\nfn accepts<T: Share>(v:T) {}\nfn f(h:fs.File){ accepts(h) }",
            "E211",
        ),
        (
            "use std.window as w\ntype Box<T: Share> {x:T}\nfn f(v:Box<Result<i32,[w.Window?]>>) {}",
            "E211",
        ),
        (
            "use std.thread as t\nfn f<T: Share>(xs:[T]) { t.parallel_map(xs, (x)=>some(x)) }",
            "E214",
        ),
        (
            "use std.thread as t\nfn f<T: Share>(v:T)->T {return v}\nfn main(){let a=t.AtomicI64.new(1)\nf(a)}",
            "E215",
        ),
    ] {
        assert_rejected(source, code);
    }
}

#[test]
fn parallel_map_checks_input_capture_and_output_independently() {
    let setup = r#"
use std.thread as t
type Guard : Drop { n: i32
    fn drop(mut self) {} }
type Box<T> { value: T
    fn finish(take self) {} }
fn take_num(take n: i32) -> i32 { return n }
fn main() {
    var xs = [1, 2]
    let g = Guard { n: 1 }
    let a = t.AtomicI64.new(0)
    let b = Box<i32> { value: 4 }
"#;
    for (line, code) in [
        ("t.parallel_map([g], (v) => v.n)", "E214"),
        ("t.parallel_map(xs, (v) => g.n + v)", "E214"),
        (
            "t.parallel_map(xs, (v) => Box<Guard> { value: Guard { n: v } })",
            "E214",
        ),
        ("t.parallel_map(xs, (v) => xs.push(v))", "E214"),
        ("t.parallel_map(xs, (v) => b.finish())", "E214"),
        ("t.parallel_map(xs, (v) => a)", "E214"),
        ("t.parallel_map([a], (v) => v)", "E215"),
        ("t.parallel_map(take xs, (v) => v)", "E203"),
        ("t.parallel_map(xs, take_num)", "E203"),
        ("t.parallel_map(xs, (v, j) => v)", "E204"),
        ("t.parallel_map(xs)", "E204"),
        ("t.parallel_map(2, (v) => v)", "E207"),
        ("t.parallel_map<i32>(xs, (v) => v)", "E212"),
        ("t.parallel_map(xs, _ + _)", "E210"),
        ("t.parallel_generate(3, (i) => xs.push(i as i32))", "E214"),
        ("t.parallel_generate(1, (i) => g.n)", "E214"),
        ("t.parallel_generate(1, (i) => Guard { n: 1 })", "E214"),
        ("t.parallel_generate(1, (i, j) => i)", "E204"),
        ("t.parallel_generate(3, (i: i32) => i)", "E207"),
        ("t.parallel_generate(1 as i32, (i) => i)", "E207"),
        ("t.parallel_generate(-1, (i) => i)", "E225"),
        ("t.parallel_generate(0.5, (i) => i)", "E207"),
        ("t.parallel_generate(1, take_num)", "E203"),
        ("t.parallel_generate<i32>(1, (i) => i)", "E212"),
        ("t.parallel_generate(1, _ * _)", "E210"),
    ] {
        assert_rejected(&format!("{setup}{line}\n}}"), code);
    }
    assert_rejected(
        "fn main() { thread.parallel_generate(3, (i) => i) }",
        "E217",
    );
    assert_rejected("fn main() { thread.parallel_map([1], (n) => n) }", "E217");
    assert_rejected(
        "use std.thread\nfn f<T>(xs: [T]) { thread.parallel_map(xs, (x) => 1) }",
        "E214",
    );
    let affine = "use std.window as w\nuse std.thread as t\ntype Box { h: w.Window? }\nfn work() { t.parallel_map([1], (i) => Box { h: none }) }";
    let diags = check_source("affine.ms", affine);
    assert!(
        diags.iter().any(|d| d.code == "E214"
            && d.message.contains("Send")
            && d.message.contains(".h?")
            && d.message.contains("std.window.Window")),
        "{diags:?}"
    );
}

#[test]
fn callbacks_reject_repeated_transfers_and_non_callable_operands_in_check() {
    for stmt in [
        "map([1, 2], (n) => g)",
        "map([1, 2], (n) => { return g })",
        "map([1, 2], (n) => { if n == 1 { return g }\nreturn Guard { n } })",
        "map([g], (item) => item)",
        "let once = ((n) => g)(1)\nlet again = g",
        "let once = ((n) => { if n == 1 { return g }\nreturn Guard { n } })(1)\nlet again = g",
        "let result = fold(xs, g, (a, n) => Guard { n })\nlet again = g",
    ] {
        assert_rejected(
            &format!(
                "type Guard : Drop {{ n: i32\nfn drop(mut self) {{}} }}\nfn main() {{ let g = Guard {{ n: 0 }}\nlet xs: [i32] = []\n{stmt}\n}}"
            ),
            "E215",
        );
    }
    for (call, operand) in [
        ("map([1], 3)", "3"),
        ("try_map([1], 3)", "3"),
        ("filter_map([1], 3)", "3"),
        ("filter([1], true)", "true"),
        ("fold([1], 0, 2)", "2"),
        ("t.parallel_for(0, 1, 1, 42)", "42"),
        ("t.parallel_map([1], obj.n)", "obj.n"),
    ] {
        let src = format!(
            "use std.thread as t\ntype Data {{ n: i32 }}\nfn main() {{ let obj = Data {{ n: 0 }}\n{call}\n}}"
        );
        let errors = check_source("callback.ms", &src);
        assert_eq!(errors.len(), 1, "{call}: {errors:?}");
        assert_eq!(errors[0].code, "E207");
        assert!(errors[0].span.offset >= src.rfind(operand).unwrap());
    }
}

#[test]
fn generic_take_self_distinguishes_deep_copies_from_resource_transfers() {
    let setup = r#"
use std.thread as t
extern fn __minst_live_alloc_count() -> i64
trait Finish { fn finish(take self) -> usize }
type Holder<T> : Finish {
    item: T
    fn dup(take self) -> [Holder<T>] { return [self, self] }
    fn again(take self) -> Holder<T> { return self }
    fn finish(take self) -> usize {
        let pair = [self, self]
        return len(pair)
    }
}
fn consume<T: Finish>(take a: T) -> usize { return a.finish() }
fn both<T>(take a: T) -> [T] { return [a, a] }
fn relay<T>(take v: T) -> [T] { return both(take v) }
fn identity<T>(x: T) -> T { return x }
fn restore<T>(take first: T, take second: T, take third: T) -> [T] {
    var slot = first
    let saved = slot
    slot = second
    let old = replace(mut slot, take third)
    return [saved, old, slot]
}
"#;
    for line in [
        "one.dup()",
        "consume(take one)",
        "both(take one)",
        "relay(take one)",
        "t.parallel_map([one], identity)",
    ] {
        let src = format!(
            "{setup}\nfn main() {{ let one = Holder<t.AtomicI64> {{ item: t.AtomicI64.new(1) }}\n{line}\n}}"
        );
        assert_rejected(&src, "E215");
    }
    let src = format!(
        "{setup}\n{}",
        r#"
fn work() {
    let a = Holder<str> { item: "x" + "y" }
    let copies = a.dup()
    assert copies[0].item == "xy" && copies[1].item == "xy"
    assert consume(Holder<str> { item: "z" }) == 2
    assert relay("a" + "b") == ["ab", "ab"]
    assert restore("a" + "a", "b" + "b", "c" + "c") == ["aa", "bb", "cc"]
    let one = Holder<t.AtomicI64> { item: t.AtomicI64.new(42) }
    let other = one.again()
    assert other.item.load() == 42
    let xs = restore(t.AtomicI64.new(1), t.AtomicI64.new(2), t.AtomicI64.new(3))
    assert t.parallel_map(xs, (x) => x.load()) == [1, 2, 3]
}
fn main() {
    work()
    assert __minst_live_alloc_count() == 0
}
"#
    );
    assert_ownership_modes("generic_take.ms", &src, "");
}

#[test]
fn generic_storage_checks_conditional_moves_and_replacement_before_lowering() {
    for body in [
        "let pair = [a, a]",
        "let x = a\nlet y = a",
        "let x = some(a)\nlet y = some(a)",
        "if flag { let x = a }\nlet y = a",
        "let x = a\nsink(take a)",
        "var slot = a\nlet x = slot\nreplace(mut slot, take b)",
        "var slot = a\nlet x = slot\nslot = b\nlet y = b",
    ] {
        let src = format!(
            r#"
type Guard : Drop {{ id: i32
    fn drop(mut self) {{ print(self.id) }} }}
fn sink<T>(take v: T) {{}}
fn store<T>(take a: T, take b: T, flag: bool) {{ {body} }}
fn main() {{ store(Guard {{ id: 7 }}, Guard {{ id: 8 }}, true) }}
"#
        );
        assert_rejected(&src, "E215");
    }
}

#[test]
fn temporary_enum_patterns_transfer_each_payload_independently() {
    let setup = r#"
extern fn __minst_live_alloc_count() -> i64
type Guard: Drop {
    n:i32
    label:str
    fn drop(mut self) { print(self.n) }
}
fn guard(n:i32) -> Guard { return Guard { n, label:"n={n}" } }
enum Pair<T> { Two(T, T, str), Empty }
enum Outer { More(Pair<Guard?>, Guard) }
fn consume(take x:Guard) { assert len(x.label) > 2 }
fn pair(n:i32) -> Pair<Guard> {
    return Pair<Guard>.Two(guard(n), guard(n + 1), "kept {n}")
}
"#;
    let src = format!(
        "{setup}\n{}",
        r#"
fn selected(n:i32) -> Guard {
    return match pair(n) {
        Pair.Two(first, _, _) => first
        Pair.Empty => guard(99)
    }
}
fn split() {
    let Pair.Two(a,b,text) = pair(3) else { return }
    assert text == "kept 3"
    let moved = a
    consume(take b)
    assert moved.n == 3
}
fn early(opt:i32?) -> i32? {
    match pair(5) {
        Pair.Two(a,b,_) => {
            consume(take b)
            return some(a.n + opt?)
        }
        Pair.Empty => { return none }
    }
}
fn nested() {
    let Outer.More(Pair.Two(some(g), _, _), tail) = Outer.More(
        Pair<Guard?>.Two(some(guard(7)), some(guard(8)), "a" + "b"), guard(9)
    ) else { return }
    consume(take g)
    assert tail.n == 9
}
fn loops() {
    for n in 0..2 {
        let Pair.Empty = pair(10) else { continue }
    }
    loop {
        match pair(12) {
            Pair.Two(_,b,_) => { consume(take b)
                break }
            Pair.Empty => { break }
        }
    }
}
fn main() {
    consume(selected(1))
    split()
    assert early(none) == none
    nested()
    loops()
    assert __minst_live_alloc_count() == 0
}
"#
    );
    assert_ownership_modes(
        "variants.ms",
        &src,
        "2\n1\n4\n3\n6\n5\n7\n9\n8\n11\n10\n11\n10\n13\n12\n",
    );
    for invalid in [
        "let p = pair(1)\nmatch p { Pair.Two(a,_,_) => consume(take a), _ => {} }",
        "let Pair.Two(a,b,_) = pair(1) else { return }\nconsume(take a)\nprint(a.n)",
    ] {
        assert_rejected(&format!("{setup}\nfn main() {{ {invalid}\n}}"), "E215");
    }
}

#[test]
fn duplicate_parameters_and_nested_pattern_bindings_stop_before_ir() {
    for src in [
        "fn f(a:i32, a:i32) {}",
        "extern fn f(a:i32, a:i32)",
        "trait F { fn f(self, a:i32, a:i32) }",
        "type S { fn f(self, a:i32, a:i32) {} }",
        "fn main() { fold([1],0,(x,x)=>x) }",
        "enum P { V(i32, i32?) }\nfn main() { let P.V(x,some(x))=P.V(1,some(2)) else {return} }",
        "enum P { V(i32, i32) }\nfn main() { match P.V(1,2) { P.V(x,x)=>print(x) } }",
    ] {
        assert_rejected(src, "E200");
    }
    assert_ownership_modes(
        "discard.ms",
        r#"
type Guard: Drop { n:i32
    fn drop(mut self) { print(self.n) } }
fn discard(take _:Guard,take _:Guard) {}
fn main() {
    let x = 3
    let x = x + 1
    assert x == 4
    discard(Guard { n:1 }, Guard { n:2 })
}
"#,
        "2\n1\n",
    );
}

#[test]
fn generic_trait_dispatch_preserves_specialized_ownership() {
    let dir = std::env::temp_dir().join(format!("minst_dispatch_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("split.ms"),
        r#"
pub trait Split { fn split<V>(self, take a:V) -> [V] }
pub type Foo: Split {
    pub fn split<U>(self, take x:U) -> [U] { return [x,x] }
}
fn apply<T:Split,W>(x:T,take y:W) -> [W] { return x.split(take y) }
pub fn run<T:Split,W>(x:T,take y:W) -> [W] { return apply(x,take y) }
"#,
    )
    .unwrap();
    let path = dir.join("caller.ms");
    let file = path.to_str().unwrap();
    let errors = check_source(
        file,
        "use split as s\nuse std.thread as t\nfn main() { s.run(s.Foo {}, t.AtomicI64.new(42)) }",
    );
    assert!(
        errors
            .iter()
            .any(|d| d.code == "E215" && d.file.ends_with("split.ms")),
        "{errors:?}"
    );
    assert_ownership_modes(
        file,
        r#"use split as s
fn main() { assert s.run(s.Foo {}, "a" + "b") == ["ab","ab"] }
"#,
        "",
    );
    fs::remove_dir_all(dir).unwrap();
    assert_rejected(
        "use std.thread as t\ntype Box<T>:Drop { x:T\nfn drop(mut self) { let y = self.x } }\nfn main() { let b=Box<t.AtomicI64> { x:t.AtomicI64.new(1) } }",
        "E215",
    );
}

#[test]
fn recursive_layouts_distinguish_inline_storage_and_finite_specialization() {
    for source in [
        "type A { next:A }",
        "type A { next:A? }",
        "enum A { Empty, Next(Result<i32, A>) }",
        "type A { b:B }\nenum B { Item(A) }",
        "type Wrap<T> { v:T }\ntype A { x:Wrap<A> }",
        "enum E<T> { Item(T) }\ntype A { x:Result<E<A>,str> }",
    ] {
        assert_rejected(source, "E207");
    }
    for source in [
        "type Grow<T> { kids:[Grow<[T]>] }",
        "enum A<T> { Next(B<T?>) }\ntype B<U>{ kids:[A<U>] }",
        "fn grow<T>(x:T){ grow([x]) }",
        "fn start<T>(x:T){ finish([x]) }\nfn finish<U>(x:U){ start(x) }",
        "type A<T> { v:T\nfn grow(self){ A<[T]> {v:[self.v]}.grow() } }",
        "type A<T>: Drop { v:T\nfn drop(mut self){ let x=A<[T]> { v:[self.v] } } }",
    ] {
        assert_rejected(source, "E212");
    }
    assert_ownership_modes(
        "finite.ms",
        r#"
type Nest<T> { data: T }
type Bag<T> { data: [T] }
type Node { kids: Bag<Node> }
type Index { items: Map<i32, Index> }
type Swap<A,B> { kids:[Swap<B,A>] }
type Reset<A,B> { kids:[Reset<[B],i32>] }
fn walk<T>(xs:[T], n:usize) -> usize {
    if n == 0 { return len(xs) }
    return walk(xs, n - 1)
}
fn main() {
    let n = Node { kids: Bag<Node> { data: [] } }
    let i = Index { items: Map<i32, Index>.new() }
    let nested = Nest { data:Nest { data: "hi" + "!" } }
    let swap = Swap<i32,str> { kids:[] }
    let reset = Reset<bool,str> { kids:[] }
    assert n == n && i == i && swap == swap && reset == reset
    assert walk([nested], 3) == 1
    print(nested.data.data)
}
"#,
        "hi!\n",
    );
}

#[test]
fn generic_functions_callbacks_and_static_owners_need_all_arguments() {
    for source in [
        "fn empty<T>() -> T? { return none }\nfn main(){let x = empty()}",
        "fn bytes<T>() -> usize { return size_of<T>() }\nfn main(){print(bytes())}",
        "fn measure<T,U>(v:T) -> usize { return size_of<U>() }\nfn main(){let x = [1] |> map(measure)}",
        "type A<T> { fn n() -> usize { return size_of<T>() } }\nfn main(){print(A.n())}",
        "type A { fn n<T>(self) -> usize { return size_of<T>() } }\nfn main(){print(A {}.n())}",
        "enum E<T> { Empty, V(T) }\nfn main(){let v = E.Empty}",
    ] {
        assert_rejected(source, "E212");
    }
    let dir = std::env::temp_dir().join(format!("minst_owner_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("model.ms"),
        "pub type Box<T> { pub value:T\npub fn width() -> usize { return size_of<T>() } }",
    )
    .unwrap();
    let path = dir.join("main.ms");
    let file = path.to_str().unwrap();
    for (code, body) in [
        ("E212", "fn main(){print(m.Box.width())}"),
        ("E207", "type A{v:m.Box<A>}"),
    ] {
        let src = format!("use model as m\n{body}");
        assert!(
            check_source(file, &src).iter().any(|d| d.code == code),
            "{src}"
        );
        assert!(compile_to_llvm_ir(file, &src).llvm_ir.is_none());
    }
    assert_native_pair(
        file,
        r#"
use model as m
fn empty<T>() -> T? { return none }
fn main(){
    let x = empty<i32>()
    assert x == none
    print(m.Box<i64>.width())
}
"#,
        "8\n",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn builtin_type_names_and_operator_capabilities_are_unambiguous() {
    for src in [
        "type str { n:i32 }",
        "type Map<K,V> { x:K }",
        "enum bool { False, True }",
        "enum Result<A,B> { Yes(A), No(B) }",
        "fn make<str>() -> str { return \"text\" }",
        "type Node<i64> { n:i64 }",
        "type T { n:i32 }\nfn read<T>(t:T)->i32 {return t.n}",
        "enum X { Tag }\nfn write<X>(x:X){}",
    ] {
        assert_rejected(src, "E200");
    }
    for marker in ["Ord", "Numeric", "Copy"] {
        assert_rejected(&format!("type My:{marker} {{ n:i32 }}"), "E207");
    }
    assert_rejected(
        "type My: Ord {n:i32}\nfn main(){let x=My{n:1}\nprint(x<=x)}",
        "E207",
    );
    assert_rejected(
        "type My {n:i32}\nfn le<T: Ord>(a:T,b:T) -> bool {return a<=b}\nfn main(){let x=My{n:1}\nprint(le(x,x))}",
        "E211",
    );
    assert_ownership_modes(
        "ord.ms",
        r#"
type My: Eq { n:i32 }
fn le<T: Ord>(a:T,b:T) -> bool { return a <= b }
fn main() {
    let x = My { n:1 }
    assert x == x
    assert le(1, 2) && le(1.0, 1.5) && le<u64>(3,3)
    assert le(false,true) && !le(true,false)
    assert le('a','b') && le("ab", "abc")
}
"#,
        "",
    );
}

#[test]
fn recursive_specialization_follows_called_trait_methods_only() {
    let src = r#"
trait Run { fn run(self) }
type Worker<T>: Run {
    v:T
    fn run(self) {
        launch(Worker<[T]> {v:[self.v]})
    }
}
fn launch<K: Run>(w:K) { relay(w) }
fn relay<M: Run>(m:M) { m.run() }
fn main(){ Worker<i32> {v:1}.run() }
"#;
    assert_rejected(src, "E212");
    assert_ownership_modes(
        "unused_bound.ms",
        &src.replace("m.run()", "print(42)"),
        "42\n",
    );
}

#[test]
fn entry_points_enforce_the_source_contract_and_remain_callable() {
    for source in [
        "fn main(x:i32){print(x)}",
        "fn main<T>(){}",
        "fn main()->i32{return 0}",
        "fn main()->Result<(),i32>{return err(1)}",
        "fn main()->Result<str,str>{return ok(\"hi\")}",
        "test \"bad result\" -> Result<i32,str>{return ok(1)}",
        "test \"bad optional\" -> str? {return none}",
    ] {
        assert_rejected(source, "E207");
    }
    for memory_check in [false, true] {
        let options = minst::CompileOptions { memory_check };
        let library = options.compile("lib.ms", "pub fn twice(n:i32)->i32{return 2*n}");
        assert!(
            !library
                .llvm_ir
                .unwrap()
                .contains("define dso_local i32 @minst_main()")
        );
        for (source, stdout, stderr, code) in [
            (
                r#"
fn call_main(){ main() }
fn main() -> () { print("unit")
return }
test "call main" { call_main() }
"#,
                "unit\n",
                "",
                0,
            ),
            (
                r#"
fn call_main() -> Result<(),str> { return main() }
fn main() -> Result<(),str> { return err("oops" + "!") }
test "call main" -> Result<(),str> { return call_main() }
"#,
                "",
                "oops!\n",
                1,
            ),
        ] {
            let (harness, names) = options.compile_tests("entry.ms", source);
            assert_eq!(names, ["call main"]);
            for (program, expected_err) in [
                (
                    options.compile("entry.ms", source),
                    if code == 0 { "" } else { "error: oops!\n" },
                ),
                (harness, stderr),
            ] {
                let ir = program
                    .llvm_ir
                    .unwrap_or_else(|| panic!("{:?}", program.diagnostics));
                for opt in ["O0", "O2"] {
                    let run = run_verified_ir(&ir, opt);
                    assert_eq!(
                        run.status.code(),
                        Some(code),
                        "{}",
                        String::from_utf8_lossy(&run.stderr)
                    );
                    assert_eq!(run.stdout, stdout.as_bytes());
                    assert_eq!(run.stderr, expected_err.as_bytes());
                }
            }
        }
    }
}

#[test]
fn interpolation_and_formatting_share_literal_and_comment_boundaries() {
    let src = r#"
type Point { x:i32 }
fn main() {
    print("{'{'}{'}'}{'"'}")
    print("{'\\'}{'\''}")
    print("{1 /* } */ + 2}")
    print("{1 /* 한글 /* } " */ ' */ + 3}")
    print("{ // } " '
        5
    }")
    print("text {"A{'}'}{"ok"}"}!")
    print("한 {"{Point { x:3 }.x}"} \{literal\}")
    print("{'😃'} {'{'} {1+2=}")
    print("{"\\\""}")
}
"#;
    let expected = "{}\"\n\\'\n3\n4\n5\ntext A}ok!\n한 3 {literal}\n😃 { 1+2=3\n\\\"\n";
    assert_native_pair("raw_interp.ms", src, expected);
    assert_ownership_modes("fmt_interp.ms", src, expected);
    for source in [
        r#"fn main(){print("x {1 /* } */")}"#,
        r#"fn main(){print("{ "x" ")}"#,
    ] {
        assert_rejected(source, "E106");
        assert!(minst::fmt::format_source("bad.ms", source).is_err());
    }
}

#[test]
fn escapes_and_unicode_diagnostics_keep_byte_offsets_and_scalar_columns() {
    assert_rejected("'\\", "E108");
    assert_rejected(r#"fn main(){print('\x')}"#, "E105");
    for src in ["fn main(){print(가)}", "fn main(){print(🪴)}"] {
        let errors = check_source("bad.ms", src);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let d = &errors[0];
        assert_eq!(d.code, "E100");
        let span = d.span;
        assert_eq!(src[span.offset..span.offset + span.len].chars().count(), 1);
        assert!(d.format_text_with_source(Some(src)).ends_with('^'));
    }
    let source = "\u{feff}fn main() {\n    print(\"🤔 {'가'} {1 /*가*/ + absent}\")\n}";
    let errors = check_source("position.ms", source);
    let d = errors.iter().find(|d| d.code == "E206").unwrap();
    assert_eq!(d.span.offset, source.find("absent").unwrap());
    assert_eq!(d.span.line, 2);
    let line = source.lines().nth(1).unwrap();
    assert_eq!(
        d.span.col,
        line.split_once("absent").unwrap().0.chars().count() + 1
    );
    assert_eq!(d.span.len, 6);
    assert!(d.to_json().contains(&format!("\"col\":{}", d.span.col)));
}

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
            "minst_fn_x",
            "extern fn minst_fn_x()\nfn x() {}\nfn main() { minst_fn_x() }",
        ),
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
    assert path.stem(".name") == ""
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
