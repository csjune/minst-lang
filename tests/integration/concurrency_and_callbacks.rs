use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::{check_source, compile_to_llvm_ir};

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
