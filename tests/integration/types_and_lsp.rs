use super::helpers::*;
use std::fs;
use std::process::Command;

use minst::diagnostic::format_diagnostics_json;
use minst::{check_source, compile_to_llvm_ir};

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
