//! Optional document-local cross references. Only the editor asks the checker
//! to retain these. A local use is keyed by the same ID as borrow checking.
use super::{LoadedProgram, Span, analyze_with_bindings};
use crate::ast::{Expr, Item, Program, TypeExpr};
use std::collections::{HashMap, HashSet};

#[derive(PartialEq, Eq)]
enum Space {
    Module,
    Function(usize),
    Member(String),
}

pub(crate) struct Symbol {
    pub name: String,
    pub declaration: Span,
    pub editable: bool,
    pub field: bool,
    pub local_type: Option<TypeExpr>,
    space: Space,
    uses: Vec<Span>,
}

impl Symbol {
    pub fn is_local(&self) -> bool {
        matches!(self.space, Space::Function(_))
    }

    pub fn occurrences(&self, include_declaration: bool) -> Vec<Span> {
        let mut sites = self.uses.clone();
        if include_declaration {
            sites.push(self.declaration);
        }
        sites.sort_unstable_by_key(|s| s.offset);
        sites.dedup();
        sites
    }
}

#[derive(Default)]
pub(crate) struct Index {
    pub symbols: Vec<Symbol>,
    pub method_owners: HashMap<Span, String>,
    // Key by the member token, even for a partial or unresolved name.
    pub receivers: HashMap<Span, TypeExpr>,
    pub receiver_bounds: HashMap<Span, Vec<String>>,
    pub field_types: HashMap<Span, (String, TypeExpr)>,
    locals: HashMap<usize, usize>,
    globals: HashMap<String, usize>,
    members: HashMap<String, HashMap<String, usize>>,
    reserved: HashSet<String>,
    pub shorthand: HashSet<usize>,
    function: usize,
    errors: Vec<String>,
    incomplete: HashSet<String>,
}

impl Index {
    pub fn analyze(loaded: &LoadedProgram) -> (Option<Self>, Vec<crate::diagnostic::Diagnostic>) {
        let root = &loaded.modules[0];
        let mut index = Self::default();
        index.reserved.extend(root.imports.keys().cloned());
        index.items(&root.program);
        let (_, diagnostics, _) = analyze_with_bindings(loaded, false, Some(&mut index));
        for d in &diagnostics {
            if d.severity == crate::diagnostic::Severity::Error {
                // Duplicate declarations make the lookup itself ambiguous.
                if d.code == "E200" {
                    return (None, diagnostics);
                }
                index.errors.push(d.code.clone());
            }
        }
        if !index.errors.is_empty() {
            // A receiver with an unknown type could hide additional member uses.
            for s in &mut index.symbols {
                if matches!(s.space, Space::Member(_)) {
                    s.editable = false;
                }
            }
        }
        (Some(index), diagnostics)
    }

    fn add(
        &mut self,
        name: &str,
        declaration: Span,
        space: Space,
        field: bool,
        editable: bool,
    ) -> usize {
        let id = self.symbols.len();
        self.symbols.push(Symbol {
            name: name.into(),
            declaration,
            space,
            field,
            editable,
            local_type: None,
            uses: vec![],
        });
        id
    }

    fn items(&mut self, program: &Program) {
        for item in &program.items {
            let (name, span, editable) = match item {
                Item::Fn(f) => (&f.name, f.name_span, !f.is_pub && f.name != "main"),
                Item::Const(c) => (&c.name, c.span, !c.is_pub),
                Item::Type(t) => {
                    self.reserved.insert(t.name.clone());
                    let mut members = HashMap::new();
                    for field in &t.fields {
                        let id = self.add(
                            &field.name,
                            field.span,
                            Space::Member(t.name.clone()),
                            true,
                            !(t.is_pub && field.is_pub),
                        );
                        members.insert(field.name.clone(), id);
                    }
                    for f in &t.methods {
                        // A trait method can also be called through a bound. A
                        // document-only edit must not change its contract.
                        if !t.traits.is_empty() || members.contains_key(&f.name) {
                            continue;
                        }
                        let id = self.add(
                            &f.name,
                            f.name_span,
                            Space::Member(t.name.clone()),
                            false,
                            !(t.is_pub && f.is_pub),
                        );
                        members.insert(f.name.clone(), id);
                    }
                    self.members.insert(t.name.clone(), members);
                    continue;
                }
                Item::ExternFn(f) => {
                    self.reserved.insert(f.name.clone());
                    continue;
                }
                Item::Enum(e) => {
                    self.reserved.insert(e.name.clone());
                    continue;
                }
                Item::Trait(t) => {
                    self.reserved.insert(t.name.clone());
                    continue;
                }
                _ => continue,
            };
            let id = self.add(name, span, Space::Module, false, editable);
            self.globals.insert(name.clone(), id);
        }
    }

    pub(super) fn enter_function(&mut self, span: Span) {
        self.function = span.offset;
    }

    pub(super) fn local(&mut self, binding: usize, name: &str, span: Span, ty: Option<&TypeExpr>) {
        if name == "_" || name.starts_with('$') {
            return;
        }
        let id = self.add(name, span, Space::Function(self.function), false, true);
        self.symbols[id].local_type = ty.cloned();
        self.locals.insert(binding, id);
    }

    pub(super) fn local_use(&mut self, binding: usize, span: Span) {
        if let Some(&id) = self.locals.get(&binding) {
            self.symbols[id].uses.push(span);
        }
    }

    pub(super) fn value(&mut self, name: &str, span: Span) {
        if let Some(&id) = self.globals.get(name) {
            self.symbols[id].uses.push(span);
        }
    }

    pub(super) fn field(&mut self, owner: &str, name: &str, span: Span, shorthand: bool) {
        if shorthand {
            self.shorthand.insert(span.offset);
        }
        self.member_use(owner, name, span, true);
    }

    pub(super) fn method(&mut self, owner: &str, name: &str, span: Span) {
        self.method_owners.insert(span, owner.to_owned());
        self.member_use(owner, name, span, false);
    }

    fn member_use(&mut self, owner: &str, name: &str, span: Span, field: bool) {
        if let Some(&id) = self.members.get(owner).and_then(|m| m.get(name))
            && self.symbols[id].field == field
        {
            self.symbols[id].uses.push(span);
        }
    }

    // During error recovery the checker may skip an argument subtree. Never
    // return a partial set for a spelling with an unaccounted-for identifier.
    pub(super) fn check_coverage<'a>(&mut self, nodes: impl Iterator<Item = &'a Expr>) {
        let resolved: HashSet<_> = self
            .symbols
            .iter()
            .flat_map(|s| s.uses.iter().copied())
            .collect();
        for e in nodes {
            if let Expr::Ident(name, site) = e
                && !resolved.contains(&site.source)
            {
                self.incomplete.insert(name.clone());
            }
        }
    }

    pub fn select(&self, at: usize) -> Option<usize> {
        let mut selected = None;
        for (id, s) in self.symbols.iter().enumerate() {
            if std::iter::once(&s.declaration)
                .chain(&s.uses)
                .any(|p| (p.offset..=p.offset + p.len).contains(&at))
            {
                // A shorthand field names both the member and its source value.
                // Rename from an unambiguous use instead.
                if selected.replace(id).is_some()
                    || (!self.errors.is_empty() && self.incomplete.contains(&s.name))
                {
                    return None;
                }
            }
        }
        selected
    }

    pub fn name_available(&self, id: usize, name: &str) -> bool {
        let s = &self.symbols[id];
        if !s.editable || self.reserved.contains(name) {
            return false;
        }
        !self.symbols.iter().enumerate().any(|(other, candidate)| {
            id != other
                && candidate.name == name
                && (s.space == candidate.space
                    || matches!(
                        (&s.space, &candidate.space),
                        (Space::Module, Space::Function(_)) | (Space::Function(_), Space::Module)
                    ))
        })
    }

    // Reparse and re-resolve speculative edits. Offsets change, but the
    // declaration order and the binding of every use must stay identical.
    pub fn preserves(&self, updated: &Index, id: usize, new_name: &str) -> bool {
        self.errors == updated.errors
            && self.symbols.len() == updated.symbols.len()
            && self
                .symbols
                .iter()
                .zip(&updated.symbols)
                .enumerate()
                .all(|(i, (old, new))| {
                    let expected = if i == id { new_name } else { &old.name };
                    new.name == expected && old.uses.len() == new.uses.len()
                })
            && self.use_order() == updated.use_order()
    }

    fn use_order(&self) -> Vec<usize> {
        let mut uses: Vec<_> = self
            .symbols
            .iter()
            .enumerate()
            .flat_map(|(id, s)| s.uses.iter().map(move |p| (p.offset, !s.field, id)))
            .collect();
        uses.sort_unstable();
        uses.into_iter().map(|(_, _, id)| id).collect()
    }
}
