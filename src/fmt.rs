use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::diagnostic::{Diagnostic, Span};
use crate::lexer::{Lexer, block_comment_end, delimited_end};
use crate::output::StagedOutput;
use crate::parser::{FormatHint, Parser};
use crate::test_runner::discover_ms_paths;

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokKind {
    Word(String),
    Num(String),
    Str(String),
    Char(String),
    Sym(String),
    GenericOpen,
    GenericClose,
    TraitColon,
    LineComment(String),
    BlockComment(String),
    Newline,
}

#[derive(Debug, Clone)]
struct FmtTok {
    kind: TokKind,
}

#[derive(Debug, Clone)]
pub struct FormatReport {
    pub checked_files: usize,
    pub changed_files: Vec<PathBuf>,
}

/// Formats a single `.ms` source string into canonical 4-space minst style.
///
/// Preserves comments, `|>` pipelines, string interpolations, and semantics,
/// while canonicalizing indentation, operator spacing, brace layout, and blank lines.
/// Validates syntax both before and after formatting.
pub fn format_source(file: &str, src: &str) -> Result<String, Vec<Diagnostic>> {
    // 1. Ensure input parses cleanly before touching it
    let (lex_toks, lex_diags) = Lexer::new(file, src).tokenize();
    if !lex_diags.is_empty() {
        return Err(lex_diags);
    }
    let hints = Parser::new(file, lex_toks).parse_format_hints()?;
    // 2. Scan the original text once, including comments. No offset rebasing.
    let toks = scan_fmt_tokens(src, &hints);
    let inline_braces = find_inline_braces(&toks);

    // 3. Render canonical lines
    let formatted = render_tokens(&toks, &inline_braces);

    // 4. Verify formatted output still parses cleanly
    let (lex_after, lex_after_diags) = Lexer::new(file, &formatted).tokenize();
    if !lex_after_diags.is_empty() {
        return Err(lex_after_diags);
    }
    let (_after_prog, parse_after_diags) = Parser::new(file, lex_after).parse_program();
    if !parse_after_diags.is_empty() {
        return Err(parse_after_diags);
    }

    Ok(formatted)
}

pub fn format_path(path: &Path, check_only: bool) -> Result<FormatReport, Vec<Diagnostic>> {
    format_paths(&[path], check_only)
}

pub fn format_paths(
    paths: &[impl AsRef<Path>],
    check_only: bool,
) -> Result<FormatReport, Vec<Diagnostic>> {
    let io_error = |path: &Path, msg: String| {
        Diagnostic::error("E300", path.to_string_lossy(), Span::new(1, 1, 0, 0), msg)
    };
    let files = discover_ms_paths(paths).map_err(|(path, msg)| vec![io_error(&path, msg)])?;
    let mut report = FormatReport {
        checked_files: files.len(),
        changed_files: Vec::new(),
    };
    let mut errors = Vec::new();
    let mut staged = Vec::new();

    // Prepare each change beside its destination. No source is replaced
    // until every input has been read, parsed, formatted and staged.
    for file in files {
        let name = file.to_string_lossy();
        let src = match fs::read_to_string(&file) {
            Ok(src) => src,
            Err(e) => {
                errors.push(io_error(&file, format!("failed to read `{name}`: {e}")));
                continue;
            }
        };
        match format_source(&name, &src) {
            Err(diags) => errors.extend(diags),
            Ok(formatted) if formatted != src => {
                if !check_only {
                    match StagedOutput::text(&file, &formatted) {
                        Ok(output) => staged.push(output),
                        Err(e) => {
                            errors.push(io_error(&file, format!("failed to stage `{name}`: {e}")))
                        }
                    }
                }
                report.changed_files.push(file);
            }
            Ok(_) => {}
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    for (output, file) in staged.into_iter().zip(&report.changed_files) {
        output.publish().map_err(|e| {
            vec![io_error(
                file,
                format!("failed to replace `{}`: {e}", file.display()),
            )]
        })?;
    }

    Ok(report)
}

fn scan_fmt_tokens(src: &str, mut hints: &[FormatHint]) -> Vec<FmtTok> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    // Edits and suffix positions still refer to the original document. Skip
    // the BOM only when scanning tokens, without shifting any offsets.
    let mut i = if src.starts_with('\u{FEFF}') {
        '\u{FEFF}'.len_utf8()
    } else {
        0
    };
    let mut out = Vec::new();

    while i < n {
        let b = bytes[i];
        match hints.first() {
            Some(FormatHint::Shorthand(range)) if range.start == i => {
                hints = &hints[1..];
                // Never discard comments inside a field initializer.
                if !src[range.clone()].contains('/') {
                    i = range.end;
                    continue;
                }
            }
            Some(FormatHint::GenericAngle(at) | FormatHint::TraitColon(at)) if *at == i => {
                // The parser may split >>, >= and >>= into multiple tokens.
                let kind = match b {
                    b'<' => TokKind::GenericOpen,
                    b'>' => TokKind::GenericClose,
                    b':' => TokKind::TraitColon,
                    _ => unreachable!(),
                };
                out.push(FmtTok { kind });
                hints = &hints[1..];
                i += 1;
                continue;
            }
            Some(FormatHint::NestedOptional(at)) if *at == i => {
                for _ in 0..2 {
                    out.push(FmtTok {
                        kind: TokKind::Sym("?".into()),
                    });
                }
                hints = &hints[1..];
                i += 2;
                continue;
            }
            _ => {}
        }
        if b == b' ' || b == b'\t' || b == b'\r' {
            i += 1;
            continue;
        }
        if b == b'\n' {
            out.push(FmtTok {
                kind: TokKind::Newline,
            });
            i += 1;
            continue;
        }
        // Line comment
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            let start = i;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            let text = src[start..i].trim_end().to_string();
            out.push(FmtTok {
                kind: TokKind::LineComment(text),
            });
            continue;
        }
        // Block comment
        if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            let start = i;
            i = block_comment_end(bytes, i).unwrap_or(n);
            out.push(FmtTok {
                kind: TokKind::BlockComment(src[start..i].to_string()),
            });
            continue;
        }
        if matches!(b, b'"' | b'\'') {
            let start = i;
            i = delimited_end(bytes, start).unwrap_or(n);
            let literal = src[start..i].to_string();
            let kind = if b == b'"' {
                TokKind::Str(literal)
            } else {
                TokKind::Char(literal)
            };
            out.push(FmtTok { kind });
            continue;
        }
        // Number literal
        if b.is_ascii_digit() {
            let start = i;
            i += crate::numeric::number_len(&bytes[i..]);
            out.push(FmtTok {
                kind: TokKind::Num(src[start..i].to_string()),
            });
            continue;
        }
        // Identifier / keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(FmtTok {
                kind: TokKind::Word(src[start..i].to_string()),
            });
            continue;
        }
        // 3-char operators
        if matches!(src.get(i..i + 3), Some("..=" | "<<=" | ">>=")) {
            out.push(FmtTok {
                kind: TokKind::Sym(src[i..i + 3].to_string()),
            });
            i += 3;
            continue;
        }
        // 2-char operators
        if let Some(two) = src.get(i..i + 2)
            // In `first?..last` the question mark propagates before a range.
            && !(two == "?." && src.as_bytes().get(i + 2) == Some(&b'.'))
            && matches!(
                two,
                ".." | "|>"
                    | "??"
                    | "?."
                    | "->"
                    | "=>"
                    | "=="
                    | "!="
                    | "<="
                    | ">="
                    | "<<"
                    | ">>"
                    | "&&"
                    | "||"
                    | "+="
                    | "-="
                    | "*="
                    | "/="
                    | "&="
                    | "|="
                    | "^="
            )
        {
            out.push(FmtTok {
                kind: TokKind::Sym(two.to_string()),
            });
            i += 2;
            continue;
        }
        // Single-char symbol
        let ch = src[i..].chars().next().unwrap();
        out.push(FmtTok {
            kind: TokKind::Sym(ch.to_string()),
        });
        i += ch.len_utf8();
    }

    out
}

/// Identifies `{` and `}` token indices that belong to single-line brace pairs (e.g. `Point { x: 1 }` or `{}`).
fn find_inline_braces(toks: &[FmtTok]) -> HashSet<usize> {
    let mut set = HashSet::new();
    let mut stack: Vec<(usize, bool)> = Vec::new(); // (open_idx, saw_newline)
    for (idx, tok) in toks.iter().enumerate() {
        match &tok.kind {
            TokKind::Sym(s) if s == "{" => {
                stack.push((idx, false));
            }
            TokKind::Newline | TokKind::LineComment(_) => {
                for entry in &mut stack {
                    entry.1 = true;
                }
            }
            TokKind::Sym(s) if s == "}" => {
                if let Some((open_idx, saw_nl)) = stack.pop()
                    && !saw_nl
                {
                    set.insert(open_idx);
                    set.insert(idx);
                }
            }
            _ => {}
        }
    }
    set
}

fn is_unary_minus(prev_non_ws: Option<&TokKind>) -> bool {
    match prev_non_ws {
        None => true,
        Some(TokKind::Sym(s)) => matches!(
            s.as_str(),
            "(" | "["
                | "{"
                | ","
                | ":"
                | "="
                | "+="
                | "-="
                | "*="
                | "/="
                | "&="
                | "|="
                | "^="
                | "<<="
                | ">>="
                | "=="
                | "!="
                | "<"
                | "<="
                | ">"
                | ">="
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "&"
                | "|"
                | "^"
                | "<<"
                | ">>"
                | "&&"
                | "||"
                | "??"
                | ".."
                | "..="
                | "|>"
                | "->"
                | "=>"
                | "!"
        ),
        Some(TokKind::Word(w)) => matches!(
            w.as_str(),
            "return" | "assert" | "if" | "while" | "in" | "match" | "as"
        ),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TopItemKind {
    Use,
    Const,
    Extern,
    Other,
}

fn same_grouped_top_kind(prev: TopItemKind, cur: TopItemKind) -> bool {
    matches!(
        (prev, cur),
        (TopItemKind::Use, TopItemKind::Use)
            | (TopItemKind::Const, TopItemKind::Const)
            | (TopItemKind::Extern, TopItemKind::Extern)
    )
}

fn next_non_trivia_tok(toks: &[FmtTok], after: usize) -> Option<&TokKind> {
    let mut k = after + 1;
    while k < toks.len() {
        match &toks[k].kind {
            TokKind::Newline | TokKind::LineComment(_) | TokKind::BlockComment(_) => {
                k += 1;
            }
            other => return Some(other),
        }
    }
    None
}

fn top_item_kind(toks: &[FmtTok], i: usize) -> Option<TopItemKind> {
    let TokKind::Word(w) = &toks[i].kind else {
        return None;
    };
    match w.as_str() {
        "use" => Some(TopItemKind::Use),
        "const" => Some(TopItemKind::Const),
        "extern" => Some(TopItemKind::Extern),
        "fn" | "type" | "enum" | "trait" | "test" => Some(TopItemKind::Other),
        "pub" => match next_non_trivia_tok(toks, i) {
            Some(TokKind::Word(nw)) if nw == "const" => Some(TopItemKind::Const),
            Some(TokKind::Word(nw)) if nw == "extern" => Some(TopItemKind::Extern),
            _ => Some(TopItemKind::Other),
        },
        _ => None,
    }
}

fn render_tokens(toks: &[FmtTok], inline_braces: &HashSet<usize>) -> String {
    let mut out = String::new();
    let mut indent: usize = 0;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;

    let mut line_start = true;
    let mut prev_on_line: Option<(usize, &TokKind)> = None;
    let mut blank_lines: usize = 0;
    let mut prev_top_kind: Option<TopItemKind> = None;

    let push_indent = |out: &mut String, level: usize| {
        for _ in 0..level {
            out.push_str("    ");
        }
    };

    let n = toks.len();
    let mut i = 0;
    while i < n {
        let tok = &toks[i];
        match &tok.kind {
            TokKind::Newline => {
                // Join a detached else only when there is no intervening comment.
                if matches!(prev_on_line,Some((_,TokKind::Sym(s))) if s=="}")
                    && matches!(toks.get(i+1).map(|t|&t.kind),Some(TokKind::Word(w)) if w=="else")
                {
                    i += 1;
                    continue;
                }
                if !line_start {
                    out.push('\n');
                    line_start = true;
                    prev_on_line = None;
                    blank_lines = 0;
                } else if !out.is_empty() {
                    blank_lines += 1;
                }
                i += 1;
                continue;
            }
            TokKind::LineComment(text) => {
                if line_start {
                    if !out.is_empty() && blank_lines > 0 && !out.ends_with("{\n") {
                        out.push('\n');
                    }
                    blank_lines = 0;
                    push_indent(&mut out, indent + paren_depth + bracket_depth);
                    out.push_str(text);
                    line_start = false;
                    prev_on_line = Some((i, &tok.kind));
                } else {
                    out.push(' ');
                    out.push_str(text);
                    prev_on_line = Some((i, &tok.kind));
                }
                i += 1;
                continue;
            }
            TokKind::BlockComment(text) => {
                if line_start {
                    if !out.is_empty() && blank_lines > 0 && !out.ends_with("{\n") {
                        out.push('\n');
                    }
                    blank_lines = 0;
                    push_indent(&mut out, indent + paren_depth + bracket_depth);
                    out.push_str(text);
                    line_start = false;
                } else {
                    out.push(' ');
                    out.push_str(text);
                }
                prev_on_line = Some((i, &tok.kind));
                i += 1;
                continue;
            }
            _ => {}
        }

        // Handle closing delimiters before emitting indent on a new line
        let is_close_brace = matches!(&tok.kind, TokKind::Sym(s) if s == "}");
        let is_close_paren = matches!(&tok.kind, TokKind::Sym(s) if s == ")");
        let is_close_bracket = matches!(&tok.kind, TokKind::Sym(s) if s == "]");
        let is_open_brace = matches!(&tok.kind, TokKind::Sym(s) if s == "{");
        let is_inline_open = is_open_brace && inline_braces.contains(&i);
        let is_inline_close = is_close_brace && inline_braces.contains(&i);

        // If a non-inline `{` is followed on the same line by code, force a line break after `{`
        // And if a non-inline `}` is preceded on the same line by code, force a line break before `}`
        if is_close_brace && !is_inline_close && !line_start {
            out.push('\n');
            line_start = true;
            prev_on_line = None;
            blank_lines = 0;
        }

        if is_close_brace && !is_inline_close {
            indent = indent.saturating_sub(1);
        }
        if is_close_paren {
            paren_depth = paren_depth.saturating_sub(1);
        }
        if is_close_bracket {
            bracket_depth = bracket_depth.saturating_sub(1);
        }

        if line_start {
            // Track blank lines cleanly (max 1 blank line, none right after `{` or before `}`)
            let suppress_blank =
                is_close_brace || is_close_paren || is_close_bracket || out.ends_with("{\n");
            let is_top_level = indent == 0 && paren_depth == 0 && bracket_depth == 0;
            let top_kind = if is_top_level {
                top_item_kind(toks, i)
            } else {
                None
            };

            if !out.is_empty() && !suppress_blank {
                if blank_lines > 0 {
                    out.push('\n');
                } else if let Some(cur_kind) = top_kind
                    && let Some(prev_kind) = prev_top_kind
                    && !same_grouped_top_kind(prev_kind, cur_kind)
                    && !out.ends_with("\n\n")
                {
                    // Ensure blank line between top-level items (unless attached comment was just emitted)
                    if !prev_line_was_comment(&out) {
                        out.push('\n');
                    }
                }
            }
            blank_lines = 0;

            if let Some(cur_kind) = top_kind {
                prev_top_kind = Some(cur_kind);
            }

            let continuation =
                matches!(&tok.kind, TokKind::Sym(s) if matches!(s.as_str(),"|>"|"."|"?."|"??"));
            let mut eff_indent = indent + paren_depth + bracket_depth;
            if continuation {
                eff_indent += 1;
            }
            push_indent(&mut out, eff_indent);
            line_start = false;
        } else if let Some((prev_i, prev_k)) = prev_on_line
            && needs_space_between(toks, prev_i, prev_k, i, &tok.kind, inline_braces)
        {
            out.push(' ');
        }

        // Emit token text
        match &tok.kind {
            TokKind::Word(s)
            | TokKind::Num(s)
            | TokKind::Str(s)
            | TokKind::Char(s)
            | TokKind::Sym(s) => {
                out.push_str(s);
            }
            TokKind::GenericOpen => out.push('<'),
            TokKind::GenericClose => out.push('>'),
            TokKind::TraitColon => out.push(':'),
            TokKind::LineComment(_) | TokKind::BlockComment(_) | TokKind::Newline => unreachable!(),
        }

        prev_on_line = Some((i, &tok.kind));

        // Update nesting depth after opening delimiters
        if is_open_brace && !is_inline_open {
            indent += 1;
            // Ensure newline after non-inline `{` unless followed immediately by comment/newline
            if let Some(next_tok) = toks.get(i + 1)
                && !matches!(
                    next_tok.kind,
                    TokKind::Newline | TokKind::LineComment(_) | TokKind::BlockComment(_)
                )
            {
                out.push('\n');
                line_start = true;
                prev_on_line = None;
                blank_lines = 0;
            }
        } else if matches!(&tok.kind, TokKind::Sym(s) if s == "(") {
            paren_depth += 1;
        } else if matches!(&tok.kind, TokKind::Sym(s) if s == "[") {
            bracket_depth += 1;
        }

        i += 1;
    }

    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn prev_line_was_comment(out: &str) -> bool {
    let trimmed = out.trim_end_matches('\n');
    if let Some(last_line) = trimmed.rsplit('\n').next() {
        let t = last_line.trim_start();
        return t.starts_with("//") || t.starts_with("/*");
    }
    false
}

fn needs_space_between(
    toks: &[FmtTok],
    prev_i: usize,
    prev: &TokKind,
    cur_i: usize,
    cur: &TokKind,
    inline_braces: &HashSet<usize>,
) -> bool {
    // Empty inline `{}` -> no space inside
    if matches!(prev, TokKind::Sym(s) if s == "{")
        && matches!(cur, TokKind::Sym(s) if s == "}")
        && inline_braces.contains(&prev_i)
        && inline_braces.contains(&cur_i)
    {
        return false;
    }

    // Inline `{ x: 1 }` -> space after `{` and before `}`
    if matches!(prev, TokKind::Sym(s) if s == "{") && inline_braces.contains(&prev_i) {
        return true;
    }
    if matches!(cur, TokKind::Sym(s) if s == "}") && inline_braces.contains(&cur_i) {
        return true;
    }

    // Only the parser can disambiguate nested generic angles from comparisons.
    if matches!(prev, TokKind::GenericOpen)
        || matches!(cur, TokKind::GenericOpen | TokKind::GenericClose)
    {
        return matches!(prev, TokKind::BlockComment(_));
    }
    if matches!(prev, TokKind::GenericClose) && matches!(cur, TokKind::Sym(s) if s == "(") {
        return false;
    }

    // Propagation followed by optional access must not lex as coalescing.
    if matches!(prev, TokKind::Sym(s) if s == "?") && matches!(cur, TokKind::Sym(s) if s == "?.") {
        return true;
    }

    // Never space after `(`, `[`, `.`, `..`, `..=`, `!`
    if matches!(prev, TokKind::Sym(s) if matches!(s.as_str(), "(" | "[" | "." | "?." | ".." | "..=" | "!"))
    {
        return false;
    }

    // Never space before `)`, `]`, `,`, `.`, `..`, `..=`, `?`
    if matches!(cur, TokKind::Sym(s) if matches!(s.as_str(), ")" | "]" | "," | "." | "?." | ".." | "..=" | "?"))
    {
        return false;
    }

    // `:` spacing: trait clause `type Foo : Bar` has spaces on both sides; otherwise `name: Type`
    if matches!(cur, TokKind::Sym(s) if s == ":") {
        return false;
    }
    if matches!(prev, TokKind::Sym(s) if s == ":") {
        return true;
    }

    // Unary `-`: no space after unary `-`, including before `(` as in `-(y + 1)`!
    if matches!(prev, TokKind::Sym(s) if s == "-") {
        return !is_unary_minus(prev_non_trivia_tok(toks, prev_i));
    }

    // `(` after call callee / fn name / constructor / `)` / `]` has no space; after control keywords has space
    if matches!(cur, TokKind::Sym(s) if s == "(") {
        return match prev {
            TokKind::Word(w) => matches!(
                w.as_str(),
                "if" | "while" | "match" | "return" | "assert" | "in" | "else"
            ),
            TokKind::Sym(s) => !matches!(s.as_str(), ")" | "]" | "(" | "[" | "!"),
            _ => false,
        };
    }

    // `[` after indexable expr has no space; after keywords/operators has space
    if matches!(cur, TokKind::Sym(s) if s == "[") {
        return match prev {
            TokKind::Word(w) => matches!(
                w.as_str(),
                "return"
                    | "assert"
                    | "if"
                    | "while"
                    | "in"
                    | "else"
                    | "let"
                    | "var"
                    | "match"
                    | "as"
            ),
            TokKind::Sym(s) => !matches!(s.as_str(), ")" | "]" | "(" | "[" | "!"),
            _ => false,
        };
    }

    // `{` opening block or struct lit gets a space unless after `(` or `[`
    if matches!(cur, TokKind::Sym(s) if s == "{") {
        return !matches!(prev, TokKind::Sym(s) if matches!(s.as_str(), "(" | "["));
    }

    // `?` followed by space except before `.`, `)`, `]`, `,`, `?` (handled above)
    if matches!(prev, TokKind::Sym(s) if s == "?") {
        return true;
    }

    // `,` always followed by space
    if matches!(prev, TokKind::Sym(s) if s == ",") {
        return true;
    }

    // Default: separate adjacent words, numbers, strings, and operators with a single space
    true
}

fn prev_non_trivia_tok(toks: &[FmtTok], before: usize) -> Option<&TokKind> {
    let mut k = before;
    while k > 0 {
        k -= 1;
        match &toks[k].kind {
            TokKind::Newline | TokKind::LineComment(_) | TokKind::BlockComment(_) => continue,
            other => return Some(other),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(src: &str) -> String {
        let once = format_source("test.ms", src).expect("first format");
        let twice = format_source("test.ms", &once).expect("second format");
        assert_eq!(once, twice, "formatter must be idempotent");
        once
    }

    #[test]
    fn unary_minus_spacing_after_bitwise_coalesce_and_before_parens() {
        let src = r#"fn main() {
    var v = 1
    let a = x ?? -1
    let b = v & -1
    let c = v | -1
    let d = v ^ -1
    let e = v << -1
    let f = v >> -1
    v &= -1
    v |= -1
    v ^= -1
    v <<= -1
    v >>= -1
    let g = -(v + 1)
    let h = v - (v + 1)
    let k = x ?? -(v + 1)
}
"#;
        let out = fmt(src);
        for expected in [
            "let a = x ?? -1",
            "let b = v & -1",
            "let c = v | -1",
            "let d = v ^ -1",
            "let e = v << -1",
            "let f = v >> -1",
            "v &= -1",
            "v |= -1",
            "v ^= -1",
            "v <<= -1",
            "v >>= -1",
            "let g = -(v + 1)",
            "let h = v - (v + 1)",
            "let k = x ?? -(v + 1)",
        ] {
            assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
        }
    }

    #[test]
    fn blank_lines_between_top_level_items_and_grouped_decls_without_use() {
        let src = r#"const A: i32 = 1
pub const B: i32 = 2
extern fn ext_a()
pub extern fn ext_b()
fn one() {}
fn two() {}
type Empty {}
enum Color { Red }
test "ok" { assert true }
fn main() {
    print(A + B)
}
"#;
        let out = fmt(src);
        let expected = "\
const A: i32 = 1
pub const B: i32 = 2

extern fn ext_a()
pub extern fn ext_b()

fn one() {}

fn two() {}

type Empty {}

enum Color { Red }

test \"ok\" { assert true }

fn main() {
    print(A + B)
}
";
        assert_eq!(out, expected);
    }

    #[test]
    fn consecutive_use_statements_remain_grouped() {
        let src = "use std.str\nuse std.list\nconst X: i32 = 1\nconst Y: i32 = 2\nfn main() {}\n";
        let out = fmt(src);
        assert_eq!(
            out,
            "use std.str\nuse std.list\n\nconst X: i32 = 1\nconst Y: i32 = 2\n\nfn main() {}\n"
        );
    }
}
