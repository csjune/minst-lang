use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::{check_source, compile_to_llvm_ir};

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
