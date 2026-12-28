use super::*;

const URI: &str = "file:///rename.ms";

// Place a cursor at | (or § around pipelines). Apply the WorkspaceEdit
// source using the server's UTF-16 coordinates, including any shorthand edits.
fn query(example: &str, new_name: &str) -> (String, LspState, JsonVal) {
    let marker = if example.contains('§') { '§' } else { '|' };
    let cursor = example.find(marker).unwrap();
    let source = example.replacen(marker, "", 1);
    let mut state = LspState::default();
    state.docs.insert(URI.to_owned(), source.clone());
    let (line, ch) = Positions::new(&source).point(cursor);
    let request = JsonVal::obj(vec![
        (
            "textDocument",
            JsonVal::obj(vec![("uri", JsonVal::Str(URI.into()))]),
        ),
        (
            "position",
            JsonVal::obj(vec![
                ("line", JsonVal::Num(line)),
                ("character", JsonVal::Num(ch)),
            ]),
        ),
        ("newName", JsonVal::Str(new_name.into())),
        (
            "context",
            JsonVal::obj(vec![("includeDeclaration", JsonVal::Bool(false))]),
        ),
    ]);
    (source, state, request)
}

fn rename(example: &str, expected: &str) {
    let (src, state, req) = query(example, "value");
    let prep = handle_prepare_rename(&state, &req).expect(example);
    let refs = handle_references(&state, &req);
    let definition = handle_definition(&state, &req).expect(example);
    let changes = handle_rename(&state, &req).expect(example);
    let edits = changes
        .get("changes")
        .unwrap()
        .get(URI)
        .unwrap()
        .as_arr()
        .unwrap();
    let range = |e: &JsonVal| e.get("range").unwrap().to_json_string();
    assert_eq!(range(&definition), range(&edits[0]));
    assert!(edits.iter().any(|e| range(e) == range(&prep)));
    assert_eq!(
        edits[1..].iter().map(range).collect::<Vec<_>>(),
        refs.iter().map(range).collect::<Vec<_>>()
    );
    assert_eq!(apply_edits(&src, edits), expected);
}

fn byte_range(lines: &Positions<'_>, range: &JsonVal) -> std::ops::Range<usize> {
    let byte = |which| {
        let pos = range.get(which).unwrap();
        lines
            .byte_at(
                pos.get_i64("line").unwrap() as usize,
                pos.get_i64("character").unwrap() as usize,
            )
            .unwrap()
    };
    byte("start")..byte("end")
}

fn apply_edits(src: &str, edits: &[JsonVal]) -> String {
    let lines = Positions::new(src);
    let mut patched = src.to_owned();
    for edit in edits.iter().rev() {
        patched.replace_range(
            byte_range(&lines, edit.get("range").unwrap()),
            edit.get_str("newText").unwrap(),
        );
    }
    patched
}

#[test]
fn shadowing_initializers_captures_patterns_and_loop_bindings() {
    rename(
        "fn f(mut |n:i32){\n n=n+1\n if true {\n let n=n+1\n print(n)\n }\n print(map([n],(n)=>n),map([1],(x)=>x+n))\n}",
        "fn f(mut value:i32){\n value=value+1\n if true {\n let n=value+1\n print(n)\n }\n print(map([value],(n)=>n),map([1],(x)=>x+value))\n}",
    );
    rename(
        "fn a(n:i32){ print(map([n], (n)=>|n+1),n) }",
        "fn a(n:i32){ print(map([n], (value)=>value+1),n) }",
    );
    rename(
        "fn f(n:i32){ for i, |n in [n] {print(i,n)} }",
        "fn f(n:i32){ for i, value in [n] {print(i,value)} }",
    );
    rename(
        "fn a(n:i32){ match some(n){some(n)=>print(|n), none=>print(n)} }",
        "fn a(n:i32){ match some(n){some(value)=>print(value), none=>print(n)} }",
    );
    rename(
        "fn a(n:i32){\n let some(n)=some(n) else { return }\n print(|n)\n}",
        "fn a(n:i32){\n let some(value)=some(n) else { return }\n print(value)\n}",
    );
}

#[test]
fn field_shorthand_is_expanded_without_merging_member_and_local() {
    rename(
        "type A { n:i32 }\nfn f(|n:i32){ print(A { n }.n,A { n: n }.n) }",
        "type A { n:i32 }\nfn f(value:i32){ print(A { n: value }.n,A { n: value }.n) }",
    );
    rename(
        "type A { n:i32 }\ntype B { n:i32 }\nfn f(n:i32,b:B){ print(A { n }.|n,b.n) }",
        "type A { value:i32 }\ntype B { n:i32 }\nfn f(n:i32,b:B){ print(A { value: n }.value,b.n) }",
    );
    rename(
        "type A { fn new()->i32 {return 1} }\nfn f(){ print(A.|new()) }",
        "type A { fn value()->i32 {return 1} }\nfn f(){ print(A.value()) }",
    );
    rename(
        "fn |inc(x:i32)->i32{return x+1}\nfn f(){print(inc(3),[1] |> map(inc))}",
        "fn value(x:i32)->i32{return x+1}\nfn f(){print(value(3),[1] |> map(value))}",
    );
}

#[test]
fn rename_uses_absolute_spans_in_interpolations_and_bom_documents() {
    rename(
        "\u{feff}fn a(n:i32){\r\n print(\"한🚀 {n=} {map([1], (x)=>x+|n)} n\",n) // n\r\n}",
        "\u{feff}fn a(value:i32){\r\n print(\"한🚀 {value=} {map([1], (x)=>x+value)} n\",value) // n\r\n}",
    );
    let src = "\u{feff}fn a(){ print(\"한🚀 {missing}\") }";
    let (loaded, _) = load_program("test.ms", src);
    let (_, diags) = check_loaded_program(&loaded);
    let d = diags.iter().find(|d| d.code == "E206").unwrap();
    assert_eq!(d.span.offset, src.find("missing").unwrap());
    assert_eq!(d.span.len, 7);
}

#[test]
fn refuses_capture_reserved_names_and_incomplete_bindings() {
    for name in [
        "_",
        "self",
        "fn",
        "get",
        "test",
        "x",
        "n x",
        "n//ignored",
        "2name",
    ] {
        let (_, state, p) = query("fn f(|n:i32){ print(map([n],(x)=>n+x)) }", name);
        assert!(handle_rename(&state, &p).is_none(), "{name}");
    }
    for example in [
        "fn f(|n:i32){ print(",
        "fn f(){print(\"|abc\")}",
        "fn f(){print(|get([1],0))}",
        "type A { n:i32 }\nfn f(n:i32){ let v=A { |n } }",
        "fn f(|n:i32){ map(n) }",
    ] {
        let (_, state, p) = query(example, "updated");
        assert!(handle_prepare_rename(&state, &p).is_none(), "{example}");
        assert!(handle_rename(&state, &p).is_none());
        assert!(handle_references(&state, &p).is_empty());
    }
}

#[test]
fn quick_fixes_apply_to_the_actual_import_or_statement_and_recheck() {
    for src in [
        "fn main() { print(\"한🚀\")\n 1 |> prnit }",
        "enum E { Hello(i32) }\nfn main() { let _ = 1 |> E.Helo }",
        "use std.str as s\nfn main() { let _ = \"abc\" |> s.tirm }",
        "fn bump(mut n:i32){}\nfn main(){var n=1\nbump(take /* keep */ n)}",
        "fn bump(mut n:i32){}\nfn main(){var n=1\nn |> bump}",
        "fn bump(mut n:i32){}\nfn main(){var n=1\nn |> bump( /* keep */ )}",
        "fn bump(mut n:i32){}\nfn main(){var n=1\nn |> bump(take _)}",
        "fn add(mut n:i32, v:i32){}\nfn main(){var xs=[0]\nxs[0] |> add( /* keep */ 1)}",
        "fn add(v:i32, mut n:i32){}\nfn main(){var n=1\nn |> add(1,_)}",
        "fn f<T>(mut x:T)->i32?{return some(1)}\nfn g()->i32?{var x=[1]\n x\n |> f<[i32]>?\nreturn none}",
        "use std /* keep */ . stt as s\nfn main() { print(s.trim(\" hi \")) }",
        "const COUNT: i32 = 42\nfn main() { print(\"🍊\", COUT) }",
        "use std.math as m\nfn main() { print(m /* keep */ . PII) }",
        "\u{feff}fn main() { print(str.trim(\" hi \")) }",
        "use std.math /* keep\nthis */\nfn main() {print(str.trim(\"a\"))}",
        "fn main() { match true { true => print(\"😀}\") } }",
        "fn main() {\r\n    match 1 {\r\n        0 => print(1) }\r\n}",
        "fn main() { match some(4) { none => print(\"}\") /* } */ } }",
        "fn main() { match true { true => { match false {true => print(1),false => print(2)} } } }",
        "enum E { A, B(i32), C }\nfn main() { match E.A { E.A => print(1) } }",
    ] {
        let (src, state, req) = query(&format!("{src}§"), "");
        let actions = handle_code_action(&state, &req);
        assert_eq!(actions.len(), 1, "{src}: {actions:?}");
        let edits = actions[0]
            .get("edit")
            .unwrap()
            .get("changes")
            .unwrap()
            .get(URI)
            .unwrap()
            .as_arr()
            .unwrap();
        let fixed = apply_edits(&src, edits);
        let diagnostics = crate::check_source("fixed.ms", &fixed);
        assert!(diagnostics.is_empty(), "{fixed}: {diagnostics:?}");
        assert_eq!(src.contains("keep"), fixed.contains("keep"));
        assert_eq!(src.starts_with('\u{feff}'), fixed.starts_with('\u{feff}'));
        if src.contains('\r') {
            assert!(!fixed.replace("\r\n", "").contains('\n'));
        }
    }
    let (_, state, req) = query("fn main() {let n = match true {true => |1}}", "");
    assert!(handle_code_action(&state, &req).is_empty());
    for argument in ["bump(1)", "n |> bump"] {
        let src = format!("fn bump(mut n:i32){{}}\nfn main(){{let n=1\n{argument}}}§");
        let (_, state, req) = query(&src, "");
        assert!(handle_code_action(&state, &req).is_empty());
    }
}

#[test]
fn quick_fixes_distinguish_shorthand_fields_and_values() {
    for (bindings, token, expected) in [
        ("let valu=2", "valu", "value: valu"),
        ("let valu=2", "value", "value: valu"),
        ("let value=99\nlet valu=2", "valu", "value: valu"),
        ("let value=2", "valu", "value"),
        ("let valu=2", "valeu", "value: valu"),
    ] {
        let example = format!(
            "type P{{value:i32}}\nfn main(){{{bindings}\nlet p=P{{/*🍊*/{token}}}\nassert p.value==2}}§"
        );
        let (src, state, req) = query(&example, "");
        let actions = handle_code_action(&state, &req);
        assert_eq!(actions.len(), 1, "{src}: {actions:?}");
        let edits = actions[0]
            .get("edit")
            .unwrap()
            .get("changes")
            .unwrap()
            .get(URI)
            .unwrap()
            .as_arr()
            .unwrap();
        let fixed = apply_edits(&src, edits);
        assert_eq!(
            fixed,
            src.replace(&format!("*/{token}"), &format!("*/{expected}"))
        );
        assert!(
            crate::check_source("fixed.ms", &fixed).is_empty(),
            "{fixed}"
        );
    }
}

#[test]
fn signature_help_counts_only_parsed_argument_separators_in_the_innermost_call() {
    for (expr, expected) in [
        ("show(1,\n |2)", 1),
        ("show([1,2|],3)", 0),
        ("show(P { a:1,b:2| },3)", 0),
        ("show(\"😀,(\",|2)", 1),
        ("show(1 /* ), */,| 3)", 1),
        ("show<Map<i32,i32>>(1, |2)", 1),
        ("show(1, show(|1, 2))", 0),
        ("print(\"x {show(1,|2)}\")", 1),
        ("show(1, |", 1),
    ] {
        let (_, state, req) = query(
            &format!("fn show<T>(a:T,b:i32)->i32{{return b}}\nfn main(){{ {expr} }}"),
            "",
        );
        let sig = handle_signature_help(&state, &req).expect(expr);
        assert_eq!(sig.get_i64("activeParameter"), Some(expected), "{expr}");
        assert!(sig.to_json_string().contains("fn show"), "{expr}: {sig:?}");
    }
    let (_, state, req) = query("use std.str\nfn main() {str.is_ascii_ws(|32)}", "");
    assert!(handle_signature_help(&state, &req).is_none());
}

#[test]
fn signature_help_distinguishes_comparison_arguments_from_generic_calls() {
    for (args, name) in [
        ("n < LOW, HIGH > (|n)", "fn both("),
        ("d.LOW<d.HIGH,d.LOW>(|n)", "fn both("),
        ("first<item, item>(x, |x).n > 0, true", "fn first<"),
    ] {
        let (_, mut state, req) = query(
            &format!(
                "use bounds as d\nfn both(a:bool,b:bool){{}}\nfn main(){{let n=1\nlet x=item{{n}}\nboth({args})}}\n\
                 const LOW:i32=2\nconst HIGH:i32=3\ntype item{{n:i32}}\nfn first<a,b>(x:a,y:b)->a{{return x}}"
            ),
            "",
        );
        state
            .open(
                &mut Vec::new(),
                "file:///bounds.ms",
                "pub const LOW:i32=2\npub const HIGH:i32=3",
                Some(1),
            )
            .unwrap();
        let sig = handle_signature_help(&state, &req).unwrap();
        assert_eq!(sig.get_i64("activeParameter"), Some(1));
        assert!(sig.to_json_string().contains(name), "{sig:?}");
    }
}

#[test]
fn signature_help_follows_the_scope_of_a_shadowed_type_name() {
    for (expr, name, active) in [
        ("both(p.n < limit, limit > (|p.n))", "fn both(", 1),
        ("both(lo<limit,limit>(|lo))", "fn both(", 1),
        ("both(make().n<limit,limit>(|lo))", "fn both(", 1),
        ("both([p][0].n<limit,limit>(|lo))", "fn both(", 1),
        ("make().pick<limit,limit>(|x)", "fn pick<", 0),
        ("(lo<limit,limit>)(|x)", "fn lo<", 0),
        ("p.pick < limit, limit > (|x)", "fn pick<", 0),
    ] {
        let (_, state, req) = query(
            &format!(
                "type limit{{n:i32}}\ntype Row{{n:i32\nfn pick<t,u>(self,x:t)->t{{return x}}}}\n\
             type Other{{fn n<t,u>(self,x:t)->t{{return x}}}}\nfn make()->Row{{return Row{{n:1}}}}\n\
             fn both(a:bool,b:bool){{}}\nfn lo<t,u>(x:t)->t{{return x}}\n\
             fn main(){{let p=Row{{n:1}}\nlet limit=2\nlet x=limit{{n:5}}\nlet lo=1\n{expr}}}"
            ),
            "",
        );
        let sig = handle_signature_help(&state, &req).expect(expr);
        assert_eq!(sig.get_i64("activeParameter"), Some(active), "{expr}");
        assert!(sig.to_json_string().contains(name), "{expr}: {sig:?}");
    }
}

#[test]
fn optional_generic_method_signature_tracks_the_guarded_call() {
    let (_, state, req) = query(
        "type P { fn pick<T>(self, a:T, b:T)->T{return b} }\nfn main() { let x=some(P {})\n print(x?.pick<u8>(1, |2) ?? 0) }",
        "",
    );
    let sig = handle_signature_help(&state, &req).unwrap();
    assert_eq!(sig.get_i64("activeParameter"), Some(1));
    assert!(sig.to_json_string().contains("fn pick<T>"));
}

#[test]
fn signature_help_counts_an_inserted_pipeline_input_only_on_the_receiving_call() {
    for (expr, expected) in [
        ("1 |> show(§2, 3)", 1),
        ("1 |> show(2, §3)", 2),
        ("1 |> show(§2, _, 3)", 0),
        ("1 |> show(§2, take _, 3)", 0),
        ("1 |> show(show(§2, 3, 4), 5)", 0),
        ("1 |> show(2, §3)?", 2),
        ("1 |> show(2, §", 2),
        ("1 |> show(§2, _", 0),
        ("1 |> show(§", 1),
        ("1 |> (x) => x |> show(§2,3)", 1),
        ("[1,2] |> map(§_ + 1)", 1),
        ("[1,2] |> fold(0, §(a, b) => a+b)", 2),
    ] {
        let src = format!("fn show(a:i32,b:i32,c:i32)->i32{{return c}}\nfn main(){{ {expr} }}");
        let (_, state, req) = query(&src, "");
        let sig = handle_signature_help(&state, &req).expect(expr);
        assert_eq!(sig.get_i64("activeParameter"), Some(expected), "{expr}");
    }
}

#[test]
fn receiver_members_shadow_imports_and_keep_their_checked_types() {
    for member in ["|trim", "t|", "|", " /* keep */ |"] {
        let src = format!(
            "use std.str\ntype Box<T>{{trim:T\nfn get(self)->T{{return self.trim}}\nfn make(){{}}}}\nfn main(){{let str=Box{{trim:3}}\nprint(str.{member})}}"
        );
        let (_, state, req) = query(&src, "");
        let items = handle_completion(&state, &req);
        let labels: Vec<_> = items.iter().filter_map(|i| i.get_str("label")).collect();
        assert_eq!(labels, ["get", "trim"], "{src}");
        assert_eq!(items[1].get_str("detail"), Some("i32"));
        if member == "|trim" {
            let hover = handle_hover(&state, &req).unwrap().to_json_string();
            assert!(hover.contains("trim: i32"), "{hover}");
            let location = handle_definition(&state, &req).unwrap();
            assert_eq!(location.get_str("uri"), Some(URI));
        }
    }
    let (_, mut state, req) = query(
        "use boxes as b\nuse std.str\nfn show(str:b.Box<u8>) {print(str.tr|im)}",
        "",
    );
    let imported = "pub type Box<T>{pub trim:T, hidden:i32\nfn secret(self){}\npub fn size(self)->i32{return self.hidden}}";
    let uri = "file:///boxes.ms";
    state.open(&mut Vec::new(), uri, imported, Some(1)).unwrap();
    let items = handle_completion(&state, &req);
    let labels: Vec<_> = items.iter().filter_map(|i| i.get_str("label")).collect();
    assert_eq!(labels, ["size", "trim"]);
    assert_eq!(items[1].get_str("detail"), Some("u8"));
    assert!(
        handle_hover(&state, &req)
            .unwrap()
            .to_json_string()
            .contains("trim: u8")
    );
    assert_eq!(
        handle_definition(&state, &req).unwrap().get_str("uri"),
        Some(uri)
    );
}

#[test]
fn expression_completions_follow_the_checked_receiver_at_the_dot() {
    for receiver in [
        "make().",
        "items[0].",
        "(items[0]).",
        "(if true { make() } else { items[0] }).",
        "some(make())?.",
        "make()\n. /* more */ ",
    ] {
        for suffix in ["|value", "v|", "|", "in|()", "|inspect()"] {
            let src = format!(
                "type Box<T>{{value:T\nfn inspect(self)->T{{return self.value}}}}\n\
                 fn make()->Box<i32>{{return Box{{value:1}}}}\n\
                 fn main(){{let items=[make()]\nprint({receiver}{suffix})}}"
            );
            let (_, state, req) = query(&src, "");
            let items = handle_completion(&state, &req);
            let labels: Vec<_> = items.iter().filter_map(|i| i.get_str("label")).collect();
            assert_eq!(labels, ["inspect", "value"], "{src}");
            assert_eq!(items[1].get_str("detail"), Some("i32"));
        }
    }
}

#[test]
fn qualified_static_members_retain_type_paths_and_visibility() {
    let api = "pub type Box<T>{value:T\n\
        pub fn new(x:T)->Box<T>{return Box<T>{value:x}}\n\
        pub fn get(self)->T{return self.value}\n\
        fn hidden(x:T)->Box<T>{return Box<T>{value:x}}}\n\
        pub enum State<T>{Empty, Done(T)}\n\
        enum Secret<T>{Private(T)}";
    for imported in [false, true] {
        let (head, prefix, target) = if imported {
            ("use defs as d", "d.", "file:///defs.ms")
        } else {
            (api, "", URI)
        };
        let setup = |expr: &str| {
            let src = format!("{head}\nfn main(){{let x={prefix}{expr}}}");
            let (_, mut state, req) = query(&src, "");
            if imported {
                state.open(&mut Vec::new(), target, api, Some(1)).unwrap();
            }
            (state, req)
        };
        for expr in ["Box<[i32]>.|", "Box<i32>.ne|", "Box<i32>.|new(2)"] {
            let (state, req) = setup(expr);
            let items = handle_completion(&state, &req);
            let labels: Vec<_> = items.iter().filter_map(|i| i.get_str("label")).collect();
            let mut expected = vec!["new"];
            if !imported {
                expected.push("hidden");
            }
            assert_eq!(labels, expected, "{prefix}{expr}");
        }
        for (expr, hover) in [
            ("State<i32>.Em|pty", "State.Empty"),
            ("State<i32>.D|one(5)", "State.Done(T)"),
            ("State.D|one(5)", "State.Done(T)"),
        ] {
            let (state, req) = setup(expr);
            let items = handle_completion(&state, &req);
            let labels: Vec<_> = items.iter().filter_map(|i| i.get_str("label")).collect();
            assert_eq!(labels, ["Empty", "Done"], "{prefix}{expr}");
            assert!(
                handle_hover(&state, &req)
                    .unwrap()
                    .to_json_string()
                    .contains(hover)
            );
            let location = handle_definition(&state, &req).unwrap();
            assert_eq!(location.get_str("uri"), Some(target));
            let pos = location.get("range").unwrap().get("start").unwrap();
            assert_eq!(pos.get_i64("line"), Some(4));
            let line = api.lines().nth(4).unwrap();
            let variant = hover.split('.').nth(1).unwrap().split('(').next().unwrap();
            assert_eq!(
                pos.get_i64("character"),
                Some(line.find(variant).unwrap() as i64)
            );
        }
        let (state, req) = setup("State<i32>.Done(|5)");
        assert!(
            handle_signature_help(&state, &req)
                .unwrap()
                .to_json_string()
                .contains("State.Done(T)")
        );
        if imported {
            let (state, req) = setup("Secret<i32>.Pr|ivate(1)");
            assert!(handle_completion(&state, &req).is_empty());
            assert!(handle_hover(&state, &req).is_none());
            assert!(handle_definition(&state, &req).is_none());
        }
    }
}

#[test]
fn enum_patterns_keep_the_imported_owner_in_the_editor() {
    let api = "pub enum Token<T>{Empty, Value(T)}";
    for body in [
        "return match t { d.Token.Val|ue(n) => n, d.Token.Empty => 0 }",
        "let d.Token.Val|ue(n)=t else {return 0}\nreturn n",
    ] {
        let src = format!(
            "use defs as d\nenum Token{{Other, Value(str)}}\nfn read(t:d.Token<i32>)->i32{{{body}}}"
        );
        let (_, mut state, req) = query(&src, "");
        let target = "file:///defs.ms";
        state.open(&mut Vec::new(), target, api, Some(1)).unwrap();
        let items = handle_completion(&state, &req);
        let names: Vec<_> = items
            .iter()
            .filter_map(|item| item.get_str("label"))
            .collect();
        assert_eq!(names, ["Empty", "Value"]);
        assert!(
            handle_hover(&state, &req)
                .unwrap()
                .to_json_string()
                .contains("Token.Value(T)")
        );
        assert_eq!(
            handle_definition(&state, &req).unwrap().get_str("uri"),
            Some(target)
        );
    }
}

#[test]
fn explicit_record_keys_show_the_instantiated_field_and_definition() {
    let api = "pub type Leaf<T>{pub value:T}\npub type row<T>{pub value:T}";
    for (expr, ty, target, line) in [
        ("d.Leaf<i32>{va|lue:42}", "i32", "file:///defs.ms", 0),
        ("d.Leaf{..first, va|lue:43}", "i32", "file:///defs.ms", 0),
        ("Local<str>{va|lue:\"ok\"}", "str", URI, 1),
        ("d.row{va|lue:42}", "i32", "file:///defs.ms", 1),
    ] {
        let src = format!(
            "use defs as d\ntype Local<U>{{value:U}}\nfn value()->bool{{return false}}\n\
             fn main(){{let first=d.Leaf<i32>{{value:0}}\nlet v={expr}}}"
        );
        let (_, mut state, req) = query(&src, "");
        state
            .open(&mut Vec::new(), "file:///defs.ms", api, Some(1))
            .unwrap();
        let hover = handle_hover(&state, &req).unwrap().to_json_string();
        assert!(hover.contains(&format!("value: {ty}")), "{hover}");
        let location = handle_definition(&state, &req).unwrap();
        assert_eq!(location.get_str("uri"), Some(target));
        let start = location.get("range").unwrap().get("start").unwrap();
        assert_eq!(start.get_i64("line"), Some(line));
    }
}

#[test]
fn generic_member_requests_follow_the_declared_trait_bound() {
    let setup = |call: &str| {
        let src = format!(
            "trait Label {{fn render(self,n:i32)->str}}\n\
             type A:Label {{fn render(self,code:i32)->str{{return \"A{{code}}\"}}}}\n\
             type B:Label {{fn render(self,other:i32)->str{{return \"B{{other}}\"}}}}\n\
             fn show<T:Label>(obj:T)->str{{return obj.{call}}}\n\
             fn main(){{print(show(A{{}}))}}"
        );
        query(&src, "")
    };
    for call in ["|", "re|", "re|nder(9)"] {
        let (_, state, req) = setup(call);
        let items = handle_completion(&state, &req);
        assert_eq!(items.len(), 1, "{call}");
        assert_eq!(
            items[0].get_str("detail"),
            Some("fn render(self, n: i32) -> str")
        );
    }
    let (_, state, req) = setup("re|nder(9)");
    let hover = handle_hover(&state, &req).unwrap().to_json_string();
    assert!(hover.contains("fn render(self, n: i32) -> str"), "{hover}");
    let location = handle_definition(&state, &req).unwrap();
    let pos = location.get("range").unwrap().get("start").unwrap();
    assert_eq!(pos.get_i64("line"), Some(0));
    let (_, state, req) = setup("render(|9)");
    let help = handle_signature_help(&state, &req)
        .unwrap()
        .to_json_string();
    assert!(help.contains("n: i32"), "{help}");
    assert!(!help.contains("code:") && !help.contains("other:"));
}

#[test]
fn transitive_type_displays_use_the_current_document_namespace() {
    let leaf = "pub type Leaf<T>{pub value:T}\npub type Envelope<T>{pub leaf:Leaf<T>}";
    let maker = "use nest.defs as impl\n\
        pub type Holder<T>{pub wrapped:impl.Envelope<T>\n\
        pub fn read(self)->impl.Envelope<T>{return self.wrapped}}\n\
        pub fn relay(t:impl.Envelope<str>)->impl.Envelope<str>{return t}\n\
        pub enum Container{One(impl.Envelope<str>)}";
    for (import, owner) in [("", "nest.defs"), ("use nest.defs as base\n", "base")] {
        let setup = |body: &str| {
            let src = format!(
                "use nest.maker as model\nuse other as impl\n{import}\
                 fn view(tag:model.Holder<str>){{{body}}}"
            );
            let (_, mut state, req) = query(&src, "");
            for (uri, text) in [
                ("file:///nest/defs.ms", leaf),
                ("file:///nest/maker.ms", maker),
                ("file:///other.ms", "pub type Envelope<T>{pub code:T}"),
            ] {
                state.open(&mut Vec::new(), uri, text, Some(1)).unwrap();
            }
            (state, req)
        };
        for (path, name) in [("tag.wr|apped", "Envelope"), ("tag.wrapped.le|af", "Leaf")] {
            let (state, req) = setup(&format!("let item={path}"));
            let expected = format!("{owner}.{name}<str>");
            let hover = handle_hover(&state, &req).unwrap().to_json_string();
            assert!(hover.contains(&expected), "{hover}");
            let items = handle_completion(&state, &req);
            assert!(
                items.iter().any(|i| i.get_str("detail") == Some(&expected)),
                "{items:?}"
            );
        }
        let (state, req) = setup("let it|em=tag.wrapped.leaf");
        let hover = handle_hover(&state, &req).unwrap().to_json_string();
        assert!(hover.contains(&format!("{owner}.Leaf<str>")), "{hover}");
        let (state, req) = setup("let item=tag.re|ad()");
        let hover = handle_hover(&state, &req).unwrap().to_json_string();
        assert!(hover.contains(&format!("{owner}.Envelope<T>")), "{hover}");
        for (path, member) in [("model.re|lay", "relay"), ("model.Container.O|ne", "One")] {
            let expected = format!("{owner}.Envelope<str>");
            let (state, req) = setup(&format!("let item={path}(tag.wrapped)"));
            let hover = handle_hover(&state, &req).unwrap().to_json_string();
            assert!(hover.contains(&expected), "{hover}");
            let items = handle_completion(&state, &req);
            assert!(
                items.iter().any(|i| i.get_str("label") == Some(member)
                    && i.get_str("detail").is_some_and(|s| s.contains(&expected))),
                "{items:?}"
            );
            let (state, req) = setup(&format!("let item={}(|tag.wrapped)", path.replace('|', "")));
            let sig = handle_signature_help(&state, &req)
                .unwrap()
                .to_json_string();
            assert!(sig.contains(&expected), "{sig}");
        }
    }
}

#[test]
fn external_signatures_share_visibility_and_parameter_modes_across_views() {
    let decl = "extern fn scale(mut n: i32, take text: str) -> i32";
    let body = "fn main(){ var n=1\n print(scale(mut n, \"x\")) }";
    for imported in [false, true] {
        let label = if imported {
            format!("pub {decl}")
        } else {
            decl.to_string()
        };
        let src = if imported {
            format!("use native as m\n{}", body.replace("scale", "m.scale"))
        } else {
            format!("{decl}\n{body}")
        };
        let call = src.replace("mut n, ", "mut n, |");
        let (_, mut state, req) = query(&call, "");
        if imported {
            let api = format!("{label}\nextern fn hidden()");
            state
                .open(&mut Vec::new(), "file:///native.ms", &api, Some(1))
                .unwrap();
        }
        let sig = handle_signature_help(&state, &req).unwrap();
        assert_eq!(sig.get_i64("activeParameter"), Some(1));
        let sig = &sig.get("signatures").unwrap().as_arr().unwrap()[0];
        assert_eq!(sig.get_str("label"), Some(label.as_str()));
        let args = sig.get("parameters").unwrap().as_arr().unwrap();
        assert_eq!(args[0].get_str("label"), Some("mut n: i32"));
        assert_eq!(args[1].get_str("label"), Some("take text: str"));
        let (_, _, at) = query(&src.replace("scale(mut n,", "sca|le(mut n,"), "");
        let completions = handle_completion(&state, &at);
        assert!(
            completions
                .iter()
                .any(|i| i.get_str("label") == Some("scale")
                    && i.get_str("detail") == Some(label.as_str()))
        );
        assert!(
            !completions
                .iter()
                .any(|i| i.get_str("label") == Some("hidden"))
        );
        assert!(
            handle_hover(&state, &at)
                .unwrap()
                .to_json_string()
                .contains(&label)
        );
        assert_eq!(
            handle_definition(&state, &at).unwrap().get_str("uri"),
            Some(if imported { "file:///native.ms" } else { URI })
        );
    }
}

#[test]
fn local_hover_uses_the_selected_binding_including_generated_test_parameters() {
    for (source, expected) in [
        (
            "fn score()->str{return \"hi\"}\ntest \"name\"(score:u8){assert sco|re == 0}",
            "score: u8",
        ),
        ("fn f(sco|re:i16){print(score)}", "score: i16"),
        ("fn main(){let len = 4\nprint(l|en)}", "len: i32"),
        (
            "use std.math as m\ntest \"name\"(m:i8){assert |m == 0}",
            "m: i8",
        ),
        (
            "fn show(x:str){if true {let x=some([42])\nprint(|x)}}",
            "x: [i32]?",
        ),
        (
            "fn show(x:str){if true {let x=some([42])\nprint(x)}\nprint(\"{|x}\")}",
            "x: str",
        ),
        (
            "use std.thread as t\nfn f() { t.parallel_generate(4, (i)=>|i+1) }",
            "i: usize",
        ),
    ] {
        let (_, state, req) = query(source, "");
        let hover = handle_hover(&state, &req).unwrap_or_else(|| panic!("{source}"));
        assert_eq!(
            hover.get("contents").unwrap().get_str("value").unwrap(),
            format!("```minst\n{expected}\n```"),
            "{source}"
        );
    }
}

#[test]
fn matching_method_names_use_the_checked_receiver_in_help_hover_and_definition() {
    let src = "type A { fn stamp(self,a:str) {} }\ntype B { fn stamp(self,b:i32) {} }\nfn main() { let b = B {}\n b.stamp(2) }";
    let (_, state, req) = query(&src.replace("stamp(2)", "stamp(|2)"), "");
    let sig = handle_signature_help(&state, &req)
        .unwrap()
        .to_json_string();
    assert!(sig.contains("b: i32"), "{sig}");
    let (_, _, at) = query(&src.replace("stamp(2)", "sta|mp(2)"), "");
    assert!(
        handle_hover(&state, &at)
            .unwrap()
            .to_json_string()
            .contains("b: i32")
    );
    let loc = handle_definition(&state, &at).unwrap();
    assert_eq!(
        loc.get("range")
            .unwrap()
            .get("start")
            .unwrap()
            .get_i64("line"),
        Some(1)
    );
}

#[test]
fn imported_receiver_methods_and_locations_follow_open_documents() {
    let source = "use first\nuse second as x\nfn main() { let b = x.make()\n b.stamp(2) }";
    let (_, mut state, req) = query(&source.replace("stamp(2)", "stamp(|2)"), "");
    for (uri, ty, arg) in [
        ("file:///first.ms", "A", "str"),
        ("file:///second.ms", "B", "i32"),
    ] {
        let body = format!(
            "pub type {ty} {{ pub fn stamp(self, n: {arg}) {{}} }}\npub fn make() -> {ty} {{ return {ty} {{}} }}"
        );
        state.open(&mut Vec::new(), uri, &body, Some(1)).unwrap();
    }
    let signature = handle_signature_help(&state, &req)
        .unwrap()
        .to_json_string();
    assert!(signature.contains("n: i32"), "{signature}");
    let (_, _, at) = query(&source.replace("stamp(2)", "sta|mp(2)"), "");
    assert!(
        handle_hover(&state, &at)
            .unwrap()
            .to_json_string()
            .contains("n: i32")
    );
    assert_eq!(
        handle_definition(&state, &at).unwrap().get_str("uri"),
        Some("file:///second.ms")
    );
}

#[test]
fn symbols_select_names_and_enclose_their_children() {
    let (source, state, req) = query(
        "/*🚀*/ pub type Box { pub n: i32\r\n fn read(self) -> i32 { return self.n } }\r\nenum Flag { On, Off }\r\ntrait Show { fn show(self) -> i32 }\r\nextern fn custom() -> i32\r\ntest \"reads\" { assert true }\r\nfn main(){ let b = Box { n:2 }\r\n print(Flag.|On) }",
        "",
    );
    let lines = Positions::new(&source);
    let symbols = handle_document_symbols(&state, &req);
    assert_eq!(symbols.len(), 6);
    for (symbol, name) in symbols
        .iter()
        .zip(["Box", "Flag", "Show", "custom", "\"reads\"", "main"])
    {
        let extent = byte_range(&lines, symbol.get("range").unwrap());
        let selection = byte_range(&lines, symbol.get("selectionRange").unwrap());
        assert_eq!(&source[selection], name);
        assert!(source[extent.clone()].contains(name));
        for child in symbol
            .get("children")
            .and_then(JsonVal::as_arr)
            .unwrap_or_default()
        {
            let inner = byte_range(&lines, child.get("range").unwrap());
            assert!(inner.start >= extent.start && inner.end <= extent.end);
            let selection = byte_range(&lines, child.get("selectionRange").unwrap());
            assert_eq!(&source[selection], child.get_str("name").unwrap());
        }
    }
    let decl = &source[byte_range(&lines, symbols[0].get("range").unwrap())];
    assert!(decl.starts_with("pub type Box") && decl.ends_with("} }"));
    let def = handle_definition(&state, &req).unwrap();
    assert_eq!(&source[byte_range(&lines, def.get("range").unwrap())], "On");
}

#[test]
fn member_queries_follow_tokens_through_comments_continuations_and_interpolation() {
    let dep = "/*🚀*/ pub fn measure() -> i32 { return 7 }";
    for call in [
        "m.meas|ure()",
        "m\r\n. /* gap */ meas|ure()",
        "m /* gap */ .\nmeas|ure()",
        "\"🚀 {m /* . */ .meas|ure()}\"",
    ] {
        let (_, mut state, req) = query(
            &format!("use other as m\nfn main() {{ print({call}) }}"),
            "",
        );
        state
            .open(&mut Vec::new(), "file:///other.ms", dep, Some(1))
            .unwrap();
        assert!(
            handle_hover(&state, &req)
                .unwrap()
                .to_json_string()
                .contains("measure() -> i32"),
            "{call}"
        );
        assert!(
            handle_completion(&state, &req)
                .iter()
                .any(|v| v.get_str("label") == Some("measure")),
            "{call}"
        );
        let def = handle_definition(&state, &req).unwrap();
        assert_eq!(def.get_str("uri"), Some("file:///other.ms"));
        assert_eq!(
            &dep[byte_range(&Positions::new(dep), def.get("range").unwrap())],
            "measure"
        );
    }
    for source in ["fn main(){print(\"pr|int\")}", "// pr|int\nfn main(){}"] {
        let (_, state, req) = query(source, "");
        assert!(handle_hover(&state, &req).is_none());
        assert!(handle_definition(&state, &req).is_none());
    }
    let (_, state, req) = query("\u{feff}use /*note*/ std. |", "");
    assert!(
        handle_completion(&state, &req)
            .iter()
            .any(|v| v.get_str("label") == Some("str"))
    );
}

#[test]
fn external_abi_spellings_survive_signature_help_completion_and_hover() {
    for target in ["indirect", "\"convert_ffi\""] {
        let label = format!("extern fn convert(p: ptr, v: vector<Pair>) -> ptr = {target}");
        let src = format!(
            "type Pair {{ x:f32, y:f32 }}\n{label}\nfn main(){{print(convert(0, Pair{{x:1.0,y:2.0}}))}}"
        );
        let (_, state, call) = query(&src.replace("0, Pair", "0, |Pair"), "");
        let help = handle_signature_help(&state, &call).unwrap();
        assert_eq!(help.get_i64("activeParameter"), Some(1));
        let sig = &help.get("signatures").unwrap().as_arr().unwrap()[0];
        assert_eq!(sig.get_str("label"), Some(label.as_str()));
        let args = sig.get("parameters").unwrap().as_arr().unwrap();
        assert_eq!(args[0].get_str("label"), Some("p: ptr"));
        assert_eq!(args[1].get_str("label"), Some("v: vector<Pair>"));
        let (_, _, at) = query(&src.replace("convert(0,", "con|vert(0,"), "");
        assert!(
            handle_completion(&state, &at)
                .iter()
                .any(|i| i.get_str("detail") == Some(label.as_str()))
        );
        let hover = handle_hover(&state, &at).unwrap();
        assert!(
            hover
                .get("contents")
                .unwrap()
                .get_str("value")
                .unwrap()
                .contains(&label)
        );
        assert_eq!(
            handle_definition(&state, &at).unwrap().get_str("uri"),
            Some(URI)
        );
    }
}

#[test]
fn native_editor_projects_imported_vector_names_and_named_callback_operands() {
    let src = "use std.native as mem\nuse shared as api\nfn main(){let addr=mem.function(api.flip)\nlet v=api.flip(api.Pair{x:1.0,y:2.0})}";
    let (_, mut state, at) = query(&src.replace("(api.flip)", "(|api.flip)"), "");
    state.open(&mut Vec::new(), "file:///shared.ms",
        "pub type Pair{pub x:f32,pub y:f32}\npub extern fn flip(x:vector<Pair>)->vector<Pair>=\"flip_pair\"",Some(1)).unwrap();
    let signature = |at: &JsonVal| {
        let help = handle_signature_help(&state, at).unwrap();
        let sig = &help.get("signatures").unwrap().as_arr().unwrap()[0];
        sig.get_str("label").unwrap().to_owned()
    };
    assert_eq!(signature(&at), "pub fn function(function_name) -> usize");
    let (_, _, call) = query(&src.replace("api.flip(api.Pair", "api.flip(|api.Pair"), "");
    assert_eq!(
        signature(&call),
        "pub extern fn flip(x: vector<api.Pair>) -> vector<api.Pair> = \"flip_pair\""
    );
    let (_, _, at) = query(&src.replace("(api.flip)", "(api.fl|ip)"), "");
    assert_eq!(
        handle_definition(&state, &at).unwrap().get_str("uri"),
        Some("file:///shared.ms")
    );
    rename(
        "use std.native as mem\nfn step(x:i32)->i32{return x+1}\nfn main(){print(mem.function(st|ep))}",
        "use std.native as mem\nfn value(x:i32)->i32{return x+1}\nfn main(){print(mem.function(value))}",
    );
}
