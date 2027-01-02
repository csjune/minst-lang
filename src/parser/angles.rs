//! Disambiguate `f<T, U>(x)` and `a < b, c > (d)`. Standalone
//! formatting has no import resolver, so it must also work from headers.
use super::*;
use std::collections::HashSet;

// Interpolations share these declarations with the containing module.
#[derive(Clone, Default)]
pub(super) struct AngleNames {
    types: HashSet<String>,
    functions: HashSet<String>,
    constants: HashSet<String>,
    field_comparisons: HashSet<Span>,
    tentative_fields: HashSet<Span>,
    // None while parsing a single source without an import resolver.
    imported_types: HashMap<String, Option<HashSet<String>>>,
}

impl Parser<'_> {
    // Imports and types can follow their first use. Read headers before
    // parsing expressions, reusing the actual import grammar. The full
    // parse emits diagnostics and records editor sites exactly once.
    pub(super) fn index_declarations(&mut self) {
        let mut names = AngleNames::default();
        let mut depth = 0usize;
        for i in 0..self.tokens.len().saturating_sub(1) {
            match self.tokens[i].kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth = depth.saturating_sub(1),
                _ if depth > 0 => continue,
                TokenKind::Use => {
                    self.pos = i;
                    if let Some(u) = self.parse_use_decl() {
                        names.imported_types.insert(u.local_name().to_owned(), None);
                        self.imports.push(u);
                    }
                }
                TokenKind::Ident(ref keyword) if keyword == "const" => {
                    if let TokenKind::Ident(name) = &self.tokens[i + 1].kind {
                        names.constants.insert(name.clone());
                    }
                }
                TokenKind::Type | TokenKind::Enum | TokenKind::Fn => {
                    if let TokenKind::Ident(name) = &self.tokens[i + 1].kind {
                        if matches!(self.tokens[i].kind, TokenKind::Fn) {
                            names.functions.insert(name.clone());
                        } else {
                            names.types.insert(name.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        self.pos = 0;
        self.depth = 0;
        self.depth_exceeded = false;
        self.diagnostics.clear();
        *Arc::make_mut(&mut self.angle_names) = names;
    }

    pub(crate) fn index_import(&mut self, alias: &str, module: &Program) {
        let types = module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Type(t) => Some(t.name.clone()),
                Item::Enum(e) => Some(e.name.clone()),
                _ => None,
            })
            .collect();
        Arc::make_mut(&mut self.angle_names)
            .imported_types
            .insert(alias.to_owned(), Some(types));
    }

    // Retain the same tokens, resolved imports and absolute source spans.
    // Replace syntax sites together with the AST so signature help, hover
    // and code generation all observe the same argument boundaries.
    pub(crate) fn reparse_fields(
        &mut self,
        fields: HashSet<Span>,
        tentative: HashSet<Span>,
    ) -> Program {
        let names = Arc::make_mut(&mut self.angle_names);
        names.field_comparisons.extend(fields);
        names.tentative_fields = tentative;
        self.ambiguous_members.clear();
        self.diagnostics.clear();
        self.pos = 0;
        self.depth = 0;
        self.depth_exceeded = false;
        self.pending_gt = None;
        self.next_expr = 0;
        if let Some(sites) = &mut self.sites {
            **sites = EditorSites::default();
        }
        self.program()
    }

    pub(super) fn with_generics<T>(
        &mut self,
        params: &[GenericParam],
        parse: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved = self.generic_names.len();
        self.generic_names
            .extend(params.iter().map(|p| p.name.clone()));
        let value = parse(self);
        self.generic_names.truncate(saved);
        value
    }

    pub(super) fn parameter_block(&mut self, params: &[Param]) -> Option<Block> {
        self.with_values(|p| {
            for param in params {
                p.bind_value(&param.name);
            }
            p.parse_block_body()
        })
    }

    // Only names shared by declarations and values can be ambiguous.
    pub(super) fn bind_value(&mut self, name: &str) {
        if self.type_name(name)
            || self.angle_names.functions.contains(name)
            || self.angle_names.imported_types.contains_key(name)
        {
            self.value_names.push(name.to_owned());
        }
    }

    pub(super) fn bind_pattern_values(&mut self, pattern: &Pattern) {
        match pattern {
            Pattern::Ident(name, _) => self.bind_value(name),
            Pattern::SomePat(inner, _) | Pattern::OkPat(inner, _) | Pattern::ErrPat(inner, _) => {
                self.bind_pattern_values(inner)
            }
            Pattern::Variant { args, .. } => {
                for arg in args {
                    self.bind_pattern_values(arg);
                }
            }
            _ => {}
        }
    }

    pub(super) fn with_values<T>(&mut self, parse: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.value_names.len();
        let result = parse(self);
        self.value_names.truncate(saved);
        result
    }

    pub(super) fn try_parse_type_args(
        &mut self,
        callee: &Expr,
        allow_struct_lit: bool,
    ) -> Option<Vec<TypeExpr>> {
        let saved_pos = self.pos;
        let saved_diags = self.diagnostics.len();
        let saved_depth_exceeded = self.depth_exceeded;
        let saved_pending_gt = self.pending_gt.clone();
        let saved_hints = self.format_hints.as_ref().map_or(0, Vec::len);
        let args = self.parse_possible_type_args(callee, allow_struct_lit);
        if args.is_none() {
            self.pos = saved_pos;
            self.depth_exceeded = saved_depth_exceeded;
            self.pending_gt = saved_pending_gt;
            if let Some(hints) = &mut self.format_hints {
                hints.truncate(saved_hints);
            }
            self.diagnostics.truncate(saved_diags);
        } else if let Some(hints) = &mut self.format_hints
            && let Some(args) = &args
            && args.len() > 1
            && args.iter().all(|ty| {
                matches!(ty,
                TypeExpr::Named { name, args, .. } if args.is_empty()
                    && (name.contains('.') || self.value_names.contains(name)))
            })
            && matches!(self.tokens[self.pos].kind, TokenKind::LParen)
        {
            // Standalone fmt does not load imports or check receivers.
            // Preserve spaced comparisons in these ambiguous cases.
            let prev = self.tokens[saved_pos - 1].span;
            let close = self.tokens[self.pos - 1].span;
            if prev.offset + prev.len < self.tokens[saved_pos].span.offset
                && close.offset + close.len < self.tokens[self.pos].span.offset
            {
                hints.truncate(saved_hints);
            }
        }
        args
    }

    fn parse_possible_type_args(
        &mut self,
        callee: &Expr,
        allow_struct_lit: bool,
    ) -> Option<Vec<TypeExpr>> {
        if !matches!(self.peek().kind, TokenKind::Lt) {
            return None;
        }
        self.consume_type_lt();
        self.skip_newlines();

        let mut args = Vec::new();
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

        if args.is_empty() || !self.is_type_gt() {
            return None;
        }
        self.consume_type_gt(); // '>'

        if args.len() > 1
            && matches!(self.peek().kind, TokenKind::LParen)
            && !self.is_angle_call(callee, &args)
        {
            return None;
        }
        let valid_follow = self.pending_gt.is_none()
            && (matches!(
                self.peek().kind,
                TokenKind::LParen
                    | TokenKind::Dot
                    | TokenKind::Question
                    | TokenKind::OptionalDot
                    | TokenKind::Coalesce
                    | TokenKind::PipeGt
                    | TokenKind::RParen
                    | TokenKind::Comma
                    | TokenKind::RBracket
                    | TokenKind::RBrace
                    | TokenKind::EqEq
                    | TokenKind::BangEq
                    | TokenKind::Newline
                    | TokenKind::Eof
            ) || self.starts_record_literal(allow_struct_lit));
        valid_follow.then_some(args)
    }

    // A bare call needs a function or builtin. Its name may also be
    // shadowed by a value, so check the argument types in either case.
    fn is_angle_call(&mut self, callee: &Expr, args: &[TypeExpr]) -> bool {
        if let Expr::Ident(name, _) = callee
            && !self.angle_names.functions.contains(name)
            && !crate::builtins::reserved_function(name)
        {
            return false;
        }
        if args.iter().all(|arg| self.plausible_type_arg(arg)) {
            if !args.iter().all(|arg| self.has_value_spelling(arg)) {
                return true;
            }
            match callee {
                Expr::Ident(name, _) if !self.value_names.contains(name) => return true,
                Expr::Member {
                    object,
                    field,
                    span,
                } if !self.angle_names.field_comparisons.contains(&span.source) => {
                    // Keep provisional comparisons in the candidate set
                    // until the checker has verified their receivers.
                    self.ambiguous_members
                        .insert(span.source, (object.id(), field.clone()));
                    return !self.angle_names.tentative_fields.contains(&span.source);
                }
                _ => {}
            }
        }
        // If the parentheses cannot be a grouped operand, keep a call
        // even for unknown types so the checker diagnoses the type name.
        if matches!(
            self.peek_at(1).kind,
            TokenKind::RParen | TokenKind::Mut | TokenKind::Take
        ) {
            return true;
        }
        let mut depth = 0usize;
        for token in &self.tokens[self.pos + 1..] {
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                TokenKind::Comma if depth == 0 => return true,
                // A comma inside a nested generic call is not evidence.
                TokenKind::Lt if depth == 0 => break,
                _ => {}
            }
        }
        false
    }

    fn has_value_spelling(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Named { name, args, .. } => {
                let root = name
                    .split_once('.')
                    .map_or(name.as_str(), |(alias, _)| alias);
                args.is_empty()
                    && (self.angle_names.constants.contains(root)
                        || self.value_names.iter().any(|value| value == root))
            }
            TypeExpr::Optional(inner, _) => self.has_value_spelling(inner),
            _ => false,
        }
    }

    fn plausible_type_arg(&self, ty: &TypeExpr) -> bool {
        let (name, args) = match ty {
            TypeExpr::Unit(_) => return true,
            TypeExpr::List(t, _) | TypeExpr::Optional(t, _) => {
                return self.plausible_type_arg(t);
            }
            TypeExpr::Named { name, args, .. } => (name, args),
        };
        !args.is_empty() || self.type_name(name)
    }

    fn type_name(&self, name: &str) -> bool {
        if let Some((alias, item)) = name.split_once('.') {
            return self
                .angle_names
                .imported_types
                .get(alias)
                .is_some_and(|types| types.as_ref().is_none_or(|names| names.contains(item)));
        }
        self.angle_names.types.contains(name)
            || self.generic_names.iter().any(|n| n == name)
            || matches!(name, "bool" | "char" | "str" | "f32" | "f64")
            || crate::numeric::int_bounds(name).is_some()
    }
}
