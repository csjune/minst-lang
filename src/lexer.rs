use crate::diagnostic::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawStrPart {
    Literal(String),
    ExprSource { code: String, span: Span },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    // Keywords
    Fn,
    Type,
    Enum,
    Trait,
    Pub,
    Use,
    As,
    Extern,
    Let,
    Var,
    Mut,
    Take,
    SelfKw,
    If,
    Else,
    Match,
    For,
    In,
    While,
    Loop,
    Break,
    Continue,
    Return,
    True,
    False,
    NoneKw,
    SomeKw,
    OkKw,
    ErrKw,
    Assert,

    // Literals & identifiers
    Ident(String),
    Int(String),
    Float(String),
    Char(char),
    Str(Vec<RawStrPart>),

    // Delimiters
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,

    // Punctuation & operators
    Comma,
    Colon,
    ColonColon, // Disallowed in minst; lexed specifically for crisp AI hints
    Semicolon,  // Disallowed in minst; lexed specifically for crisp AI hints
    Hash,       // Disallowed (#[derive...]); lexed for crisp AI hints
    Dot,
    DotDot,
    DotDotEq,
    Question,
    Coalesce,
    OptionalDot,
    Arrow,    // ->
    FatArrow, // =>
    Plus,
    PlusEq,
    Minus,
    MinusEq,
    Star,
    StarEq,
    Slash,
    SlashEq,
    Percent,
    Eq,
    EqEq,
    Bang,
    BangEq,
    Lt,
    Le,
    Gt,
    Ge,
    Shl,
    ShlEq,
    Shr,
    ShrEq,
    Amp,
    AmpEq,
    Pipe,
    PipeEq,
    Caret,
    CaretEq,
    AndAnd,
    OrOr,
    PipeGt, // |>

    Newline,
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub struct Lexer<'a> {
    file: &'a str,
    src: &'a str,
    pos: usize,
    base: usize,
    line: usize,
    col: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    pub fn new(file: &'a str, source: &'a str) -> Self {
        Self::new_at(file, source, 1, 1, 0)
    }

    pub fn new_at(
        file: &'a str,
        source: &'a str,
        start_line: usize,
        start_col: usize,
        base_offset: usize,
    ) -> Self {
        let initial_len = source.len();
        let source = source.strip_prefix('\u{FEFF}').unwrap_or(source);
        Self {
            file,
            src: source,
            pos: 0,
            base: base_offset + (initial_len - source.len()),
            line: start_line,
            col: start_col,
            diagnostics: Vec::new(),
        }
    }

    pub fn tokenize(mut self) -> (Vec<Token>, Vec<Diagnostic>) {
        let mut tokens = Vec::new();
        while !self.is_eof() {
            let b = self.peek();
            match b {
                b' ' | b'\t' | b'\r' => {
                    self.advance();
                }
                b'\n' => {
                    let span = self.here_span(1);
                    self.advance();
                    // Collapse consecutive newlines for simpler parsing
                    if !matches!(
                        tokens.last().map(|t: &Token| &t.kind),
                        Some(TokenKind::Newline)
                    ) {
                        tokens.push(Token {
                            kind: TokenKind::Newline,
                            span,
                        });
                    }
                }
                b'/' if self.peek_at(1) == Some(b'/') => {
                    while !self.is_eof() && self.peek() != b'\n' {
                        self.advance();
                    }
                }
                b'/' if self.peek_at(1) == Some(b'*') => {
                    self.skip_block_comment();
                }
                b'"' => {
                    let tok = self.lex_string();
                    tokens.push(tok);
                }
                b'\'' => {
                    if let Some(tok) = self.lex_char_or_lifetime() {
                        tokens.push(tok);
                    }
                }
                b'0'..=b'9' => {
                    tokens.push(self.lex_number());
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    tokens.push(self.lex_ident_or_keyword());
                }
                _ => {
                    if let Some(tok) = self.lex_punct() {
                        tokens.push(tok);
                    }
                }
            }
        }
        tokens.push(Token {
            kind: TokenKind::Eof,
            span: self.here_span(0),
        });
        (tokens, self.diagnostics)
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn peek(&self) -> u8 {
        self.src.as_bytes()[self.pos]
    }

    fn peek_at(&self, delta: usize) -> Option<u8> {
        self.src.as_bytes().get(self.pos + delta).copied()
    }

    fn advance(&mut self) -> u8 {
        let b = self.src.as_bytes()[self.pos];
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else if b & 0xc0 != 0x80 {
            // Source offsets are bytes, but columns count Unicode scalars.
            self.col += 1;
        }
        b
    }

    fn here_span(&self, len: usize) -> Span {
        Span::new(self.line, self.col, self.base + self.pos, len)
    }

    fn advance_to(&mut self, end: usize) {
        while self.pos < end {
            self.advance();
        }
    }

    fn skip_block_comment(&mut self) {
        let start = self.here_span(2);
        let end = block_comment_end(self.src.as_bytes(), self.pos);
        self.advance_to(end.unwrap_or(self.src.len()));
        if end.is_none() {
            self.diagnostics.push(
                Diagnostic::error("E100", self.file, start, "unterminated block comment")
                    .with_hint("add closing `*/`"),
            );
        }
    }

    fn escape(&mut self, quote: char) -> Option<char> {
        let mut span = self.here_span(1);
        self.advance();
        if self.is_eof() {
            return None;
        }
        let escaped = self.advance_utf8_char();
        Some(match escaped {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '\\' | '"' => escaped,
            '{' | '}' if quote == '"' => escaped,
            '\'' if quote == '\'' => escaped,
            '0' if quote == '\'' => '\0',
            _ => {
                span.len += escaped.len_utf8();
                self.diagnostics.push(Diagnostic::error(
                    "E105",
                    self.file,
                    span,
                    format!("unknown escape sequence `\\{escaped}`"),
                ));
                escaped
            }
        })
    }

    fn lex_string(&mut self) -> Token {
        let start = self.here_span(1);
        self.advance(); // opening "
        let mut parts: Vec<RawStrPart> = Vec::new();
        let mut current = String::new();
        let mut terminated = false;

        while !self.is_eof() {
            let b = self.peek();
            match b {
                b'"' => {
                    self.advance();
                    terminated = true;
                    break;
                }
                b'\\' => {
                    let Some(ch) = self.escape('"') else { break };
                    current.push(ch);
                }
                b'{' => {
                    if !current.is_empty() {
                        parts.push(RawStrPart::Literal(std::mem::take(&mut current)));
                    }
                    let brace_span = self.here_span(1);
                    self.advance(); // consume '{'
                    let expr_line = self.line;
                    let expr_col = self.col;
                    let expr_start = self.pos;
                    let Some(end) = delimited_end(self.src.as_bytes(), expr_start - 1) else {
                        self.advance_to(self.src.len());
                        terminated = true;
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E106",
                                self.file,
                                brace_span,
                                "unterminated string interpolation `{...}`",
                            )
                            .with_hint("add closing `}` or escape literal brace with `\\{`"),
                        );
                        break;
                    };
                    let expr_end = end - 1;
                    self.advance_to(end);
                    let code = self.src[expr_start..expr_end].to_owned();
                    let span = Span::new(
                        expr_line,
                        expr_col,
                        self.base + expr_start,
                        expr_end - expr_start,
                    );
                    if code.trim().is_empty() {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E106",
                                self.file,
                                brace_span,
                                "empty interpolation `{}` in string",
                            )
                            .with_hint("put an expression inside `{...}` or escape literal braces with `\\{\\}`"),
                        );
                    } else {
                        parts.push(RawStrPart::ExprSource { code, span });
                    }
                }
                b'\n' => {
                    self.diagnostics.push(
                        Diagnostic::error("E107", self.file, start, "unterminated string literal")
                            .with_hint("close the string with `\"` or use `\\n` for newlines"),
                    );
                    terminated = true;
                    break;
                }
                _ => {
                    // Preserve UTF-8 multi-byte characters cleanly
                    let ch = self.advance_utf8_char();
                    current.push(ch);
                }
            }
        }

        if !terminated {
            self.diagnostics.push(
                Diagnostic::error("E107", self.file, start, "unterminated string literal")
                    .with_hint("add closing `\"`"),
            );
        }

        if !current.is_empty() || parts.is_empty() {
            parts.push(RawStrPart::Literal(current));
        }

        let len = self.base + self.pos - start.offset;
        Token {
            kind: TokenKind::Str(parts),
            span: Span::new(start.line, start.col, start.offset, len),
        }
    }

    fn advance_utf8_char(&mut self) -> char {
        let ch = self.src[self.pos..].chars().next().expect("not at EOF");
        self.advance_to(self.pos + ch.len_utf8());
        ch
    }

    fn lex_char_or_lifetime(&mut self) -> Option<Token> {
        let start = self.here_span(1);
        self.advance(); // opening '
        if self.is_eof() {
            self.diagnostics.push(Diagnostic::error(
                "E108",
                self.file,
                start,
                "unterminated character literal",
            ));
            return None;
        }
        // Check for Rust lifetime annotation like `'a` or `'static`
        if self.peek() != b'\\'
            && self.peek().is_ascii_alphabetic()
            && self.peek_at(1) != Some(b'\'')
        {
            let mut name = String::new();
            while !self.is_eof() && (self.peek().is_ascii_alphanumeric() || self.peek() == b'_') {
                name.push(self.advance() as char);
            }
            self.diagnostics.push(
                Diagnostic::error(
                    "E103",
                    self.file,
                    Span::new(start.line, start.col, start.offset, name.len() + 1),
                    format!("lifetime annotation `'{}` is not used in minst", name),
                )
                .with_hint(
                    "remove the lifetime annotation; minst uses value semantics without `'a`",
                ),
            );
            return None;
        }

        let ch = if self.peek() == b'\\' {
            self.escape('\'')
        } else {
            Some(self.advance_utf8_char())
        };

        if let Some(ch) = ch
            && !self.is_eof()
            && self.peek() == b'\''
        {
            self.advance();
            let len = self.base + self.pos - start.offset;
            Some(Token {
                kind: TokenKind::Char(ch),
                span: Span::new(start.line, start.col, start.offset, len),
            })
        } else {
            self.diagnostics.push(Diagnostic::error(
                "E108",
                self.file,
                start,
                "unterminated character literal",
            ));
            None
        }
    }

    fn lex_number(&mut self) -> Token {
        let start = self.here_span(1);
        let len = crate::numeric::number_len(&self.src.as_bytes()[self.pos..]);
        let raw = &self.src[self.pos..self.pos + len];
        for _ in 0..len {
            self.advance();
        }
        let span = Span { len, ..start };
        let kind = match crate::numeric::parse_number(raw) {
            Some((true, s)) => TokenKind::Float(s),
            Some((false, s)) => TokenKind::Int(s),
            None => {
                self.diagnostics.push(Diagnostic::error(
                    "E126",
                    self.file,
                    span,
                    format!("invalid or out-of-range numeric literal `{raw}`"),
                ));
                TokenKind::Int(raw.into())
            }
        };
        Token { kind, span }
    }

    fn lex_ident_or_keyword(&mut self) -> Token {
        let start = self.here_span(1);
        let mut s = String::new();
        while !self.is_eof() && (self.peek().is_ascii_alphanumeric() || self.peek() == b'_') {
            s.push(self.advance() as char);
        }
        let len = self.base + self.pos - start.offset;
        let kind = match s.as_str() {
            "fn" => TokenKind::Fn,
            "type" => TokenKind::Type,
            "enum" => TokenKind::Enum,
            "trait" => TokenKind::Trait,
            "pub" => TokenKind::Pub,
            "use" => TokenKind::Use,
            "as" => TokenKind::As,
            "extern" => TokenKind::Extern,
            "let" => TokenKind::Let,
            "var" => TokenKind::Var,
            "mut" => TokenKind::Mut,
            "take" => TokenKind::Take,
            "self" => TokenKind::SelfKw,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "while" => TokenKind::While,
            "loop" => TokenKind::Loop,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "return" => TokenKind::Return,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "none" => TokenKind::NoneKw,
            "some" => TokenKind::SomeKw,
            "ok" => TokenKind::OkKw,
            "err" => TokenKind::ErrKw,
            "assert" => TokenKind::Assert,
            _ => TokenKind::Ident(s),
        };
        Token {
            kind,
            span: Span::new(start.line, start.col, start.offset, len),
        }
    }

    fn lex_punct(&mut self) -> Option<Token> {
        let start = self.here_span(1);
        if !self.peek().is_ascii() {
            let ch = self.advance_utf8_char();
            self.diagnostics.push(Diagnostic::error(
                "E100",
                self.file,
                Span {
                    len: ch.len_utf8(),
                    ..start
                },
                format!("unexpected character `{ch}`"),
            ));
            return None;
        }
        let b = self.advance();
        let kind = match b {
            b'(' => TokenKind::LParen,
            b')' => TokenKind::RParen,
            b'{' => TokenKind::LBrace,
            b'}' => TokenKind::RBrace,
            b'[' => TokenKind::LBracket,
            b']' => TokenKind::RBracket,
            b',' => TokenKind::Comma,
            b';' => TokenKind::Semicolon,
            b'#' => TokenKind::Hash,
            b'?' if !self.is_eof() && self.peek() == b'?' => {
                self.advance();
                TokenKind::Coalesce
            }
            b'?' if !self.is_eof()
                && self.peek() == b'.'
                && self.src.as_bytes().get(self.pos + 1) != Some(&b'.') =>
            {
                self.advance();
                TokenKind::OptionalDot
            }
            b'?' => TokenKind::Question,
            b'%' => TokenKind::Percent,
            b':' => {
                if !self.is_eof() && self.peek() == b':' {
                    self.advance();
                    TokenKind::ColonColon
                } else {
                    TokenKind::Colon
                }
            }
            b'.' => {
                if !self.is_eof() && self.peek() == b'.' {
                    self.advance();
                    if !self.is_eof() && self.peek() == b'=' {
                        self.advance();
                        TokenKind::DotDotEq
                    } else {
                        TokenKind::DotDot
                    }
                } else {
                    TokenKind::Dot
                }
            }
            b'+' => {
                if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::PlusEq
                } else {
                    TokenKind::Plus
                }
            }
            b'-' => {
                if !self.is_eof() && self.peek() == b'>' {
                    self.advance();
                    TokenKind::Arrow
                } else if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::MinusEq
                } else {
                    TokenKind::Minus
                }
            }
            b'*' => {
                if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::StarEq
                } else {
                    TokenKind::Star
                }
            }
            b'/' => {
                if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::SlashEq
                } else {
                    TokenKind::Slash
                }
            }
            b'=' => {
                if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::EqEq
                } else if !self.is_eof() && self.peek() == b'>' {
                    self.advance();
                    TokenKind::FatArrow
                } else {
                    TokenKind::Eq
                }
            }
            b'!' => {
                if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::BangEq
                } else {
                    TokenKind::Bang
                }
            }
            b'<' => {
                if !self.is_eof() && self.peek() == b'<' {
                    self.advance();
                    if !self.is_eof() && self.peek() == b'=' {
                        self.advance();
                        TokenKind::ShlEq
                    } else {
                        TokenKind::Shl
                    }
                } else if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::Le
                } else {
                    TokenKind::Lt
                }
            }
            b'>' => {
                if !self.is_eof() && self.peek() == b'>' {
                    self.advance();
                    if !self.is_eof() && self.peek() == b'=' {
                        self.advance();
                        TokenKind::ShrEq
                    } else {
                        TokenKind::Shr
                    }
                } else if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::Ge
                } else {
                    TokenKind::Gt
                }
            }
            b'&' => {
                if !self.is_eof() && self.peek() == b'&' {
                    self.advance();
                    TokenKind::AndAnd
                } else if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::AmpEq
                } else {
                    TokenKind::Amp
                }
            }
            b'|' => {
                if !self.is_eof() && self.peek() == b'|' {
                    self.advance();
                    TokenKind::OrOr
                } else if !self.is_eof() && self.peek() == b'>' {
                    self.advance();
                    TokenKind::PipeGt
                } else if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::PipeEq
                } else {
                    TokenKind::Pipe
                }
            }
            b'^' => {
                if !self.is_eof() && self.peek() == b'=' {
                    self.advance();
                    TokenKind::CaretEq
                } else {
                    TokenKind::Caret
                }
            }
            other => {
                self.diagnostics.push(Diagnostic::error(
                    "E100",
                    self.file,
                    start,
                    format!("unexpected character `{}`", other as char),
                ));
                return None;
            }
        };
        let len = self.base + self.pos - start.offset;
        Some(Token {
            kind,
            span: Span::new(start.line, start.col, start.offset, len),
        })
    }
}

// Return the byte after the matching delimiter. The lossless formatter
// consumes a whole literal, while the lexer extracts each interpolation.
// Keep the stack explicit so nested strings can themselves contain expressions.
pub(crate) fn delimited_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut stack = vec![bytes[start]];
    let mut i = start + 1;
    while let Some(&b) = bytes.get(i) {
        let open = *stack.last()?;
        i += 1;
        if open != b'{' {
            if b == b'\\' {
                i += 1;
            } else if open == b'"' && b == b'{' {
                stack.push(b'{');
            } else if b == open {
                stack.pop();
            }
        } else {
            match b {
                b'\'' | b'"' | b'{' => stack.push(b),
                b'}' => {
                    stack.pop();
                }
                b'/' if bytes.get(i) == Some(&b'/') => {
                    i += bytes[i..].iter().position(|&c| c == b'\n')?;
                }
                b'/' if bytes.get(i) == Some(&b'*') => i = block_comment_end(bytes, i - 1)?,
                _ => (),
            }
        }
        if stack.is_empty() {
            return Some(i);
        }
    }
    None
}

pub(crate) fn block_comment_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = start + 2;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"/*") {
            depth += 1;
            i += 2;
        } else if bytes[i..].starts_with(b"*/") {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    None
}
