use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::diagnostic::format_diagnostics_json;
use minst::llvm::{find_clang, find_opt};
use minst::lml::{build_binary_with_lml, find_llvm_readobj, find_lml, find_lml_std, has_lld};
use minst::{check_source, compile_to_llvm_ir};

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
        include_str!("../../examples/extensions.ms"),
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
        include_str!("../../examples/extensions.ms"),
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
