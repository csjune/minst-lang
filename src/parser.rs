use crate::ast::*;
use crate::diagnostic::{Diagnostic, Span};
use crate::lexer::{Lexer, RawStrPart, Token, TokenKind};
use std::collections::HashMap;
use std::sync::Arc;

mod angles;
use angles::AngleNames;

type RecordFields = (Option<Box<Expr>>, Vec<(String, Expr, Span)>);

/// Only the open document records syntax sites for its editor snapshot.
/// Offsets refer to the original UTF-8 input, including interpolated calls.
#[derive(Default)]
pub(crate) struct EditorSites {
    pub tokens: Vec<Span>,
    pub declarations: HashMap<usize, Span>,
    pub match_closes: HashMap<usize, usize>,
    pub std_names: HashMap<usize, Span>,
    /// Owner paths that a single token before a dot cannot represent.
    pub qualified_members: HashMap<usize, String>,
    pub calls: Vec<CallSite>,
    pub pipe_inputs: HashMap<usize, PipeInput>,
}

/// Syntax for an implicit first argument, before lowering a pipeline to a call.
pub(crate) enum PipeInput {
    Bare { end: usize },
    Call { open: usize, has_args: bool },
}

pub(crate) struct CallSite {
    pub name: Span,
    pub qualifier: Option<Span>,
    pub open: usize,
    pub end: usize,
    pub commas: Vec<usize>,
    pub implicit_input: bool,
    placeholder: bool,
}

impl CallSite {
    fn new(mut callee: &Expr, open: usize) -> Option<Self> {
        while let Expr::TypeApp { expr, .. } | Expr::Chain(_, expr, _) = callee {
            callee = expr;
        }
        let qualifier = match callee {
            Expr::Ident(..) => None,
            Expr::Member { object, .. } => Some(object.span()),
            _ => return None,
        };
        Some(Self {
            name: callee.span(),
            qualifier,
            open,
            end: open,
            commas: vec![],
            implicit_input: false,
            placeholder: false,
        })
    }
}

/// Source-ordered decisions that a lossless token scan cannot infer alone.
/// Offsets refer to the original input, before any formatting.
pub(crate) enum FormatHint {
    NestedOptional(usize),
    GenericAngle(usize),
    TraitColon(usize),
    Shorthand(std::ops::Range<usize>),
}

const MAX_PARSE_DEPTH: usize = 128;

pub struct Parser<'a> {
    angle_names: Arc<AngleNames>,
    pub(crate) imports: Vec<UseDecl>,
    generic_names: Vec<String>,
    value_names: Vec<String>,
    pub(crate) ambiguous_members: HashMap<Span, (ExprId, String)>,
    next_expr: u32,
    depth: usize,
    depth_exceeded: bool,
    file: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    pending_gt: Option<Token>,
    format_hints: Option<Vec<FormatHint>>,
    pub(crate) sites: Option<&'a mut EditorSites>,
    pub diagnostics: Vec<Diagnostic>,
}

impl<'a> Parser<'a> {
    pub fn new(file: &'a str, tokens: Vec<Token>) -> Self {
        let mut parser = Self::with_names(file, tokens, Arc::default(), 0);
        parser.index_declarations();
        parser
    }

    fn with_names(
        file: &'a str,
        mut tokens: Vec<Token>,
        angle_names: Arc<AngleNames>,
        depth: usize,
    ) -> Self {
        // Only the innermost delimiter controls newlines: a lambda block
        // inside an argument list still contains newline-terminated statements.
        let mut delimiters = Vec::new();
        tokens.retain(|tok| {
            match tok.kind {
                TokenKind::LBrace => delimiters.push(false),
                TokenKind::LParen | TokenKind::LBracket => delimiters.push(true),
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    delimiters.pop();
                }
                TokenKind::Newline if delimiters.last() == Some(&true) => return false,
                _ => {}
            }
            true
        });
        Self {
            angle_names,
            imports: vec![],
            generic_names: vec![],
            value_names: vec![],
            ambiguous_members: HashMap::new(),
            next_expr: 0,
            depth,
            depth_exceeded: false,
            file,
            tokens,
            pos: 0,
            pending_gt: None,
            format_hints: None,
            sites: None,
            diagnostics: Vec::new(),
        }
    }

    fn push_depth(&mut self, span: Span) -> bool {
        if self.depth >= MAX_PARSE_DEPTH {
            if !self.depth_exceeded {
                self.depth_exceeded = true;
                self.error(
                    "E126",
                    span,
                    format!("maximum syntax nesting depth ({MAX_PARSE_DEPTH}) exceeded"),
                );
            }
            return false;
        }
        self.depth += 1;
        true
    }

    pub(crate) fn parse_format_hints(mut self) -> Result<Vec<FormatHint>, Vec<Diagnostic>> {
        self.format_hints = Some(Vec::new());
        self.program();
        if self.diagnostics.is_empty() {
            Ok(self.format_hints.unwrap_or_default())
        } else {
            Err(self.diagnostics)
        }
    }

    fn format_hint(&mut self, hint: FormatHint) {
        if let Some(hints) = &mut self.format_hints {
            hints.push(hint);
        }
    }

    fn site(&mut self, source: Span) -> ExprSite {
        let id = ExprId(self.next_expr);
        self.next_expr += 1;
        ExprSite { id, source }
    }

    fn is_type_gt(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Gt | TokenKind::Shr | TokenKind::Ge | TokenKind::ShrEq
        )
    }

    fn consume_type_lt(&mut self) {
        let open = self.advance();
        self.format_hint(FormatHint::GenericAngle(open.span.offset));
    }

    fn consume_type_gt(&mut self) -> Option<Span> {
        self.format_hint(FormatHint::GenericAngle(self.peek().span.offset));
        match self.peek().kind {
            TokenKind::Gt => Some(self.advance().span),
            TokenKind::Shr | TokenKind::Ge | TokenKind::ShrEq => {
                let tok = self.advance();
                let sp = tok.span;
                let kind = match tok.kind {
                    TokenKind::Shr => TokenKind::Gt,
                    TokenKind::ShrEq => TokenKind::Ge,
                    _ => TokenKind::Eq,
                };
                self.pending_gt = Some(Token {
                    kind,
                    span: Span::new(sp.line, sp.col + 1, sp.offset + 1, sp.len - 1),
                });
                Some(Span::new(sp.line, sp.col, sp.offset, 1))
            }
            _ => {
                let found = self.peek().clone();
                self.error(
                    "E100",
                    found.span,
                    format!("expected `>`, found {:?}", found.kind),
                );
                None
            }
        }
    }

    pub fn parse_program(mut self) -> (Program, Vec<Diagnostic>) {
        let program = self.program();
        (program, self.diagnostics)
    }

    // Keep full declaration extents separate from the name spans used by
    // diagnostics and navigation. Only an editor snapshot needs both.
    fn declaration(&mut self, first: usize, name: Span) {
        let Some(sites) = &mut self.sites else { return };
        let start = self.tokens[first].span;
        if let Some(last) = self.tokens[first..self.pos]
            .iter()
            .rev()
            .find(|t| !matches!(t.kind, TokenKind::Newline))
        {
            let len = last.span.offset + last.span.len - start.offset;
            sites
                .declarations
                .insert(name.offset, Span { len, ..start });
        }
    }

    fn index_tokens(&mut self) {
        if let Some(sites) = &mut self.sites {
            sites.tokens.extend(
                self.tokens
                    .iter()
                    .filter(|t| !matches!(t.kind, TokenKind::Newline | TokenKind::Eof))
                    .map(|t| t.span),
            );
        }
    }

    pub(crate) fn program(&mut self) -> Program {
        self.index_tokens();
        let mut items = Vec::new();
        self.skip_newlines();
        while !self.is_eof() {
            let before = self.pos;
            if let Some(item) = self.parse_item() {
                if self.sites.is_some() {
                    let name = match &item {
                        Item::Fn(f) => f.name_span,
                        Item::ExternFn(f) => f.span,
                        Item::Type(t) => t.span,
                        Item::Enum(e) => e.span,
                        Item::Trait(t) => t.span,
                        Item::Const(c) => c.span,
                        Item::Test(t) => t.span,
                        Item::Use(u) => u.span,
                    };
                    self.declaration(before, name);
                }
                items.push(item);
            } else {
                self.recover_to_next_line();
                if self.pos == before {
                    self.advance();
                }
            }
            self.skip_newlines();
        }
        if let Some(sites) = &mut self.sites {
            // Interpolation sub-parsers append their own absolute token spans.
            sites.tokens.sort_unstable_by_key(|span| span.offset);
        }
        Program { items }
    }

    fn parse_single_expr(&mut self) -> Option<Expr> {
        self.index_tokens();
        self.skip_newlines();
        let expr = self.parse_expr(true);
        self.skip_newlines();
        if !self.is_eof() {
            let span = self.peek().span;
            self.error("E112", span, "unexpected trailing tokens in expression");
        }
        expr
    }

    fn is_eof(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Eof)
    }

    fn peek(&self) -> &Token {
        self.pending_gt
            .as_ref()
            .unwrap_or_else(|| &self.tokens[self.pos.min(self.tokens.len() - 1)])
    }

    fn peek_at(&self, delta: usize) -> &Token {
        let idx = (self.pos + delta).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    fn advance(&mut self) -> Token {
        if let Some(t) = self.pending_gt.take() {
            return t;
        }
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek().kind, TokenKind::Newline) {
            self.advance();
        }
    }

    fn error(&mut self, code: &str, span: Span, msg: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(code, self.file, span, msg));
    }

    fn error_hint(
        &mut self,
        code: &str,
        span: Span,
        msg: impl Into<String>,
        hint: impl Into<String>,
    ) {
        self.diagnostics
            .push(Diagnostic::error(code, self.file, span, msg).with_hint(hint));
    }

    fn check_disallowed_rustism(&mut self) -> bool {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Semicolon => {
                self.advance();
                self.error_hint(
                    "E101",
                    tok.span,
                    "semicolons are not used in minst",
                    "remove `;`; minst uses newlines to end statements",
                );
                true
            }
            TokenKind::ColonColon => {
                self.advance();
                self.error_hint(
                    "E102",
                    tok.span,
                    "`::` is not used in minst",
                    "use `.` instead of `::` for paths, enum variants, and static methods",
                );
                true
            }
            TokenKind::Hash => {
                self.advance();
                self.error_hint(
                    "E104",
                    tok.span,
                    "attributes (`#[...]`) and macros are not used in minst",
                    "remove `#[...]`; Debug, Clone, and PartialEq are automatic on all types",
                );
                // Skip balanced [...] if present
                if matches!(self.peek().kind, TokenKind::Bang) {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::LBracket) {
                    self.advance();
                    let mut depth = 1usize;
                    while !self.is_eof() && depth > 0 {
                        match self.advance().kind {
                            TokenKind::LBracket => depth += 1,
                            TokenKind::RBracket => depth -= 1,
                            _ => {}
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn expect(&mut self, expected: TokenKind, what: &str) -> Option<Token> {
        if self.peek().kind == expected {
            Some(self.advance())
        } else {
            if self.check_disallowed_rustism() && self.peek().kind == expected {
                return Some(self.advance());
            }
            let tok = self.peek().clone();
            self.error(
                "E113",
                tok.span,
                format!("expected {}, found {:?}", what, tok.kind),
            );
            None
        }
    }

    fn expect_ident(&mut self, what: &str) -> Option<(String, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Ident(name) => {
                self.advance();
                Some((name, tok.span))
            }
            _ => {
                self.error(
                    "E113",
                    tok.span,
                    format!("expected {}, found {:?}", what, tok.kind),
                );
                None
            }
        }
    }

    fn expect_stmt_end(&mut self) {
        match self.peek().kind {
            TokenKind::Newline => {
                self.skip_newlines();
            }
            TokenKind::RBrace | TokenKind::Eof => {}
            TokenKind::Semicolon => {
                self.check_disallowed_rustism();
                self.skip_newlines();
            }
            _ => {
                let span = self.peek().span;
                self.error_hint(
                    "E114",
                    span,
                    format!(
                        "expected newline after statement, found {:?}",
                        self.peek().kind
                    ),
                    "put each statement on its own line",
                );
                self.recover_to_next_line();
            }
        }
    }

    fn recover_to_next_line(&mut self) {
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::Newline | TokenKind::RBrace)
        {
            self.advance();
        }
        if matches!(self.peek().kind, TokenKind::Newline) {
            self.advance();
        }
    }

    fn parse_item(&mut self) -> Option<Item> {
        if self.check_disallowed_rustism() {
            return None;
        }
        let is_pub = if matches!(self.peek().kind, TokenKind::Pub) {
            self.advance();
            true
        } else {
            false
        };

        match self.peek().kind.clone() {
            TokenKind::Ident(ref s) if s == "const" => {
                self.advance();
                let (name, span) = self.expect_ident("constant name")?;
                self.expect(TokenKind::Colon, "`:` and an explicit constant type")?;
                let ty = self.parse_type_expr()?;
                self.expect(TokenKind::Eq, "`=`")?;
                self.skip_newlines();
                let init = self.parse_expr(true)?;
                let value = match crate::constant::fold(&ty, &init) {
                    Ok(value) => value,
                    Err(message) => {
                        self.error("E223", init.span(), message);
                        return None;
                    }
                };
                self.expect_stmt_end();
                Some(Item::Const(ConstDecl {
                    is_pub,
                    name,
                    span,
                    ty,
                    value,
                }))
            }
            TokenKind::Fn => self.parse_fn(is_pub, false, true).map(Item::Fn),
            TokenKind::Extern => self.parse_extern_fn(is_pub).map(Item::ExternFn),
            TokenKind::Type => self.parse_type_decl(is_pub).map(Item::Type),
            TokenKind::Enum => self.parse_enum_decl(is_pub).map(Item::Enum),
            TokenKind::Trait => self.parse_trait_decl(is_pub).map(Item::Trait),
            TokenKind::Use => self.parse_use_decl().map(Item::Use),
            TokenKind::Ident(ref s) if s == "test" => self.parse_test_decl(is_pub).map(Item::Test),
            TokenKind::Ident(ref s) if s == "struct" || s == "impl" => {
                let span = self.peek().span;
                self.error_hint(
                    "E110",
                    span,
                    format!("`{}` is not a keyword in minst", s),
                    "use `type Name { fields and methods }` instead of separate `struct` / `impl` blocks",
                );
                self.advance();
                None
            }
            _ => {
                let span = self.peek().span;
                self.error(
                    "E115",
                    span,
                    format!(
                        "expected top-level item (`const`, `fn`, `extern fn`, `type`, `enum`, `trait`, `use`, `test`), found {:?}",
                        self.peek().kind
                    ),
                );
                None
            }
        }
    }

    fn parse_test_decl(&mut self, is_pub: bool) -> Option<TestDecl> {
        let start = self.advance().span; // contextual `test`
        if is_pub {
            self.error_hint(
                "E115",
                start,
                "`test` blocks cannot be marked `pub`",
                "remove `pub` before `test`",
            );
        }
        let name_span = self.peek().span;
        let name = match self.peek().kind.clone() {
            TokenKind::Str(parts) => {
                let tok_span = self.advance().span;
                let mut plain = String::new();
                for p in parts {
                    match p {
                        RawStrPart::Literal(s) => plain.push_str(&s),
                        RawStrPart::ExprSource { .. } => {
                            self.error(
                                "E115",
                                tok_span,
                                "test names must be plain string literals without `{...}` interpolation",
                            );
                            return None;
                        }
                    }
                }
                plain
            }
            other => {
                let sp = self.peek().span;
                self.error(
                    "E115",
                    sp,
                    format!(
                        "expected string literal test name after `test`, found {:?}",
                        other
                    ),
                );
                return None;
            }
        };
        let params = if matches!(self.peek().kind, TokenKind::LParen) {
            let (_, params) = self.parse_parameters(false)?;
            if params.is_empty() {
                self.error_hint(
                    "E115",
                    name_span,
                    "empty test parameter list",
                    "omit `()` for an ordinary test",
                );
            }
            params
        } else {
            Vec::new()
        };
        let ret_ty = if matches!(self.peek().kind, TokenKind::Arrow) {
            self.advance();
            self.skip_newlines();
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        let body = self.parameter_block(&params)?;
        Some(TestDecl {
            name,
            params,
            ret_ty,
            body,
            span: name_span,
        })
    }

    fn parse_use_decl(&mut self) -> Option<UseDecl> {
        let start = self.advance().span; // use
        let mut path = Vec::new();
        let (first, _) = self.expect_ident("module path")?;
        path.push(first);
        while matches!(self.peek().kind, TokenKind::Dot | TokenKind::ColonColon) {
            if matches!(self.peek().kind, TokenKind::ColonColon) {
                self.check_disallowed_rustism();
            } else {
                self.advance();
            }
            if matches!(self.peek().kind, TokenKind::Star) {
                let star_span = self.advance().span;
                self.error_hint(
                    "E116",
                    star_span,
                    "wildcard imports (`*`) are not supported in minst",
                    format!(
                        "import the module namespace (`use {}`) and call `{}.fn(...)`",
                        path.join("."),
                        path.last().map(String::as_str).unwrap_or("mod")
                    ),
                );
                self.expect_stmt_end();
                return None;
            }
            let (seg, _) = self.expect_ident("path segment")?;
            path.push(seg);
        }
        if path.len() == 2
            && path[0] == "std"
            && let Some(sites) = &mut self.sites
        {
            sites
                .std_names
                .insert(start.offset, self.tokens[self.pos - 1].span);
        }
        let alias = if matches!(self.peek().kind, TokenKind::As) {
            self.advance();
            let (a, _) = self.expect_ident("module alias after `as`")?;
            Some(a)
        } else {
            None
        };
        self.expect_stmt_end();
        Some(UseDecl {
            path,
            alias,
            span: start,
        })
    }

    // ABI spelling is only meaningful at the external boundary. All ordinary
    // type checking and editor signatures see the corresponding Minst value.
    fn parse_external_type(&mut self) -> Option<(TypeExpr, ExternalAbi)> {
        let mut ty = self.parse_type_expr()?;
        if let TypeExpr::Named { name, args, .. } = &mut ty {
            if name == "ptr" && args.is_empty() {
                *name = "usize".into();
                return Some((ty, ExternalAbi::Pointer));
            }
            if name == "vector" && args.len() == 1 {
                return Some((args.remove(0), ExternalAbi::Vector));
            }
        }
        Some((ty, ExternalAbi::Value))
    }

    fn parse_extern_fn(&mut self, is_pub: bool) -> Option<ExternFnDecl> {
        self.advance(); // extern
        self.expect(TokenKind::Fn, "`fn` after `extern`")?;
        let (name, span) = self.expect_ident("extern function name")?;
        self.expect(TokenKind::LParen, "`(`")?;
        self.skip_newlines();
        let mut params = Vec::new();
        let mut param_abi = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RParen) {
            let pspan = self.peek().span;
            let mode = match self.peek().kind {
                TokenKind::Mut => {
                    self.advance();
                    ParamMode::Mut
                }
                TokenKind::Take => {
                    self.advance();
                    ParamMode::Take
                }
                _ => ParamMode::ReadOnly,
            };
            let (pname, _) = self.expect_ident("parameter name")?;
            self.expect(TokenKind::Colon, "`:`")?;
            let (ty, abi) = self.parse_external_type()?;
            param_abi.push(abi);
            params.push(Param {
                mode,
                name: pname,
                ty,
                span: pspan,
            });
            self.skip_newlines();
            if matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.expect(TokenKind::RParen, "`)`")?;
        let (ret_ty, result_abi) = if matches!(self.peek().kind, TokenKind::Arrow) {
            self.advance();
            let (ty, abi) = self.parse_external_type()?;
            (Some(ty), abi)
        } else {
            (None, ExternalAbi::Value)
        };
        let target = if matches!(self.peek().kind, TokenKind::Eq) {
            self.advance();
            self.skip_newlines();
            let token = self.peek().clone();
            match &token.kind {
                TokenKind::Ident(mode) if mode == "indirect" => {
                    self.advance();
                    ExternalTarget::Indirect
                }
                TokenKind::Str(parts) if matches!(parts.as_slice(), [RawStrPart::Literal(_)]) => {
                    let RawStrPart::Literal(symbol) = &parts[0] else {
                        unreachable!()
                    };
                    self.advance();
                    ExternalTarget::Symbol(symbol.clone())
                }
                _ => {
                    self.error(
                        "E100",
                        token.span,
                        "expected a plain external symbol string or `indirect`",
                    );
                    return None;
                }
            }
        } else {
            ExternalTarget::Direct
        };
        self.expect_stmt_end();
        Some(ExternFnDecl {
            is_pub,
            name,
            param_abi,
            result_abi,
            target,
            params,
            ret_ty,
            span,
        })
    }

    fn parse_generic_params(&mut self) -> Vec<GenericParam> {
        let mut params = Vec::new();
        if !matches!(self.peek().kind, TokenKind::Lt) {
            return params;
        }
        self.consume_type_lt();
        self.skip_newlines();
        while !self.is_eof() && !self.is_type_gt() {
            let Some((name, span)) = self.expect_ident("generic parameter name") else {
                break;
            };
            let mut bounds = Vec::new();
            if matches!(self.peek().kind, TokenKind::Colon) {
                self.advance();
                let Some((b, _)) = self.expect_ident("trait bound") else {
                    break;
                };
                bounds.push(b);
                while matches!(self.peek().kind, TokenKind::Plus) {
                    self.advance();
                    let Some((b, _)) = self.expect_ident("trait bound") else {
                        break;
                    };
                    bounds.push(b);
                }
            }
            params.push(GenericParam { name, bounds, span });
            self.skip_newlines();
            if !self.is_type_gt() && matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.consume_type_gt();
        params
    }

    fn parse_parameters(&mut self, allow_receiver: bool) -> Option<(Receiver, Vec<Param>)> {
        self.expect(TokenKind::LParen, "`(`")?;
        self.skip_newlines();

        let mut receiver = Receiver::None;
        let mut params = Vec::new();

        if !matches!(self.peek().kind, TokenKind::RParen) {
            let rspan = self.peek().span;
            receiver = match self.peek().kind {
                TokenKind::SelfKw => Receiver::ReadOnly(rspan),
                TokenKind::Mut | TokenKind::Take
                    if matches!(self.peek_at(1).kind, TokenKind::SelfKw) =>
                {
                    let take = matches!(self.peek().kind, TokenKind::Take);
                    self.advance();
                    if take {
                        Receiver::Take(rspan)
                    } else {
                        Receiver::Mut(rspan)
                    }
                }
                _ => Receiver::None,
            };
            if receiver != Receiver::None {
                self.advance();
                if !allow_receiver {
                    self.error(
                        "E116",
                        rspan,
                        "`self` receiver is only allowed on methods inside `type` or `trait`",
                    );
                }
                self.skip_newlines();
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                    self.skip_newlines();
                }
            }

            while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RParen) {
                let mode = match self.peek().kind {
                    TokenKind::Mut => {
                        self.advance();
                        ParamMode::Mut
                    }
                    TokenKind::Take => {
                        self.advance();
                        ParamMode::Take
                    }
                    _ => ParamMode::ReadOnly,
                };
                let (pname, pstart) = self.expect_ident("parameter name")?;
                self.expect(TokenKind::Colon, "`:`")?;
                let ty = self.parse_type_expr()?;
                params.push(Param {
                    mode,
                    name: pname,
                    ty,
                    span: pstart,
                });
                self.skip_newlines();
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                    self.skip_newlines();
                } else {
                    break;
                }
            }
        }
        self.expect(TokenKind::RParen, "`)`")?;

        Some((receiver, params))
    }

    fn parse_fn(
        &mut self,
        is_pub: bool,
        allow_receiver: bool,
        require_body: bool,
    ) -> Option<FnDecl> {
        let start = self.expect(TokenKind::Fn, "`fn`")?.span;
        let (name, name_span) = self.expect_ident("function name")?;
        let generic_params = self.parse_generic_params();
        let (receiver, params) = self.parse_parameters(allow_receiver)?;

        let ret_ty = if matches!(self.peek().kind, TokenKind::Arrow) {
            self.advance();
            self.skip_newlines();
            Some(self.parse_type_expr()?)
        } else {
            None
        };

        if matches!(self.peek().kind, TokenKind::Ident(ref s) if s == "where") {
            let span = self.peek().span;
            self.error_hint(
                "E117",
                span,
                "`where` clauses are not used in minst",
                "put bounds inline in generic parameters: `fn foo<T: Ord>(...)`",
            );
            return None;
        }

        let body = if require_body || matches!(self.peek().kind, TokenKind::LBrace) {
            Some(self.with_generics(&generic_params, |p| p.parameter_block(&params))?)
        } else {
            self.expect_stmt_end();
            None
        };

        Some(FnDecl {
            name_span,
            is_pub,
            name,
            generic_params,
            receiver,
            params,
            ret_ty,
            body,
            span: start,
        })
    }

    fn parse_type_decl(&mut self, is_pub: bool) -> Option<TypeDecl> {
        self.expect(TokenKind::Type, "`type`")?;
        let (name, span) = self.expect_ident("type name")?;
        let generic_params = self.parse_generic_params();

        let mut traits = Vec::new();
        if matches!(self.peek().kind, TokenKind::Colon) {
            let colon = self.advance();
            self.format_hint(FormatHint::TraitColon(colon.span.offset));
            let (t, _) = self.expect_ident("trait name")?;
            traits.push(t);
            while matches!(self.peek().kind, TokenKind::Plus | TokenKind::Comma) {
                self.advance();
                let (t, _) = self.expect_ident("trait name")?;
                traits.push(t);
            }
        }

        self.expect(TokenKind::LBrace, "`{`")?;
        self.skip_newlines();

        let mut fields = Vec::new();
        let mut methods = Vec::new();

        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBrace) {
            let before = self.pos;
            if self.check_disallowed_rustism() {
                self.skip_newlines();
                continue;
            }
            let member_pub = if matches!(self.peek().kind, TokenKind::Pub) {
                self.advance();
                true
            } else {
                false
            };
            if matches!(self.peek().kind, TokenKind::Fn) {
                if let Some(m) =
                    self.with_generics(&generic_params, |p| p.parse_fn(member_pub, true, true))
                {
                    self.declaration(before, m.name_span);
                    methods.push(m);
                } else {
                    self.recover_to_next_line();
                }
            } else {
                let fspan = self.peek().span;
                if let Some((fname, _)) = self.expect_ident("field name or `fn`") {
                    if self.expect(TokenKind::Colon, "`:`").is_some()
                        && let Some(ty) = self.parse_type_expr()
                    {
                        self.declaration(before, fspan);
                        fields.push(FieldDecl {
                            is_pub: member_pub,
                            name: fname,
                            ty,
                            span: fspan,
                        });
                        if matches!(self.peek().kind, TokenKind::Comma) {
                            self.advance();
                        }
                    }
                } else {
                    self.recover_to_next_line();
                }
            }
            if self.pos == before {
                self.advance();
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::RBrace, "`}`")?;

        Some(TypeDecl {
            is_pub,
            name,
            generic_params,
            traits,
            fields,
            methods,
            span,
        })
    }

    fn parse_enum_decl(&mut self, is_pub: bool) -> Option<EnumDecl> {
        self.expect(TokenKind::Enum, "`enum`")?;
        let (name, span) = self.expect_ident("enum name")?;
        let generic_params = self.parse_generic_params();
        self.expect(TokenKind::LBrace, "`{`")?;
        self.skip_newlines();

        let mut variants = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBrace) {
            let before = self.pos;
            if self.check_disallowed_rustism() {
                self.skip_newlines();
                continue;
            }
            let Some((vname, vspan)) = self.expect_ident("enum variant name") else {
                self.recover_to_next_line();
                if self.pos == before {
                    self.advance();
                }
                self.skip_newlines();
                continue;
            };
            let mut fields = Vec::new();
            if matches!(self.peek().kind, TokenKind::LParen) {
                self.advance();
                self.skip_newlines();
                while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RParen) {
                    let ty = self.parse_type_expr()?;
                    fields.push(ty);
                    self.skip_newlines();
                    if matches!(self.peek().kind, TokenKind::Comma) {
                        self.advance();
                        self.skip_newlines();
                    } else {
                        break;
                    }
                }
                self.expect(TokenKind::RParen, "`)`")?;
            }
            self.declaration(before, vspan);
            variants.push(EnumVariant {
                name: vname,
                fields,
                span: vspan,
            });
            if matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
            }
            if self.pos == before {
                self.advance();
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::RBrace, "`}`")?;

        Some(EnumDecl {
            is_pub,
            name,
            generic_params,
            variants,
            span,
        })
    }

    fn parse_trait_decl(&mut self, is_pub: bool) -> Option<TraitDecl> {
        self.expect(TokenKind::Trait, "`trait`")?;
        let (name, span) = self.expect_ident("trait name")?;
        let generic_params = self.parse_generic_params();
        self.expect(TokenKind::LBrace, "`{`")?;
        self.skip_newlines();

        let mut methods = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBrace) {
            let before = self.pos;
            if self.check_disallowed_rustism() {
                self.skip_newlines();
                continue;
            }
            if let Some(m) = self.parse_fn(false, true, false) {
                self.declaration(before, m.name_span);
                methods.push(m);
            } else {
                self.recover_to_next_line();
            }
            if self.pos == before {
                self.advance();
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::RBrace, "`}`")?;

        Some(TraitDecl {
            is_pub,
            name,
            generic_params,
            methods,
            span,
        })
    }

    fn parse_type_expr(&mut self) -> Option<TypeExpr> {
        let start = self.peek().span;
        if !self.push_depth(start) {
            return None;
        }
        let result = self.parse_type_expr_inner(start);
        self.depth -= 1;
        result
    }

    fn parse_type_expr_inner(&mut self, start: Span) -> Option<TypeExpr> {
        let mut ty = match self.peek().kind.clone() {
            TokenKind::LBracket => {
                self.advance();
                self.skip_newlines();
                let inner = self.parse_type_expr()?;
                self.skip_newlines();
                self.expect(TokenKind::RBracket, "`]`")?;
                TypeExpr::List(Box::new(inner), start)
            }
            TokenKind::LParen => {
                self.advance();
                self.expect(TokenKind::RParen, "`)`")?;
                TypeExpr::Unit(start)
            }
            TokenKind::Ident(mut name) => {
                self.advance();
                if matches!(self.peek().kind, TokenKind::Dot) {
                    self.advance();
                    let (tname, _) = self.expect_ident("type name after `.`")?;
                    name = format!("{}.{}", name, tname);
                }
                let mut args = Vec::new();
                if matches!(self.peek().kind, TokenKind::Lt) {
                    self.consume_type_lt();
                    self.skip_newlines();
                    while !self.is_eof() && !self.is_type_gt() {
                        args.push(self.parse_type_expr()?);
                        self.skip_newlines();
                        if !self.is_type_gt() && matches!(self.peek().kind, TokenKind::Comma) {
                            self.advance();
                            self.skip_newlines();
                        } else {
                            break;
                        }
                    }
                    self.consume_type_gt()?;
                }
                TypeExpr::Named {
                    name,
                    args,
                    span: start,
                }
            }
            _ => {
                self.error(
                    "E118",
                    start,
                    format!("expected type, found {:?}", self.peek().kind),
                );
                return None;
            }
        };

        while matches!(self.peek().kind, TokenKind::Question | TokenKind::Coalesce) {
            let tok = self.advance();
            let qspan = tok.span;
            if matches!(tok.kind, TokenKind::Coalesce) {
                self.format_hint(FormatHint::NestedOptional(qspan.offset));
                ty = TypeExpr::Optional(Box::new(ty), qspan);
            }
            ty = TypeExpr::Optional(Box::new(ty), qspan);
        }
        Some(ty)
    }

    fn parse_block(&mut self) -> Option<Block> {
        self.with_values(Self::parse_block_body)
    }

    fn parse_block_body(&mut self) -> Option<Block> {
        let start = self.expect(TokenKind::LBrace, "`{`")?.span;
        if !self.push_depth(start) {
            return None;
        }
        let result = self.parse_block_body_inner(start);
        self.depth -= 1;
        result
    }

    fn parse_block_body_inner(&mut self, start: Span) -> Option<Block> {
        self.skip_newlines();
        let mut stmts = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBrace) {
            let before = self.pos;
            if let Some(stmt) = self.parse_stmt() {
                match &stmt {
                    Stmt::Let { name, .. } => self.bind_value(name),
                    Stmt::LetElse { pattern, .. } => self.bind_pattern_values(pattern),
                    _ => {}
                }
                stmts.push(stmt);
            } else {
                self.recover_to_next_line();
                if self.pos == before {
                    self.advance();
                }
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        Some(Block { stmts, span: start })
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        if self.check_disallowed_rustism() {
            return None;
        }
        match self.peek().kind {
            TokenKind::Let | TokenKind::Var => self.parse_let_stmt(),
            TokenKind::Return | TokenKind::Break | TokenKind::Continue | TokenKind::Assert => {
                let stmt = self.parse_short_statement()?;
                self.expect_stmt_end();
                Some(stmt)
            }
            TokenKind::If => self.parse_if_stmt(),
            TokenKind::While => self.parse_while_stmt(),
            TokenKind::Loop => self.parse_loop_stmt(),
            TokenKind::For => self.parse_for_stmt(),
            TokenKind::Match => self.parse_match_stmt(),
            _ => {
                let expr = self.parse_expr(true)?;
                let span = expr.span();
                let assign_op = match self.peek().kind {
                    TokenKind::Eq => Some(AssignOp::Assign),
                    TokenKind::PlusEq => Some(AssignOp::AddAssign),
                    TokenKind::MinusEq => Some(AssignOp::SubAssign),
                    TokenKind::StarEq => Some(AssignOp::MulAssign),
                    TokenKind::SlashEq => Some(AssignOp::DivAssign),
                    TokenKind::AmpEq => Some(AssignOp::BitAndAssign),
                    TokenKind::PipeEq => Some(AssignOp::BitOrAssign),
                    TokenKind::CaretEq => Some(AssignOp::BitXorAssign),
                    TokenKind::ShlEq => Some(AssignOp::ShlAssign),
                    TokenKind::ShrEq => Some(AssignOp::ShrAssign),
                    _ => None,
                };
                if let Some(op) = assign_op {
                    self.advance();
                    self.skip_newlines();
                    let value = self.parse_expr(true)?;
                    self.expect_stmt_end();
                    Some(Stmt::Assign {
                        target: expr,
                        op,
                        value,
                        span,
                    })
                } else {
                    self.expect_stmt_end();
                    Some(Stmt::Expr(expr, span))
                }
            }
        }
    }

    fn parse_let_stmt(&mut self) -> Option<Stmt> {
        let start_tok = self.advance();
        let mutable = matches!(start_tok.kind, TokenKind::Var);
        if !mutable && matches!(self.peek().kind, TokenKind::Mut) {
            let mspan = self.advance().span;
            self.error_hint(
                "E111",
                mspan,
                "`let mut` is not used in minst",
                "use `var name = ...` for mutable variables",
            );
            return None;
        }
        if !mutable
            && (matches!(
                self.peek().kind,
                TokenKind::SomeKw | TokenKind::NoneKw | TokenKind::OkKw | TokenKind::ErrKw
            ) || matches!(self.peek().kind, TokenKind::Ident(_))
                && matches!(self.peek_at(1).kind, TokenKind::Dot))
        {
            let pattern = self.parse_pattern()?;
            self.expect(TokenKind::Eq, "`=`")?;
            self.skip_newlines();
            let value = self.parse_expr(true)?;
            self.skip_newlines();
            self.expect(TokenKind::Else, "`else` after a refutable pattern")?;
            let otherwise = self.parse_block()?;
            return Some(Stmt::LetElse {
                pattern,
                value,
                otherwise,
                span: start_tok.span,
            });
        }
        let (name, name_span) = self.expect_ident("variable name")?;
        let ty = if matches!(self.peek().kind, TokenKind::Colon) {
            self.advance();
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        self.expect(TokenKind::Eq, "`=`")?;
        self.skip_newlines();
        let value = self.parse_expr(true)?;
        self.expect_stmt_end();
        Some(Stmt::Let {
            name_span,
            mutable,
            name,
            ty,
            value,
            span: start_tok.span,
        })
    }

    // The caller owns the terminator: ordinary statements require a newline,
    // but a short match arm may be followed by a comma.
    fn parse_short_statement(&mut self) -> Option<Stmt> {
        let tok = self.advance();
        let span = tok.span;
        Some(match tok.kind {
            TokenKind::Break => Stmt::Break(span),
            TokenKind::Continue => Stmt::Continue(span),
            TokenKind::Assert => Stmt::Assert {
                cond: self.parse_expr(true)?,
                span,
            },
            TokenKind::Return => {
                let value = if matches!(
                    self.peek().kind,
                    TokenKind::Newline
                        | TokenKind::RBrace
                        | TokenKind::Eof
                        | TokenKind::Semicolon
                        | TokenKind::Comma
                ) {
                    None
                } else {
                    Some(self.parse_expr(true)?)
                };
                Stmt::Return { value, span }
            }
            _ => unreachable!("short statement keyword"),
        })
    }

    fn parse_if_stmt(&mut self) -> Option<Stmt> {
        let start = self.advance().span; // if
        if !self.push_depth(start) {
            return None;
        }
        let result = self.parse_if_stmt_inner(start);
        self.depth -= 1;
        result
    }

    fn parse_if_stmt_inner(&mut self, start: Span) -> Option<Stmt> {
        if matches!(self.peek().kind, TokenKind::Let) {
            let lspan = self.peek().span;
            self.error_hint(
                "E119",
                lspan,
                "`if let` is not used in minst",
                "use `match expr { some(x) => ..., none => ... }` as the single pattern-matching form",
            );
            return None;
        }
        let cond = self.parse_expr(false)?;
        let then_block = self.parse_block()?;
        let checkpoint = self.pos;
        self.skip_newlines();
        if !matches!(self.peek().kind, TokenKind::Else) {
            self.pos = checkpoint;
        }
        let else_branch = if matches!(self.peek().kind, TokenKind::Else) {
            self.advance();
            if matches!(self.peek().kind, TokenKind::If) {
                Some(ElseBranch::If(Box::new(self.parse_if_stmt()?)))
            } else {
                Some(ElseBranch::Block(self.parse_block()?))
            }
        } else {
            None
        };
        Some(Stmt::If {
            cond,
            then_block,
            else_branch,
            span: start,
        })
    }

    fn parse_while_stmt(&mut self) -> Option<Stmt> {
        let start = self.advance().span; // while
        if matches!(self.peek().kind, TokenKind::Let) {
            let lspan = self.peek().span;
            self.error_hint(
                "E119",
                lspan,
                "`while let` is not used in minst",
                "use `loop { match ... }` instead",
            );
            return None;
        }
        let cond = self.parse_expr(false)?;
        let body = self.parse_block()?;
        Some(Stmt::While {
            cond,
            body,
            span: start,
        })
    }

    fn parse_loop_stmt(&mut self) -> Option<Stmt> {
        let start = self.advance().span;
        let body = self.parse_block()?;
        Some(Stmt::Loop { body, span: start })
    }

    fn parse_for_stmt(&mut self) -> Option<Stmt> {
        let start = self.advance().span; // for
        let (first, first_span) = self.expect_ident("loop variable")?;
        let (key, key_span, (var, var_span)) = if matches!(self.peek().kind, TokenKind::Comma) {
            self.advance();
            (
                Some(first),
                Some(first_span),
                self.expect_ident("value variable")?,
            )
        } else {
            (None, None, (first, first_span))
        };
        self.expect(TokenKind::In, "`in`")?;
        let iter = self.parse_expr(false)?;
        let body = self.with_values(|p| {
            if let Some(key) = &key {
                p.bind_value(key);
            }
            p.bind_value(&var);
            p.parse_block_body()
        })?;
        Some(Stmt::For {
            key_span,
            var_span,
            key,
            var,
            iter,
            body,
            span: start,
        })
    }

    fn parse_match_stmt(&mut self) -> Option<Stmt> {
        let start = self.advance().span; // match
        let expr = self.parse_expr(false)?;
        let arms = self.parse_match_arms()?;
        if let Some(sites) = &mut self.sites {
            sites
                .match_closes
                .insert(start.offset, self.tokens[self.pos - 1].span.offset);
        }
        Some(Stmt::Match {
            expr,
            arms,
            span: start,
        })
    }

    fn parse_match_arms(&mut self) -> Option<Vec<MatchArm>> {
        self.expect(TokenKind::LBrace, "`{`")?;
        self.skip_newlines();
        let mut arms = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBrace) {
            let arm_start = self.peek().span;
            let pattern = self.parse_pattern()?;
            self.expect(TokenKind::FatArrow, "`=>`")?;
            self.skip_newlines();
            let body = self.with_values(|p| {
                p.bind_pattern_values(&pattern);
                Some(if matches!(p.peek().kind, TokenKind::LBrace) {
                    MatchBody::Block(p.parse_block()?)
                } else if matches!(
                    p.peek().kind,
                    TokenKind::Assert | TokenKind::Return | TokenKind::Break | TokenKind::Continue
                ) {
                    let bspan = p.peek().span;
                    let stmt = p.parse_short_statement()?;
                    MatchBody::Block(Block {
                        stmts: vec![stmt],
                        span: bspan,
                    })
                } else {
                    MatchBody::Expr(p.parse_expr(true)?)
                })
            })?;
            arms.push(MatchArm {
                pattern,
                body,
                span: arm_start,
            });
            if matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
            } else if !matches!(
                self.peek().kind,
                TokenKind::RBrace | TokenKind::Newline | TokenKind::Eof
            ) {
                self.error_hint(
                    "E114",
                    self.peek().span,
                    "expected a comma or newline between match arms",
                    "insert `,` or move the next pattern to a new line",
                );
                return None;
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        Some(arms)
    }

    fn parse_pattern(&mut self) -> Option<Pattern> {
        let span = self.peek().span;
        if !self.push_depth(span) {
            return None;
        }
        let result = self.parse_pattern_inner();
        self.depth -= 1;
        result
    }

    fn parse_pattern_inner(&mut self) -> Option<Pattern> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::NoneKw => {
                self.advance();
                Some(Pattern::NonePat(tok.span))
            }
            TokenKind::SomeKw | TokenKind::OkKw | TokenKind::ErrKw => {
                self.parse_wrapper_pattern(tok)
            }
            TokenKind::True => {
                self.advance();
                Some(Pattern::Bool(true, tok.span))
            }
            TokenKind::False => {
                self.advance();
                Some(Pattern::Bool(false, tok.span))
            }
            TokenKind::Int(v) => {
                self.advance();
                Some(Pattern::Int(v, tok.span))
            }
            TokenKind::Minus | TokenKind::Char(_) | TokenKind::Str(_) | TokenKind::Ident(_) => {
                self.parse_complex_pattern(tok)
            }
            _ => {
                self.error(
                    "E120",
                    tok.span,
                    format!("expected pattern, found {:?}", tok.kind),
                );
                None
            }
        }
    }

    #[inline(never)]
    fn parse_wrapper_pattern(&mut self, tok: Token) -> Option<Pattern> {
        self.advance();
        self.expect(TokenKind::LParen, "`(`")?;
        let inner = self.parse_pattern()?;
        self.expect(TokenKind::RParen, "`)`")?;
        Some(match tok.kind {
            TokenKind::SomeKw => Pattern::SomePat(Box::new(inner), tok.span),
            TokenKind::OkKw => Pattern::OkPat(Box::new(inner), tok.span),
            TokenKind::ErrKw => Pattern::ErrPat(Box::new(inner), tok.span),
            _ => unreachable!(),
        })
    }

    #[inline(never)]
    fn parse_complex_pattern(&mut self, tok: Token) -> Option<Pattern> {
        match tok.kind {
            TokenKind::Minus => {
                self.advance();
                if let TokenKind::Int(mut v) = self.peek().kind.clone() {
                    let end = self.advance().span;
                    // The lexer already canonicalized the unsigned magnitude.
                    // Keep the pattern key identical for every spelling of zero.
                    if v != "0" {
                        v.insert(0, '-');
                    }
                    let len = end.offset + end.len - tok.span.offset;
                    Some(Pattern::Int(v, Span { len, ..tok.span }))
                } else {
                    self.error(
                        "E120",
                        tok.span,
                        "expected integer literal after `-` in pattern",
                    );
                    None
                }
            }
            TokenKind::Char(c) => {
                self.advance();
                Some(Pattern::Char(c, tok.span))
            }
            TokenKind::Str(parts) => {
                self.advance();
                if parts.len() == 1
                    && let RawStrPart::Literal(s) = &parts[0]
                {
                    return Some(Pattern::Str(s.clone(), tok.span));
                }
                self.error(
                    "E120",
                    tok.span,
                    "string interpolation is not allowed in match patterns",
                );
                None
            }
            TokenKind::Ident(name) => {
                self.advance();
                if name == "_" {
                    return Some(Pattern::Wildcard(tok.span));
                }
                if matches!(self.peek().kind, TokenKind::Dot | TokenKind::ColonColon) {
                    if matches!(self.peek().kind, TokenKind::ColonColon) {
                        self.check_disallowed_rustism();
                    } else {
                        self.advance();
                    }
                    let (mut enum_name, (mut variant, _)) =
                        (name, self.expect_ident("enum variant")?);
                    if matches!(self.peek().kind, TokenKind::Dot) {
                        self.advance();
                        let (real_variant, member) = self.expect_ident("enum variant")?;
                        enum_name = format!("{}.{}", enum_name, variant);
                        if let Some(sites) = &mut self.sites {
                            sites
                                .qualified_members
                                .insert(member.offset, enum_name.clone());
                        }
                        variant = real_variant;
                    }
                    let mut args = Vec::new();
                    if matches!(self.peek().kind, TokenKind::LParen) {
                        self.advance();
                        self.skip_newlines();
                        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RParen) {
                            args.push(self.parse_pattern()?);
                            self.skip_newlines();
                            if matches!(self.peek().kind, TokenKind::Comma) {
                                self.advance();
                                self.skip_newlines();
                            } else {
                                break;
                            }
                        }
                        self.expect(TokenKind::RParen, "`)`")?;
                    }
                    Some(Pattern::Variant {
                        enum_name,
                        variant,
                        args,
                        span: tok.span,
                    })
                } else {
                    Some(Pattern::Ident(name, tok.span))
                }
            }
            _ => unreachable!(),
        }
    }

    fn is_binary_op(kind: &TokenKind) -> Option<(u8, BinaryOp)> {
        Some(match kind {
            TokenKind::Pipe => (1, BinaryOp::BitOr),
            TokenKind::Caret => (2, BinaryOp::BitXor),
            TokenKind::Amp => (3, BinaryOp::BitAnd),
            TokenKind::Shl => (4, BinaryOp::Shl),
            TokenKind::Shr => (4, BinaryOp::Shr),
            TokenKind::Plus => (5, BinaryOp::Add),
            TokenKind::Minus => (5, BinaryOp::Sub),
            TokenKind::Star => (6, BinaryOp::Mul),
            TokenKind::Slash => (6, BinaryOp::Div),
            TokenKind::Percent => (6, BinaryOp::Mod),
            _ => return None,
        })
    }

    fn is_comparison_op(kind: &TokenKind) -> Option<BinaryOp> {
        Some(match kind {
            TokenKind::EqEq => BinaryOp::Eq,
            TokenKind::BangEq => BinaryOp::Neq,
            TokenKind::Lt => BinaryOp::Lt,
            TokenKind::Le => BinaryOp::Le,
            TokenKind::Gt => BinaryOp::Gt,
            TokenKind::Ge => BinaryOp::Ge,
            _ => return None,
        })
    }

    fn at_pipe(&self) -> bool {
        matches!(self.peek().kind, TokenKind::PipeGt)
            || (matches!(self.peek().kind, TokenKind::Newline)
                && matches!(self.peek_at(1).kind, TokenKind::PipeGt))
    }

    fn at_coalesce(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Coalesce)
            || (matches!(self.peek().kind, TokenKind::Newline)
                && matches!(self.peek_at(1).kind, TokenKind::Coalesce))
    }

    fn starts_infix(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::As
                | TokenKind::AndAnd
                | TokenKind::OrOr
                | TokenKind::DotDot
                | TokenKind::DotDotEq
        ) || Self::is_binary_op(&self.peek().kind).is_some()
            || Self::is_comparison_op(&self.peek().kind).is_some()
            || self.at_pipe()
            || self.at_coalesce()
    }

    fn parse_expr(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let span = self.peek().span;
        if !self.push_depth(span) {
            return None;
        }
        let result = self.parse_expr_left_corner(allow_struct_lit);
        self.depth -= 1;
        result
    }

    fn parse_expr_left_corner(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let expr = self.parse_term(allow_struct_lit)?;
        if self.starts_infix() {
            self.parse_infix_tails(expr, allow_struct_lit)
        } else {
            Some(expr)
        }
    }

    #[inline(never)]
    fn parse_infix_tails(&mut self, mut expr: Expr, allow_struct_lit: bool) -> Option<Expr> {
        if matches!(self.peek().kind, TokenKind::As) {
            expr = self.parse_cast_tail(expr)?;
        }
        if Self::is_binary_op(&self.peek().kind).is_some() {
            expr = self.parse_binary_tail(expr, allow_struct_lit)?;
        }
        let (mut expr, pipe) = if self.at_pipe() {
            self.parse_pipe_tail(expr, allow_struct_lit)?
        } else {
            (expr, None)
        };
        if self.at_coalesce() {
            expr = self.parse_fallback_tail(expr, pipe, allow_struct_lit)?.0;
        }
        if Self::is_comparison_op(&self.peek().kind).is_some() {
            expr = self.parse_equality_tail(expr, allow_struct_lit)?;
        }
        if matches!(self.peek().kind, TokenKind::AndAnd | TokenKind::OrOr) {
            expr = self.parse_logical_tail(expr, allow_struct_lit)?;
        }
        if matches!(self.peek().kind, TokenKind::DotDot | TokenKind::DotDotEq) {
            expr = self.parse_range_tail(expr, allow_struct_lit)?;
        }
        Some(expr)
    }

    #[inline(never)]
    fn parse_range_tail(&mut self, left: Expr, allow_struct_lit: bool) -> Option<Expr> {
        let inclusive = matches!(self.peek().kind, TokenKind::DotDotEq);
        let span = left.span();
        self.advance();
        self.skip_newlines();
        let right = self.parse_logical(allow_struct_lit)?;
        Some(Expr::Range {
            start: Box::new(left),
            end: Box::new(right),
            inclusive,
            span: self.site(span),
        })
    }

    fn parse_logical(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let lhs = self.parse_equality(allow_struct_lit)?;
        if matches!(self.peek().kind, TokenKind::AndAnd | TokenKind::OrOr) {
            self.parse_logical_tail(lhs, allow_struct_lit)
        } else {
            Some(lhs)
        }
    }

    #[inline(never)]
    fn parse_logical_tail(&mut self, mut lhs: Expr, allow_struct_lit: bool) -> Option<Expr> {
        let mut stack: Vec<(u8, BinaryOp, Expr, Span)> = Vec::new();
        loop {
            let (prec, op) = match self.peek().kind {
                TokenKind::OrOr => (1u8, BinaryOp::Or),
                TokenKind::AndAnd => (2u8, BinaryOp::And),
                _ => break,
            };
            while stack.last().is_some_and(|(p, ..)| *p >= prec) {
                let (_, prev_op, prev_lhs, span) = stack.pop().unwrap();
                lhs = Expr::Binary {
                    op: prev_op,
                    left: Box::new(prev_lhs),
                    right: Box::new(lhs),
                    span: self.site(span),
                };
            }
            let span = lhs.span();
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_equality(allow_struct_lit)?;
            stack.push((prec, op, lhs, span));
            lhs = rhs;
        }
        while let Some((_, prev_op, prev_lhs, span)) = stack.pop() {
            lhs = Expr::Binary {
                op: prev_op,
                left: Box::new(prev_lhs),
                right: Box::new(lhs),
                span: self.site(span),
            };
        }
        Some(lhs)
    }

    fn parse_fallback_chain(&mut self, allow_struct_lit: bool) -> Option<(Expr, Option<Span>)> {
        let (first, first_pipe) = self.parse_pipe(allow_struct_lit)?;
        if self.at_coalesce() {
            self.parse_fallback_tail(first, first_pipe, allow_struct_lit)
        } else {
            Some((first, first_pipe))
        }
    }

    #[inline(never)]
    fn parse_fallback_tail(
        &mut self,
        first: Expr,
        first_pipe: Option<Span>,
        allow_struct_lit: bool,
    ) -> Option<(Expr, Option<Span>)> {
        let mut chain: Vec<(Expr, Span, Option<Span>)> = Vec::new();
        let mut current = first;
        let mut current_pipe = first_pipe;
        loop {
            if matches!(self.peek().kind, TokenKind::Newline)
                && matches!(self.peek_at(1).kind, TokenKind::Coalesce)
            {
                self.advance();
            }
            if !matches!(self.peek().kind, TokenKind::Coalesce) {
                break;
            }
            let span = self.advance().span;
            if chain.len() + self.depth >= MAX_PARSE_DEPTH {
                if !self.depth_exceeded {
                    self.depth_exceeded = true;
                    self.error(
                        "E126",
                        span,
                        format!("maximum syntax nesting depth ({MAX_PARSE_DEPTH}) exceeded"),
                    );
                }
                return None;
            }
            self.skip_newlines();
            let (next_expr, next_pipe) = self.parse_pipe(allow_struct_lit)?;
            chain.push((current, span, current_pipe));
            current = next_expr;
            current_pipe = next_pipe;
        }
        let mut acc = current;
        let mut acc_pipe = current_pipe;
        while let Some((left, span, left_pipe)) = chain.pop() {
            acc = Expr::Fallback {
                input: Box::new(left),
                default: Box::new(acc),
                span: self.site(span),
                rhs_pipe: acc_pipe,
            };
            acc_pipe = left_pipe;
        }
        Some((acc, acc_pipe))
    }

    fn parse_equality(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let (left, _) = self.parse_fallback_chain(allow_struct_lit)?;
        if Self::is_comparison_op(&self.peek().kind).is_some() {
            self.parse_equality_tail(left, allow_struct_lit)
        } else {
            Some(left)
        }
    }

    #[inline(never)]
    fn parse_equality_tail(&mut self, left: Expr, allow_struct_lit: bool) -> Option<Expr> {
        let op = Self::is_comparison_op(&self.peek().kind)?;
        let span = self.advance().span;
        self.skip_newlines();
        let (right, _) = self.parse_fallback_chain(allow_struct_lit)?;
        if Self::is_comparison_op(&self.peek().kind).is_some() {
            self.error_hint(
                "E125",
                self.peek().span,
                "chained comparisons are not allowed",
                "write `a < b && b < c` or use explicit parentheses",
            );
            return None;
        }
        Some(Expr::Binary {
            op,
            left: Box::new(left),
            right: Box::new(right),
            span: self.site(span),
        })
    }

    fn parse_pipe(&mut self, allow_struct_lit: bool) -> Option<(Expr, Option<Span>)> {
        let left = self.parse_binary_expr(allow_struct_lit)?;
        if self.at_pipe() {
            self.parse_pipe_tail(left, allow_struct_lit)
        } else {
            Some((left, None))
        }
    }

    #[inline(never)]
    fn parse_pipe_tail(
        &mut self,
        mut left: Expr,
        allow_struct_lit: bool,
    ) -> Option<(Expr, Option<Span>)> {
        let mut first_pipe = None;
        loop {
            if matches!(self.peek().kind, TokenKind::Newline)
                && matches!(self.peek_at(1).kind, TokenKind::PipeGt)
            {
                self.advance();
            }
            if !matches!(self.peek().kind, TokenKind::PipeGt) {
                break;
            }
            let pipe_span = self.advance().span;
            first_pipe.get_or_insert(pipe_span);
            self.skip_newlines();

            // Support bare `|> some`, `|> ok`, `|> err` (with optional `?`)
            let is_bare_ctor = matches!(
                self.peek().kind,
                TokenKind::SomeKw | TokenKind::OkKw | TokenKind::ErrKw
            ) && !matches!(self.peek_at(1).kind, TokenKind::LParen);
            if is_bare_ctor {
                let ctor = self.advance();
                let mut wrapped = match ctor.kind {
                    TokenKind::SomeKw => Expr::SomeExpr(Box::new(left), self.site(ctor.span)),
                    TokenKind::OkKw => Expr::OkExpr(Box::new(left), self.site(ctor.span)),
                    TokenKind::ErrKw => Expr::ErrExpr(Box::new(left), self.site(ctor.span)),
                    _ => unreachable!(),
                };
                while matches!(self.peek().kind, TokenKind::Question) {
                    let qspan = self.advance().span;
                    wrapped = Expr::Try(Box::new(wrapped), self.site(qspan));
                }
                left = wrapped;
                continue;
            }

            let Some(rhs) = self.parse_binary_expr(allow_struct_lit) else {
                // Keep the outer, unfinished call useful before ')' is typed.
                let end = self.peek().span.offset;
                if let Some(call) = self.sites.as_mut().and_then(|s| s.calls.last_mut())
                    && call.open > pipe_span.offset
                    && call.end == end
                    && !call.placeholder
                {
                    call.implicit_input = true;
                }
                return None;
            };
            left = self.apply_pipe(left, rhs)?;
        }
        Some((left, first_pipe))
    }

    fn parse_binary_expr(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let lhs = self.parse_cast(allow_struct_lit)?;
        if Self::is_binary_op(&self.peek().kind).is_some() {
            self.parse_binary_tail(lhs, allow_struct_lit)
        } else {
            Some(lhs)
        }
    }

    #[inline(never)]
    fn parse_binary_tail(&mut self, mut lhs: Expr, allow_struct_lit: bool) -> Option<Expr> {
        let mut stack: Vec<(u8, BinaryOp, Expr, Span)> = Vec::new();
        while let Some((prec, op)) = Self::is_binary_op(&self.peek().kind) {
            while stack.last().is_some_and(|(p, ..)| *p >= prec) {
                let (_, prev_op, prev_lhs, span) = stack.pop().unwrap();
                lhs = Expr::Binary {
                    op: prev_op,
                    left: Box::new(prev_lhs),
                    right: Box::new(lhs),
                    span: self.site(span),
                };
            }
            let span = lhs.span();
            self.advance();
            self.skip_newlines();
            let rhs = self.parse_cast(allow_struct_lit)?;
            stack.push((prec, op, lhs, span));
            lhs = rhs;
        }
        while let Some((_, prev_op, prev_lhs, span)) = stack.pop() {
            lhs = Expr::Binary {
                op: prev_op,
                left: Box::new(prev_lhs),
                right: Box::new(lhs),
                span: self.site(span),
            };
        }
        Some(lhs)
    }

    fn apply_pipe(&mut self, left: Expr, rhs: Expr) -> Option<Expr> {
        match rhs {
            Expr::Try(inner, qspan) => {
                let piped = self.apply_pipe(left, *inner)?;
                Some(Expr::Try(Box::new(piped), qspan))
            }
            Expr::Call {
                callee,
                mut args,
                span: cspan,
            } => {
                let placeholder_indices: Vec<usize> = args
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, a)| match &a.expr {
                        Expr::Ident(name, _) if name == "_" => Some(idx),
                        _ => None,
                    })
                    .collect();
                if args.len() == 1
                    && !placeholder_indices.is_empty()
                    && matches!(callee.as_ref(),Expr::Ident(n,_) if crate::builtins::callback_arity(n)==Some(1))
                {
                    self.error_hint(
                        "E210",
                        args[0].span,
                        "bare `_` is a pipeline input, not a callback",
                        "use `(x) => x` for identity or supply a callback like `_ + 1`",
                    );
                    return None;
                }
                if placeholder_indices.len() > 1 {
                    self.error_hint(
                        "E123",
                        cspan.source,
                        "at most one `_` placeholder is allowed per `|>` pipeline step",
                        "use a single `_` argument to mark where the piped value goes",
                    );
                    return None;
                }
                let lhs_span = left.span();
                if let Some(&idx) = placeholder_indices.first() {
                    args[idx].expr = left;
                } else {
                    // Nested calls are recorded before the stage that receives the input.
                    if let Some(sites) = &mut self.sites
                        && let Some(call) = sites.calls.last_mut()
                        && call.name == cspan.source
                    {
                        call.implicit_input = true;
                        sites.pipe_inputs.insert(
                            lhs_span.offset,
                            PipeInput::Call {
                                open: call.open,
                                has_args: !args.is_empty(),
                            },
                        );
                    }
                    args.insert(
                        0,
                        CallArg {
                            mode: ArgMode::Normal,
                            expr: left,
                            span: lhs_span,
                        },
                    );
                }
                Some(Expr::Call {
                    callee,
                    args,
                    span: cspan,
                })
            }
            Expr::Ident(ref name, span) if name == "_" => {
                self.error_hint(
                    "E122",
                    span.source,
                    "right-hand side of `|>` cannot be bare `_`",
                    "write `x |> foo` or `x |> foo(a, _)`",
                );
                None
            }
            Expr::Ident(_, _)
            | Expr::Member { .. }
            | Expr::Lambda { .. }
            | Expr::TypeApp { .. } => {
                let lhs_span = left.span();
                let callee = rhs.span();
                if let Some(sites) = &mut self.sites {
                    // Include generic arguments, but leave trailing propagation
                    // and any enclosing parentheses outside the inserted call.
                    let end = self.tokens[..self.pos]
                        .iter()
                        .rev()
                        .find(|t| {
                            !matches!(
                                t.kind,
                                TokenKind::Question | TokenKind::RParen | TokenKind::Newline
                            )
                        })
                        .map_or(callee, |t| t.span);
                    sites.pipe_inputs.insert(
                        lhs_span.offset,
                        PipeInput::Bare {
                            end: end.offset + end.len,
                        },
                    );
                }
                Some(Expr::Call {
                    callee: Box::new(rhs),
                    args: vec![CallArg {
                        mode: ArgMode::Normal,
                        expr: left,
                        span: lhs_span,
                    }],
                    span: self.site(callee),
                })
            }
            Expr::SomeExpr(inner, span) if matches!(inner.as_ref(), Expr::Ident(n, _) if n == "_") => {
                Some(Expr::SomeExpr(Box::new(left), span))
            }
            Expr::OkExpr(inner, span) if matches!(inner.as_ref(), Expr::Ident(n, _) if n == "_") => {
                Some(Expr::OkExpr(Box::new(left), span))
            }
            Expr::ErrExpr(inner, span) if matches!(inner.as_ref(), Expr::Ident(n, _) if n == "_") => {
                Some(Expr::ErrExpr(Box::new(left), span))
            }
            other => {
                self.error_hint(
                    "E122",
                    other.span(),
                    "right-hand side of `|>` must be a function or call",
                    "write `x |> foo`, `x |> foo(arg)`, or `x |> foo(arg, _)`",
                );
                None
            }
        }
    }

    fn parse_cast(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let expr = self.parse_term(allow_struct_lit)?;
        if matches!(self.peek().kind, TokenKind::As) {
            self.parse_cast_tail(expr)
        } else {
            Some(expr)
        }
    }

    #[inline(never)]
    fn parse_cast_tail(&mut self, mut expr: Expr) -> Option<Expr> {
        while matches!(self.peek().kind, TokenKind::As) {
            let span = self.advance().span;
            // Cast targets are scalar names, not generic type applications.
            // In `x as i64 < n`, `<` belongs to the outer comparison.
            let (name, target) = self.expect_ident("scalar cast target")?;
            let ty = TypeExpr::Named {
                name,
                args: Vec::new(),
                span: target,
            };
            expr = Expr::Cast {
                expr: Box::new(expr),
                ty,
                span: self.site(span),
            };
        }
        Some(expr)
    }

    fn parse_term(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        if matches!(
            self.peek().kind,
            TokenKind::Minus | TokenKind::Bang | TokenKind::Amp | TokenKind::Pipe
        ) {
            return self.parse_unary_prefix(allow_struct_lit);
        }
        let expr = self.parse_primary(allow_struct_lit)?;
        if self.starts_postfix(&expr) {
            self.parse_postfix_tail(expr, allow_struct_lit)
        } else {
            Some(expr)
        }
    }

    fn starts_postfix(&self, expr: &Expr) -> bool {
        match self.peek().kind {
            TokenKind::OptionalDot
            | TokenKind::Dot
            | TokenKind::ColonColon
            | TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::Question => true,
            TokenKind::Newline => matches!(
                self.peek_at(1).kind,
                TokenKind::Dot | TokenKind::OptionalDot
            ),
            TokenKind::Lt => matches!(expr, Expr::Ident(_, _) | Expr::Member { .. }),
            TokenKind::Bang => matches!(
                self.peek_at(1).kind,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
            ),
            _ => false,
        }
    }

    #[inline(never)]
    fn parse_unary_prefix(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let mut prefixes = Vec::new();
        loop {
            match self.peek().kind {
                TokenKind::Minus => {
                    let span = self.advance().span;
                    if prefixes.len() + self.depth >= MAX_PARSE_DEPTH {
                        if !self.depth_exceeded {
                            self.depth_exceeded = true;
                            self.error(
                                "E126",
                                span,
                                format!(
                                    "maximum syntax nesting depth ({MAX_PARSE_DEPTH}) exceeded"
                                ),
                            );
                        }
                        return None;
                    }
                    prefixes.push((UnaryOp::Neg, span));
                }
                TokenKind::Bang => {
                    let span = self.advance().span;
                    if prefixes.len() + self.depth >= MAX_PARSE_DEPTH {
                        if !self.depth_exceeded {
                            self.depth_exceeded = true;
                            self.error(
                                "E126",
                                span,
                                format!(
                                    "maximum syntax nesting depth ({MAX_PARSE_DEPTH}) exceeded"
                                ),
                            );
                        }
                        return None;
                    }
                    prefixes.push((UnaryOp::Not, span));
                }
                TokenKind::Amp => {
                    let span = self.advance().span;
                    self.error_hint(
                        "E109",
                        span,
                        "explicit `&` borrow operator is not used in minst",
                        "pass values directly (read-only by default) or use `mut` for mutable borrows",
                    );
                    return None;
                }
                TokenKind::Pipe => {
                    let span = self.advance().span;
                    self.error_hint(
                        "E124",
                        span,
                        "`|x| ...` closure syntax is not used in minst",
                        "use arrow lambdas instead: `(x) => expr` or `(x, y) => { ... }`",
                    );
                    return None;
                }
                _ => break,
            }
        }
        let mut expr = self.parse_primary(allow_struct_lit)?;
        if self.starts_postfix(&expr) {
            expr = self.parse_postfix_tail(expr, allow_struct_lit)?;
        }
        while let Some((op, span)) = prefixes.pop() {
            expr = Expr::Unary {
                op,
                expr: Box::new(expr),
                span: self.site(span),
            };
        }
        Some(expr)
    }

    // Expand only a callback slot; direct pipeline holes remain untouched.
    // Ordinary calls still leave their holes for `apply_pipe`.
    fn expand_callback(&mut self, callee: &Expr, args: &mut [CallArg]) {
        let unary = matches!(callee, Expr::Ident(n, _) if crate::builtins::callback_arity(n) == Some(1))
            || matches!(callee, Expr::Member { object, field, .. }
                if crate::builtins::is_parallel_list(field)
                    && matches!(object.as_ref(), Expr::Ident(..)));
        if !unary {
            return;
        }
        let Some(arg) = args.last_mut() else {
            return;
        };
        if matches!(arg.expr, Expr::Ident(..)) {
            return;
        }
        // Stop at explicit lambdas. Nested callback slots have already expanded.
        fn replace(e: &mut Expr, name: &str, found: &mut Option<Span>, readonly: bool) -> bool {
            match e {
                Expr::Ident(id, s) if id == "_" => {
                    *id = name.to_string();
                    readonly && found.replace(s.source).is_none()
                }
                Expr::Member { object, .. }
                | Expr::Cast { expr: object, .. }
                | Expr::Unary { expr: object, .. }
                | Expr::Try(object, _)
                | Expr::SomeExpr(object, _)
                | Expr::OkExpr(object, _)
                | Expr::ErrExpr(object, _) => replace(object, name, found, readonly),
                Expr::Binary { left, right, .. }
                | Expr::Fallback {
                    input: left,
                    default: right,
                    ..
                }
                | Expr::Chain(left, right, _)
                | Expr::Index {
                    object: left,
                    index: right,
                    ..
                } => replace(left, name, found, readonly) && replace(right, name, found, readonly),
                Expr::Call { callee, args, .. } => {
                    replace(callee, name, found, readonly)
                        && args.iter_mut().all(|a| {
                            replace(
                                &mut a.expr,
                                name,
                                found,
                                readonly && a.mode == ArgMode::Normal,
                            )
                        })
                }
                _ => true,
            }
        }
        let name = format!("$input{}", arg.span.offset);
        let mut found = None;
        if !replace(&mut arg.expr, &name, &mut found, true) {
            self.error("E210",arg.span,"an abbreviated callback requires one read-only `_`; use an explicit lambda for repeated uses");
            return;
        }
        let Some(span) = found else {
            return;
        };
        let param = LambdaParam {
            name,
            ty: None,
            span,
        };
        let call = std::mem::replace(&mut arg.expr, Expr::UnitLit(self.site(arg.span)));
        arg.expr = Expr::Lambda {
            params: vec![param],
            body: LambdaBody::Expr(Box::new(call)),
            span: self.site(arg.span),
        };
    }

    fn parse_record_fields(&mut self) -> Option<RecordFields> {
        self.advance(); // opening brace
        self.skip_newlines();
        let base = if matches!(self.peek().kind, TokenKind::DotDot) {
            self.advance();
            let value = self.parse_expr(true)?;
            self.expect(TokenKind::Comma, "`,` after the update source")?;
            self.skip_newlines();
            Some(Box::new(value))
        } else {
            None
        };
        let mut fields = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBrace) {
            fields.push(self.parse_literal_field()?);
            if matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
            }
            self.skip_newlines();
        }
        self.expect(TokenKind::RBrace, "`}`")?;
        Some((base, fields))
    }

    fn parse_literal_field(&mut self) -> Option<(String, Expr, Span)> {
        let (name, span) = self.expect_ident("field name")?;
        let value = if matches!(self.peek().kind, TokenKind::Colon) {
            self.advance();
            self.skip_newlines();
            let start = self.pos;
            let expr = self.parse_expr(true)?;
            if self.pos == start + 1 && matches!(&expr,Expr::Ident(n,_) if n==&name) {
                let end = expr.span();
                self.format_hint(FormatHint::Shorthand(
                    span.offset + span.len..end.offset + end.len,
                ));
            }
            expr
        } else {
            Expr::Ident(name.clone(), self.site(span))
        };
        Some((name, value, span))
    }

    fn parse_call_args(&mut self, mut site: Option<&mut CallSite>) -> Option<Vec<CallArg>> {
        self.skip_newlines();
        let mut args = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RParen) {
            let aspan = self.peek().span;
            let mode = match self.peek().kind {
                TokenKind::Mut => {
                    self.advance();
                    ArgMode::Mut
                }
                TokenKind::Take => {
                    self.advance();
                    ArgMode::Take
                }
                _ => ArgMode::Normal,
            };
            let aexpr = self.parse_expr(true)?;
            if let Some(site) = &mut site
                && matches!(&aexpr, Expr::Ident(name, _) if name == "_")
            {
                site.placeholder = true;
            }
            args.push(CallArg {
                mode,
                expr: aexpr,
                span: aspan,
            });
            self.skip_newlines();
            if matches!(self.peek().kind, TokenKind::Comma) {
                let comma = self.advance();
                if let Some(site) = &mut site {
                    site.commas.push(comma.span.offset);
                }
                self.skip_newlines();
            } else {
                break;
            }
        }
        Some(args)
    }

    #[inline(never)]
    fn parse_postfix_tail(&mut self, mut expr: Expr, allow_struct_lit: bool) -> Option<Expr> {
        loop {
            if matches!(self.peek().kind, TokenKind::Newline)
                && matches!(
                    self.peek_at(1).kind,
                    TokenKind::Dot | TokenKind::OptionalDot
                )
            {
                self.advance();
            }
            match self.peek().kind {
                TokenKind::OptionalDot => {
                    let span = self.advance().span;
                    self.skip_newlines();
                    let (field, fspan) = self.expect_ident("optional field or method")?;
                    let mut access = Expr::Member {
                        object: Box::new(Expr::Ident(
                            format!("$chain{}", span.offset),
                            self.site(span),
                        )),
                        field,
                        span: self.site(fspan),
                    };
                    // Apply type arguments to the guarded member, keeping the
                    // call and its arguments inside the optional branch.
                    if matches!(self.peek().kind, TokenKind::Lt)
                        && let Some(type_args) = self.try_parse_type_args(&access, false)
                    {
                        access = Expr::TypeApp {
                            expr: Box::new(access),
                            type_args,
                            span: self.site(fspan),
                        };
                    }
                    expr = Expr::Chain(Box::new(expr), Box::new(access), self.site(span));
                }
                TokenKind::Dot => {
                    if matches!(&expr,Expr::Try(_,s) if s.source.offset==self.tokens[self.pos-1].span.offset)
                    {
                        self.error(
                            "E125",
                            expr.span(),
                            "use `(expr?).field` to propagate or `expr?.field` to chain",
                        );
                        return None;
                    }
                    self.advance();
                    self.skip_newlines();
                    let (field, fspan) = self.expect_ident("field or method name")?;
                    if let Some(sites) = &mut self.sites {
                        let owner = match &expr {
                            Expr::TypeApp { expr, .. } => expr.type_path(),
                            Expr::Member { .. } => expr.type_path(),
                            _ => None,
                        };
                        if let Some(owner) = owner {
                            sites.qualified_members.insert(fspan.offset, owner);
                        }
                    }
                    if matches!(&expr, Expr::Ident(_, _))
                        && self.starts_record_literal(allow_struct_lit)
                    {
                        let (alias, ospan) = match expr {
                            Expr::Ident(a, s) => (a, s),
                            _ => unreachable!(),
                        };
                        let (base, fields) = self.parse_record_fields()?;
                        expr = Expr::StructLit {
                            base,
                            name: format!("{}.{}", alias, field),
                            type_args: Vec::new(),
                            fields,
                            span: ospan,
                        };
                    } else {
                        expr = Expr::Member {
                            object: Box::new(expr),
                            field,
                            span: self.site(fspan),
                        };
                    }
                }
                TokenKind::ColonColon => {
                    if matches!(self.peek_at(1).kind, TokenKind::Lt) {
                        let cspan = self.advance().span;
                        self.error_hint(
                            "E105",
                            cspan,
                            "turbofish `::<T>` is not used in minst",
                            "write `<T>` directly without `::`, e.g. `parse<i32>(s)`",
                        );
                        if let Some(type_args) = self.try_parse_type_args(&expr, allow_struct_lit) {
                            expr = Expr::TypeApp {
                                expr: Box::new(expr),
                                type_args,
                                span: self.site(cspan),
                            };
                        }
                    } else {
                        self.check_disallowed_rustism();
                        let (field, fspan) = self.expect_ident("member name")?;
                        expr = Expr::Member {
                            object: Box::new(expr),
                            field,
                            span: self.site(fspan),
                        };
                    }
                }
                TokenKind::Lt if matches!(expr, Expr::Ident(_, _) | Expr::Member { .. }) => {
                    let tspan = expr.span();
                    if let Some(type_args) = self.try_parse_type_args(&expr, allow_struct_lit) {
                        if self.starts_record_literal(allow_struct_lit) {
                            let struct_name = match &expr {
                                Expr::Ident(n, _) => Some(n.clone()),
                                Expr::Member { object, field, .. } => match object.as_ref() {
                                    Expr::Ident(a, _) => Some(format!("{}.{}", a, field)),
                                    _ => None,
                                },
                                _ => None,
                            };
                            if let Some(sname) = struct_name {
                                let (base, fields) = self.parse_record_fields()?;
                                expr = Expr::StructLit {
                                    base,
                                    name: sname,
                                    type_args,
                                    fields,
                                    span: self.site(tspan),
                                };
                                continue;
                            }
                        }
                        expr = Expr::TypeApp {
                            expr: Box::new(expr),
                            type_args,
                            span: self.site(tspan),
                        };
                    } else {
                        break;
                    }
                }
                TokenKind::LParen => {
                    let cspan = expr.span();
                    let open = self.advance().span.offset;
                    let mut site = self.sites.as_ref().and_then(|_| CallSite::new(&expr, open));
                    let args = self.parse_call_args(site.as_mut());
                    // Keep a partially typed call available to signature help.
                    let end = self.peek().span.offset;
                    if let (Some(sites), Some(mut site)) = (&mut self.sites, site) {
                        site.end = end;
                        sites.calls.push(site);
                    }
                    let mut args = args?;
                    self.expect(TokenKind::RParen, "`)`")?;
                    self.expand_callback(&expr, &mut args);
                    expr = match expr {
                        Expr::Chain(receiver, access, span)
                            if matches!(*access, Expr::Member { .. } | Expr::TypeApp { .. }) =>
                        {
                            Expr::Chain(
                                receiver,
                                Box::new(Expr::Call {
                                    callee: access,
                                    args,
                                    span: self.site(cspan),
                                }),
                                span,
                            )
                        }
                        _ => Expr::Call {
                            callee: Box::new(expr),
                            args,
                            span: self.site(cspan),
                        },
                    };
                }
                TokenKind::LBracket => {
                    let ispan = self.advance().span;
                    self.skip_newlines();
                    let idx = self.parse_expr(true)?;
                    self.skip_newlines();
                    self.expect(TokenKind::RBracket, "`]`")?;
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(idx),
                        span: self.site(ispan),
                    };
                }
                TokenKind::Question => {
                    if matches!(&expr,Expr::Try(_,s) if s.source.offset==self.tokens[self.pos-1].span.offset)
                    {
                        self.error(
                            "E125",
                            expr.span(),
                            "use `(expr?)?` for repeated propagation",
                        );
                        return None;
                    }
                    let qspan = self.advance().span;
                    expr = Expr::Try(Box::new(expr), self.site(qspan));
                }
                TokenKind::Bang
                    if matches!(
                        self.peek_at(1).kind,
                        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
                    ) =>
                {
                    let bspan = self.advance().span;
                    self.error_hint(
                        "E104",
                        bspan,
                        "macros (`name!(...)`) are not used in minst",
                        "use `print(...)`, string interpolation `\"{x}\"`, `[1, 2, 3]`, or `assert` instead",
                    );
                    return None;
                }
                _ => break,
            }
        }
        Some(expr)
    }

    // Lower value-form `if` to the existing lazy, exhaustive boolean match.
    fn parse_if_value(&mut self) -> Option<Expr> {
        let span = self.advance().span;
        if !self.push_depth(span) {
            return None;
        }
        let result = self.parse_if_value_inner(span);
        self.depth -= 1;
        result
    }

    fn parse_if_value_inner(&mut self, span: Span) -> Option<Expr> {
        let cond = self.parse_expr(false)?;
        let yes = self.parse_value_branch()?;
        self.skip_newlines();
        self.expect(TokenKind::Else, "`else` in an if expression")?;
        self.skip_newlines();
        let no = if matches!(self.peek().kind, TokenKind::If) {
            self.parse_if_value()?
        } else {
            self.parse_value_branch()?
        };
        let arm = |flag, e: Expr| MatchArm {
            span: e.span(),
            pattern: Pattern::Bool(flag, span),
            body: MatchBody::Expr(e),
        };
        Some(Expr::MatchExpr {
            expr: Box::new(cond),
            arms: vec![arm(true, yes), arm(false, no)],
            span: self.site(span),
        })
    }

    fn parse_value_branch(&mut self) -> Option<Expr> {
        self.expect(TokenKind::LBrace, "`{`")?;
        self.skip_newlines();
        let value = self.parse_expr(true)?;
        self.skip_newlines();
        self.expect(TokenKind::RBrace, "`}` after branch value")?;
        Some(value)
    }

    #[inline(never)]
    fn parse_str_literal(&mut self, raw_parts: Vec<RawStrPart>, tok_span: Span) -> Option<Expr> {
        let mut parts = Vec::new();
        for rp in raw_parts {
            match rp {
                RawStrPart::Literal(s) => parts.push(StrPart::Literal(s)),
                RawStrPart::ExprSource { code, span } => {
                    let (mut sub_tokens, lex_diags) =
                        Lexer::new_at(self.file, &code, span.line, span.col, span.offset)
                            .tokenize();
                    // Only a final standalone '=' is a label, never ==, >= or =>.
                    if let Some(idx) = sub_tokens
                        .iter()
                        .rposition(|t| !matches!(t.kind, TokenKind::Eof | TokenKind::Newline))
                        && matches!(sub_tokens[idx].kind, TokenKind::Eq)
                        && code.trim_end().ends_with('=')
                    {
                        sub_tokens.remove(idx);
                        let label = code.trim_end().strip_suffix('=').unwrap().trim();
                        parts.push(StrPart::Literal(format!("{label}=")));
                    }
                    self.diagnostics.extend(lex_diags);
                    let mut nested = Box::new(Parser::with_names(
                        self.file,
                        sub_tokens,
                        Arc::clone(&self.angle_names),
                        self.depth,
                    ));
                    nested.next_expr = self.next_expr;
                    nested.depth_exceeded = self.depth_exceeded;
                    nested.generic_names = std::mem::take(&mut self.generic_names);
                    nested.value_names = std::mem::take(&mut self.value_names);
                    nested.sites = self.sites.as_deref_mut();
                    let sub_expr = nested.parse_single_expr();
                    self.next_expr = nested.next_expr;
                    self.depth_exceeded |= nested.depth_exceeded;
                    self.generic_names = nested.generic_names;
                    self.value_names = nested.value_names;
                    self.ambiguous_members.extend(nested.ambiguous_members);
                    self.diagnostics.extend(nested.diagnostics);
                    if let Some(e) = sub_expr {
                        parts.push(StrPart::Expr(e));
                    } else if self.depth_exceeded {
                        return None;
                    }
                }
            }
        }
        Some(Expr::Str(parts, self.site(tok_span)))
    }

    fn parse_primary(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        match self.peek().kind {
            TokenKind::LParen => self.parse_paren_or_lambda(allow_struct_lit),
            TokenKind::Str(_) => {
                let tok = self.advance();
                let TokenKind::Str(raw_parts) = tok.kind else {
                    unreachable!()
                };
                self.parse_str_literal(raw_parts, tok.span)
            }
            _ => self.parse_primary_other(allow_struct_lit),
        }
    }

    #[inline(never)]
    fn parse_paren_or_lambda(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let span = self.peek().span;
        if let Some(lambda) = self.try_parse_lambda(allow_struct_lit) {
            return Some(lambda);
        }
        self.advance();
        self.skip_newlines();
        if matches!(self.peek().kind, TokenKind::RParen) {
            self.advance();
            return Some(Expr::UnitLit(self.site(span)));
        }
        let inner = self.parse_expr(true)?;
        self.skip_newlines();
        self.expect(TokenKind::RParen, "`)`")?;
        Some(inner)
    }

    #[inline(never)]
    fn parse_primary_other(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::If => self.parse_if_value(),
            TokenKind::Int(v) => {
                self.advance();
                Some(Expr::Int(v, self.site(tok.span)))
            }
            TokenKind::Float(v) => {
                self.advance();
                Some(Expr::Float(v, self.site(tok.span)))
            }
            TokenKind::True => {
                self.advance();
                Some(Expr::Bool(true, self.site(tok.span)))
            }
            TokenKind::False => {
                self.advance();
                Some(Expr::Bool(false, self.site(tok.span)))
            }
            TokenKind::Char(c) => {
                self.advance();
                Some(Expr::Char(c, self.site(tok.span)))
            }
            TokenKind::NoneKw => {
                self.advance();
                Some(Expr::NoneLit(self.site(tok.span)))
            }
            TokenKind::SomeKw => {
                self.advance();
                self.expect(TokenKind::LParen, "`(`")?;
                self.skip_newlines();
                let inner = self.parse_expr(true)?;
                self.skip_newlines();
                self.expect(TokenKind::RParen, "`)`")?;
                Some(Expr::SomeExpr(Box::new(inner), self.site(tok.span)))
            }
            TokenKind::OkKw => {
                self.advance();
                self.expect(TokenKind::LParen, "`(`")?;
                self.skip_newlines();
                let inner = self.parse_expr(true)?;
                self.skip_newlines();
                self.expect(TokenKind::RParen, "`)`")?;
                Some(Expr::OkExpr(Box::new(inner), self.site(tok.span)))
            }
            TokenKind::ErrKw => {
                self.advance();
                self.expect(TokenKind::LParen, "`(`")?;
                self.skip_newlines();
                let inner = self.parse_expr(true)?;
                self.skip_newlines();
                self.expect(TokenKind::RParen, "`)`")?;
                Some(Expr::ErrExpr(Box::new(inner), self.site(tok.span)))
            }
            TokenKind::SelfKw => {
                self.advance();
                Some(Expr::Ident("self".to_string(), self.site(tok.span)))
            }
            TokenKind::Ident(name) => {
                self.advance();
                if self.starts_record_literal(allow_struct_lit) {
                    let (base, fields) = self.parse_record_fields()?;
                    Some(Expr::StructLit {
                        base,
                        name,
                        type_args: Vec::new(),
                        fields,
                        span: self.site(tok.span),
                    })
                } else {
                    Some(Expr::Ident(name, self.site(tok.span)))
                }
            }
            TokenKind::LBracket => {
                self.advance();
                self.skip_newlines();
                let mut elems = Vec::new();
                while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RBracket) {
                    elems.push(self.parse_expr(true)?);
                    self.skip_newlines();
                    if matches!(self.peek().kind, TokenKind::Comma) {
                        self.advance();
                        self.skip_newlines();
                    } else {
                        break;
                    }
                }
                self.expect(TokenKind::RBracket, "`]`")?;
                Some(Expr::List(elems, self.site(tok.span)))
            }
            TokenKind::Match => {
                self.advance();
                let expr = self.parse_expr(false)?;
                let arms = self.parse_match_arms()?;
                Some(Expr::MatchExpr {
                    expr: Box::new(expr),
                    arms,
                    span: self.site(tok.span),
                })
            }
            _ => {
                self.error(
                    "E121",
                    tok.span,
                    format!("expected expression, found {:?}", tok.kind),
                );
                None
            }
        }
    }

    fn try_parse_lambda(&mut self, allow_struct_lit: bool) -> Option<Expr> {
        let saved_pos = self.pos;
        let saved_diags = self.diagnostics.len();
        let saved_depth_exceeded = self.depth_exceeded;
        let start = self.advance().span; // '('
        self.skip_newlines();

        let mut params = Vec::new();
        while !self.is_eof() && !matches!(self.peek().kind, TokenKind::RParen) {
            let tok = self.peek().clone();
            let TokenKind::Ident(name) = tok.kind else {
                self.pos = saved_pos;
                self.diagnostics.truncate(saved_diags);
                self.depth_exceeded = saved_depth_exceeded;
                return None;
            };
            self.advance();
            let ty = if matches!(self.peek().kind, TokenKind::Colon) {
                self.advance();
                match self.parse_type_expr() {
                    Some(t) => Some(t),
                    None => {
                        self.pos = saved_pos;
                        self.diagnostics.truncate(saved_diags);
                        self.depth_exceeded = saved_depth_exceeded;
                        return None;
                    }
                }
            } else {
                None
            };
            params.push(LambdaParam {
                name,
                ty,
                span: tok.span,
            });
            self.skip_newlines();
            if matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }

        if !matches!(self.peek().kind, TokenKind::RParen) {
            self.pos = saved_pos;
            self.diagnostics.truncate(saved_diags);
            self.depth_exceeded = saved_depth_exceeded;
            return None;
        }
        self.advance(); // ')'
        if !matches!(self.peek().kind, TokenKind::FatArrow) {
            self.pos = saved_pos;
            self.diagnostics.truncate(saved_diags);
            self.depth_exceeded = saved_depth_exceeded;
            return None;
        }
        self.advance(); // '=>'
        self.skip_newlines();

        let body = self.with_values(|p| {
            for param in &params {
                p.bind_value(&param.name);
            }
            Some(if matches!(p.peek().kind, TokenKind::LBrace) {
                LambdaBody::Block(p.parse_block()?)
            } else {
                LambdaBody::Expr(Box::new(p.parse_expr(allow_struct_lit)?))
            })
        })?;

        Some(Expr::Lambda {
            params,
            body,
            span: self.site(start),
        })
    }

    fn starts_record_literal(&self, allow_struct_lit: bool) -> bool {
        if !matches!(self.peek().kind, TokenKind::LBrace) {
            return false;
        }
        if allow_struct_lit {
            return true;
        }
        // In a control-flow header the brace normally starts the body.
        // Explicit fields and updates cannot start a block. Empty and
        // shorthand literals need a following operator or another body.
        let mut tokens = self.tokens[self.pos + 1..]
            .iter()
            .map(|t| &t.kind)
            .filter(|t| !matches!(t, TokenKind::Newline));
        let mut next = tokens.next();
        if matches!(next, Some(TokenKind::Ident(_))) {
            next = tokens.next();
            if matches!(next, Some(TokenKind::Colon | TokenKind::Comma)) {
                return true;
            }
        } else if matches!(next, Some(TokenKind::DotDot)) {
            return true;
        }
        matches!(next, Some(TokenKind::RBrace))
            && matches!(
                tokens.next(),
                Some(
                    TokenKind::Dot
                        | TokenKind::OptionalDot
                        | TokenKind::EqEq
                        | TokenKind::BangEq
                        | TokenKind::PipeGt
                        | TokenKind::LBrace
                )
            )
    }
}

#[cfg(test)]
mod depth_tests {
    use super::*;

    fn parse(src: &str) -> Vec<Diagnostic> {
        let (tokens, lex_diags) = Lexer::new("depth.ms", src).tokenize();
        assert!(lex_diags.is_empty(), "{lex_diags:?}");
        Parser::new("depth.ms", tokens).parse_program().1
    }

    #[test]
    fn deeply_nested_syntax_returns_clean_diagnostic_without_stack_overflow() {
        let n = MAX_PARSE_DEPTH + 40;
        let cases = [
            format!(
                "fn main() {{ let x = {}1{} }}",
                "(".repeat(n),
                ")".repeat(n)
            ),
            format!(
                "fn main() {{ let x = {}1{} }}",
                r#""{"#.repeat(n),
                r#"}" "#.trim().repeat(n)
            ),
            format!("fn f(x: {}i32{}) {{}}", "[".repeat(n), "]".repeat(n)),
            format!(
                "fn main() {{ {}let x = 1{} }}",
                "if true { ".repeat(n),
                " }".repeat(n)
            ),
            format!(
                "fn main() {{ match x {{ {}y{} => 1 }} }}",
                "some(".repeat(n),
                ")".repeat(n)
            ),
            format!("fn main() {{ let x = {}1 }}", "-".repeat(n)),
            format!("fn main() {{ let x = {}1 }}", "a ?? ".repeat(n)),
        ];
        for (idx, src) in cases.iter().enumerate() {
            let diags = parse(src);
            assert!(
                diags.iter().any(|d| d.code == "E126"),
                "case {idx}: expected E126 depth diagnostic, got {diags:?}"
            );
        }

        // Moderate valid nesting continues to parse cleanly.
        let ok = format!(
            "fn main() {{ let x = {}1{} }}",
            "(".repeat(16),
            ")".repeat(16)
        );
        assert!(parse(&ok).is_empty());
    }
}
