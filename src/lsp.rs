use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use crate::ast::{
    ExternFnDecl, ExternalAbi, ExternalTarget, FnDecl, Item, Param, ParamMode, Receiver, TypeDecl,
    TypeExpr,
};
use crate::checker::format_type_expr;
use crate::diagnostic::{Diagnostic, Severity, Span};
use crate::json::{JsonVal, parse_json};
use crate::lexer::{Lexer, TokenKind};
use crate::module::{LoadedModule, LoadedProgram, STD_MODULES};
use crate::parser::EditorSites;
mod workspace;
#[cfg(test)]
use crate::{checker::check_loaded_program, module::load_program};
use std::rc::Rc;
use workspace::LspState;

pub fn run_stdio_server() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    run_server(&mut reader, &mut writer)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Running,
    Shutdown,
}

type RpcError = (i64, &'static str);
const INVALID_REQUEST: RpcError = (-32600, "Invalid Request");
const UNKNOWN_METHOD: RpcError = (-32601, "Method not found");
const INVALID_PARAMS: RpcError = (-32602, "Invalid params");

pub fn run_server<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    let mut state = LspState::default();
    let mut phase = Phase::Waiting;
    while let Some(body) = read_rpc_message(reader)? {
        let Some(msg) = std::str::from_utf8(&body).ok().and_then(parse_json) else {
            write_rpc_error(writer, JsonVal::Null, (-32700, "Parse error"))?;
            continue;
        };
        // Responses to client-directed requests must never elicit another response.
        if msg.get("method").is_none()
            && (msg.get("result").is_some() || msg.get("error").is_some())
        {
            continue;
        }
        let id = msg.get("id");
        let (Some("2.0"), Some(method), None | Some(JsonVal::Num(_) | JsonVal::Str(_))) =
            (msg.get_str("jsonrpc"), msg.get_str("method"), id)
        else {
            write_rpc_error(writer, JsonVal::Null, INVALID_REQUEST)?;
            continue;
        };
        let params = msg.get("params");

        let Some(id) = id else {
            if method == "exit" {
                return if phase == Phase::Shutdown {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "LSP exit before shutdown",
                    ))
                };
            }
            if phase == Phase::Running {
                handle_notification(&mut state, writer, method, params)?;
            }
            continue;
        };

        let result = match (phase, method) {
            (Phase::Waiting, "initialize") => {
                phase = Phase::Running;
                Ok(initialize_result())
            }
            (Phase::Waiting, _) => Err((-32002, "Server not initialized")),
            (Phase::Shutdown, _) | (_, "initialize") => Err(INVALID_REQUEST),
            (Phase::Running, "shutdown") => {
                phase = Phase::Shutdown;
                Ok(JsonVal::Null)
            }
            (Phase::Running, _) => editor_request(&state, method, params),
        };
        match result {
            Ok(value) => write_rpc_response(writer, id.clone(), value)?,
            Err(error) => write_rpc_error(writer, id.clone(), error)?,
        }
    }
    Ok(())
}

fn initialize_result() -> JsonVal {
    JsonVal::obj(vec![
        (
            "capabilities",
            JsonVal::obj(vec![
                ("textDocumentSync", JsonVal::Num(1)),
                ("positionEncoding", JsonVal::Str("utf-16".into())),
                ("hoverProvider", JsonVal::Bool(true)),
                ("definitionProvider", JsonVal::Bool(true)),
                ("documentSymbolProvider", JsonVal::Bool(true)),
                ("documentFormattingProvider", JsonVal::Bool(true)),
                ("codeActionProvider", JsonVal::Bool(true)),
                ("referencesProvider", JsonVal::Bool(true)),
                (
                    "renameProvider",
                    JsonVal::obj(vec![("prepareProvider", JsonVal::Bool(true))]),
                ),
                (
                    "signatureHelpProvider",
                    JsonVal::obj(vec![(
                        "triggerCharacters",
                        JsonVal::Arr(vec![
                            JsonVal::Str("(".to_string()),
                            JsonVal::Str(",".to_string()),
                        ]),
                    )]),
                ),
                (
                    "completionProvider",
                    JsonVal::obj(vec![(
                        "triggerCharacters",
                        JsonVal::Arr(vec![JsonVal::Str(".".to_string())]),
                    )]),
                ),
            ]),
        ),
        (
            "serverInfo",
            JsonVal::obj(vec![
                ("name", JsonVal::Str("minst-lsp".to_string())),
                (
                    "version",
                    JsonVal::Str(env!("CARGO_PKG_VERSION").to_string()),
                ),
            ]),
        ),
    ])
}

fn handle_notification(
    state: &mut LspState,
    writer: &mut impl Write,
    method: &str,
    params: Option<&JsonVal>,
) -> io::Result<()> {
    match method {
        "textDocument/didOpen" => {
            if let Some(td) = params.and_then(|p| p.get("textDocument"))
                && let (Some(uri), Some(text)) = (td.get_str("uri"), td.get_str("text"))
            {
                state.open(writer, uri, text, td.get_i64("version"))?;
            }
        }
        "textDocument/didChange" => {
            if let Some(p) = params
                && let Some(uri) = p.get("textDocument").and_then(|t| t.get_str("uri"))
                && let Some(changes) = p.get("contentChanges").and_then(|c| c.as_arr())
                && let Some(last) = changes.last().and_then(|c| c.get_str("text"))
            {
                let version = p.get("textDocument").and_then(|t| t.get_i64("version"));
                state.change(writer, uri, last, version)?;
            }
        }
        "textDocument/didSave" => {
            if let Some(p) = params
                && let Some(uri) = p.get("textDocument").and_then(|t| t.get_str("uri"))
            {
                state.save(writer, uri, p.get_str("text"))?;
            }
        }
        "textDocument/didClose" => {
            if let Some(uri) = params
                .and_then(|p| p.get("textDocument"))
                .and_then(|t| t.get_str("uri"))
            {
                state.close(writer, uri)?;
            }
        }
        "workspace/didChangeWatchedFiles" => {
            if let Some(changes) = params
                .and_then(|p| p.get("changes"))
                .and_then(|v| v.as_arr())
            {
                for change in changes {
                    if let Some(uri) = change.get_str("uri") {
                        state.disk_change(writer, uri)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn editor_request(
    state: &LspState,
    method: &str,
    params: Option<&JsonVal>,
) -> Result<JsonVal, RpcError> {
    let doc = || {
        params
            .filter(|p| {
                p.get("textDocument")
                    .and_then(|d| d.get_str("uri"))
                    .is_some()
            })
            .ok_or(INVALID_PARAMS)
    };
    let position = || {
        let p = doc()?;
        let pos = p.get("position").ok_or(INVALID_PARAMS)?;
        if ["line", "character"]
            .iter()
            .all(|k| pos.get_i64(k).is_some_and(|n| n >= 0))
        {
            Ok(p)
        } else {
            Err(INVALID_PARAMS)
        }
    };
    Ok(match method {
        "textDocument/hover" => handle_hover(state, position()?).unwrap_or(JsonVal::Null),
        "textDocument/completion" => JsonVal::Arr(handle_completion(state, position()?)),
        "textDocument/definition" => handle_definition(state, position()?).unwrap_or(JsonVal::Null),
        "textDocument/documentSymbol" => JsonVal::Arr(handle_document_symbols(state, doc()?)),
        "textDocument/formatting" => JsonVal::Arr(handle_formatting(state, doc()?)),
        "textDocument/codeAction" => JsonVal::Arr(handle_code_action(state, doc()?)),
        "textDocument/references" => JsonVal::Arr(handle_references(state, position()?)),
        "textDocument/prepareRename" => {
            handle_prepare_rename(state, position()?).unwrap_or(JsonVal::Null)
        }
        "textDocument/rename" => handle_rename(state, position()?).unwrap_or(JsonVal::Null),
        "textDocument/signatureHelp" => {
            handle_signature_help(state, position()?).unwrap_or(JsonVal::Null)
        }
        _ => return Err(UNKNOWN_METHOD),
    })
}

fn diagnostic_to_lsp(lines: &Positions, d: &Diagnostic) -> JsonVal {
    let sev = match d.severity {
        Severity::Error => 1,
        Severity::Warning => 2,
    };
    let mut msg = d.message.clone();
    if let Some(hint) = &d.hint {
        msg.push_str("\nhint: ");
        msg.push_str(hint);
    }
    JsonVal::obj(vec![
        ("range", lines.range(d.span)),
        ("severity", JsonVal::Num(sev)),
        ("code", JsonVal::Str(d.code.clone())),
        ("source", JsonVal::Str("minst".to_string())),
        ("message", JsonVal::Str(msg)),
    ])
}

// The compiler retains byte offsets for slicing. LSP clients count UTF-16 code
// units. Convert at the boundary, without changing terminal diagnostics.
pub(super) fn compute_line_starts(source: &str) -> Rc<[usize]> {
    std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

pub(super) struct Positions<'a> {
    source: &'a str,
    starts: Rc<[usize]>,
}

fn utf16_prefix(line: &str, mut units: usize) -> &str {
    for (i, c) in line.char_indices() {
        if units < c.len_utf16() {
            return &line[..i];
        }
        units -= c.len_utf16();
    }
    line
}

impl<'a> Positions<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self {
            source,
            starts: compute_line_starts(source),
        }
    }

    pub(super) fn from_cached(source: &'a str, starts: &Rc<[usize]>) -> Self {
        Self {
            source,
            starts: Rc::clone(starts),
        }
    }

    fn point(&self, offset: usize) -> (i64, i64) {
        let offset = self
            .source
            .floor_char_boundary(offset.min(self.source.len()));
        let line = self.starts.partition_point(|start| *start <= offset) - 1;
        let col = self.source[self.starts[line]..offset]
            .trim_end_matches('\r')
            .encode_utf16()
            .count();
        (line as i64, col as i64)
    }

    fn byte_at(&self, line: usize, ch: usize) -> Option<usize> {
        let start = *self.starts.get(line)?;
        let text = self.source[start..]
            .split('\n')
            .next()?
            .trim_end_matches('\r');
        Some(start + utf16_prefix(text, ch).len())
    }

    fn range(&self, span: Span) -> JsonVal {
        let pos = |at| {
            let (line, ch) = self.point(at);
            JsonVal::obj(vec![
                ("line", JsonVal::Num(line)),
                ("character", JsonVal::Num(ch)),
            ])
        };
        JsonVal::obj(vec![
            ("start", pos(span.offset)),
            ("end", pos(span.offset.saturating_add(span.len))),
        ])
    }
}

fn handle_hover(state: &LspState, params: &JsonVal) -> Option<JsonVal> {
    let uri = params.get("textDocument")?.get_str("uri")?;
    let pos = params.get("position")?;
    let line = pos.get_i64("line")? as usize;
    let ch = pos.get_i64("character")? as usize;
    let source = state.source(uri)?;
    let snapshot = state.analysis(uri, source);
    let loaded = &snapshot.loaded;

    let entry = loaded.modules.first()?;

    let offset = snapshot.positions(source).byte_at(line, ch)?;
    let (span, word, prefix) = word_at(&snapshot.sites, source, offset)?;
    let local = snapshot.index.as_ref().and_then(|index| {
        let symbol = &index.symbols[index.select(span.offset)?];
        (symbol.is_local() && symbol.name == word).then_some(symbol)
    });
    let doc = if let Some(binding) = local {
        let ty = format_type_expr(&document_type(loaded, entry, binding.local_type.as_ref()?));
        Some(format!("```minst\n{word}: {ty}\n```"))
    } else if let Some(owner) = method_owner(&snapshot, span) {
        let (module, method) = lookup_method(loaded, entry, owner, word)?;
        Some(format!(
            "```minst\n{}\n```",
            document_signature(loaded, module, method).0
        ))
    } else if let Some((_, _, ty)) = checked_field(&snapshot, span, word) {
        Some(format!(
            "```minst\n{word}: {}\n```",
            format_type_expr(&document_type(loaded, entry, ty))
        ))
    } else if has_value_receiver(&snapshot, span) {
        return None;
    } else if let Some(alias) = prefix {
        hover_qualified(loaded, entry, alias, word)
    } else {
        hover_unqualified(loaded, entry, word)
    }?;

    Some(JsonVal::obj(vec![(
        "contents",
        JsonVal::obj(vec![
            ("kind", JsonVal::Str("markdown".to_string())),
            ("value", JsonVal::Str(doc)),
        ]),
    )]))
}

// The compiler supplies these functions, so there is no .ms declaration.
const THREAD_BUILTINS: &[(&str, &str, &[&str])] = &[
    (
        "parallel_generate",
        "fn parallel_generate<U>(count: usize, f: (usize) => U) -> [U]",
        &["count: usize", "f: (usize) => U"],
    ),
    (
        "parallel_map",
        "fn parallel_map<T, U>(xs: [T], f: (T) => U) -> [U]",
        &["xs: [T]", "f: (T) => U"],
    ),
    (
        "parallel_for",
        "fn parallel_for(start: i64, end: i64, chunk: i64, f: (i64) => ())",
        &["start: i64", "end: i64", "chunk: i64", "f: (i64) => ()"],
    ),
    (
        "parallel_for_2d",
        "fn parallel_for_2d(x0: i32, y0: i32, x1: i32, y1: i32, f: (i32, i32) => ())",
        &[
            "x0: i32",
            "y0: i32",
            "x1: i32",
            "y1: i32",
            "f: (i32, i32) => ()",
        ],
    ),
];

fn hover_qualified(
    loaded: &LoadedProgram,
    entry: &LoadedModule,
    prefix: &str,
    member: &str,
) -> Option<String> {
    if let Some(target_id) = entry.imports.get(prefix) {
        if target_id == "std.thread"
            && let Some((_, sig, _)) = THREAD_BUILTINS.iter().find(|(n, ..)| *n == member)
        {
            return Some(format!("```minst\n// module `std.thread`\npub {sig}\n```"));
        }
        let target = loaded.modules.iter().find(|m| &m.id == target_id)?;
        return format_module_item_hover(loaded, target, member);
    }
    let (module, item) = lookup_type_item(loaded, entry, prefix)?;
    let detail = match item {
        Item::Type(t) => {
            let method = t.callable_methods().find(|m| {
                m.name == member
                    && m.receiver == Receiver::None
                    && (module.id.is_empty() || m.is_pub)
            })?;
            document_signature(loaded, module, method).0
        }
        Item::Enum(e) => variant_signature(loaded, module, e, member)?.0,
        _ => return None,
    };
    Some(format!("```minst\n{detail}\n```"))
}

fn variant_signature(
    loaded: &LoadedProgram,
    module: &LoadedModule,
    e: &crate::ast::EnumDecl,
    name: &str,
) -> Option<(String, Vec<String>)> {
    let v = e.variants.iter().find(|v| v.name == name)?;
    let fields: Vec<_> = v
        .fields
        .iter()
        .map(|ty| format_type_expr(&document_type(loaded, module, ty)))
        .collect();
    let mut label = format!("{}.{}", e.name, v.name);
    if !fields.is_empty() {
        label.push_str(&format!("({})", fields.join(", ")));
    }
    Some((label, fields))
}

fn hover_unqualified(loaded: &LoadedProgram, entry: &LoadedModule, word: &str) -> Option<String> {
    if !crate::builtins::reserved_function(word)
        && let Some(doc) = format_module_item_hover(loaded, entry, word)
    {
        return Some(doc);
    }
    if let Some(target_id) = entry.imports.get(word) {
        let count = loaded
            .modules
            .iter()
            .find(|m| &m.id == target_id)
            .map(|m| m.program.items.iter().filter(|i| is_item_pub(i)).count())
            .unwrap_or(0);
        return Some(format!(
            "```minst\nmodule {} ({} public items)\n```",
            target_id, count
        ));
    }
    let builtin = match word {
        "print" => "fn print(value) — write formatted value + newline to stdout (Zero-CRT)",
        "eprint" => "fn eprint(value) — write formatted value + newline to stderr (Zero-CRT)",
        "get" => "fn get(collection, key) -> T? — list index or map key",
        "contains" => "fn contains(x, value) -> bool — substring, list element or map key",
        "is_empty" => "fn is_empty(x) -> bool — true for an empty string, list or map",
        "len" => "fn len(x) -> usize — O(1) length of `str` (bytes), `[T]`, or `Map<K, V>`",
        "size_of" => "fn size_of<T>() -> usize — compile-time byte size of `T`",
        "parse" => "fn parse<T>(s: str) -> Result<T, str> — parse primitive from `str`",
        "replace" => "fn replace<T>(mut target: T, take value: T) -> T — return the previous owner",
        "swap" => "fn swap<T>(mut a: T, mut b: T) — exchange disjoint values",
        "clone" => "fn clone<T>(x: T) -> T — deep value copy (not for Drop resources)",
        "try_map" => "fn try_map<T, U, E>(xs: [T], f: (T) => Result<U, E>) -> Result<[U], E>",
        "filter_map" => "fn filter_map<T, U>(xs: [T], f: (T) => U?) -> [U]",
        "tap" => "fn tap<T>(x: T, f: (T) => ()) -> T",
        "map" => "fn map<T, U>(xs: [T], f: (T) => U) -> [U] — transform list elements",
        "filter" => "fn filter<T>(xs: [T], pred: (T) => bool) -> [T] — keep matching elements",
        "fold" => "fn fold<T, A>(xs: [T], init: A, f: (A, T) => A) -> A — left reduce",
        "any" => "fn any<T>(xs: [T], pred: (T) => bool) -> bool — short-circuit existential check",
        "all" => "fn all<T>(xs: [T], pred: (T) => bool) -> bool — short-circuit universal check",
        "assert" => "assert <bool> — trap with line number if false",
        "let" => "let <name>[: Type] = <expr> — immutable binding (default)",
        "var" => "var <name>[: Type] = <expr> — mutable binding",
        "mut" => "mut — explicit mutable borrow at both declaration and call site",
        "take" => "take — explicit zero-copy ownership move (checked for use-after-move)",
        _ => return None,
    };
    Some(format!("```minst\n{}\n```", builtin))
}

fn format_module_item_hover(
    loaded: &LoadedProgram,
    m: &LoadedModule,
    name: &str,
) -> Option<String> {
    let display = |ty: &TypeExpr| format_type_expr(&document_type(loaded, m, ty));
    let mod_prefix = if m.id.is_empty() {
        String::new()
    } else {
        format!("// module `{}`\n", m.id)
    };
    for item in &m.program.items {
        if !m.id.is_empty() && !is_item_pub(item) {
            continue;
        }
        match item {
            Item::Const(c) if c.name == name => {
                return Some(format!(
                    "```minst\n{mod_prefix}const {}: {}\n```",
                    c.name,
                    display(&c.ty)
                ));
            }
            Item::Fn(f) if f.name == name => {
                return Some(format!(
                    "```minst\n{}{}\n```",
                    mod_prefix,
                    document_signature(loaded, m, f).0
                ));
            }
            Item::ExternFn(ef) if ef.name == name => {
                return Some(format!(
                    "```minst\n{mod_prefix}{}\n```",
                    extern_signature_parts(loaded, m, ef).0
                ));
            }
            Item::Type(t) if t.name == name => {
                let g = format_generic_params(&t.generic_params);
                let trs = if t.traits.is_empty() {
                    String::new()
                } else {
                    format!(" : {}", t.traits.join(" + "))
                };
                let mut lines = vec![format!(
                    "{}type {}{}{} {{",
                    if t.is_pub { "pub " } else { "" },
                    t.name,
                    g,
                    trs
                )];
                for f in t.fields.iter().filter(|f| m.id.is_empty() || f.is_pub) {
                    lines.push(format!("    {}: {}", f.name, display(&f.ty)));
                }
                for meth in t
                    .callable_methods()
                    .filter(|method| m.id.is_empty() || method.is_pub)
                {
                    lines.push(format!("    {}", document_signature(loaded, m, meth).0));
                }
                lines.push("}".to_string());
                return Some(format!("```minst\n{}{}\n```", mod_prefix, lines.join("\n")));
            }
            Item::Enum(e) if e.name == name => {
                let g = format_generic_params(&e.generic_params);
                let mut lines = vec![format!(
                    "{}enum {}{} {{",
                    if e.is_pub { "pub " } else { "" },
                    e.name,
                    g
                )];
                for v in &e.variants {
                    if v.fields.is_empty() {
                        lines.push(format!("    {}", v.name));
                    } else {
                        let fs: Vec<String> = v.fields.iter().map(display).collect();
                        lines.push(format!("    {}({})", v.name, fs.join(", ")));
                    }
                }
                lines.push("}".to_string());
                return Some(format!("```minst\n{}{}\n```", mod_prefix, lines.join("\n")));
            }
            Item::Trait(tr) if tr.name == name => {
                let g = format_generic_params(&tr.generic_params);
                let mut lines = vec![format!(
                    "{}trait {}{} {{",
                    if tr.is_pub { "pub " } else { "" },
                    tr.name,
                    g
                )];
                for meth in &tr.methods {
                    lines.push(format!("    {}", document_signature(loaded, m, meth).0));
                }
                lines.push("}".to_string());
                return Some(format!("```minst\n{}{}\n```", mod_prefix, lines.join("\n")));
            }
            _ => {}
        }
    }
    None
}

fn handle_completion(state: &LspState, params: &JsonVal) -> Vec<JsonVal> {
    let Some(uri) = params.get("textDocument").and_then(|t| t.get_str("uri")) else {
        return Vec::new();
    };
    let Some(pos) = params.get("position") else {
        return Vec::new();
    };
    let line = pos.get_i64("line").unwrap_or(0) as usize;
    let ch = pos.get_i64("character").unwrap_or(0) as usize;
    let Some(source) = state.source(uri) else {
        return Vec::new();
    };
    let snapshot = state.analysis(uri, source);
    let loaded = &snapshot.loaded;

    let Some(offset) = snapshot.positions(source).byte_at(line, ch) else {
        return Vec::new();
    };
    let tokens = &snapshot.sites.tokens;
    let cursor = tokens.partition_point(|t| t.offset < offset);
    let start = if cursor > 0 && identifier_at(tokens[cursor - 1], source, offset).is_some() {
        cursor - 1
    } else {
        cursor
    };
    let prefix = member_prefix(tokens, source, start);
    if prefix == Some("std") && start >= 3 && token_text(source, tokens[start - 3]) == "use" {
        return STD_MODULES
            .iter()
            .filter_map(|(id, _)| id.strip_prefix("std."))
            .map(|short| completion_item(short, 9, Some(&format!("standard module std.{}", short))))
            .collect();
    }

    if start > 0 && matches!(token_text(source, tokens[start - 1]), "." | "?.") {
        // A trailing dot or keyword prefix (`in` in `inspect`) can
        // prevent parsing. Complete the token in an isolated snapshot.
        let preview = snapshot.index.is_none().then(|| {
            let mut text = source.clone();
            text.insert_str(offset, "__member");
            state.build(uri, &text)
        });
        let checked = preview.as_ref().unwrap_or(&snapshot);
        if let Some(member) = checked.sites.tokens.get(start) {
            if let Some(index) = &checked.index
                && let Some(ty) = index.receivers.get(member)
            {
                if let Some(bounds) = index.receiver_bounds.get(member) {
                    return bound_completions(&checked.loaded, bounds);
                }
                return value_completions(&checked.loaded, ty);
            }
            if let Some(owner) = checked.sites.qualified_members.get(&member.offset) {
                return static_completions(&checked.loaded, owner).unwrap_or_default();
            }
        }
        if let Some(prefix) = prefix
            && let Some(entry) = checked.loaded.modules.first()
        {
            if let Some(target_id) = entry.imports.get(prefix)
                && let Some(target) = checked.loaded.modules.iter().find(|m| &m.id == target_id)
            {
                return module_public_completions(&checked.loaded, target);
            }
            if let Some(items) = static_completions(&checked.loaded, prefix) {
                return items;
            }
        }
    }

    // General top-level / local completion
    let mut items = Vec::new();
    if let Some(entry) = loaded.modules.first() {
        for (alias, target_id) in &entry.imports {
            items.push(completion_item(
                alias,
                9,
                Some(&format!("module {}", target_id)),
            ));
        }
        for item in &entry.program.items {
            match item {
                Item::Const(c) => {
                    items.push(completion_item(&c.name, 21, Some(&format_type_expr(&c.ty))))
                }
                Item::Fn(f) if !crate::builtins::reserved_function(&f.name) => {
                    items.push(completion_item(&f.name, 3, Some(&format_fn_signature(f))));
                }
                Item::ExternFn(f) if !crate::builtins::reserved_function(&f.name) => {
                    items.push(completion_item(
                        &f.name,
                        3,
                        Some(&extern_signature_parts(loaded, entry, f).0),
                    ));
                }
                Item::Type(t) => {
                    items.push(completion_item(&t.name, 23, Some("type")));
                }
                Item::Enum(e) => {
                    items.push(completion_item(&e.name, 13, Some("enum")));
                }
                Item::Trait(tr) => {
                    items.push(completion_item(&tr.name, 8, Some("trait")));
                }
                _ => {}
            }
        }
    }
    for (name, sig) in [
        ("print", "fn print(value)"),
        ("eprint", "fn eprint(value)"),
        ("get", "fn get(collection, key) -> T?"),
        ("contains", "fn contains(x, value) -> bool"),
        ("is_empty", "fn is_empty(x) -> bool"),
        ("len", "fn len(x) -> usize"),
        ("size_of", "fn size_of<T>() -> usize"),
        (
            "replace",
            "fn replace<T>(mut target: T, take value: T) -> T",
        ),
        ("swap", "fn swap<T>(mut a: T, mut b: T)"),
        ("clone", "fn clone<T>(x: T) -> T"),
        ("parse", "fn parse<T>(s: str) -> Result<T, str>"),
        (
            "try_map",
            "fn try_map<T, U, E>(xs: [T], f: (T) => Result<U, E>) -> Result<[U], E>",
        ),
        (
            "filter_map",
            "fn filter_map<T, U>(xs: [T], f: (T) => U?) -> [U]",
        ),
        ("tap", "fn tap<T>(x: T, f: (T) => ()) -> T"),
        ("map", "fn map<T, U>(xs: [T], f) -> [U]"),
        ("filter", "fn filter<T>(xs: [T], pred) -> [T]"),
        ("fold", "fn fold<T, A>(xs: [T], init: A, f) -> A"),
        ("any", "fn any<T>(xs: [T], pred) -> bool"),
        ("all", "fn all<T>(xs: [T], pred) -> bool"),
    ] {
        items.push(completion_item(name, 3, Some(sig)));
    }
    items
}

fn static_completions(loaded: &LoadedProgram, owner: &str) -> Option<Vec<JsonVal>> {
    let (module, item) = lookup_type_item(loaded, loaded.modules.first()?, owner)?;
    let items = match item {
        Item::Type(t) => t
            .callable_methods()
            .filter(|m| m.receiver == Receiver::None && (module.id.is_empty() || m.is_pub))
            .map(|m| completion_item(&m.name, 2, Some(&document_signature(loaded, module, m).0)))
            .collect(),
        Item::Enum(e) => e
            .variants
            .iter()
            .map(|v| {
                let detail = if v.fields.is_empty() {
                    e.name.clone()
                } else {
                    let fs: Vec<_> = v
                        .fields
                        .iter()
                        .map(|ty| format_type_expr(&document_type(loaded, module, ty)))
                        .collect();
                    format!("{}({})", v.name, fs.join(", "))
                };
                completion_item(&v.name, 20, Some(&detail))
            })
            .collect(),
        _ => return None,
    };
    Some(items)
}

fn bound_completions(loaded: &LoadedProgram, bounds: &[String]) -> Vec<JsonVal> {
    let Some(entry) = loaded.modules.first() else {
        return Vec::new();
    };
    let mut names = std::collections::HashSet::new();
    let mut items = Vec::new();
    for bound in bounds {
        let Some((module, Item::Trait(tr))) = lookup_type_item(loaded, entry, bound) else {
            continue;
        };
        if !tr.generic_params.is_empty() {
            continue;
        }
        for method in &tr.methods {
            if method.receiver != Receiver::None && names.insert(&method.name) {
                items.push(completion_item(
                    &method.name,
                    2,
                    Some(&document_signature(loaded, module, method).0),
                ));
            }
        }
    }
    items
}

fn value_completions(loaded: &LoadedProgram, ty: &TypeExpr) -> Vec<JsonVal> {
    let TypeExpr::Named { name, args, .. } = ty else {
        return Vec::new();
    };
    let Some((module, record)) = loaded
        .modules
        .first()
        .and_then(|entry| lookup_record(loaded, entry, name))
    else {
        return Vec::new();
    };
    let local = module.id.is_empty();
    let subst = record
        .generic_params
        .iter()
        .zip(args)
        .map(|(p, t)| (p.name.clone(), document_type(loaded, &loaded.modules[0], t)))
        .collect();
    let mut items = Vec::new();
    for method in record.callable_methods() {
        if method.receiver != Receiver::None && (local || method.is_pub) {
            items.push(completion_item(
                &method.name,
                2,
                Some(&document_signature(loaded, module, method).0),
            ));
        }
    }
    for f in &record.fields {
        if local || f.is_pub {
            let field = document_type(loaded, module, &f.ty);
            let ty = crate::checker::substitute_type_expr(&field, &subst);
            items.push(completion_item(&f.name, 5, Some(&format_type_expr(&ty))));
        }
    }
    items
}

fn module_public_completions(loaded: &LoadedProgram, m: &LoadedModule) -> Vec<JsonVal> {
    let mut out = Vec::new();
    if m.id == "std.thread" {
        for (name, sig, _) in THREAD_BUILTINS {
            out.push(completion_item(name, 3, Some(sig)));
        }
    }
    for item in &m.program.items {
        match item {
            Item::Const(c) if c.is_pub => out.push(completion_item(
                &c.name,
                21,
                Some(&format_type_expr(&document_type(loaded, m, &c.ty))),
            )),
            Item::Fn(f) if f.is_pub => {
                out.push(completion_item(
                    &f.name,
                    3,
                    Some(&document_signature(loaded, m, f).0),
                ));
            }
            Item::ExternFn(f) if f.is_pub => {
                out.push(completion_item(
                    &f.name,
                    3,
                    Some(&extern_signature_parts(loaded, m, f).0),
                ));
            }
            Item::Type(t) if t.is_pub => {
                out.push(completion_item(
                    &t.name,
                    23,
                    Some(&format!("type {}", t.name)),
                ));
            }
            Item::Enum(e) if e.is_pub => {
                out.push(completion_item(
                    &e.name,
                    13,
                    Some(&format!("enum {}", e.name)),
                ));
            }
            Item::Trait(tr) if tr.is_pub => {
                out.push(completion_item(
                    &tr.name,
                    8,
                    Some(&format!("trait {}", tr.name)),
                ));
            }
            _ => {}
        }
    }
    out
}

fn completion_item(label: &str, kind: i64, detail: Option<&str>) -> JsonVal {
    let mut fields = vec![
        ("label", JsonVal::Str(label.to_string())),
        ("kind", JsonVal::Num(kind)),
    ];
    if let Some(d) = detail {
        fields.push(("detail", JsonVal::Str(d.to_string())));
    }
    JsonVal::obj(fields)
}

fn handle_definition(state: &LspState, params: &JsonVal) -> Option<JsonVal> {
    if let Some(s) = Selection::resolve(state, params) {
        return Some(JsonVal::obj(vec![
            ("uri", JsonVal::Str(s.uri.to_string())),
            ("range", s.lines.range(s.index.symbols[s.id].declaration)),
        ]));
    }
    let uri = params.get("textDocument")?.get_str("uri")?;
    let pos = params.get("position")?;
    let line = pos.get_i64("line")? as usize;
    let ch = pos.get_i64("character")? as usize;
    let source = state.source(uri)?;
    let snapshot = state.analysis(uri, source);
    let loaded = &snapshot.loaded;
    let entry = loaded.modules.first()?;

    let lines = snapshot.positions(source);
    let offset = lines.byte_at(line, ch)?;
    let (span, word, prefix) = word_at(&snapshot.sites, source, offset)?;
    let (target, span) = if let Some(owner) = method_owner(&snapshot, span) {
        let (target, method) = lookup_method(loaded, entry, owner, word)?;
        (target, method.name_span)
    } else if let Some((target, field, _)) = checked_field(&snapshot, span, word) {
        (target, field)
    } else if has_value_receiver(&snapshot, span) {
        return None;
    } else if let Some(alias) = prefix {
        if let Some(target_id) = entry.imports.get(alias) {
            let target = loaded.modules.iter().find(|m| &m.id == target_id)?;
            (target, find_item_span(target, word)?)
        } else {
            let (target, Item::Enum(e)) = lookup_type_item(loaded, entry, alias)? else {
                return None;
            };
            let variant = e.variants.iter().find(|v| v.name == word)?;
            (target, variant.span)
        }
    } else {
        (entry, find_item_span(entry, word)?)
    };
    let (uri, range) = if target.id.is_empty() {
        (state.owner(uri), lines.range(span))
    } else {
        let (target_uri, target_source) = snapshot.targets.get(&target.file)?;
        (
            target_uri.as_str(),
            snapshot
                .target_positions(&target.file, target_source)
                .range(span),
        )
    };
    Some(JsonVal::obj(vec![
        ("uri", JsonVal::Str(uri.to_owned())),
        ("range", range),
    ]))
}

fn method_owner(snapshot: &workspace::Snapshot, span: Span) -> Option<&str> {
    snapshot
        .index
        .as_ref()?
        .method_owners
        .get(&span)
        .map(String::as_str)
}

fn has_value_receiver(snapshot: &workspace::Snapshot, member: Span) -> bool {
    snapshot
        .index
        .as_ref()
        .is_some_and(|i| i.receivers.contains_key(&member))
}

fn checked_field<'a>(
    snapshot: &'a workspace::Snapshot,
    span: Span,
    name: &str,
) -> Option<(&'a LoadedModule, Span, &'a TypeExpr)> {
    let index = snapshot.index.as_ref()?;
    let (owner, ty) = index.field_types.get(&span)?;
    let (module, record) =
        lookup_record(&snapshot.loaded, snapshot.loaded.modules.first()?, owner)?;
    let field = record
        .fields
        .iter()
        .find(|f| f.name == name && (module.id.is_empty() || f.is_pub))?;
    Some((module, field.span, ty))
}

fn lookup_type_item<'a>(
    loaded: &'a LoadedProgram,
    entry: &'a LoadedModule,
    owner: &str,
) -> Option<(&'a LoadedModule, &'a Item)> {
    let (module, ty) = if let Some((alias, ty)) = owner.split_once('.') {
        let module = if let Some(id) = entry.imports.get(alias) {
            loaded.modules.iter().find(|m| &m.id == id)?
        } else {
            loaded.type_dependency(alias)?
        };
        (module, ty)
    } else {
        (entry, owner)
    };
    let item = module.program.items.iter().find(|item| {
        (module.id.is_empty() || is_item_pub(item))
            && match item {
                Item::Type(t) => t.name == ty,
                Item::Enum(e) => e.name == ty,
                Item::Trait(tr) => tr.name == ty,
                _ => false,
            }
    })?;
    Some((module, item))
}

fn lookup_record<'a>(
    loaded: &'a LoadedProgram,
    entry: &'a LoadedModule,
    owner: &str,
) -> Option<(&'a LoadedModule, &'a TypeDecl)> {
    let (module, Item::Type(record)) = lookup_type_item(loaded, entry, owner)? else {
        return None;
    };
    Some((module, record))
}

fn lookup_method<'a>(
    loaded: &'a LoadedProgram,
    entry: &'a LoadedModule,
    owner: &str,
    name: &str,
) -> Option<(&'a LoadedModule, &'a FnDecl)> {
    let (module, item) = lookup_type_item(loaded, entry, owner)?;
    let method = match item {
        Item::Type(record) => record
            .callable_methods()
            .find(|f| f.name == name && (module.id.is_empty() || f.is_pub))?,
        Item::Trait(tr) => tr.methods.iter().find(|method| method.name == name)?,
        _ => return None,
    };
    Some((module, method))
}

fn find_item_span(m: &LoadedModule, name: &str) -> Option<Span> {
    for item in &m.program.items {
        if !m.id.is_empty() && !is_item_pub(item) {
            continue;
        }
        match item {
            Item::Const(c) if c.name == name => return Some(c.span),
            Item::Fn(f) if f.name == name => return Some(f.name_span),
            Item::ExternFn(ef) if ef.name == name => return Some(ef.span),
            Item::Type(t) if t.name == name => return Some(t.span),
            Item::Enum(e) if e.name == name => return Some(e.span),
            Item::Trait(tr) if tr.name == name => return Some(tr.span),
            _ => {}
        }
    }
    None
}

fn handle_document_symbols(state: &LspState, params: &JsonVal) -> Vec<JsonVal> {
    let Some(uri) = params.get("textDocument").and_then(|t| t.get_str("uri")) else {
        return Vec::new();
    };
    let Some(source) = state.source(uri) else {
        return Vec::new();
    };
    let snapshot = state.analysis(uri, source);
    let loaded = &snapshot.loaded;
    let Some(entry) = loaded.modules.first() else {
        return Vec::new();
    };

    let lines = snapshot.positions(source);
    let symbol =
        |name: &str, kind: i64, span: Span, detail: Option<String>, children: Vec<JsonVal>| {
            let full = snapshot
                .sites
                .declarations
                .get(&span.offset)
                .copied()
                .unwrap_or(span);
            let mut fields = vec![
                ("name", JsonVal::Str(name.to_owned())),
                ("kind", JsonVal::Num(kind)),
                ("range", lines.range(full)),
                ("selectionRange", lines.range(span)),
            ];
            if let Some(detail) = detail {
                fields.push(("detail", JsonVal::Str(detail)));
            }
            if !children.is_empty() {
                fields.push(("children", JsonVal::Arr(children)));
            }
            JsonVal::obj(fields)
        };
    let method = |m: &FnDecl| {
        symbol(
            &m.name,
            6,
            m.name_span,
            Some(format_fn_signature(m)),
            vec![],
        )
    };
    let mut syms = Vec::new();
    for item in &entry.program.items {
        syms.push(match item {
            Item::Fn(f) => symbol(
                &f.name,
                12,
                f.name_span,
                Some(format_fn_signature(f)),
                vec![],
            ),
            Item::ExternFn(f) => symbol(&f.name, 12, f.span, Some("extern fn".into()), vec![]),
            Item::Type(t) => {
                let children = t
                    .fields
                    .iter()
                    .map(|field| {
                        symbol(
                            &field.name,
                            8,
                            field.span,
                            Some(format_type_expr(&field.ty)),
                            vec![],
                        )
                    })
                    .chain(t.methods.iter().map(method))
                    .collect();
                symbol(&t.name, 23, t.span, None, children)
            }
            Item::Enum(e) => {
                let children = e
                    .variants
                    .iter()
                    .map(|v| symbol(&v.name, 22, v.span, None, vec![]))
                    .collect();
                symbol(&e.name, 10, e.span, None, children)
            }
            Item::Trait(t) => symbol(
                &t.name,
                11,
                t.span,
                None,
                t.methods.iter().map(method).collect(),
            ),
            Item::Test(t) => symbol(
                &format!("test \"{}\"", t.name),
                12,
                t.span,
                Some("test".into()),
                vec![],
            ),
            Item::Const(c) => symbol(&c.name, 14, c.span, Some(format_type_expr(&c.ty)), vec![]),
            Item::Use(_) => continue,
        });
    }
    syms
}

fn handle_formatting(state: &LspState, params: &JsonVal) -> Vec<JsonVal> {
    let Some(uri) = params.get("textDocument").and_then(|t| t.get_str("uri")) else {
        return Vec::new();
    };
    let Some(source) = state.source(uri) else {
        return Vec::new();
    };
    let file_path = uri_to_path(uri);
    let Ok(formatted) = crate::fmt::format_source(&file_path, source) else {
        return Vec::new();
    };
    if formatted == *source {
        return Vec::new();
    }
    let line_count = source.lines().count() as i64;
    let last_len = source
        .lines()
        .last()
        .map(|l| l.encode_utf16().count() as i64)
        .unwrap_or(0);
    let end_line = if source.ends_with('\n') {
        line_count
    } else {
        line_count.saturating_sub(1)
    };
    let end_char = if source.ends_with('\n') { 0 } else { last_len };
    vec![text_edit(0, 0, end_line, end_char, formatted)]
}

fn handle_code_action(state: &LspState, params: &JsonVal) -> Vec<JsonVal> {
    let Some(uri) = params.get("textDocument").and_then(|t| t.get_str("uri")) else {
        return Vec::new();
    };
    let Some(source) = state.source(uri) else {
        return Vec::new();
    };
    let uri = state.owner(uri);
    let req_start_line = params
        .get("range")
        .and_then(|r| r.get("start"))
        .and_then(|s| s.get_i64("line"))
        .unwrap_or(0);
    let req_end_line = params
        .get("range")
        .and_then(|r| r.get("end"))
        .and_then(|e| e.get_i64("line"))
        .unwrap_or(i64::MAX);

    let snapshot = state.analysis(uri, source);
    let Some(entry) = snapshot.loaded.modules.first() else {
        return vec![];
    };
    let file_path = &entry.file;
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let diags = &snapshot.diagnostics;
    let lines = snapshot.positions(source);
    let replace = |span: Span, replacement: &str| {
        let (first, start) = lines.point(span.offset);
        let (last, end) = lines.point(span.offset + span.len);
        quickfix_action(
            &format!("Replace with `{replacement}`"),
            uri,
            vec![text_edit(first, start, last, end, replacement.to_owned())],
        )
    };
    let mut shorthand = std::collections::BTreeMap::new();
    let mut actions = Vec::new();
    for d in diags.iter().filter(|d| &d.file == file_path) {
        let dline = d.span.line.saturating_sub(1) as i64;
        if dline < req_start_line || dline > req_end_line {
            continue;
        }
        // A shorthand token can have independent field and binding errors.
        // Keep the correct side and combine the suggestions into one edit.
        if matches!(d.code.as_str(), "E206" | "E208")
            && snapshot
                .index
                .as_ref()
                .is_some_and(|i| i.shorthand.contains(&d.span.offset))
        {
            let name = Some(token_text(source, d.span));
            let (_, field, value) = shorthand
                .entry(d.span.offset)
                .or_insert((d.span, name, name));
            let target = if d.code == "E208" { field } else { value };
            *target = d
                .hint
                .as_deref()
                .and_then(|h| extract_backticked_after(h, "did you mean `"));
            continue;
        }
        let Some(hint) = d.hint.as_deref() else {
            continue;
        };

        // 1. E217: Missing `use std.<name>` -> insert import at top of file
        if d.code == "E217" {
            if let Some(use_stmt) = extract_backticked_after(hint, "add `") {
                let insert_line = find_use_insert_line(source);
                let col = i64::from(insert_line == 0 && source.starts_with('\u{feff}'));
                let edit = text_edit(
                    insert_line,
                    col,
                    insert_line,
                    col,
                    format!("{use_stmt}{newline}"),
                );
                actions.push(quickfix_action(
                    &format!("Add `{}`", use_stmt),
                    uri,
                    vec![edit],
                ));
            }
        }
        // 2. E203: an implicit pipeline input needs a placeholder at the stage.
        else if d.code == "E203"
            && (hint.starts_with("prefix this argument with `mut`")
                || hint.starts_with("replace `take` with `mut`"))
        {
            use crate::parser::PipeInput;
            let pos = d.span.offset;
            let (offset, len, text) = match snapshot.sites.pipe_inputs.get(&pos) {
                Some(PipeInput::Bare { end }) => (*end, 0, "(mut _)"),
                Some(PipeInput::Call { open, has_args }) => {
                    (open + 1, 0, if *has_args { "mut _, " } else { "mut _" })
                }
                None if source.get(pos..pos + d.span.len) == Some("take") => {
                    (pos, d.span.len, "mut")
                }
                None => (pos, 0, "mut "),
            };
            let (line, col) = lines.point(offset);
            let (last, end) = lines.point(offset + len);
            let edit = text_edit(line, col, last, end, text.to_string());
            actions.push(quickfix_action("Add `mut` at call site", uri, vec![edit]));
        }
        // 3. E206 / E208 / E219: "did you mean `...`?" typo replacement
        else if matches!(d.code.as_str(), "E206" | "E208" | "E219") {
            if let Some(sugg) = extract_backticked_after(hint, "did you mean `") {
                let span = if d.code == "E219" {
                    let Some(name) = snapshot.sites.std_names.get(&d.span.offset) else {
                        continue;
                    };
                    *name
                } else {
                    d.span
                };
                actions.push(replace(span, sugg.rsplit('.').next().unwrap_or(sugg)));
            }
        }
        // Only a statement can accept an empty block without inventing a return value.
        else if d.code == "E220"
            && let Some(&close) = snapshot.sites.match_closes.get(&d.span.offset)
        {
            let line_start = lines.starts[dline as usize];
            let before = &source[line_start..d.span.offset];
            let indent = &before[..before.len() - before.trim_start().len()];
            let pattern = missing_statement_pattern(&d.message);
            let (line, col) = lines.point(close);
            let prefix = &source[lines.starts[line as usize]..close];
            let arm = format!("{indent}    {pattern} => {{}}{newline}");
            let edit = if prefix.trim().is_empty() {
                text_edit(line, 0, line, 0, arm)
            } else {
                text_edit(line, col, line, col, format!("{newline}{arm}{indent}"))
            };
            actions.push(quickfix_action("Add missing match arm", uri, vec![edit]));
        }
    }
    for (span, field, value) in shorthand.into_values() {
        if let (Some(field), Some(value)) = (field, value) {
            actions.push(if field == value {
                replace(span, field)
            } else {
                replace(span, &format!("{field}: {value}"))
            });
        }
    }
    actions
}

// Use one resolution path for references, prepareRename and rename. Never
// fall back to a token-wide textual replacement when a target is ambiguous.
struct Selection<'a> {
    uri: &'a str,
    lines: Positions<'a>,
    index: Rc<crate::checker::bindings::Index>,
    id: usize,
    selected: Span,
}

impl<'a> Selection<'a> {
    fn resolve(state: &'a LspState, params: &'a JsonVal) -> Option<Self> {
        let uri = params.get("textDocument")?.get_str("uri")?;
        let source = state.source(uri)?;
        let pos = params.get("position")?;
        let line = pos.get_i64("line")?;
        let ch = pos.get_i64("character")?;
        let snapshot = state.analysis(uri, source);
        let lines = snapshot.positions(source);
        let at = lines.byte_at(line.try_into().ok()?, ch.try_into().ok()?)?;
        if lines.point(at) != (line, ch) {
            return None;
        }
        let index = snapshot.index.clone()?;
        let id = index.select(at)?;
        let symbol = &index.symbols[id];
        let mut selected = None;
        for span in symbol.occurrences(true) {
            let range = span.offset..span.offset.checked_add(span.len)?;
            if source.get(range.clone())? != symbol.name {
                return None;
            }
            if (range.start..=range.end).contains(&at) {
                selected = Some(span);
            }
        }
        Some(Self {
            uri: state.owner(uri),
            lines,
            index,
            id,
            selected: selected?,
        })
    }
}

fn handle_references(state: &LspState, params: &JsonVal) -> Vec<JsonVal> {
    let Some(s) = Selection::resolve(state, params) else {
        return vec![];
    };
    let include = !matches!(
        params
            .get("context")
            .and_then(|c| c.get("includeDeclaration")),
        Some(JsonVal::Bool(false))
    );
    s.index.symbols[s.id]
        .occurrences(include)
        .into_iter()
        .map(|span| {
            JsonVal::obj(vec![
                ("uri", JsonVal::Str(s.uri.to_string())),
                ("range", s.lines.range(span)),
            ])
        })
        .collect()
}

fn handle_prepare_rename(state: &LspState, params: &JsonVal) -> Option<JsonVal> {
    let s = Selection::resolve(state, params)?;
    let symbol = &s.index.symbols[s.id];
    symbol.editable.then(|| {
        JsonVal::obj(vec![
            ("range", s.lines.range(s.selected)),
            ("placeholder", JsonVal::Str(symbol.name.clone())),
        ])
    })
}

fn handle_rename(state: &LspState, params: &JsonVal) -> Option<JsonVal> {
    let new_name = params.get_str("newName")?;
    let (tokens, diags) = Lexer::new("<rename>", new_name).tokenize();
    if !diags.is_empty()
        || !matches!(&tokens.first()?.kind, TokenKind::Ident(name) if name == new_name)
        || matches!(new_name, "_" | "const" | "test" | "Map" | "main")
        || crate::builtins::reserved_function(new_name)
    {
        return None;
    }
    let s = Selection::resolve(state, params)?;
    if !s.index.name_available(s.id, new_name) {
        return None;
    }
    let symbol = &s.index.symbols[s.id];
    let mut updated = String::new();
    let mut start = 0;
    let mut edits = vec![];
    for span in symbol.occurrences(true) {
        let replacement = if s.index.shorthand.contains(&span.offset) {
            if symbol.field {
                format!("{new_name}: {}", symbol.name)
            } else {
                format!("{}: {new_name}", symbol.name)
            }
        } else {
            new_name.to_owned()
        };
        updated.push_str(s.lines.source.get(start..span.offset)?);
        updated.push_str(&replacement);
        start = span.offset + span.len;
        edits.push(JsonVal::obj(vec![
            ("range", s.lines.range(span)),
            ("newText", JsonVal::Str(replacement)),
        ]));
    }
    updated.push_str(s.lines.source.get(start..)?);
    let preview = state.build(s.uri, &updated).index?;
    if !s.index.preserves(&preview, s.id, new_name) {
        return None;
    }
    Some(JsonVal::obj(vec![(
        "changes",
        JsonVal::Obj(vec![(s.uri.to_string(), JsonVal::Arr(edits))]),
    )]))
}

fn handle_signature_help(state: &LspState, params: &JsonVal) -> Option<JsonVal> {
    let uri = params.get("textDocument")?.get_str("uri")?;
    let pos = params.get("position")?;
    let line = pos.get_i64("line")? as usize;
    let ch = pos.get_i64("character")? as usize;
    let source = state.source(uri)?;
    let snapshot = state.analysis(uri, source);
    let offset = snapshot.positions(source).byte_at(line, ch)?;
    let call = snapshot
        .sites
        .calls
        .iter()
        .filter(|site| site.open < offset && offset <= site.end)
        .max_by_key(|site| site.open)?;
    let word = |span: Span| source.get(span.offset..span.offset + span.len);
    let qualifier = snapshot
        .sites
        .qualified_members
        .get(&call.name.offset)
        .map(String::as_str)
        .or_else(|| call.qualifier.and_then(word));
    let loaded = &snapshot.loaded;
    let entry = loaded.modules.first()?;
    let name = word(call.name)?;
    let (label, param_labels) = if let Some(owner) = method_owner(&snapshot, call.name) {
        let (origin, method) = lookup_method(loaded, entry, owner, name)?;
        document_signature(loaded, origin, method)
    } else if has_value_receiver(&snapshot, call.name) {
        return None;
    } else {
        resolve_signature(loaded, entry, qualifier, name)?
    };
    let written = call.commas.partition_point(|comma| *comma < offset);
    let active_param = (written + usize::from(call.implicit_input))
        .min(param_labels.len().saturating_sub(1)) as i64;
    let params_json: Vec<JsonVal> = param_labels
        .into_iter()
        .map(|pl| JsonVal::obj(vec![("label", JsonVal::Str(pl))]))
        .collect();
    let sig_info = JsonVal::obj(vec![
        ("label", JsonVal::Str(label)),
        ("parameters", JsonVal::Arr(params_json)),
    ]);
    Some(JsonVal::obj(vec![
        ("signatures", JsonVal::Arr(vec![sig_info])),
        ("activeSignature", JsonVal::Num(0)),
        ("activeParameter", JsonVal::Num(active_param)),
    ]))
}

fn resolve_signature(
    loaded: &LoadedProgram,
    entry: &LoadedModule,
    qualifier: Option<&str>,
    name: &str,
) -> Option<(String, Vec<String>)> {
    if let Some(q) = qualifier {
        if let Some(target_id) = entry.imports.get(q) {
            if target_id == "std.thread"
                && let Some((_, sig, params)) = THREAD_BUILTINS.iter().find(|(n, ..)| *n == name)
            {
                return Some((
                    sig.to_string(),
                    params.iter().map(|p| p.to_string()).collect(),
                ));
            }
            let target = loaded.modules.iter().find(|m| &m.id == target_id)?;
            return target.program.items.iter().find_map(|item| match item {
                Item::Fn(f) if f.is_pub && f.name == name => {
                    Some(document_signature(loaded, target, f))
                }
                Item::ExternFn(f) if f.is_pub && f.name == name => {
                    Some(extern_signature_parts(loaded, target, f))
                }
                _ => None,
            });
        }
        if let Some((module, Item::Enum(e))) = lookup_type_item(loaded, entry, q) {
            return variant_signature(loaded, module, e, name);
        }
        if let Some((module, method)) = lookup_method(loaded, entry, q, name) {
            return Some(document_signature(loaded, module, method));
        }
        // Incomplete calls may lack a checked receiver. Offer a method only
        // when a single visible declaration can supply the signature.
        let mut found = None;
        for module in &loaded.modules {
            for item in &module.program.items {
                if let Item::Type(t) = item
                    && let Some(method) = t.callable_methods().find(|m| {
                        m.name == name
                            && m.receiver != Receiver::None
                            && (module.id.is_empty() || (t.is_pub && m.is_pub))
                    })
                    && found.replace((module, method)).is_some()
                {
                    return None;
                }
            }
        }
        return found.map(|(module, method)| document_signature(loaded, module, method));
    }

    if !crate::builtins::reserved_function(name) {
        for item in &entry.program.items {
            match item {
                Item::Fn(f) if f.name == name => return Some(fn_decl_signature_parts(f)),
                Item::ExternFn(f) if f.name == name => {
                    return Some(extern_signature_parts(loaded, entry, f));
                }
                _ => {}
            }
        }
    }

    let (sig, ps): (&str, &[&str]) = match name {
        "print" => ("fn print(value)", &["value"]),
        "eprint" => ("fn eprint(value)", &["value"]),
        "get" => ("fn get(collection, key) -> T?", &["collection", "key"]),
        "contains" => ("fn contains(x, value) -> bool", &["x", "value"]),
        "is_empty" => ("fn is_empty(x) -> bool", &["x"]),
        "len" => ("fn len(x) -> usize", &["x"]),
        "size_of" => ("fn size_of<T>() -> usize", &[]),
        "replace" => (
            "fn replace<T>(mut target: T, take value: T) -> T",
            &["mut target: T", "take value: T"],
        ),
        "swap" => ("fn swap<T>(mut a: T, mut b: T)", &["mut a: T", "mut b: T"]),
        "clone" => ("fn clone<T>(x: T) -> T", &["x: T"]),
        "parse" => ("fn parse<T>(s: str) -> Result<T, str>", &["s: str"]),
        "try_map" => (
            "fn try_map<T, U, E>(xs: [T], f: (T) => Result<U, E>) -> Result<[U], E>",
            &["xs", "f"],
        ),
        "filter_map" => (
            "fn filter_map<T, U>(xs: [T], f: (T) => U?) -> [U]",
            &["xs", "f"],
        ),
        "tap" => ("fn tap<T>(x: T, f: (T) => ()) -> T", &["x", "f"]),
        "map" => (
            "fn map<T, U>(xs: [T], f: (T) => U) -> [U]",
            &["xs: [T]", "f: (T) => U"],
        ),
        "filter" => (
            "fn filter<T>(xs: [T], pred: (T) => bool) -> [T]",
            &["xs: [T]", "pred: (T) => bool"],
        ),
        "fold" => (
            "fn fold<T, A>(xs: [T], init: A, f: (A, T) => A) -> A",
            &["xs: [T]", "init: A", "f: (A, T) => A"],
        ),
        "any" => (
            "fn any<T>(xs: [T], pred: (T) => bool) -> bool",
            &["xs: [T]", "pred: (T) => bool"],
        ),
        "all" => (
            "fn all<T>(xs: [T], pred: (T) => bool) -> bool",
            &["xs: [T]", "pred: (T) => bool"],
        ),
        _ => return None,
    };
    Some((
        sig.to_string(),
        ps.iter().map(|s| (*s).to_string()).collect(),
    ))
}

fn external_type(ty: &TypeExpr, abi: ExternalAbi) -> String {
    match abi {
        ExternalAbi::Value => format_type_expr(ty),
        ExternalAbi::Pointer => "ptr".into(),
        ExternalAbi::Vector => format!("vector<{}>", format_type_expr(ty)),
    }
}

fn format_param_type(p: &Param, ty: String) -> String {
    let mode = match p.mode {
        ParamMode::ReadOnly => "",
        ParamMode::Mut => "mut ",
        ParamMode::Take => "take ",
    };
    format!("{mode}{}: {ty}", p.name)
}

fn extern_signature_parts(
    loaded: &LoadedProgram,
    module: &LoadedModule,
    f: &ExternFnDecl,
) -> (String, Vec<String>) {
    // The checker consumes a name here. The placeholder in the embedded
    // declaration describes its lowered storage, not a source argument.
    if module.id == "std.native" && f.name == "function" {
        return (
            "pub fn function(function_name) -> usize".into(),
            vec!["function_name".into()],
        );
    }
    let display = |ty: &TypeExpr, abi| external_type(&document_type(loaded, module, ty), abi);
    let vis = if f.is_pub { "pub " } else { "" };
    let params: Vec<_> = f
        .params
        .iter()
        .zip(&f.param_abi)
        .map(|(p, abi)| format_param_type(p, display(&p.ty, *abi)))
        .collect();
    let ret = f
        .ret_ty
        .as_ref()
        .map(|r| format!(" -> {}", display(r, f.result_abi)))
        .unwrap_or_default();
    let target = match &f.target {
        ExternalTarget::Direct => String::new(),
        ExternalTarget::Symbol(s) => format!(" = {s:?}"),
        ExternalTarget::Indirect => " = indirect".into(),
    };
    (
        format!(
            "{vis}extern fn {}({}){ret}{target}",
            f.name,
            params.join(", ")
        ),
        params,
    )
}

fn fn_decl_signature_parts(f: &FnDecl) -> (String, Vec<String>) {
    signature_parts(f, format_type_expr)
}

fn text_edit(
    start_line: i64,
    start_char: i64,
    end_line: i64,
    end_char: i64,
    new_text: String,
) -> JsonVal {
    JsonVal::obj(vec![
        (
            "range",
            JsonVal::obj(vec![
                (
                    "start",
                    JsonVal::obj(vec![
                        ("line", JsonVal::Num(start_line)),
                        ("character", JsonVal::Num(start_char)),
                    ]),
                ),
                (
                    "end",
                    JsonVal::obj(vec![
                        ("line", JsonVal::Num(end_line)),
                        ("character", JsonVal::Num(end_char)),
                    ]),
                ),
            ]),
        ),
        ("newText", JsonVal::Str(new_text)),
    ])
}

fn quickfix_action(title: &str, uri: &str, edits: Vec<JsonVal>) -> JsonVal {
    JsonVal::obj(vec![
        ("title", JsonVal::Str(title.to_string())),
        ("kind", JsonVal::Str("quickfix".to_string())),
        (
            "edit",
            JsonVal::obj(vec![(
                "changes",
                JsonVal::Obj(vec![(uri.to_string(), JsonVal::Arr(edits))]),
            )]),
        ),
    ])
}

fn extract_backticked_after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let pos = text.find(prefix)?;
    let rest = &text[pos + prefix.len()..];
    let end = rest.find('`')?;
    Some(&rest[..end])
}

fn find_use_insert_line(source: &str) -> i64 {
    let mut insert = 0i64;
    for (idx, line) in source.lines().enumerate() {
        let t = line.trim();
        if t.starts_with("use ") && !t.contains("/*") {
            insert = (idx + 1) as i64;
        } else if !t.is_empty() && !t.starts_with("//") {
            break;
        }
    }
    insert
}

fn missing_statement_pattern(msg: &str) -> &str {
    // Multiple missing cases and enum payloads need a catch-all arm.
    let missing = msg.split_once(": missing ").map(|(_, cases)| cases);
    match missing {
        Some("`true`") => "true",
        Some("`false`") => "false",
        Some("`none`") => "none",
        Some("`some(_)`") => "some(_)",
        Some("`ok(_)`") => "ok(_)",
        Some("`err(_)`") => "err(_)",
        _ => "_",
    }
}

fn is_item_pub(item: &Item) -> bool {
    match item {
        Item::Const(c) => c.is_pub,
        Item::Fn(f) => f.is_pub,
        Item::Type(t) => t.is_pub,
        Item::Enum(e) => e.is_pub,
        Item::Trait(tr) => tr.is_pub,
        Item::ExternFn(f) => f.is_pub,
        Item::Use(_) | Item::Test(_) => false,
    }
}

fn format_generic_params(generic_params: &[crate::ast::GenericParam]) -> String {
    if generic_params.is_empty() {
        return String::new();
    }
    let gps: Vec<String> = generic_params
        .iter()
        .map(|gp| {
            if gp.bounds.is_empty() {
                gp.name.clone()
            } else {
                format!("{}: {}", gp.name, gp.bounds.join(" + "))
            }
        })
        .collect();
    format!("<{}>", gps.join(", "))
}

// Resolve a declaration in its own module before substituting arguments
// from the caller. An alias may refer to a different module in each file.
fn document_type(loaded: &LoadedProgram, origin: &LoadedModule, ty: &TypeExpr) -> TypeExpr {
    fn project(loaded: &LoadedProgram, origin: &LoadedModule, ty: &mut TypeExpr) {
        match ty {
            TypeExpr::Named { name, args, .. } => {
                for arg in args {
                    project(loaded, origin, arg);
                }
                let entry = &loaded.modules[0];
                if origin.id.is_empty() {
                    // The checker already projected this type. Only its
                    // synthetic aliases need a human-readable spelling.
                    if let Some((alias, item)) = name.split_once('.')
                        && let Some(module) = loaded.type_dependency(alias)
                    {
                        *name = format!("{}.{item}", module.id);
                    }
                    return;
                }
                let (id, item) = if let Some((prefix, local)) = name.split_once('.') {
                    let Some(id) = origin.imports.get(prefix) else {
                        return;
                    };
                    (id, local)
                } else if origin.program.items.iter().any(|item| match item {
                    Item::Type(t) => t.name == *name,
                    Item::Enum(e) => e.name == *name,
                    _ => false,
                }) {
                    (&origin.id, name.as_str())
                } else {
                    return;
                };
                let alias = entry
                    .imports
                    .iter()
                    .filter(|(_, target)| *target == id)
                    .map(|(alias, _)| alias)
                    .min()
                    .unwrap_or(id);
                *name = format!("{alias}.{item}");
            }
            TypeExpr::List(inner, _) | TypeExpr::Optional(inner, _) => {
                project(loaded, origin, inner)
            }
            TypeExpr::Unit(_) => {}
        }
    }
    let mut out = ty.clone();
    project(loaded, origin, &mut out);
    out
}

fn document_signature(
    loaded: &LoadedProgram,
    origin: &LoadedModule,
    f: &FnDecl,
) -> (String, Vec<String>) {
    signature_parts(f, |ty| format_type_expr(&document_type(loaded, origin, ty)))
}

fn format_fn_signature(f: &FnDecl) -> String {
    fn_decl_signature_parts(f).0
}

fn signature_parts(f: &FnDecl, ty: impl Fn(&TypeExpr) -> String) -> (String, Vec<String>) {
    let vis = if f.is_pub { "pub " } else { "" };
    let generics = format_generic_params(&f.generic_params);
    let receiver = match f.receiver {
        Receiver::None => None,
        Receiver::ReadOnly(_) => Some("self"),
        Receiver::Mut(_) => Some("mut self"),
        Receiver::Take(_) => Some("take self"),
    };
    let arguments: Vec<_> = f
        .params
        .iter()
        .map(|p| format_param_type(p, ty(&p.ty)))
        .collect();
    let params: Vec<_> = receiver
        .into_iter()
        .chain(arguments.iter().map(String::as_str))
        .collect();
    let ret = f
        .ret_ty
        .as_ref()
        .map(|r| format!(" -> {}", ty(r)))
        .unwrap_or_default();
    let label = format!(
        "{}fn {}{}({}){}",
        vis,
        f.name,
        generics,
        params.join(", "),
        ret
    );
    (label, arguments)
}

fn token_text(source: &str, span: Span) -> &str {
    &source[span.offset..span.offset + span.len]
}

fn identifier_at(span: Span, source: &str, offset: usize) -> Option<&str> {
    if offset < span.offset || offset > span.offset + span.len {
        return None;
    }
    let text = token_text(source, span);
    matches!(
        text.as_bytes().first(),
        Some(b'a'..=b'z' | b'A'..=b'Z' | b'_')
    )
    .then_some(text)
}

fn member_prefix<'a>(tokens: &[Span], source: &'a str, index: usize) -> Option<&'a str> {
    let [.., name, dot] = &tokens[..index] else {
        return None;
    };
    if !matches!(token_text(source, *dot), "." | "?.") {
        return None;
    }
    identifier_at(*name, source, name.offset)
}

// Use the same significant tokens as the parser, even across comments,
// multi-line member access, and interpolation. Accept a cursor at the end.
fn word_at<'a>(
    sites: &'a EditorSites,
    source: &'a str,
    offset: usize,
) -> Option<(Span, &'a str, Option<&'a str>)> {
    let tokens = &sites.tokens;
    let i = tokens.partition_point(|t| t.offset < offset);
    for index in [Some(i), i.checked_sub(1)].into_iter().flatten() {
        if let Some(&span) = tokens.get(index)
            && let Some(word) = identifier_at(span, source, offset)
        {
            let prefix = sites
                .qualified_members
                .get(&span.offset)
                .map(String::as_str)
                .or_else(|| member_prefix(tokens, source, index));
            return Some((span, word, prefix));
        }
    }
    None
}

fn uri_to_path(uri: &str) -> String {
    let Some(after_scheme) = uri.strip_prefix("file://") else {
        return percent_decode(uri);
    };
    let raw = after_scheme
        .strip_prefix("localhost")
        .filter(|rest| rest.starts_with('/'))
        .unwrap_or(after_scheme);
    let decoded = percent_decode(raw);
    let bytes = decoded.as_bytes();
    // Standard RFC 8089 Windows drive URI: `file:///C:/dir/file.ms` -> `C:\dir\file.ms` (or `C:/...` on Unix)
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        let stripped = &decoded[1..];
        return if cfg!(windows) {
            stripped.replace('/', "\\")
        } else {
            stripped.to_string()
        };
    }
    // Windows UNC URI: `file://server/share/file.ms` -> `\\server\share\file.ms`
    if cfg!(windows)
        && !decoded.starts_with('/')
        && !(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        && !decoded.starts_with('\\')
    {
        return format!("\\\\{}", decoded.replace('/', "\\"));
    }
    if cfg!(windows) && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return decoded.replace('/', "\\");
    }
    decoded
}

fn path_to_uri(path: &str) -> String {
    let abs = Path::new(path)
        .canonicalize()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());
    // In an absolute Unix path a backslash belongs to the filename. Preserve
    // it when returning the URI of an imported document read from disk.
    if cfg!(unix) && abs.starts_with('/') {
        return format!("file://{}", percent_encode_uri_path(&abs));
    }
    if let Some(unc) = abs.strip_prefix(r"\\?\UNC\") {
        return format!(
            "file://{}",
            percent_encode_uri_path(&unc.replace('\\', "/"))
        );
    }
    if let Some(unc) = abs.strip_prefix(r"\\")
        && !abs.starts_with(r"\\?\")
    {
        return format!(
            "file://{}",
            percent_encode_uri_path(&unc.replace('\\', "/"))
        );
    }
    let clean = abs.strip_prefix(r"\\?\").unwrap_or(&abs);
    let slash = clean.replace('\\', "/");
    let encoded = percent_encode_uri_path(&slash);
    if encoded.starts_with('/') {
        format!("file://{}", encoded)
    } else {
        format!("file:///{}", encoded)
    }
}

fn percent_encode_uri_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// --- Zero-dependency LSP JSON-RPC framing & minimal JSON codec ---

const MAX_HEADER_LINE_BYTES: usize = 8192;
const MAX_HEADER_COUNT: usize = 64;
const MAX_CONTENT_LENGTH: usize = 32 * 1024 * 1024;

fn read_bounded_header_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            return Ok(!line.is_empty());
        }
        if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            let take = nl + 1;
            if line.len() + take > MAX_HEADER_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "LSP header line exceeds 8192 bytes",
                ));
            }
            line.extend_from_slice(&buf[..take]);
            reader.consume(take);
            return Ok(true);
        }
        let len = buf.len();
        if line.len() + len > MAX_HEADER_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "LSP header line exceeds 8192 bytes",
            ));
        }
        line.extend_from_slice(buf);
        reader.consume(len);
    }
}

fn read_rpc_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut content_length: Option<usize> = None;
    let mut header_count: usize = 0;
    let mut line = Vec::new();
    loop {
        if !read_bounded_header_line(reader, &mut line)? {
            return if header_count == 0 && content_length.is_none() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF while reading LSP headers",
                ))
            };
        }
        if !line.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unterminated LSP header line",
            ));
        }
        let header = std::str::from_utf8(&line)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 LSP header line"))?;
        let trimmed = header.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many LSP headers",
            ));
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.eq_ignore_ascii_case("Content-Length")
        {
            let len = v.trim().parse::<usize>().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length header")
            })?;
            if len > MAX_CONTENT_LENGTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Content-Length exceeds 32 MiB limit",
                ));
            }
            if content_length.replace(len).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate Content-Length header",
                ));
            }
        }
    }
    let Some(len) = content_length else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing Content-Length header",
        ));
    };
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| io::Error::new(io::ErrorKind::OutOfMemory, "LSP message allocation failed"))?;
    buf.resize(len, 0);
    reader.read_exact(&mut buf)?;
    Ok(Some(buf))
}

fn write_rpc_message<W: Write>(writer: &mut W, payload: &JsonVal) -> io::Result<()> {
    let body = payload.to_json_string();
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()
}

fn write_rpc_response<W: Write>(writer: &mut W, id: JsonVal, result: JsonVal) -> io::Result<()> {
    let msg = JsonVal::obj(vec![
        ("jsonrpc", JsonVal::Str("2.0".to_string())),
        ("id", id),
        ("result", result),
    ]);
    write_rpc_message(writer, &msg)
}

fn write_rpc_error(
    writer: &mut impl Write,
    id: JsonVal,
    (code, message): RpcError,
) -> io::Result<()> {
    let error = JsonVal::obj(vec![
        ("code", JsonVal::Num(code)),
        ("message", JsonVal::Str(message.into())),
    ]);
    write_rpc_message(
        writer,
        &JsonVal::obj(vec![
            ("jsonrpc", JsonVal::Str("2.0".into())),
            ("id", id),
            ("error", error),
        ]),
    )
}

fn write_rpc_notification<W: Write>(
    writer: &mut W,
    method: &str,
    params: JsonVal,
) -> io::Result<()> {
    let msg = JsonVal::obj(vec![
        ("jsonrpc", JsonVal::Str("2.0".to_string())),
        ("method", JsonVal::Str(method.to_string())),
        ("params", params),
    ]);
    write_rpc_message(writer, &msg)
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    #[test]
    fn owning_receivers_and_parallel_list_signatures() {
        let (loaded, errors) = crate::module::load_program(
            "methods.ms",
            "use std.thread as pool\ntype Job { fn finish(take self, n: i32) -> i32 { return n } }",
        );
        assert!(errors.is_empty(), "{errors:?}");
        let entry = &loaded.modules[0];
        let (method, params) = resolve_signature(&loaded, entry, Some("job"), "finish").unwrap();
        assert_eq!(method, "fn finish(take self, n: i32) -> i32");
        assert_eq!(params, ["n: i32"]);
        let (generate, params) =
            resolve_signature(&loaded, entry, Some("pool"), "parallel_generate").unwrap();
        assert_eq!(params, ["count: usize", "f: (usize) => U"]);
        assert!(
            hover_qualified(&loaded, entry, "pool", "parallel_generate")
                .unwrap()
                .contains(&generate)
        );
        let (sig, params) =
            resolve_signature(&loaded, entry, Some("pool"), "parallel_map").unwrap();
        assert_eq!(params, ["xs: [T]", "f: (T) => U"]);
        assert!(
            hover_qualified(&loaded, entry, "pool", "parallel_map")
                .unwrap()
                .contains(&sig)
        );
        let module = loaded
            .modules
            .iter()
            .find(|m| m.id == "std.thread")
            .unwrap();
        assert!(
            module_public_completions(&loaded, module)
                .iter()
                .any(|item| item.get_str("label") == Some("parallel_map")
                    && item.get_str("detail") == Some(&sig))
        );
    }

    #[test]
    fn automatic_drop_is_visible_as_a_declaration_only() {
        let (loaded, errors) = crate::module::load_program(
            "drop.ms",
            "type G : Drop { fn drop(mut self) {}\nfn close(mut self) {} }",
        );
        assert!(errors.is_empty(), "{errors:?}");
        let entry = &loaded.modules[0];
        let hover = format_module_item_hover(&loaded, entry, "G").unwrap();
        assert!(!hover.contains("fn drop"));
        assert!(hover.contains("fn close"));
        assert!(hover_qualified(&loaded, entry, "G", "drop").is_none());
        assert!(resolve_signature(&loaded, entry, Some("g"), "drop").is_none());
        assert!(resolve_signature(&loaded, entry, Some("g"), "close").is_some());
    }

    #[test]
    fn imported_record_hover_only_lists_public_fields_and_methods() {
        let (mut loaded, errors) = crate::module::load_program(
            "item.ms",
            r#"
            pub type Item {
                secret: str
                pub label: str
                fn internal(self) -> str { return self.secret }
                pub fn text(self) -> str { return self.label }
            }
        "#,
        );
        assert!(errors.is_empty());
        let local = format_module_item_hover(&loaded, &loaded.modules[0], "Item").unwrap();
        assert!(local.contains("secret") && local.contains("internal"));
        loaded.modules[0].id = "model".into();
        let public = format_module_item_hover(&loaded, &loaded.modules[0], "Item").unwrap();
        assert!(!public.contains("secret") && !public.contains("internal"));
        assert!(public.contains("label") && public.contains("text"));
    }
}

#[cfg(test)]
mod edit_tests;

#[cfg(test)]
mod unicode_position_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn absolute_unix_paths_roundtrip_literal_backslashes() {
        let path = r"/project/lib\nested #é/item.ms";
        let uri = "file:///project/lib%5Cnested%20%23%C3%A9/item.ms";
        assert_eq!(path_to_uri(path), uri);
        assert_eq!(uri_to_path(uri), path);
    }

    #[test]
    fn utf16_ranges_and_rename_roundtrip_for_literal_and_escaped_astral_scalars() {
        let uri = "file:///example.ms";
        for label in ["abc", "한글", "🚀", "한🚀🚀🚀"] {
            let text =
                format!("fn main() {{\r\n    let count = 3\r\n    print(\"{label}\", count)\r\n}}");
            let start = text
                .lines()
                .nth(2)
                .unwrap()
                .split("count")
                .next()
                .unwrap()
                .encode_utf16()
                .count();
            let index = Positions::new(&text);
            assert_eq!(index.byte_at(2, start), text.rfind("count"));
            assert_eq!(index.point(text.rfind("count").unwrap()), (2, start as i64));
            let mut state = LspState::default();
            state.docs.insert(uri.to_owned(), text);
            let req = parse_json(&format!(r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":2,"character":{start}}},"newName":"size"}}"#)).unwrap();
            let range = handle_prepare_rename(&state, &req).unwrap();
            let found = range.get("range").unwrap();
            assert_eq!(
                found.get("start").unwrap().get_i64("character"),
                Some(start as i64)
            );
            assert_eq!(
                found.get("end").unwrap().get_i64("character"),
                Some(start as i64 + 5)
            );
            let result = handle_rename(&state, &req).unwrap();
            let JsonVal::Arr(edits) = result.get("changes").unwrap().get(uri).unwrap() else {
                panic!()
            };
            assert_eq!(edits.len(), 2);
            assert_eq!(
                edits[1]
                    .get("range")
                    .unwrap()
                    .get("start")
                    .unwrap()
                    .get_i64("character"),
                Some(start as i64)
            );
        }
        assert_eq!(
            parse_json(r#"{"s":"\ud83d\ude80"}"#).unwrap().get_str("s"),
            Some("🚀")
        );
        assert!(parse_json(r#"{"s":"\ud83d"}"#).is_none());
        assert!(parse_json(r#"{"s":"\ud83d\u1234"}"#).is_none());
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_rpc_message_bounds_headers_and_content_length() {
        // Clean EOF returns Ok(None)
        let mut empty = Cursor::new(Vec::<u8>::new());
        assert!(read_rpc_message(&mut empty).unwrap().is_none());

        // Valid message parses cleanly
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"shutdown"}"#;
        let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let mut valid = Cursor::new(frame.into_bytes());
        assert_eq!(
            read_rpc_message(&mut valid).unwrap().unwrap(),
            body.as_bytes()
        );

        // Header line exceeding 8192 bytes without newline is rejected before OOM
        let long_no_nl = vec![b'A'; MAX_HEADER_LINE_BYTES + 16];
        let mut long_reader = Cursor::new(long_no_nl);
        let err = read_rpc_message(&mut long_reader).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Header line exceeding 8192 bytes with newline is rejected
        let mut long_nl = vec![b'B'; MAX_HEADER_LINE_BYTES + 1];
        long_nl.push(b'\n');
        let mut long_nl_reader = Cursor::new(long_nl);
        assert_eq!(
            read_rpc_message(&mut long_nl_reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // More than 64 headers is rejected
        let mut many_headers = String::new();
        for i in 0..=MAX_HEADER_COUNT {
            many_headers.push_str(&format!("X-Pad-{i}: 1\r\n"));
        }
        many_headers.push_str("Content-Length: 2\r\n\r\n{}");
        let mut many_reader = Cursor::new(many_headers.into_bytes());
        assert_eq!(
            read_rpc_message(&mut many_reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Content-Length above 32 MiB is rejected
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_CONTENT_LENGTH + 1);
        let mut huge_reader = Cursor::new(huge.into_bytes());
        assert_eq!(
            read_rpc_message(&mut huge_reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Duplicate Content-Length is rejected
        let dup = "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}";
        let mut dup_reader = Cursor::new(dup.as_bytes());
        assert_eq!(
            read_rpc_message(&mut dup_reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn snapshot_caches_positions_line_starts_across_requests() {
        let uri = "file:///cached_positions.ms";
        let text = "fn main() {\n    let alpha = 1\n    print(alpha)\n}\n".to_string();
        let mut state = LspState::default();
        state.docs.insert(uri.to_owned(), text.clone());
        let first = state.analysis(uri, &text);
        let second = state.analysis(uri, &text);
        assert!(Rc::ptr_eq(&first, &second));
        assert!(Rc::ptr_eq(&first.line_starts, &second.line_starts));
        let pos = first.positions(&text);
        assert_eq!(pos.byte_at(1, 8), text.find("alpha"));
    }
}
