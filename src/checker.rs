use std::collections::{HashMap, HashSet};

use crate::ast::*;

mod access;
pub(crate) mod bindings;
mod calls;
mod capabilities;
mod clarity;
mod collections;
mod finalize;
mod flow;
use flow::Evaluation;
pub(crate) use flow::block_always_diverges;
mod inference;
mod naming;
mod native;
mod nominal;
mod patterns;
mod recursion;
mod specialize;
mod traits;
mod variants;
use crate::builtins::Query;
use crate::diagnostic::{Diagnostic, Span};
use crate::module::{LoadedModule, LoadedProgram, ModuleIndex, is_known_std_short_name};

#[derive(Debug, Clone)]
pub struct FnSig {
    instance: Option<Box<specialize::Instance>>,
    // llvm.cttz and llvm.ctlz have an immediate boolean second operand.
    immediate_flag: bool,
    // Concrete owner arguments are in the caller's scope. Substitute them
    // together with method arguments so neither can capture the other.
    owner_args: Vec<(String, TypeExpr)>,
    pub is_pub: bool,
    pub generic_params: Vec<GenericParam>,
    pub receiver: Receiver,
    pub params: Vec<(ParamMode, TypeExpr)>,
    pub ret_ty: Option<TypeExpr>,
}

#[derive(Debug, Clone)]
pub struct TypeInfo {
    pub is_pub: bool,
    pub generic_params: Vec<GenericParam>,
    pub fields: HashMap<String, TypeExpr>,
    pub field_order: Vec<String>,
    pub public_fields: HashSet<String>,
    pub methods: HashMap<String, FnSig>,
    pub traits: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EnumInfo {
    pub is_pub: bool,
    pub generic_params: Vec<GenericParam>,
    pub variants: HashMap<String, Vec<TypeExpr>>,
}

#[derive(Debug, Clone)]
pub struct TraitInfo {
    pub is_pub: bool,
    pub arity: usize,
    pub methods: HashMap<String, FnSig>,
}

#[derive(Debug, Clone, Default)]
pub struct SymbolTable {
    pub constants: HashMap<String, (bool, TypeExpr)>,
    const_sizes: HashMap<String, u64>,
    non_addressable: HashSet<String>,
    pub functions: HashMap<String, FnSig>,
    pub types: HashMap<String, TypeInfo>,
    pub enums: HashMap<String, EnumInfo>,
    pub traits: HashMap<String, TraitInfo>,
}

impl SymbolTable {
    fn has_generic_drop(&self) -> bool {
        self.types
            .values()
            .any(|t| !t.generic_params.is_empty() && is_destructor(&t.traits, "drop"))
    }
}

#[derive(Debug, Clone)]
struct LocalBinding {
    id: usize,
    borrowed: bool,
    mutable: bool,
    ty: Option<TypeExpr>,
    moved_at: Option<Span>,
}

type MoveSnapshot = Vec<HashMap<String, Option<Span>>>;

#[derive(Clone, Copy)]
enum Invocation<'a> {
    Once(&'a [CallArg]),
    Repeated,
    Fold(&'a CallArg),
}

impl<'a> Invocation<'a> {
    // Only direct inputs have source expressions that can receive a context.
    // A mapped element already has the list's fixed storage type.
    fn arguments(self) -> &'a [CallArg] {
        match self {
            Self::Once(args) => args,
            Self::Repeated => &[],
            Self::Fold(init) => std::slice::from_ref(init),
        }
    }
}

#[derive(Default)]
pub(crate) struct AngleFields {
    pub confirmed: HashSet<Span>,
    pub unresolved: HashSet<Span>,
}

/// Resolve only member calls whose arguments could all be names of
/// comparison operands. The ordinary checker supplies receiver identities
/// in the actual import graph. Discard this provisional pass's diagnostics.
pub(crate) fn angle_fields(
    dependencies: &[LoadedModule],
    module: &LoadedModule,
    candidates: &HashMap<Span, (ExprId, String)>,
) -> AngleFields {
    let modules = ModuleIndex::new(dependencies);
    let mut expandable_args = HashSet::new();
    let (mut checker, finite) = Checker::module_declarations(module);
    if !finite {
        return AngleFields::default();
    }
    checker.imports = modules.type_imports(module);
    let mut registry = HashMap::new();
    for id in checker.imports.values() {
        if registry.contains_key(id) {
            continue;
        }
        if let Some(dep) = modules.get(id) {
            let (c, finite) = Checker::module_declarations(dep);
            if !finite {
                return AngleFields::default();
            }
            registry.insert(id.clone(), c.symbols);
        }
    }
    checker.load_type_views(&modules, &registry);
    checker.expandable_args = Some(&mut expandable_args);
    checker.check_items(&module.program);
    let expandable_args = checker.expandable_args.as_deref();
    let mut result = AngleFields::default();
    for (&span, (receiver, field)) in candidates {
        let Some(TypeExpr::Named { name, .. }) = checker.checked.get(receiver) else {
            continue;
        };
        let Some(record) = checker.declared_type(name) else {
            // A provisional call can leave an unbound type parameter.
            // Only try expanding it if its enclosing call needs more arguments.
            if expandable_args.is_some_and(|args| args.contains(&span)) {
                result.unresolved.insert(span);
            }
            continue;
        };
        if record.fields.contains_key(field)
            && !record
                .methods
                .get(field)
                .is_some_and(|m| !m.generic_params.is_empty())
        {
            result.confirmed.insert(span);
        }
    }
    result
}

pub fn check_loaded_program(
    loaded: &LoadedProgram,
) -> (HashMap<String, SymbolTable>, Vec<Diagnostic>) {
    check_with_lints(loaded, false)
}

pub(crate) fn check_with_lints(
    loaded: &LoadedProgram,
    lint: bool,
) -> (HashMap<String, SymbolTable>, Vec<Diagnostic>) {
    let (symbols, diagnostics, _) = analyze(loaded, lint);
    (symbols, diagnostics)
}

pub(crate) fn analyze(
    loaded: &LoadedProgram,
    lint: bool,
) -> (
    HashMap<String, SymbolTable>,
    Vec<Diagnostic>,
    crate::typed::ProgramPlan,
) {
    analyze_with_bindings(loaded, lint, None)
}

fn analyze_with_bindings<'a>(
    loaded: &'a LoadedProgram,
    lint: bool,
    mut index: Option<&'a mut bindings::Index>,
) -> (
    HashMap<String, SymbolTable>,
    Vec<Diagnostic>,
    crate::typed::ProgramPlan,
) {
    let mut plan = crate::typed::ProgramPlan::new();
    let mut registry: HashMap<String, SymbolTable> = HashMap::new();
    let mut all_diags = Vec::new();

    let mut finite_layouts = true;
    // Pass 1: collect top-level signatures for every module
    for m in &loaded.modules {
        let (c, finite) = Checker::module_declarations(m);
        finite_layouts &= finite;
        registry.insert(m.id.clone(), c.symbols);
        all_diags.extend(c.diagnostics);
    }

    if !finite_layouts {
        return (registry, all_diags, plan);
    }

    // An imported generic can store a caller-defined resource.
    let has_generic_drop = registry.values().any(SymbolTable::has_generic_drop);
    let modules = loaded.index();
    let module_checker = |m: &'a crate::module::LoadedModule| {
        let mut c = Checker::new(&m.file);
        c.has_generic_drop = has_generic_drop;
        c.module_id = m.id.clone();
        c.imports = modules.type_imports(m);
        c.load_type_views(&modules, &registry);
        c.symbols = registry[&m.id].clone();
        c
    };
    let mut instances = Vec::new();
    let mut growth = HashMap::new();
    // Pass 2: type-check & borrow/move-check each module against the registry
    for m in &loaded.modules {
        let mut c = module_checker(m);
        if m.id.is_empty() {
            c.index = index.take();
        }
        c.lint = lint && !m.id.starts_with("std.");
        if c.lint {
            c.lint_names(&m.program);
        }
        c.check_trait_impls(&m.program);
        c.check_items(&m.program);
        if let Some(index) = &mut c.index {
            index.check_coverage(c.nodes.values().copied());
        }
        all_diags.extend(c.diagnostics);
        instances.append(&mut c.instances);
        growth.insert(m.id.as_str(), c.growth);
        plan.insert(m.id.clone(), c.plan);
    }

    specialize::check_instances(instances, &mut all_diags, |id| {
        let m = modules.get(id).unwrap();
        let mut checker = module_checker(m);
        checker.growth = growth.remove(id).unwrap_or_default();
        (&m.program, checker)
    });
    (registry, all_diags, plan)
}

pub struct Checker<'a> {
    index: Option<&'a mut bindings::Index>,
    file: &'a str,
    module_id: String,
    imports: HashMap<String, String>,
    registry: HashMap<String, SymbolTable>,
    pub symbols: SymbolTable,
    pub diagnostics: Vec<Diagnostic>,
    scopes: Vec<HashMap<String, LocalBinding>>,
    next_binding: usize,
    workers: Vec<(usize, ExprId)>,
    loans: Vec<(usize, PlacePath)>,
    plan: crate::typed::ModulePlan,
    checked: HashMap<ExprId, TypeExpr>,
    expandable_args: Option<&'a mut HashSet<Span>>,
    nodes: HashMap<ExprId, &'a Expr>,
    pending: HashSet<ExprId>,
    projected_moves: HashMap<ExprId, Span>,
    callback_returns: Option<Vec<(inference::Evidence, Span)>>,
    callback_exit_moves: Option<MoveSnapshot>,
    // Keep type-checking dead code, but do not forward its moves to a
    // reachable loop exit, callback return or following statement.
    reachable: bool,
    current_type: Option<String>,
    current_ret_ty: Option<TypeExpr>,
    current_generics: HashMap<String, Vec<String>>,
    specialization: specialize::Arguments,
    has_generic_drop: bool,
    instances: Vec<specialize::Instance>,
    growth: recursion::Growth,
    lint: bool,
    loop_depth: usize,
    loop_continue_moves: Vec<MoveSnapshot>,
    loop_break_moves: Vec<Option<MoveSnapshot>>,
}

impl<'a> Checker<'a> {
    pub fn new(file: &'a str) -> Self {
        Self {
            index: None,
            file,
            module_id: String::new(),
            imports: HashMap::new(),
            registry: HashMap::new(),
            symbols: SymbolTable::default(),
            diagnostics: Vec::new(),
            scopes: Vec::new(),
            next_binding: 0,
            workers: Vec::new(),
            loans: Vec::new(),
            current_type: None,
            plan: Default::default(),
            checked: HashMap::new(),
            expandable_args: None,
            nodes: HashMap::new(),
            pending: HashSet::new(),
            projected_moves: HashMap::new(),
            callback_returns: None,
            callback_exit_moves: None,
            reachable: true,
            current_ret_ty: None,
            current_generics: HashMap::new(),
            specialization: Default::default(),
            has_generic_drop: false,
            instances: Vec::new(),
            growth: Default::default(),
            lint: false,
            loop_depth: 0,
            loop_continue_moves: Vec::new(),
            loop_break_moves: Vec::new(),
        }
    }

    fn module_declarations(m: &'a LoadedModule) -> (Self, bool) {
        let mut checker = Self::new(&m.file);
        checker.module_id = m.id.clone();
        checker.imports = m.imports.clone();
        checker.collect_top_level(&m.program);
        let finite = checker.check_field_growth(&m.program);
        (checker, finite)
    }

    fn check_test(&mut self, td: &TestDecl) {
        let synth = td.function(format!("test \"{}\"", td.name));
        for p in &td.params {
            if p.name == "_"
                || p.mode != ParamMode::ReadOnly
                || !(is_int_type_expr(&p.ty) || named(&p.ty, "bool"))
            {
                self.error(
                    "E207",
                    p.span,
                    "generated test parameters must be named read-only integers or bool",
                );
            }
        }
        self.check_entry(&synth);
        self.check_fn(&synth, None);
    }

    pub fn check_program(mut self, program: &'a Program) -> (SymbolTable, Vec<Diagnostic>) {
        self.collect_top_level(program);
        if !self.check_field_growth(program) {
            return (self.symbols, self.diagnostics);
        }
        self.has_generic_drop = self.symbols.has_generic_drop();
        self.check_trait_impls(program);
        self.check_items(program);
        specialize::check_instances(self.instances, &mut self.diagnostics, |_| {
            let mut c = Checker::new(self.file);
            c.has_generic_drop = self.has_generic_drop;
            c.symbols = self.symbols.clone();
            c.growth = std::mem::take(&mut self.growth);
            (program, c)
        });
        (self.symbols, self.diagnostics)
    }

    fn index_receiver(&mut self, member: Span, ty: Option<&TypeExpr>) {
        let (Some(index), Some(ty)) = (&mut self.index, ty) else {
            return;
        };
        index.receivers.insert(member, ty.clone());
        if let TypeExpr::Named { name, args, .. } = ty
            && args.is_empty()
            && let Some(bounds) = self.current_generics.get(name)
        {
            index.receiver_bounds.insert(member, bounds.clone());
        }
    }

    fn check_method_visibility(&mut self, owner: &str, method: &str, sig: &FnSig, span: Span) {
        if let Some(index) = &mut self.index {
            index.method(owner, method, span);
        }
        if sig.is_pub {
            return;
        }
        if let Some((alias, _)) = owner.split_once('.')
            && self
                .imports
                .get(alias)
                .is_some_and(|id| id != &self.module_id)
        {
            self.error_hint(
                "E216",
                span,
                format!("method `{owner}.{method}` is private"),
                format!("mark `fn {method}` as `pub fn {method}` to export it"),
            );
        }
    }

    fn resolve_type_info(&mut self, name: &str, span: Span) -> Option<TypeInfo> {
        if let Some((alias, tname)) = name.split_once('.') {
            let Some(target_mod) = self.imports.get(alias).cloned() else {
                if is_known_std_short_name(alias) {
                    self.error_hint(
                        "E217",
                        span,
                        format!("module `std.{}` is not imported", alias),
                        format!("add `use std.{}` at the top of this file", alias),
                    );
                }
                return None;
            };
            let tinfo = self
                .registry
                .get(&target_mod)
                .and_then(|st| st.types.get(tname))
                .cloned()?;
            if !tinfo.is_pub && target_mod != self.module_id {
                self.error_hint(
                    "E216",
                    span,
                    format!("type `{}.{}` is private", target_mod, tname),
                    format!("mark `type {}` as `pub type` to export it", tname),
                );
            }
            Some(tinfo)
        } else {
            self.symbols.types.get(name).cloned()
        }
    }

    fn resolve_enum_info(&mut self, name: &str, span: Span) -> Option<EnumInfo> {
        if let Some((alias, ename)) = name.split_once('.') {
            let Some(target_mod) = self.imports.get(alias).cloned() else {
                if is_known_std_short_name(alias) {
                    self.error_hint(
                        "E217",
                        span,
                        format!("module `std.{}` is not imported", alias),
                        format!("add `use std.{}` at the top of this file", alias),
                    );
                }
                return None;
            };
            let einfo = self
                .registry
                .get(&target_mod)
                .and_then(|st| st.enums.get(ename))
                .cloned()?;
            if !einfo.is_pub && target_mod != self.module_id {
                self.error_hint(
                    "E216",
                    span,
                    format!("enum `{}.{}` is private", target_mod, ename),
                    format!("mark `enum {}` as `pub enum` to export it", ename),
                );
            }
            Some(einfo)
        } else {
            self.symbols.enums.get(name).cloned()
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

    fn check_function_name(&mut self, name: &str, span: Span) {
        if !self.module_id.starts_with("std.") && crate::builtins::reserved_function(name) {
            self.error_hint(
                "E200",
                span,
                format!("`{name}` is a reserved builtin function"),
                "choose a different top-level name or define a method",
            );
        }
    }

    fn collect_top_level(&mut self, program: &Program) {
        for item in &program.items {
            match item {
                Item::Const(c) => {
                    if named(&c.ty, "usize")
                        && let Expr::Int(value, _) = &c.value
                        && let Ok(size) = value.parse()
                    {
                        self.symbols.const_sizes.insert(c.name.clone(), size);
                    }
                    if self
                        .symbols
                        .constants
                        .insert(c.name.clone(), (c.is_pub, c.ty.clone()))
                        .is_some()
                    {
                        self.error("E200", c.span, format!("duplicate constant `{}`", c.name));
                    }
                }
                Item::Fn(f) => {
                    self.check_function_name(&f.name, f.span);
                    if self.symbols.functions.contains_key(&f.name) {
                        self.error(
                            "E200",
                            f.span,
                            format!("duplicate function declaration `{}`", f.name),
                        );
                    }
                    self.symbols
                        .functions
                        .insert(f.name.clone(), fn_sig(f, &self.module_id, false));
                }
                Item::ExternFn(ef) => {
                    if self.module_id == "std.native"
                        || matches!(ef.target, ExternalTarget::Indirect)
                        || matches!(&ef.target, ExternalTarget::Symbol(s) if s.starts_with("llvm."))
                    {
                        self.symbols.non_addressable.insert(ef.name.clone());
                    }
                    self.check_function_name(&ef.name, ef.span);
                    if !self.module_id.starts_with("std.") {
                        if ef.name == "__minst_live_alloc_count" {
                            if !ef.params.is_empty()
                                || !ef.ret_ty.as_ref().is_some_and(|ty| named(ty, "i64"))
                            {
                                self.error(
                                    "E207",
                                    ef.span,
                                    "`__minst_live_alloc_count` must have signature `() -> i64`",
                                );
                            }
                        } else if ef.name == "minst_main" || ef.name.starts_with("__minst_") {
                            self.error(
                                "E200",
                                ef.span,
                                format!("external symbol `{}` is reserved by the runtime", ef.name),
                            );
                        }
                    }
                    if self.symbols.functions.contains_key(&ef.name) {
                        self.error(
                            "E200",
                            ef.span,
                            format!("duplicate function declaration `{}`", ef.name),
                        );
                    }
                    self.symbols.functions.insert(
                        ef.name.clone(),
                        FnSig {
                            instance: None,
                            immediate_flag: matches!(&ef.target, ExternalTarget::Symbol(s)
                                if s.starts_with("llvm.cttz.") || s.starts_with("llvm.ctlz.")),
                            owner_args: Vec::new(),
                            is_pub: ef.is_pub,
                            generic_params: Vec::new(),
                            receiver: Receiver::None,
                            params: ef.params.iter().map(|p| (p.mode, p.ty.clone())).collect(),
                            ret_ty: ef.ret_ty.clone(),
                        },
                    );
                }
                Item::Type(t) => {
                    if self.type_name_taken(&t.name) {
                        self.error(
                            "E200",
                            t.span,
                            format!("duplicate or reserved type declaration `{}`", t.name),
                        );
                    }
                    let mut fields = HashMap::new();
                    let mut field_order = Vec::new();
                    for f in &t.fields {
                        if fields.contains_key(&f.name) {
                            self.error(
                                "E200",
                                f.span,
                                format!("duplicate field `{}` in type `{}`", f.name, t.name),
                            );
                        }
                        fields.insert(f.name.clone(), f.ty.clone());
                        field_order.push(f.name.clone());
                    }
                    let mut methods = HashMap::new();
                    for m in &t.methods {
                        if methods.contains_key(&m.name) {
                            self.error(
                                "E200",
                                m.span,
                                format!("duplicate method `{}` in type `{}`", m.name, t.name),
                            );
                        }
                        methods.insert(
                            m.name.clone(),
                            fn_sig(m, &self.module_id, !t.generic_params.is_empty()),
                        );
                    }
                    self.symbols.types.insert(
                        t.name.clone(),
                        TypeInfo {
                            is_pub: t.is_pub,
                            generic_params: t.generic_params.clone(),
                            fields,
                            field_order,
                            public_fields: t
                                .fields
                                .iter()
                                .filter(|f| f.is_pub)
                                .map(|f| f.name.clone())
                                .collect(),
                            methods,
                            traits: t.traits.clone(),
                        },
                    );
                }
                Item::Enum(e) => {
                    if self.type_name_taken(&e.name) {
                        self.error(
                            "E200",
                            e.span,
                            format!("duplicate or reserved enum declaration `{}`", e.name),
                        );
                    }
                    let mut variants = HashMap::new();
                    for v in &e.variants {
                        if variants.contains_key(&v.name) {
                            self.error(
                                "E200",
                                v.span,
                                format!("duplicate variant `{}` in enum `{}`", v.name, e.name),
                            );
                        }
                        variants.insert(v.name.clone(), v.fields.clone());
                    }
                    self.symbols.enums.insert(
                        e.name.clone(),
                        EnumInfo {
                            is_pub: e.is_pub,
                            generic_params: e.generic_params.clone(),
                            variants,
                        },
                    );
                }
                Item::Trait(tr) => {
                    if is_builtin_trait(&tr.name) || self.symbols.traits.contains_key(&tr.name) {
                        self.error(
                            "E200",
                            tr.span,
                            format!("duplicate or reserved trait declaration `{}`", tr.name),
                        );
                    }
                    let mut methods = HashMap::new();
                    for m in &tr.methods {
                        if m.body.is_some() {
                            self.error(
                                "E207",
                                m.name_span,
                                "trait methods declare a signature only",
                            );
                        }
                        if methods
                            .insert(m.name.clone(), fn_sig(m, &self.module_id, false))
                            .is_some()
                        {
                            self.error(
                                "E200",
                                m.name_span,
                                format!("duplicate method `{}` in trait `{}`", m.name, tr.name),
                            );
                        }
                    }
                    self.symbols.traits.insert(
                        tr.name.clone(),
                        TraitInfo {
                            is_pub: tr.is_pub,
                            arity: tr.generic_params.len(),
                            methods,
                        },
                    );
                }
                Item::Use(_) | Item::Test(_) => {}
            }
        }
        for item in &program.items {
            if let Item::Const(c) = item
                && (self.symbols.functions.contains_key(&c.name)
                    || self.symbols.types.contains_key(&c.name)
                    || self.symbols.enums.contains_key(&c.name)
                    || self.imports.contains_key(&c.name))
            {
                self.error(
                    "E200",
                    c.span,
                    format!("constant `{}` conflicts with another declaration", c.name),
                );
            }
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn check_parameters(&mut self, params: &[Param]) {
        self.check_parameter_names(params.iter().map(|p| (p.name.as_str(), p.span)));
    }

    fn check_parameter_names<'b>(&mut self, params: impl Iterator<Item = (&'b str, Span)>) {
        let mut seen = HashSet::new();
        for (name, at) in params {
            if name != "_" && !seen.insert(name) {
                self.error("E200", at, format!("duplicate parameter `{name}`"));
            }
        }
    }

    fn bind_source(&mut self, name: &str, span: Span, mutable: bool, ty: Option<TypeExpr>) {
        self.define_local(name.to_owned(), mutable, ty);
        if let Some(index) = &mut self.index {
            let ty = self
                .scopes
                .last()
                .and_then(|scope| scope.get(name))
                .and_then(|b| b.ty.as_ref());
            index.local(self.next_binding, name, span, ty);
        }
    }

    fn record_local(&mut self, name: &str, span: Span) {
        if self.index.is_some() {
            let id = self.lookup_local(name).map(|b| b.id);
            if let (Some(index), Some(id)) = (&mut self.index, id) {
                index.local_use(id, span);
            }
        }
    }

    fn define_local(&mut self, name: String, mutable: bool, ty: Option<TypeExpr>) {
        self.next_binding += 1;
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name,
                LocalBinding {
                    id: self.next_binding,
                    borrowed: false,
                    mutable,
                    ty,
                    moved_at: None,
                },
            );
        }
    }

    fn lookup_local(&self, name: &str) -> Option<&LocalBinding> {
        for scope in self.scopes.iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b);
            }
        }
        None
    }

    fn lookup_local_mut(&mut self, name: &str) -> Option<&mut LocalBinding> {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(b) = scope.get_mut(name) {
                return Some(b);
            }
        }
        None
    }

    fn snapshot_moves(&self) -> MoveSnapshot {
        self.scopes
            .iter()
            .map(|scope| scope.iter().map(|(k, b)| (k.clone(), b.moved_at)).collect())
            .collect()
    }

    fn restore_moves(&mut self, snap: &MoveSnapshot) {
        for (scope, saved) in self.scopes.iter_mut().zip(snap.iter()) {
            for (name, binding) in scope.iter_mut() {
                if let Some(&moved) = saved.get(name) {
                    binding.moved_at = moved;
                }
            }
        }
    }

    fn merge_moves_into(dst: &mut MoveSnapshot, src: &MoveSnapshot) {
        for (d_scope, s_scope) in dst.iter_mut().zip(src.iter()) {
            for (name, s_moved) in s_scope {
                if let Some(span) = s_moved
                    && let Some(slot) = d_scope.get_mut(name)
                    && slot.is_none()
                {
                    *slot = Some(*span);
                }
            }
        }
    }

    fn check_loop_outer_moves(
        &mut self,
        before: &MoveSnapshot,
        loop_back: &MoveSnapshot,
        context_msg: &str,
        hint: &str,
    ) {
        for (b_scope, a_scope) in before.iter().zip(loop_back.iter()) {
            for (name, before_moved) in b_scope {
                if before_moved.is_none()
                    && let Some(Some(move_span)) = a_scope.get(name)
                {
                    self.error_hint(
                        "E215",
                        *move_span,
                        format!("cannot move `{}` {}", name, context_msg),
                        hint,
                    );
                }
            }
        }
    }

    fn check_fn(&mut self, f: &FnDecl, owner_type: Option<&str>) {
        if let Some(index) = &mut self.index {
            index.enter_function(f.span);
        }
        self.current_type = owner_type.map(ToString::to_string);
        self.current_ret_ty = Some(f.ret_ty.clone().unwrap_or(TypeExpr::Unit(f.span)));
        self.current_generics.clear();
        let owner_gps = owner_type
            .and_then(|n| self.symbols.types.get(n))
            .map(|ti| ti.generic_params.clone())
            .unwrap_or_default();
        for gp in &owner_gps {
            self.current_generics
                .insert(gp.name.clone(), gp.bounds.clone());
        }
        self.declare_generics(&f.generic_params);
        self.growth.function = (!self.current_generics.is_empty()).then_some(f.name_span);
        self.check_parameters(&f.params);
        for p in &f.params {
            self.check_type_ref(&p.ty);
        }
        if let Some(ty) = &f.ret_ty {
            self.check_type_ref(ty);
        }
        self.push_scope();
        let owner_type_args: Vec<TypeExpr> = owner_gps
            .iter()
            .map(|gp| TypeExpr::Named {
                name: gp.name.clone(),
                args: Vec::new(),
                span: gp.span,
            })
            .collect();
        if let Some(mode) = f.receiver.mode() {
            let self_ty = owner_type.map(|n| TypeExpr::Named {
                name: n.to_string(),
                args: owner_type_args,
                span: f.span,
            });
            self.define_local("self".to_string(), mode == ParamMode::Mut, self_ty);
            if mode != ParamMode::Take {
                self.mark_borrowed("self");
            }
        }
        for p in &f.params {
            let mutable = matches!(p.mode, ParamMode::Mut);
            self.bind_source(&p.name, p.span, mutable, Some(p.ty.clone()));
            if p.mode != ParamMode::Take {
                self.mark_borrowed(&p.name);
            }
        }
        if let Some(body) = &f.body {
            self.reachable = true;
            self.check_block(body);
            self.finalize_values(body);
            if self.has_generic_drop {
                self.request_storage_drops(f, body);
            }
            self.plan.finish_function(body);
            if let Some(ret) = &f.ret_ty
                && !matches!(ret, TypeExpr::Unit(_))
                && !block_always_diverges(body)
            {
                self.error_hint(
                    "E221",
                    f.span,
                    format!(
                        "not all paths in `{}` return `{}`",
                        f.name,
                        format_type_expr(ret)
                    ),
                    "use explicit `return` on every path; a trailing expression is not a return",
                );
            }
        }
        self.pop_scope();
        self.finish_projections();
        self.growth.function = None;
        self.current_generics.clear();
        self.current_ret_ty = None;
        self.current_type = None;
    }

    fn check_block(&mut self, block: &Block) {
        self.push_scope();
        for stmt in &block.stmts {
            self.check_stmt(stmt);
        }
        self.pop_scope();
    }

    fn finish_loop(&mut self, before: MoveSnapshot, can_skip: bool) {
        self.loop_depth -= 1;
        let mut back = self.loop_continue_moves.pop().expect("loop back edge");
        if self.reachable {
            Self::merge_moves_into(&mut back, &self.snapshot_moves());
        }
        self.check_loop_outer_moves(&before, &back,
            "inside a loop because it may be used in a later iteration",
            "borrow without `take`, recreate the value inside the loop, or re-assign it before the next iteration");
        // Only break edges reach the successor of an unconditional loop.
        // A conditional loop can also execute zero times; a return never joins.
        let mut exits = self.loop_break_moves.pop().expect("loop exit edges");
        self.reachable = can_skip || exits.is_some();
        if let Some(ref mut breaks) = exits
            && can_skip
        {
            Self::merge_moves_into(breaks, &before);
        }
        self.restore_moves(exits.as_ref().unwrap_or(&before));
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::LetElse {
                pattern,
                value,
                otherwise,
                span,
            } => {
                let ty = self.check_expr(value);
                if let Some(ref t) = ty {
                    self.validate_pattern(pattern, t);
                    if self.is_place(value) && self.type_has_custom_drop(t) {
                        self.error(
                            "E215",
                            *span,
                            "cannot copy a move-only scrutinee; match it by borrowing instead",
                        );
                    }
                } else {
                    self.error(
                        "E207",
                        *span,
                        "cannot infer the pattern input type; bind a typed value first",
                    );
                }
                let success = self.snapshot_moves();
                let reachable = self.reachable;
                self.check_block(otherwise);
                if !block_always_diverges(otherwise) {
                    self.error("E207", *span, "`let ... else` failure must exit via return, break, continue or divergence");
                }
                self.restore_moves(&success);
                self.reachable = reachable;
                self.bind_pattern(pattern, ty.as_ref());
                if let Some(ty) = ty {
                    self.plan.bindings.insert(
                        *span,
                        crate::typed::Binding {
                            ty,
                            mode: crate::typed::Ownership::Owned,
                        },
                    );
                }
            }
            Stmt::Let {
                name_span,
                mutable,
                name,
                ty,
                value,
                span,
            } => {
                if let Some(t) = ty {
                    self.check_type_ref(t);
                }
                let inferred = self.check_expr(value);
                self.check_value_context(value, ty.as_ref().or(inferred.as_ref()));
                if self.lint
                    && let Expr::Call { callee, args, span } = value
                    && matches!(callee.as_ref(), Expr::Ident(name, _) if self.is_builtin_clone(name))
                    && args.len() == 1
                    && self.is_place(&args[0].expr)
                    && !self.is_copy_type(inferred.as_ref())
                {
                    self.warn_clone(span.source, "binding a place already copies it");
                }
                if let (Some(ann), Some(inf)) = (ty.as_ref(), inferred.as_ref())
                    && !self.types_compatible(ann, inf)
                    && !self.contextual(value, ann)
                {
                    self.error_hint(
                        "E207",
                        *span,
                        format!(
                            "type mismatch for `{}`: expected `{}`, found `{}`",
                            name,
                            format_type_expr(ann),
                            format_type_expr(inf)
                        ),
                        format!(
                            "provide a `{}` value or change the type annotation",
                            format_type_expr(ann)
                        ),
                    );
                }
                if ty.is_none()
                    && inferred.is_none()
                    && matches!(
                        value,
                        Expr::NoneLit(_)
                            | Expr::SomeExpr(..)
                            | Expr::OkExpr(..)
                            | Expr::ErrExpr(..)
                            | Expr::List(..)
                            | Expr::MatchExpr { .. }
                            | Expr::Fallback { .. }
                    )
                {
                    self.error_hint(
                        "E207",
                        value.span(),
                        "cannot infer a complete binding type",
                        "add an explicit type annotation",
                    );
                }
                let final_ty = ty.clone().or(inferred);
                self.store_resource(value, final_ty.as_ref());
                if let Some(ty) = final_ty.clone() {
                    self.plan.bindings.insert(
                        *span,
                        crate::typed::Binding {
                            ty,
                            mode: crate::typed::Ownership::Owned,
                        },
                    );
                }
                self.bind_source(name, *name_span, *mutable, final_ty);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                // Full reassignment `x = new_val` overwrites `x` (restoring it if previously moved).
                // Evaluate RHS first so `x = x` still reports use-after-move.
                if *op == AssignOp::Assign
                    && let Expr::Ident(name, site) = target
                    && self.lookup_local(name).is_some()
                {
                    self.record_local(name, site.source);
                    let rhs_ty = self.check_expr(value);
                    self.store_resource(value, rhs_ty.as_ref());
                    self.check_target_mutable(target, *span);
                    let lhs_ty = self.lookup_local(name).and_then(|b| b.ty.clone());
                    self.check_value_context(value, lhs_ty.as_ref());
                    if let (Some(lt), Some(rt)) = (lhs_ty.as_ref(), rhs_ty.as_ref())
                        && !self.types_compatible(lt, rt)
                        && !self.contextual(value, lt)
                    {
                        self.error(
                            "E207",
                            *span,
                            format!(
                                "cannot assign `{}` to `{}` of type `{}`",
                                format_type_expr(rt),
                                name,
                                format_type_expr(lt)
                            ),
                        );
                    }
                    if let Some(b) = self.lookup_local_mut(name) {
                        b.moved_at = None;
                    }
                    return;
                }
                let lhs_ty = self.check_expr(target);
                let depth = self.loans.len();
                self.loan(target);
                let rhs_ty = self.check_expr(value);
                self.check_value_context(value, lhs_ty.as_ref());
                self.store_resource(value, rhs_ty.as_ref());
                self.loans.truncate(depth);
                self.check_target_mutable(target, *span);
                if let (Some(l), Some(op)) = (&lhs_ty, op.binary()) {
                    let r = rhs_ty
                        .as_ref()
                        .filter(|_| !self.contextual(value, l))
                        .unwrap_or(l);
                    self.check_binary(op, l, r, *span);
                    if op == BinaryOp::Div && crate::constant::integer_zero(l, value) {
                        self.error("E225", value.span(), "integer division by zero");
                    }
                }
                if *op == AssignOp::Assign
                    && let (Some(lt), Some(rt)) = (lhs_ty.as_ref(), rhs_ty.as_ref())
                    && !self.types_compatible(lt, rt)
                    && !self.contextual(value, lt)
                {
                    self.error(
                        "E207",
                        *span,
                        format!(
                            "cannot assign `{}` to target of type `{}`",
                            format_type_expr(rt),
                            format_type_expr(lt)
                        ),
                    );
                }
            }
            Stmt::Return { value, span } => {
                if value.is_none() && !matches!(self.current_ret_ty, None | Some(TypeExpr::Unit(_)))
                {
                    self.error("E221", *span, "missing return value");
                }
                if self.callback_returns.is_some() {
                    self.callback_return(value.as_ref(), *span);
                    self.reachable = false;
                    return;
                }
                if let Some(v) = value {
                    // A callback can run again and still need its captures.
                    // Only a function exit ends the lifetime of all owned locals.
                    self.plan.record_return_payload(v);
                    let vty = self.check_expr(v);
                    self.store_resource(v, vty.as_ref());
                    self.check_value_context(v, self.current_ret_ty.clone().as_ref());
                    if let (Some(ret_ty), Some(actual)) = (self.current_ret_ty.clone(), vty)
                        && !self.types_compatible(&ret_ty, &actual)
                        && !self.contextual(v, &ret_ty)
                    {
                        self.error(
                            "E207",
                            *span,
                            format!(
                                "return type mismatch: expected `{}`, found `{}`",
                                format_type_expr(&ret_ty),
                                format_type_expr(&actual)
                            ),
                        );
                    }
                }
                self.reachable = false;
            }
            Stmt::If {
                cond,
                then_block,
                else_branch,
                ..
            } => {
                self.check_condition(cond);
                let before = self.snapshot_moves();
                let entry = self.reachable;
                self.check_block(then_block);
                let after_then = self.reachable.then(|| self.snapshot_moves());

                self.restore_moves(&before);
                self.reachable = entry;
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_block(b),
                        ElseBranch::If(s) => self.check_stmt(s),
                    }
                }
                if let Some(mut merged) = after_then {
                    if self.reachable {
                        Self::merge_moves_into(&mut merged, &self.snapshot_moves());
                    }
                    self.restore_moves(&merged);
                    self.reachable = true;
                }
            }
            Stmt::While { cond, body, .. } => {
                let entry = self.snapshot_moves();
                self.check_condition(cond);
                if self.reachable && flow::can_repeat(body) {
                    self.check_loop_outer_moves(
                        &entry,
                        &self.snapshot_moves(),
                        "in a repeated loop condition",
                        "borrow the value instead",
                    );
                }
                let before = self.snapshot_moves();
                let can_skip = self.reachable && !matches!(cond, Expr::Bool(true, _));
                self.loop_depth += 1;
                self.loop_continue_moves.push(before.clone());
                self.loop_break_moves.push(None);
                self.check_block(body);
                self.finish_loop(before, can_skip);
            }
            Stmt::Loop { body, .. } => {
                let before = self.snapshot_moves();
                self.loop_depth += 1;
                self.loop_continue_moves.push(before.clone());
                self.loop_break_moves.push(None);
                self.check_block(body);
                self.finish_loop(before, false);
            }
            Stmt::For {
                key,
                key_span,
                var,
                var_span,
                iter,
                body,
                ..
            } => {
                let mut key_ty = None;
                let elem_ty = if let Expr::Range { start, end, .. } = iter {
                    if key.is_some() {
                        self.error("E207", iter.span(), "a range has only one loop variable");
                    }
                    let lo = self.check_expr(start);
                    let hi = self.check_expr(end);
                    let literal = crate::numeric::integer_literal;
                    if !lo
                        .as_ref()
                        .is_some_and(|t| self.type_satisfies_bound(t, "Integer"))
                        || !hi
                            .as_ref()
                            .is_some_and(|t| self.type_satisfies_bound(t, "Integer"))
                        || (!literal(start)
                            && !literal(end)
                            && lo.as_ref().map(format_type_expr)
                                != hi.as_ref().map(format_type_expr))
                    {
                        self.error(
                            "E207",
                            iter.span(),
                            "range endpoints must have the same integer type",
                        );
                    }
                    let ty = if literal(start) { hi } else { lo };
                    if let Some(ref index) = ty {
                        self.check_value_context(start, Some(index));
                        self.check_value_context(end, Some(index));
                    }
                    ty
                } else {
                    match self.check_expr(iter) {
                        Some(TypeExpr::List(inner, _)) => {
                            key_ty = Some(TypeExpr::Named {
                                name: "usize".into(),
                                args: vec![],
                                span: iter.span(),
                            });
                            Some(*inner)
                        }
                        Some(TypeExpr::Named { name, mut args, .. })
                            if name == "Map" && args.len() == 2 && key.is_some() =>
                        {
                            let value = args.pop();
                            key_ty = args.pop();
                            value
                        }
                        Some(_) => {
                            self.error("E207", iter.span(), "use `for value in list`, `for i, value in list` or `for key, value in map`");
                            None
                        }
                        None => None,
                    }
                };
                let before = self.snapshot_moves();
                let can_skip = self.reachable;
                self.loop_depth += 1;
                self.loop_continue_moves.push(before.clone());
                self.loop_break_moves.push(None);
                self.push_scope();
                let depth = self.loans.len();
                self.loan(iter);
                self.borrow_projection(iter);
                if let (Some(name), Some(key_span)) = (key, key_span) {
                    if name == var && name != "_" {
                        self.error(
                            "E207",
                            iter.span(),
                            "loop variables must have distinct names",
                        );
                    }
                    self.bind_source(name, *key_span, false, key_ty);
                    self.mark_borrowed(name);
                }
                self.bind_source(var, *var_span, false, elem_ty);
                self.mark_borrowed(var);
                for s in &body.stmts {
                    self.check_stmt(s);
                }
                self.loans.truncate(depth);
                self.pop_scope();
                self.finish_loop(before, can_skip);
            }
            Stmt::Match { expr, arms, span } => {
                self.check_match(expr, arms, *span, false);
            }
            Stmt::Assert { cond, .. } => {
                self.check_condition(cond);
            }
            Stmt::Break(span) => {
                if self.loop_depth == 0 {
                    self.error("E209", *span, "`break` used outside of a loop");
                } else if self.reachable {
                    let cur = self.snapshot_moves();
                    if let Some(exit) = self.loop_break_moves.last_mut() {
                        if let Some(acc) = exit {
                            Self::merge_moves_into(acc, &cur);
                        } else {
                            *exit = Some(cur);
                        }
                    }
                }
                self.reachable = false;
            }
            Stmt::Continue(span) => {
                if self.loop_depth == 0 {
                    self.error("E209", *span, "`continue` used outside of a loop");
                } else if self.reachable {
                    let cur = self.snapshot_moves();
                    if let Some(acc) = self.loop_continue_moves.last_mut() {
                        Self::merge_moves_into(acc, &cur);
                    }
                }
                self.reachable = false;
            }
            Stmt::Expr(e, _) => {
                let ty = self.check_expr(e);
                if self.lint
                    && let Some(ty) = ty
                {
                    self.lint_discarded_call(e, &ty);
                    if ty.is_copy_primitive() && !matches!(ty, TypeExpr::Unit(_)) {
                        self.lint_unused_expression(e);
                    }
                }
            }
        }
    }

    fn check_match(
        &mut self,
        expr: &Expr,
        arms: &[MatchArm],
        span: Span,
        is_expr: bool,
    ) -> Option<TypeExpr> {
        let scrutinee_ty = self.check_expr(expr);
        let borrowed = self.borrow_projection(expr) || self.is_place(expr);
        let depth = self.loans.len();
        if !self.expr_is_copy(expr) {
            self.loan(expr);
        }
        if scrutinee_ty.is_none()
            && arms
                .iter()
                .any(|arm| matches!(arm.pattern, Pattern::Bool(..)))
        {
            self.error("E207", expr.span(), "expected a boolean scrutinee");
        }
        let before = self.snapshot_moves();
        let entry = self.reachable;
        let mut merged: Option<MoveSnapshot> = None;
        for arm in arms {
            self.reachable = entry;
            self.restore_moves(&before);
            self.push_scope();
            self.bind_pattern(&arm.pattern, scrutinee_ty.as_ref());
            if borrowed {
                for binding in self.scopes.last_mut().unwrap().values_mut() {
                    binding.borrowed = true;
                }
            }
            match &arm.body {
                MatchBody::Expr(e) => {
                    let t = self.check_expr(e);
                    if is_expr {
                        self.store_resource(e, t.as_ref());
                    } else if self.lint
                        && let Some(ty) = t
                    {
                        self.lint_discarded_call(e, &ty);
                    }
                }
                MatchBody::Block(b) => {
                    for s in &b.stmts {
                        self.check_stmt(s);
                    }
                }
            }
            self.pop_scope();
            if self.reachable {
                let arm_after = self.snapshot_moves();
                match &mut merged {
                    Some(acc) => Self::merge_moves_into(acc, &arm_after),
                    None => merged = Some(arm_after),
                }
            }
        }
        if let Some(final_moves) = merged {
            self.restore_moves(&final_moves);
            self.reachable = true;
        } else {
            self.restore_moves(&before);
        }

        if let Some(ref sty) = scrutinee_ty {
            self.check_match_exhaustiveness(sty, arms, span);
        }

        self.loans.truncate(depth);
        is_expr.then(|| self.join_arms(arms, span)).flatten()
    }

    fn check_condition(&mut self, expr: &Expr) {
        match self.check_expr(expr) {
            Some(t) if !named(&t, "bool") => self.error(
                "E207",
                expr.span(),
                format!(
                    "expected `bool` condition, found `{}`",
                    format_type_expr(&t)
                ),
            ),
            None => self.error("E207", expr.span(), "expected a `bool` condition"),
            _ => {}
        }
    }

    // A skipped operand cannot restore a moved binding. Conversely a path
    // that never reaches the join cannot move a binding on the remaining path.
    fn check_operand(&mut self, rhs: &Expr, evaluation: Evaluation) -> Option<TypeExpr> {
        if evaluation == Evaluation::Always {
            return self.check_expr(rhs);
        }
        let mut skipped = self.snapshot_moves();
        let entry = self.reachable;
        self.reachable &= evaluation != Evaluation::Never;
        let value = self.check_expr(rhs);
        if self.reachable {
            Self::merge_moves_into(&mut skipped, &self.snapshot_moves());
        }
        self.reachable = entry;
        self.restore_moves(&skipped);
        value
    }

    /// Evaluate exactly once in source order, then propagate the chosen
    /// representation to *both* trees. `fits` alone never validates a width.
    fn binary_operands(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        site: ExprSite,
    ) -> (Option<TypeExpr>, Option<TypeExpr>) {
        let lt = self.check_expr(left);
        // Aggregate operators still read the left value after evaluating
        // the right operand, which may call a consuming method on its owner.
        let depth = self.loans.len();
        if !self.expr_is_copy(left) {
            self.loan(left);
        }
        let rt = self.check_operand(right, Evaluation::binary(op, left));
        self.loans.truncate(depth);
        self.borrow_projection(left);
        self.borrow_projection(right);
        let equality = matches!(op, BinaryOp::Eq | BinaryOp::Neq);
        let common = match (&lt, &rt) {
            (Some(l), Some(r)) if self.types_compatible(l, r) => l,
            (_, Some(r)) if self.contextual(left, r) => r,
            (Some(l), _) if self.contextual(right, l) => l,
            (Some(l), Some(r)) => {
                self.check_binary(op, l, r, site.source);
                return (lt, rt);
            }
            _ => {
                self.error(
                    "E207",
                    site.source,
                    if equality {
                        "comparison needs a known, compatible operand type"
                    } else {
                        "invalid or unresolved binary operand"
                    },
                );
                return (lt, rt);
            }
        };
        self.check_binary(op, common, common, site.source);
        self.check_value_context(left, Some(common));
        self.check_value_context(right, Some(common));
        // Arithmetic may still acquire an outer contextual width. A comparison
        // returns bool, so its operand type must be retained independently.
        if equality
            || matches!(
                op,
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
            )
        {
            self.plan.operands.insert(site.id, common.clone());
        }
        (Some(common.clone()), Some(common.clone()))
    }

    fn check_binary(&mut self, op: BinaryOp, l: &TypeExpr, r: &TypeExpr, span: Span) {
        use BinaryOp::*;
        let valid = self.types_compatible(l, r)
            && match op {
                Eq | Neq => true,
                And | Or => named(l, "bool") && named(r, "bool"),
                Lt | Le | Gt | Ge => {
                    self.type_satisfies_bound(l, "Ord") && self.type_satisfies_bound(r, "Ord")
                }
                Add if named(l, "str") => named(r, "str"),
                BitAnd | BitOr | BitXor | Shl | Shr => {
                    self.type_satisfies_bound(l, "Integer")
                        && self.type_satisfies_bound(r, "Integer")
                }
                _ => {
                    self.type_satisfies_bound(l, "Numeric")
                        && self.type_satisfies_bound(r, "Numeric")
                }
            };
        if !valid {
            self.error(
                "E207",
                span,
                format!(
                    "invalid operands for {op:?}: `{}` and `{}`",
                    format_type_expr(l),
                    format_type_expr(r)
                ),
            );
        }
    }

    fn warn_clone(&mut self, span: Span, reason: &str) {
        let mut d = Diagnostic::error(
            "W201",
            self.file,
            span,
            format!("redundant `clone`: {reason}"),
        )
        .with_hint("use the argument directly without `clone`");
        d.severity = crate::diagnostic::Severity::Warning;
        self.diagnostics.push(d);
    }

    // Only literal expressions can acquire a contextual numeric width. Never
    // infer a conversion through a named value or an existing container.
    fn contextual(&self, e: &Expr, ty: &TypeExpr) -> bool {
        match (e, ty) {
            (Expr::Call { .. }, t) if self.is_inferred_parse(e) => self.parse_target(t),
            (Expr::Call { .. }, t) if self.is_inferred_map(e) => Self::map_target(t),
            (Expr::Int(..), t) => self.type_satisfies_bound(t, "Integer"),
            (Expr::Float(..), t) => named(t, "f32") || named(t, "f64"),
            (Expr::Unary { expr, .. }, t) => self.contextual(expr, t),
            (
                Expr::Binary {
                    op, left, right, ..
                },
                t,
            ) if op.propagates_width() => self.contextual(left, t) && self.contextual(right, t),
            (Expr::NoneLit(_), TypeExpr::Optional(..)) => true,
            (Expr::SomeExpr(v, _), TypeExpr::Optional(t, _)) => self.fits(v, t),
            (Expr::OkExpr(v, _) | Expr::ErrExpr(v, _), TypeExpr::Named { name, args, .. })
                if name == "Result" && args.len() == 2 =>
            {
                self.fits(v, &args[usize::from(matches!(e, Expr::ErrExpr(..)))])
            }
            (Expr::List(xs, _), TypeExpr::List(t, _)) => xs.iter().all(|x| self.fits(x, t)),
            (Expr::Fallback { input, default, .. }, t) if matches!(**input, Expr::NoneLit(_)) => {
                self.fits(default, t)
            }
            (Expr::MatchExpr { arms, .. }, t) => arms.iter().all(|arm| match &arm.body {
                MatchBody::Expr(x) => self.fits(x, t),
                MatchBody::Block(b) => block_always_diverges(b) || matches!(t, TypeExpr::Unit(_)),
            }),
            _ => false,
        }
    }

    fn fits(&self, e: &Expr, t: &TypeExpr) -> bool {
        // No recorded type is not a wildcard: partial constructors must match
        // the shape and payload of the type supplied by the opposite branch.
        self.checked
            .get(&e.id())
            .is_some_and(|actual| self.types_compatible(t, actual))
            || self.contextual(e, t)
    }

    fn is_inferred_parse(&self, e: &Expr) -> bool {
        matches!(e, Expr::Call { callee, .. } if matches!(callee.as_ref(), Expr::Ident(name, _) if name == "parse" && !self.symbols.functions.contains_key(name)))
    }

    fn is_inferred_map(&self, e: &Expr) -> bool {
        let Expr::Call { callee, .. } = e else {
            return false;
        };
        let Expr::Member { object, field, .. } = callee.as_ref() else {
            return false;
        };
        // The built-in leaves its type unresolved until context supplies
        // both arguments. Methods and imported functions named Map.new
        // already have a checked result, even after a local scope ends.
        field == "new"
            && matches!(object.as_ref(), Expr::Ident(name, _) if name == "Map")
            && !self.checked.contains_key(&e.id())
    }

    fn map_target(ty: &TypeExpr) -> bool {
        matches!(ty, TypeExpr::Named { name, args, .. } if name == "Map" && args.len() == 2)
    }

    fn parse_target(&self, ty: &TypeExpr) -> bool {
        matches!(ty, TypeExpr::Named { name, args, .. } if name == "Result" && args.len() == 2
            && self.is_valid_parse_target(&args[0]) && named(&args[1], "str"))
    }

    fn check_value_context(&mut self, e: &Expr, ty: Option<&TypeExpr>) {
        // Remember the last contextual choice. Width validation must wait for
        // the entire expression, including sibling arms, to be resolved.
        if let Some(t) = ty {
            self.plan.values.insert(e.id(), t.clone());
        }
        match (e, ty) {
            (Expr::Call { .. }, Some(t)) if self.is_inferred_map(e) => {
                if !Self::map_target(t) {
                    self.error("E207", e.span(), "`Map.new()` needs a `Map<K, V>` target");
                }
            }
            (Expr::Call { .. }, Some(t)) if self.is_inferred_parse(e) => {
                if !self.parse_target(t) {
                    self.error(
                        "E207",
                        e.span(),
                        "`parse` needs a supported `Result<T, str>` target",
                    );
                }
            }
            (Expr::Call { callee, args, .. }, _)
                if args.len() == 1
                    && matches!(callee.as_ref(), Expr::Ident(name, _) if self.is_builtin_clone(name)) =>
            {
                // A partial constructor (e.g. ok(x) or []) has no complete
                // type when check_clone first sees it.
                if !self.checked.contains_key(&e.id())
                    && let Some(t) = ty
                {
                    self.check_clone_target(t, e.span());
                }
                self.check_value_context(&args[0].expr, ty);
            }
            (Expr::List(es, _), Some(TypeExpr::List(item, _))) => {
                for x in es {
                    self.check_value_context(x, Some(item));
                }
            }
            (Expr::SomeExpr(x, _), Some(TypeExpr::Optional(item, _))) => {
                self.check_value_context(x, Some(item))
            }
            (
                Expr::OkExpr(x, _) | Expr::ErrExpr(x, _),
                Some(TypeExpr::Named { name, args, .. }),
            ) if name == "Result" => {
                let payload = args.get(usize::from(matches!(e, Expr::ErrExpr(..))));
                if payload.is_some_and(|t| !self.fits(x, t)) {
                    self.error(
                        "E207",
                        x.span(),
                        "result payload must match its declared type",
                    );
                }
                self.check_value_context(x, payload)
            }
            (Expr::NoneLit(_), Some(TypeExpr::Optional(..))) => {}
            (
                Expr::OkExpr(..)
                | Expr::ErrExpr(..)
                | Expr::NoneLit(_)
                | Expr::List(..)
                | Expr::SomeExpr(..),
                Some(t),
            ) => self.error(
                "E207",
                e.span(),
                format!("constructor does not produce `{}`", format_type_expr(t)),
            ),
            (Expr::Fallback { input, default, .. }, Some(t))
                if matches!(**input, Expr::NoneLit(_)) =>
            {
                self.plan.values.insert(
                    input.id(),
                    TypeExpr::Optional(Box::new(t.clone()), input.span()),
                );
                if !self.fits(default, t) {
                    self.error(
                        "E207",
                        default.span(),
                        "`??` fallback must match the expected type",
                    );
                }
                self.check_value_context(default, Some(t));
            }
            (Expr::MatchExpr { arms, .. }, _) => {
                for arm in arms {
                    if let MatchBody::Expr(x) = &arm.body {
                        self.check_value_context(x, ty);
                    }
                }
            }
            (
                Expr::Binary {
                    op, left, right, ..
                },
                _,
            ) if op.propagates_width() => {
                // A cast is a boundary. Grouping within an arithmetic tree isn't.
                self.check_value_context(left, ty);
                self.check_value_context(right, ty);
            }
            (Expr::Unary { op, expr, span }, _) => {
                // A partial constructor had no type during check_expr. Its
                // eventual context cannot turn it into a numeric operand.
                if *op == UnaryOp::Neg
                    && !self.checked.contains_key(&expr.id())
                    && let Some(t) = ty
                    && !self.type_satisfies_bound(t, "Numeric")
                {
                    self.error("E207", span.source, "unary `-` requires a number");
                }
                // Finalization checks the signed token as a unit (-128: i8).
                self.check_value_context(expr, ty)
            }
            _ => {}
        }
    }

    fn is_builtin_clone(&self, name: &str) -> bool {
        name == "clone" && !self.symbols.functions.contains_key(name)
    }

    fn removed_clone_method(&mut self, span: Span) {
        self.error_hint(
            "E224",
            span,
            "`.clone()` is no longer a built-in method",
            "replace `x.clone()` with `clone(x)` or `x |> clone`",
        );
    }

    // Direct calls and higher-order callbacks share the same inferred signature.
    fn check_clone(
        &mut self,
        arg_tys: &[Option<TypeExpr>],
        type_args: &[TypeExpr],
        span: Span,
    ) -> Option<TypeExpr> {
        if !type_args.is_empty() {
            self.error("E212", span, "`clone` infers its type from its argument");
        }
        let [ty] = arg_tys else {
            self.error(
                "E204",
                span,
                format!("`clone` expects 1 argument, found {}", arg_tys.len()),
            );
            return None;
        };
        if let Some(t) = ty {
            self.check_clone_target(t, span);
        }
        ty.clone()
    }

    fn check_clone_target(&mut self, ty: &TypeExpr, span: Span) {
        if self.type_has_custom_drop(ty) {
            self.error_hint(
                "E215",
                span,
                "cannot clone a move-only `Drop` resource",
                "borrow the resource, move it once, or create a new resource",
            );
        }
    }

    // Mirror emit_owned_value at every storage boundary, not just `let`.
    fn store_resource(&mut self, value: &Expr, ty: Option<&TypeExpr>) {
        if !ty.is_some_and(|t| self.type_has_custom_drop(t)) {
            return;
        }
        match value {
            Expr::Ident(name, span) => {
                if self
                    .lookup_local(name)
                    .is_some_and(|b| b.moved_at.is_some())
                {
                    // A constructor can evaluate all operands before storing
                    // them. Only report a move missed by operand checking.
                    if self
                        .diagnostics
                        .last()
                        .is_some_and(|d| d.code == "E215" && d.span == span.source)
                    {
                        return;
                    }
                    self.error(
                        "E215",
                        span.source,
                        format!("resource `{name}` was already moved"),
                    );
                } else {
                    self.mark_binding_moved(name, span.source);
                }
            }
            Expr::Member { .. } | Expr::Index { .. } if self.is_place(value) => {
                self.error("E215", value.span(), "cannot transfer a move-only field or indexed element; move the whole value or use pop");
            }
            _ => {}
        }
    }

    fn store_arguments(&mut self, args: &[CallArg], types: &[Option<TypeExpr>]) {
        for (arg, ty) in args.iter().zip(types) {
            self.store_resource(&arg.expr, ty.as_ref());
        }
    }

    fn mark_binding_moved(&mut self, name: &str, span: Span) {
        self.check_loan_write(
            &PlacePath {
                root: name.to_owned(),
                segs: Vec::new(),
            },
            span,
        );
        if self.lookup_local(name).is_some_and(|b| b.borrowed) {
            self.error_hint(
                "E215",
                span,
                if name.starts_with("$chain") {
                    "cannot consume a borrowed receiver through `?.`".to_owned()
                } else {
                    format!("cannot move borrowed binding `{name}`")
                },
                "borrow the value or clone it if it is copyable",
            );
            return;
        }
        if let Some(b) = self.lookup_local_mut(name)
            && b.moved_at.is_none()
        {
            b.moved_at = Some(span);
        }
    }

    fn bind_pattern(&mut self, pat: &Pattern, expected_ty: Option<&TypeExpr>) {
        self.bind_pattern_inner(pat, expected_ty, &mut HashSet::new());
    }

    fn bind_pattern_inner<'p>(
        &mut self,
        pat: &'p Pattern,
        expected_ty: Option<&TypeExpr>,
        names: &mut HashSet<&'p str>,
    ) {
        match pat {
            Pattern::Wildcard(_)
            | Pattern::Int(_, _)
            | Pattern::Bool(_, _)
            | Pattern::Str(_, _)
            | Pattern::Char(_, _)
            | Pattern::NonePat(_) => {}
            Pattern::Ident(name, span) => {
                if !names.insert(name) {
                    self.error(
                        "E200",
                        *span,
                        format!("duplicate binding `{name}` in pattern"),
                    );
                }
                self.bind_source(name, *span, false, expected_ty.cloned());
            }
            Pattern::SomePat(inner, _) => {
                let inner_ty = match expected_ty {
                    Some(TypeExpr::Optional(t, _)) => Some(t.as_ref()),
                    _ => None,
                };
                self.bind_pattern_inner(inner, inner_ty, names);
            }
            Pattern::OkPat(inner, _) => {
                let inner_ty = match expected_ty {
                    Some(TypeExpr::Named { name, args, .. })
                        if name == "Result" && !args.is_empty() =>
                    {
                        Some(&args[0])
                    }
                    _ => None,
                };
                self.bind_pattern_inner(inner, inner_ty, names);
            }
            Pattern::ErrPat(inner, _) => {
                let inner_ty = match expected_ty {
                    Some(TypeExpr::Named { name, args, .. })
                        if name == "Result" && args.len() >= 2 =>
                    {
                        Some(&args[1])
                    }
                    _ => None,
                };
                self.bind_pattern_inner(inner, inner_ty, names);
            }
            Pattern::Variant {
                enum_name,
                variant,
                args,
                span,
            } => {
                if let Some(einfo) = self.resolve_enum_info(enum_name, *span) {
                    if let Some(field_tys) = einfo.variants.get(variant) {
                        if args.len() != field_tys.len() {
                            self.error(
                                "E204",
                                *span,
                                format!(
                                    "variant `{}.{}` expects {} field(s), found {}",
                                    enum_name,
                                    variant,
                                    field_tys.len(),
                                    args.len()
                                ),
                            );
                        }
                        let mut subst = HashMap::new();
                        if let Some(TypeExpr::Named { args: eargs, .. }) = expected_ty {
                            for (gp, ta) in einfo.generic_params.iter().zip(eargs.iter()) {
                                subst.insert(gp.name.clone(), ta.clone());
                            }
                        }
                        for (p, ty) in args.iter().zip(field_tys.iter()) {
                            let sub_ty = if subst.is_empty() {
                                ty.clone()
                            } else {
                                substitute_type_expr(ty, &subst)
                            };
                            self.bind_pattern_inner(p, Some(&sub_ty), names);
                        }
                    } else {
                        self.error(
                            "E206",
                            *span,
                            format!("unknown variant `{}` on enum `{}`", variant, enum_name),
                        );
                    }
                } else {
                    self.error("E206", *span, format!("unknown enum `{}`", enum_name));
                }
            }
        }
    }

    fn is_place(&self, expr: &Expr) -> bool {
        expr.place_root()
            .is_some_and(|name| self.lookup_local(name).is_some())
    }

    fn local_path(&self, expr: &Expr) -> Option<PlacePath> {
        extract_place(expr).filter(|p| self.lookup_local(&p.root).is_some())
    }

    // A method can mutate an owned temporary receiver. Explicit mut
    // arguments and assignment targets must name writable storage.
    fn check_mutable_receiver(&mut self, receiver: &Expr, span: Span) {
        if matches!(receiver, Expr::Ident(name, _) if name.starts_with("$chain")) {
            self.error(
                "E201",
                span,
                "cannot mutate a borrowed receiver through `?.`",
            );
        } else if self.is_place(receiver) {
            self.check_target_mutable(receiver, span);
        }
    }

    fn check_target_mutable(&mut self, target: &Expr, span: Span) {
        let Some(place) = self.local_path(target) else {
            // A missing identifier already has a name-resolution diagnostic.
            if !matches!(target, Expr::Ident(..)) || self.checked.contains_key(&target.id()) {
                self.error_hint(
                    "E201",
                    target.span(),
                    "expected writable storage",
                    "use a mutable local, field or indexed element",
                );
            }
            return;
        };
        self.check_loan_write(&place, span);
        let root = place.root;
        if self.lookup_local(&root).is_some_and(|b| !b.mutable) {
            let hint = if root == "self" {
                "change method receiver from `self` to `mut self`".to_string()
            } else {
                format!("declare `{root}` with `var` instead of `let`, or mark parameter as `mut`")
            };
            self.error_hint(
                "E201",
                span,
                format!("cannot mutate immutable binding `{root}`"),
                hint,
            );
        }
    }

    fn check_expr(&mut self, expr: &Expr) -> Option<TypeExpr> {
        let ty = self.check_expr_inner(expr);
        if let Some(t) = &ty {
            self.check_projection(expr, t);
            self.checked.insert(expr.id(), t.clone());
        } else if self.is_inferred_parse(expr)
            || self.is_inferred_map(expr)
            || matches!(
                expr,
                Expr::NoneLit(_)
                    | Expr::SomeExpr(..)
                    | Expr::OkExpr(..)
                    | Expr::ErrExpr(..)
                    | Expr::List(..)
                    | Expr::MatchExpr { .. }
                    | Expr::Fallback { .. }
            )
        {
            self.pending.insert(expr.id());
        }
        ty
    }

    fn check_expr_inner(&mut self, expr: &Expr) -> Option<TypeExpr> {
        match expr {
            Expr::Int(_, s) => Some(TypeExpr::Named {
                name: "i32".to_string(),
                args: Vec::new(),
                span: s.source,
            }),
            Expr::Float(_, s) => Some(TypeExpr::Named {
                name: "f64".to_string(),
                args: Vec::new(),
                span: s.source,
            }),
            Expr::Bool(_, s) => Some(TypeExpr::Named {
                name: "bool".to_string(),
                args: Vec::new(),
                span: s.source,
            }),
            Expr::Char(_, s) => Some(TypeExpr::Named {
                name: "char".to_string(),
                args: Vec::new(),
                span: s.source,
            }),
            Expr::Str(parts, s) => {
                for p in parts {
                    if let StrPart::Expr(e) = p {
                        self.check_expr(e);
                        self.borrow_projection(e);
                    }
                }
                Some(TypeExpr::Named {
                    name: "str".to_string(),
                    args: Vec::new(),
                    span: s.source,
                })
            }
            Expr::NoneLit(_) => None,
            Expr::SomeExpr(inner, s) => {
                let inner_ty = self.check_expr(inner);
                self.store_resource(inner, inner_ty.as_ref());
                inner_ty.map(|t| TypeExpr::Optional(Box::new(t), s.source))
            }
            Expr::OkExpr(inner, _) | Expr::ErrExpr(inner, _) => {
                let ty = self.check_expr(inner);
                self.store_resource(inner, ty.as_ref());
                None
            }
            Expr::Ident(name, span) => {
                if name == "_" {
                    self.error_hint(
                        "E210",
                        span.source,
                        "unsupported `_` position; use a direct pipeline input or one read-only callback hole",
                        "use `x |> sub(10, _)` or an explicit `(v) => ...` callback",
                    );
                    return None;
                }
                if let Some(b) = self.lookup_local(name).cloned() {
                    if let Some(index) = &mut self.index {
                        index.local_use(b.id, span.source);
                    }
                    self.check_capture(name, &b, span.source);
                    if b.ty.is_none() {
                        self.error_hint(
                            "E207",
                            span.source,
                            format!("cannot infer the type of `{name}` before this use"),
                            "annotate the binding or callback parameter",
                        );
                    }
                    if let Some(move_span) = b.moved_at {
                        self.error_hint(
                            "E215",
                            span.source,
                            format!(
                                "use of moved value `{}` (moved at line {}, col {})",
                                name, move_span.line, move_span.col
                            ),
                            if name == "self" {
                                "use `self` before transferring it or borrow it instead".to_owned()
                            } else {
                                format!(
                                    "borrow `{name}` instead of consuming it, or re-assign `{name}` before using it again"
                                )
                            },
                        );
                    }
                    return b.ty;
                }
                if let Some((_, ty)) = self.symbols.constants.get(name) {
                    if let Some(index) = &mut self.index {
                        index.value(name, span.source);
                    }
                    return Some(ty.clone());
                }
                if self.symbols.functions.contains_key(name)
                    || self.symbols.types.contains_key(name)
                    || self.symbols.enums.contains_key(name)
                    || matches!(
                        name.as_str(),
                        "print"
                            | "eprint"
                            | "len"
                            | "is_empty"
                            | "contains"
                            | "get"
                            | "Map"
                            | "size_of"
                            | "parse"
                            | "clone"
                            | "replace"
                            | "swap"
                    )
                {
                    self.error_hint(
                        "E207",
                        span.source,
                        "a declaration is not a first-class value",
                        "call it directly or pass a function as a supported callback",
                    );
                    return None;
                }
                if let Some(sugg) = self.suggest_ident(name) {
                    self.error_hint(
                        "E206",
                        span.source,
                        format!("unknown identifier `{}`", name),
                        format!("did you mean `{}`?", sugg),
                    );
                } else {
                    self.error(
                        "E206",
                        span.source,
                        format!("unknown identifier `{}`", name),
                    );
                }
                None
            }
            Expr::List(elems, s) => {
                for e in elems {
                    let t = self.check_expr(e);
                    self.store_resource(e, t.as_ref());
                }
                self.join_items(elems, s.source)
            }
            Expr::StructLit {
                base,
                name,
                type_args,
                fields,
                span,
            } => {
                for t in type_args {
                    self.check_type_ref(t);
                }
                let Some(tinfo) = self.resolve_type_info(name, span.source) else {
                    if !name.contains('.') {
                        let sugg = crate::diagnostic::suggest_closest(
                            name,
                            self.symbols.types.keys().map(String::as_str),
                        );
                        if let Some(s) = sugg {
                            self.error_hint(
                                "E206",
                                span.source,
                                format!("unknown type `{}`", name),
                                format!("did you mean `{}`?", s),
                            );
                        } else {
                            self.error("E206", span.source, format!("unknown type `{}`", name));
                        }
                    } else if let Some((alias, _)) = name.split_once('.')
                        && (self.imports.contains_key(alias) || !is_known_std_short_name(alias))
                    {
                        // resolve_type_info already diagnosed a missing std import.
                        self.error("E206", span.source, format!("unknown type `{}`", name));
                    }
                    if let Some(base) = base {
                        self.check_expr(base);
                    }
                    for (_, v, _) in fields {
                        self.check_expr(v);
                    }
                    return None;
                };
                self.check_field_visibility(name, &tinfo, None, span.source);
                if !type_args.is_empty() && type_args.len() != tinfo.generic_params.len() {
                    self.error(
                        "E212",
                        span.source,
                        format!(
                            "type `{}` expects {} generic type argument(s), found {}",
                            name,
                            tinfo.generic_params.len(),
                            type_args.len()
                        ),
                    );
                }
                let gp_names: HashSet<&str> = tinfo
                    .generic_params
                    .iter()
                    .map(|gp| gp.name.as_str())
                    .collect();
                let mut subst: HashMap<String, TypeExpr> = HashMap::new();
                for (gp, ta) in tinfo.generic_params.iter().zip(type_args.iter()) {
                    subst.insert(gp.name.clone(), ta.clone());
                }

                if let Some(expr) = base {
                    if fields.is_empty() {
                        self.error(
                            "E208",
                            span.source,
                            "record update must replace at least one field",
                        );
                    }
                    match self.check_expr(expr) {
                        Some(ty @ TypeExpr::Named { .. }) => {
                            if self.type_has_custom_drop(&ty) {
                                self.error(
                                    "E215",
                                    expr.span(),
                                    "cannot update a move-only record by copying",
                                );
                            }
                            if let TypeExpr::Named {
                                name: source, args, ..
                            } = ty
                            {
                                if !self.same_declaration(&source, name)
                                    || (!type_args.is_empty()
                                        && (type_args.len() != args.len()
                                            || type_args
                                                .iter()
                                                .zip(&args)
                                                .any(|(t, a)| !self.types_compatible(t, a))))
                                {
                                    self.error(
                                        "E207",
                                        expr.span(),
                                        "record update source must have the same concrete type",
                                    );
                                }
                                for (gp, t) in tinfo.generic_params.iter().zip(args) {
                                    subst.insert(gp.name.clone(), t);
                                }
                            }
                        }
                        _ => self.error("E207", expr.span(), "expected a record update source"),
                    }
                }
                let mut seen = HashSet::new();
                let mut field_val_tys: Vec<(&str, Option<TypeExpr>, Span, &Expr)> = Vec::new();
                for (fname, val, fspan) in fields {
                    if let Some(index) = &mut self.index {
                        index.field(name, fname, *fspan, val.span() == *fspan);
                    }
                    if seen.contains(fname.as_str()) {
                        self.error("E208", *fspan, format!("duplicate field `{fname}`"));
                    }
                    let vty = self.check_expr(val);
                    self.store_resource(val, vty.as_ref());
                    if tinfo.fields.contains_key(fname) {
                        field_val_tys.push((fname.as_str(), vty, *fspan, val));
                    } else if let Some(sugg) = crate::diagnostic::suggest_closest(
                        fname,
                        tinfo.fields.keys().map(String::as_str),
                    ) {
                        self.error_hint(
                            "E208",
                            *fspan,
                            format!("type `{}` has no field named `{}`", name, fname),
                            format!("did you mean `{}`?", sugg),
                        );
                    } else {
                        self.error(
                            "E208",
                            *fspan,
                            format!("type `{}` has no field named `{}`", name, fname),
                        );
                    }
                    seen.insert(fname.as_str());
                }
                self.infer_parameters(
                    field_val_tys.iter().map(|(name, actual, _, e)| {
                        (&tinfo.fields[*name], actual.as_ref(), Some(*e))
                    }),
                    &gp_names,
                    &mut subst,
                    span.source,
                );
                for (fname, vty, fspan, val) in field_val_tys {
                    let expected_fty = substitute_type_expr(&tinfo.fields[fname], &subst);
                    if let Some(index) = &mut self.index
                        && val.span() != fspan
                    {
                        // Explicit keys refer to the field. A shorthand token
                        // also names the value binding and keeps that lookup.
                        index
                            .field_types
                            .insert(fspan, (name.clone(), expected_fty.clone()));
                    }
                    self.check_value_context(val, Some(&expected_fty));
                    if let Some(actual) = vty
                        && !self.types_compatible(&expected_fty, &actual)
                        && !self.contextual(val, &expected_fty)
                    {
                        self.error(
                            "E207",
                            fspan,
                            format!(
                                "field `{}` on `{}` expects `{}`, found `{}`",
                                fname,
                                name,
                                format_type_expr(&expected_fty),
                                format_type_expr(&actual)
                            ),
                        );
                    }
                }
                for req in &tinfo.field_order {
                    if base.is_none() && !seen.contains(req.as_str()) {
                        self.error_hint(
                            "E208",
                            span.source,
                            format!("missing field `{}` in `{}` literal", req, name),
                            format!("add `{}: ...` to `{} {{ ... }}`", req, name),
                        );
                    }
                }
                let resolved_args: Vec<TypeExpr> = tinfo
                    .generic_params
                    .iter()
                    .filter_map(|gp| subst.get(&gp.name).cloned())
                    .collect();
                if type_args.is_empty() && resolved_args.len() != tinfo.generic_params.len() {
                    self.error(
                        "E212",
                        span.source,
                        format!("cannot infer every type argument for `{name}`"),
                    );
                }
                self.check_nominal_bounds(name, &tinfo.generic_params, &resolved_args, span.source);
                Some(TypeExpr::Named {
                    name: name.clone(),
                    args: resolved_args,
                    span: span.source,
                })
            }
            Expr::Unary { op, expr, span } => {
                let inner = self.check_expr(expr);
                match op {
                    UnaryOp::Not => {
                        // Numeric also admits floats. Complement requires
                        // an integer (including a bound) or bool.
                        if !inner.as_ref().is_some_and(|t| {
                            named(t, "bool") || self.type_satisfies_bound(t, "Integer")
                        }) {
                            self.error(
                                "E207",
                                span.source,
                                "`!` requires `bool` or an integer type",
                            );
                        }
                        inner
                    }
                    UnaryOp::Neg => {
                        if inner
                            .as_ref()
                            .is_some_and(|t| !self.type_satisfies_bound(t, "Numeric"))
                        {
                            self.error("E207", span.source, "unary `-` requires a number");
                        }
                        inner
                    }
                }
            }
            Expr::Binary {
                op,
                left,
                right,
                span,
            } => {
                let (lt, rt) = self.binary_operands(*op, left, right, *span);
                if matches!(
                    op,
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                ) {
                    for operand_ty in [&lt, &rt].into_iter().flatten() {
                        if let TypeExpr::Named { name, args, .. } = operand_ty
                            && args.is_empty()
                            && self.current_generics.contains_key(name)
                            && !self.type_satisfies_bound(operand_ty, "Ord")
                        {
                            self.error_hint(
                                            "E211",
                                            span.source,
                                            format!(
                                                "type parameter `{}` cannot be ordered without trait bound `Ord`",
                                                name
                                            ),
                                            format!("add `: Ord` to generic parameter `{}`", name),
                                        );
                            break;
                        }
                    }
                }
                match op {
                    BinaryOp::Eq
                    | BinaryOp::Neq
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge
                    | BinaryOp::And
                    | BinaryOp::Or => Some(TypeExpr::Named {
                        name: "bool".to_string(),
                        args: Vec::new(),
                        span: span.source,
                    }),
                    _ => lt,
                }
            }
            Expr::Range {
                start, end, span, ..
            } => {
                self.check_expr(start);
                self.check_expr(end);
                // Stmt::For checks its endpoints directly, without this arm.
                self.error("E207", span.source, "ranges are only valid in `for` loops");
                None
            }
            Expr::Member {
                object,
                field,
                span,
            } => {
                // Generic unit enum variant `Either<i32, str>.Empty` or `mod.Either<i32, str>.Empty`
                if let Expr::TypeApp {
                    expr: inner_obj,
                    type_args: etargs,
                    ..
                } = object.as_ref()
                {
                    for t in etargs {
                        self.check_type_ref(t);
                    }
                    if let Some(ename) = inner_obj.type_path()
                        && let Some(einfo) = self.resolve_enum_info(&ename, span.source)
                    {
                        return self.check_variant(
                            (&ename, &einfo),
                            field,
                            etargs,
                            &[],
                            &[],
                            span.source,
                        );
                    }
                }
                // Module-qualified unit enum variant `alias.MyEnum.Variant`
                if let Expr::Member {
                    object: mod_obj,
                    field: ename,
                    ..
                } = object.as_ref()
                    && let Expr::Ident(alias, _) = mod_obj.as_ref()
                    && self.lookup_local(alias).is_none()
                    && self.imports.contains_key(alias)
                {
                    let full_enum = format!("{}.{}", alias, ename);
                    if let Some(einfo) = self.resolve_enum_info(&full_enum, span.source) {
                        return self.check_variant(
                            (&full_enum, &einfo),
                            field,
                            &[],
                            &[],
                            &[],
                            span.source,
                        );
                    }
                }
                if let Expr::Ident(ename, _) = object.as_ref()
                    && self.lookup_local(ename).is_none()
                {
                    if let Some(module) =
                        self.imports.get(ename).and_then(|id| self.registry.get(id))
                    {
                        if let Some((public, ty)) = module.constants.get(field).cloned() {
                            if !public {
                                self.error(
                                    "E216",
                                    span.source,
                                    format!("constant `{ename}.{field}` is private"),
                                );
                            }
                            return Some(ty);
                        }
                        if module.functions.contains_key(field)
                            || module.types.contains_key(field)
                            || module.enums.contains_key(field)
                        {
                            self.error(
                                "E207",
                                span.source,
                                "a module declaration is not a first-class value",
                            );
                        } else if let Some(near) = crate::diagnostic::suggest_closest(
                            field,
                            module
                                .constants
                                .iter()
                                .filter_map(|(name, (public, _))| public.then_some(name.as_str())),
                        ) {
                            self.error_hint(
                                "E206",
                                span.source,
                                format!("unknown module item `{ename}.{field}`"),
                                format!("did you mean `{ename}.{near}`?"),
                            );
                        } else {
                            self.error(
                                "E206",
                                span.source,
                                format!("unknown module item `{ename}.{field}`"),
                            );
                        }
                        return None;
                    }
                    if let Some(einfo) = self.symbols.enums.get(ename).cloned() {
                        return self.check_variant(
                            (ename, &einfo),
                            field,
                            &[],
                            &[],
                            &[],
                            span.source,
                        );
                    }
                    if self.symbols.types.contains_key(ename) || ename == "Map" {
                        self.error_hint(
                            "E207",
                            span.source,
                            format!("`{ename}.{field}` is not a value"),
                            "access a field on an instance or call a static method",
                        );
                        return None;
                    }
                }
                let obj_ty = self.check_expr(object);
                self.index_receiver(span.source, obj_ty.as_ref());
                if let Some(TypeExpr::Named { name, args, .. }) = obj_ty {
                    if let Some(tinfo) = self.resolve_type_info(&name, span.source)
                        && let Some(fty) = tinfo.fields.get(field)
                    {
                        self.check_field_visibility(&name, &tinfo, Some(field), span.source);
                        let ty = if !tinfo.generic_params.is_empty() && !args.is_empty() {
                            let subst: HashMap<String, TypeExpr> = tinfo
                                .generic_params
                                .iter()
                                .zip(args.iter())
                                .map(|(gp, a)| (gp.name.clone(), a.clone()))
                                .collect();
                            substitute_type_expr(fty, &subst)
                        } else {
                            fty.clone()
                        };
                        if let Some(index) = &mut self.index {
                            index.field(&name, field, span.source, false);
                            index.field_types.insert(span.source, (name, ty.clone()));
                        }
                        return Some(ty);
                    }
                    self.error(
                        "E208",
                        span.source,
                        format!("type `{name}` has no field `{field}`"),
                    );
                } else if obj_ty.is_some() {
                    self.error("E208", span.source, format!("value has no field `{field}`"));
                }
                None
            }
            Expr::Index { object, index, .. } => {
                let obj_ty = self.check_expr(object);
                let depth = self.loans.len();
                self.loan(object);
                let index_ty = self.check_expr(index);
                self.loans.truncate(depth);
                if !index_ty
                    .as_ref()
                    .is_some_and(|t| self.type_satisfies_bound(t, "Integer"))
                {
                    self.error("E207", index.span(), "list index must be an integer");
                }
                match obj_ty {
                    Some(TypeExpr::List(inner, _)) => Some(*inner),
                    _ => {
                        self.error("E207", object.span(), "indexing requires a list `[T]`");
                        None
                    }
                }
            }
            Expr::Chain(receiver, access, span) => {
                let Some(TypeExpr::Optional(inner, _)) = self.check_expr(receiver) else {
                    self.error(
                        "E207",
                        span.source,
                        "`?.` requires an optional receiver, not a Result or plain value",
                    );
                    return None;
                };
                let depth = self.loans.len();
                self.loan(receiver);
                self.borrow_projection(receiver);
                self.push_scope();
                let chain = format!("$chain{}", span.source.offset);
                self.define_local(chain.clone(), false, Some(*inner));
                self.mark_borrowed(&chain);
                let ty = self.check_operand(access, Evaluation::optional(receiver, true));
                self.pop_scope();
                self.loans.truncate(depth);
                let Some(ty) = ty else {
                    self.error(
                        "E207",
                        span.source,
                        "`?.` requires an existing value-producing member",
                    );
                    return None;
                };
                if matches!(**access, Expr::Member { .. }) && self.type_has_custom_drop(&ty) {
                    self.error(
                        "E215",
                        span.source,
                        "cannot copy a move-only field through `?.`",
                    );
                }
                if matches!(ty, TypeExpr::Unit(_)) {
                    self.error(
                        "E207",
                        span.source,
                        "`?.` requires a value-producing member",
                    );
                    return None;
                }
                if matches!(ty, TypeExpr::Optional(..)) {
                    Some(ty)
                } else {
                    Some(TypeExpr::Optional(Box::new(ty), span.source))
                }
            }
            Expr::Fallback {
                input: lhs,
                default: rhs,
                span,
                rhs_pipe,
            } => {
                if self.lint
                    && let Some(at) = rhs_pipe
                {
                    self.warn_fallback_pipe(*at);
                }
                let ty = self.check_expr(lhs);
                let fallback = self.check_operand(rhs, Evaluation::optional(lhs, false));
                // `none` contributes Optional shape but no width. The default or
                // surrounding context fixes its payload; never evaluate it twice.
                if matches!(lhs.as_ref(), Expr::NoneLit(_)) {
                    if fallback
                        .as_ref()
                        .is_some_and(|t| self.type_has_custom_drop(t))
                        && self.is_place(rhs)
                    {
                        self.error(
                            "E215",
                            span.source,
                            "`??` cannot duplicate a borrowed move-only payload",
                        );
                    }
                    return fallback;
                }
                let Some(TypeExpr::Optional(inner, _)) = ty else {
                    self.error(
                        "E207",
                        span.source,
                        "left operand of `??` must have type T?",
                    );
                    return None;
                };
                self.check_value_context(rhs, Some(&inner));
                if fallback.as_ref().is_some_and(|t| {
                    !self.types_compatible(&inner, t) && !self.contextual(rhs, &inner)
                }) || matches!(rhs.as_ref(), Expr::NoneLit(_))
                    && !matches!(*inner, TypeExpr::Optional(..))
                {
                    self.error(
                        "E207",
                        rhs.span(),
                        "`??` fallback must match the optional payload",
                    );
                }
                if self.type_has_custom_drop(&inner) && (self.is_place(lhs) || self.is_place(rhs)) {
                    self.error(
                        "E215",
                        span.source,
                        "`??` cannot duplicate a borrowed move-only payload",
                    );
                }
                Some(*inner)
            }
            Expr::Try(inner, span) => {
                let operand = self.check_expr(inner);
                if self.is_place(inner)
                    && operand
                        .as_ref()
                        .is_some_and(|t| self.type_has_custom_drop(t))
                {
                    self.error("E215", span.source, "cannot propagate a borrowed move-only payload; consume a temporary instead");
                }
                if self.callback_returns.is_some() {
                    match operand.as_ref() {
                        Some(TypeExpr::Optional(inner, _)) => {
                            self.record_callback_exit(inference::Evidence::None, span.source);
                            return Some(*inner.clone());
                        }
                        Some(TypeExpr::Named { name, args, .. })
                            if name == "Result" && args.len() == 2 =>
                        {
                            self.record_callback_exit(
                                inference::Evidence::Err(args[1].clone()),
                                span.source,
                            );
                            return Some(args[0].clone());
                        }
                        _ => {}
                    }
                }
                match (operand, &self.current_ret_ty) {
                    (Some(TypeExpr::Optional(x, _)), Some(TypeExpr::Optional(..))) => Some(*x),
                    (
                        Some(TypeExpr::Named { name, mut args, .. }),
                        Some(TypeExpr::Named {
                            name: ret,
                            args: outer,
                            ..
                        }),
                    ) if name == "Result"
                        && ret == "Result"
                        && args.len() == 2
                        && outer.len() == 2
                        && self.types_compatible(&args[1], &outer[1]) =>
                    {
                        Some(args.remove(0))
                    }
                    _ => {
                        self.error_hint(
                            "E207", span.source,
                            "`?` requires `T?` in a `U?` function or `Result<T, E>` in a `Result<U, E>` function with the same error type",
                            "use `match` for explicit error conversions",
                        );
                        None
                    }
                }
            }
            Expr::MatchExpr { expr, arms, span } => self.check_match(expr, arms, span.source, true),
            Expr::Lambda { .. } => {
                self.error_hint(
                    "E207",
                    expr.span(),
                    "a lambda is not a first-class value",
                    "call it directly or pass it as a supported callback",
                );
                None
            }
            Expr::TypeApp {
                type_args, span, ..
            } => {
                for t in type_args {
                    self.check_type_ref(t);
                }
                self.error_hint(
                    "E212",
                    span.source,
                    "type arguments cannot be applied to a value",
                    "supply type arguments on a call, callback or constructor owner",
                );
                None
            }
            Expr::Cast { expr, ty, span } => {
                self.check_type_ref(ty);
                let src = self.check_expr(expr);
                // Lexer integer tokens cover u64. Convert that exact value,
                // never a prematurely truncated i32. Keep compounds independent.
                if crate::numeric::integer_literal(expr) {
                    let name = if matches!(**expr, Expr::Int(..)) {
                        "u64"
                    } else {
                        "i64"
                    };
                    self.check_value_context(
                        expr,
                        Some(&TypeExpr::Named {
                            name: name.into(),
                            args: Vec::new(),
                            span: expr.span(),
                        }),
                    );
                }
                if !src.as_ref().is_some_and(|from| self.valid_cast(from, ty)) {
                    let from = src
                        .as_ref()
                        .map(format_type_expr)
                        .unwrap_or_else(|| "unresolved value".into());
                    self.error(
                        "E207",
                        span.source,
                        format!("cannot cast `{from}` to `{}`", format_type_expr(ty)),
                    );
                }
                Some(ty.clone())
            }
            Expr::UnitLit(span) => Some(TypeExpr::Unit(span.source)),
            Expr::Call { callee, args, span } => self.check_call(callee, args, span.source),
        }
    }

    // Match the scalar pairs that LLVM can actually convert. Numeric generic
    // parameters may be floating-point, so only numeric conversions are sound.
    fn valid_cast(&self, from: &TypeExpr, to: &TypeExpr) -> bool {
        let integral = |ty: &TypeExpr| {
            self.type_satisfies_bound(ty, "Integer") || named(ty, "char") || named(ty, "bool")
        };
        (integral(from) && integral(to))
            || (self.type_satisfies_bound(from, "Numeric")
                && self.type_satisfies_bound(to, "Numeric"))
    }

    fn check_lambda(
        &mut self,
        id: ExprId,
        params: &[LambdaParam],
        body: &LambdaBody,
        inferred_param_tys: &[Option<TypeExpr>],
        invocation: Invocation<'_>,
    ) -> Option<TypeExpr> {
        let before = self.snapshot_moves();
        self.check_parameter_names(params.iter().map(|p| (p.name.as_str(), p.span)));
        for (idx, p) in params.iter().enumerate() {
            if let Some(declared) = &p.ty {
                self.check_type_ref(declared);
                self.check_argument_type(
                    "lambda",
                    declared,
                    inferred_param_tys.get(idx).and_then(Option::as_ref),
                    invocation.arguments().get(idx),
                    p.span,
                );
            }
        }
        let mut accumulator = None;
        self.push_scope();
        for (idx, p) in params.iter().enumerate() {
            let ty =
                p.ty.clone()
                    .or_else(|| inferred_param_tys.get(idx).cloned().flatten());
            if idx == 0 && matches!(invocation, Invocation::Fold(_)) {
                accumulator = ty.clone();
            }
            self.bind_source(&p.name, p.span, false, ty);
            self.mark_borrowed(&p.name);
        }
        // A callback cannot break or continue a loop in its caller.
        let outer_loop = std::mem::take(&mut self.loop_depth);
        let outer_reachable = self.reachable;
        let outer_ret = self.current_ret_ty.take();
        let outer_returns = self.callback_returns.take();
        let outer_exits = self.callback_exit_moves.take();
        self.callback_returns = Some(Vec::new());
        let all_exit = match body {
            LambdaBody::Expr(_) => true,
            LambdaBody::Block(b) => block_always_diverges(b),
        };
        let ret = match body {
            LambdaBody::Expr(e) => {
                self.callback_return(Some(e), e.span());
                Some(self.callback_result(e.span(), true, accumulator.as_ref()))
            }
            LambdaBody::Block(b) => {
                for s in &b.stmts {
                    self.check_stmt(s);
                }
                Some(self.callback_result(b.span, all_exit, accumulator.as_ref()))
            }
        };
        if let Some(t) = &ret {
            self.plan.callbacks.insert(id, t.clone());
        }
        self.pop_scope();
        self.callback_returns = outer_returns;
        // An early return (including `?`) rejoins the caller, or the next
        // iteration of a repeating callback, even when its branch diverged.
        if let Some(mut exits) = self.callback_exit_moves.take() {
            if !all_exit && self.reachable {
                Self::merge_moves_into(&mut exits, &self.snapshot_moves());
            }
            self.restore_moves(&exits);
        } else if !self.reachable {
            // No invocation of this body reaches a following iteration.
            self.restore_moves(&before);
        }
        self.callback_exit_moves = outer_exits;
        self.reachable = outer_reachable;
        self.current_ret_ty = outer_ret;
        self.loop_depth = outer_loop;
        if !matches!(invocation, Invocation::Once(_)) {
            let after = self.snapshot_moves();
            self.check_loop_outer_moves(
                &before,
                &after,
                "inside a collection callback because it runs for every element",
                "borrow the outer variable without `take` inside `map`/`filter`/`fold`",
            );
            // The input may be empty, so an assignment in this callback
            // cannot establish initialization after the call.
            self.restore_moves(&before);
        }
        ret
    }

    fn check_callback_arg(
        &mut self,
        cb: &Expr,
        expected_param_tys: &[Option<TypeExpr>],
        invocation: Invocation<'_>,
        span: Span,
    ) -> Option<TypeExpr> {
        let (base_cb, explicit_type_args): (&Expr, &[TypeExpr]) = match cb {
            Expr::TypeApp {
                expr, type_args, ..
            } => (expr.as_ref(), type_args.as_slice()),
            other => (other, &[]),
        };
        for t in explicit_type_args {
            self.check_type_ref(t);
        }
        match base_cb {
            Expr::Ident(name, at) if name == "_" => {
                self.error_hint("E210", at.source, "a bare `_` is not a callback", "use `(x) => x` for identity, or a single read-only placeholder in an expression");
                return None;
            }
            Expr::Lambda { params, body, .. } => {
                if params.len() != expected_param_tys.len() {
                    self.error(
                        "E204",
                        span,
                        format!(
                            "lambda expects {} parameter(s), found {}",
                            expected_param_tys.len(),
                            params.len()
                        ),
                    );
                }
                return self.check_lambda(
                    base_cb.id(),
                    params,
                    body,
                    expected_param_tys,
                    invocation,
                );
            }
            Expr::Ident(fname, _) => {
                if let Some(query) = Query::lookup(fname) {
                    self.plan.queries.insert(base_cb.id(), query);
                    return self.check_query(
                        query,
                        fname,
                        expected_param_tys,
                        None,
                        explicit_type_args,
                        span,
                    );
                }
                if fname == "parse" {
                    if explicit_type_args.is_empty() {
                        self.error(
                            "E207",
                            span,
                            "write `parse<T>` to select the callback target type",
                        );
                    }
                    if expected_param_tys
                        .first()
                        .and_then(Option::as_ref)
                        .is_some_and(|t| !named(t, "str"))
                    {
                        self.error("E207", span, "`parse` callback requires string elements");
                    }
                    if expected_param_tys.len() != 1 {
                        self.error(
                            "E204",
                            span,
                            format!(
                                "callback `parse` expects 1 parameter, found {}",
                                expected_param_tys.len()
                            ),
                        );
                    }
                    return self.check_parse_type_args(explicit_type_args, span);
                }
                if self.is_builtin_clone(fname) {
                    return self.check_clone(expected_param_tys, explicit_type_args, span);
                }
                if let Some(sig) = self.symbols.functions.get(fname).cloned() {
                    if let Some(index) = &mut self.index {
                        index.value(fname, base_cb.span());
                    }
                    return self.check_named_callback(
                        fname,
                        &sig,
                        explicit_type_args,
                        expected_param_tys,
                        invocation,
                        span,
                    );
                }
                if self.lookup_local(fname).is_none() {
                    self.error("E206", span, format!("unknown function `{}`", fname));
                    return None;
                }
            }
            Expr::Member {
                object,
                field: fname,
                ..
            } => {
                if let Expr::Ident(alias, _) = object.as_ref()
                    && self.lookup_local(alias).is_none()
                {
                    if let Some(target_mod) = self.imports.get(alias).cloned() {
                        if target_mod == "std.native" && native::requires_source(fname) {
                            self.error(
                                "E207",
                                span,
                                "this native operation requires a direct call",
                            );
                            return None;
                        }
                        if self.removed_module_query(&target_mod, fname, span) {
                            return None;
                        }
                        let Some(sig) = self
                            .registry
                            .get(&target_mod)
                            .and_then(|st| st.functions.get(fname))
                            .cloned()
                        else {
                            self.error(
                                "E206",
                                span,
                                format!("module `{}` has no function `{}`", target_mod, fname),
                            );
                            return None;
                        };
                        if !sig.is_pub && target_mod != self.module_id {
                            self.error_hint(
                                "E216",
                                span,
                                format!("function `{}.{}` is private", target_mod, fname),
                                format!("mark `fn {}` as `pub fn` to export it", fname),
                            );
                        }
                        return self.check_named_callback(
                            &format!("{}.{}", alias, fname),
                            &sig,
                            explicit_type_args,
                            expected_param_tys,
                            invocation,
                            span,
                        );
                    } else if is_known_std_short_name(alias) {
                        self.error_hint(
                            "E217",
                            span,
                            format!("module `std.{}` is not imported", alias),
                            format!("add `use std.{}` at the top of this file", alias),
                        );
                        return None;
                    }
                }
            }
            _ => {}
        }
        // Keep specific errors (such as an invalid placeholder) when present.
        let before = self.diagnostics.len();
        self.check_expr(base_cb);
        if !self.diagnostics[before..]
            .iter()
            .any(|d| d.severity == crate::diagnostic::Severity::Error)
        {
            self.error(
                "E207",
                base_cb.span(),
                "expected a lambda or function name as callback",
            );
        }
        None
    }

    fn check_named_callback(
        &mut self,
        name: &str,
        sig: &FnSig,
        explicit: &[TypeExpr],
        inputs: &[Option<TypeExpr>],
        invocation: Invocation<'_>,
        span: Span,
    ) -> Option<TypeExpr> {
        if sig.params.iter().any(|(m, _)| *m != ParamMode::ReadOnly) {
            self.error(
                "E203",
                span,
                "callback parameters must borrow their inputs read-only",
            );
        }
        if sig.params.len() != inputs.len() {
            self.error(
                "E204",
                span,
                format!(
                    "callback `{}` expects {} parameter(s), found {}",
                    name,
                    sig.params.len(),
                    inputs.len()
                ),
            );
        }
        // The caller owns projection and transfer decisions. Only contextual
        // inference is shared with a regular function call.
        self.instantiate_signature(
            Some(invocation.arguments()),
            name,
            sig,
            explicit,
            inputs,
            span,
        )
        .or(Some(TypeExpr::Unit(span)))
    }

    fn check_parse_type_args(
        &mut self,
        explicit_type_args: &[TypeExpr],
        span: Span,
    ) -> Option<TypeExpr> {
        if explicit_type_args.len() > 1 {
            self.error(
                "E212",
                span,
                format!(
                    "`parse` expects 1 generic type argument, found {}",
                    explicit_type_args.len()
                ),
            );
            return None;
        }
        if let Some(target) = explicit_type_args.first() {
            if !self.is_valid_parse_target(target) {
                self.error_hint(
                    "E213",
                    target.span(),
                    format!("cannot parse `str` into `{}`", format_type_expr(target)),
                    "supported `parse<T>` targets: integers (`i8`..`i64`, `u8`..`u64`, `isize`, `usize`), floats (`f32`, `f64`), and `bool`",
                );
            }
            return Some(TypeExpr::Named {
                name: "Result".to_string(),
                args: vec![
                    target.clone(),
                    TypeExpr::Named {
                        name: "str".to_string(),
                        args: Vec::new(),
                        span,
                    },
                ],
                span,
            });
        }
        None
    }

    fn is_valid_parse_target(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Named { name, args, .. } if args.is_empty() => {
                is_parseable_type_name(name)
                    || (self.current_generics.contains_key(name)
                        && self.specialization.get(name).is_none_or(|a| a.parseable))
            }
            _ => false,
        }
    }

    fn check_std_intrinsic(
        &mut self,
        fname: &str,
        args: &[Option<TypeExpr>],
        span: Span,
    ) -> Option<Option<TypeExpr>> {
        let named = |n: &str| TypeExpr::Named {
            name: n.to_string(),
            args: Vec::new(),
            span,
        };
        let res_ty = |ok: TypeExpr| TypeExpr::Named {
            name: "Result".to_string(),
            args: vec![ok, named("str")],
            span,
        };
        let (expected_arity, ret) = match fname {
            "__minst_checked_add" | "__minst_checked_mul" => {
                let ty = match args {
                    [Some(a), Some(b)]
                        if self.type_satisfies_bound(a, "Integer")
                            && self.types_compatible(a, b) =>
                    {
                        Some(TypeExpr::Optional(Box::new(a.clone()), span))
                    }
                    [_, _] => {
                        self.error(
                            "E207",
                            span,
                            "checked arithmetic requires two matching integers",
                        );
                        None
                    }
                    _ => None,
                };
                (2, ty)
            }
            "__minst_text_valid" | "__minst_bytes_valid" => (1, Some(named("bool"))),
            "__minst_valid_range" => (3, Some(named("bool"))),
            "__minst_str_byte_at" => (2, Some(named("u8"))),
            "__minst_str_slice" => (3, Some(named("str"))),
            "__minst_str_from_bytes" => (1, Some(named("str"))),
            "__minst_fs_exists" | "__minst_fs_is_file" | "__minst_fs_is_dir" => {
                (1, Some(named("bool")))
            }
            "__minst_fs_mkdir_p" | "__minst_fs_remove" => (1, Some(res_ty(TypeExpr::Unit(span)))),
            "__minst_fs_rename"
            | "__minst_fs_write_text"
            | "__minst_fs_append_text"
            | "__minst_fs_write_bytes" => (2, Some(res_ty(TypeExpr::Unit(span)))),
            "__minst_fs_read_text" => (1, Some(res_ty(named("str")))),
            "__minst_fs_read_bytes" => {
                (1, Some(res_ty(TypeExpr::List(Box::new(named("u8")), span))))
            }
            "__minst_fs_open" => (2, Some(res_ty(named("i64")))),
            "__minst_fs_fd_write" | "__minst_fs_fd_write_str" => (2, Some(res_ty(named("usize")))),
            "__minst_fs_fd_seek" => (3, Some(res_ty(named("i64")))),
            "__minst_fs_fd_close" => (1, Some(TypeExpr::Unit(span))),
            "__minst_fs_list_dir" => (
                1,
                Some(res_ty(TypeExpr::List(Box::new(named("str")), span))),
            ),
            "__minst_fs_config_dir" => (0, Some(res_ty(named("str")))),
            "__minst_path_join" => (2, Some(named("str"))),
            "__minst_path_dirname" => (1, Some(named("str"))),
            "__minst_path_is_absolute" => (1, Some(named("bool"))),
            "__minst_env_args" => (0, Some(TypeExpr::List(Box::new(named("str")), span))),
            "__minst_env_cwd" | "__minst_env_exe_path" => (0, Some(res_ty(named("str")))),
            "__minst_env_exit" => (1, None),
            "__minst_math_sqrt" | "__minst_math_abs" => (1, Some(named("f64"))),
            "__minst_math_sqrt_f32" | "__minst_math_abs_f32" => (1, Some(named("f32"))),
            "__minst_io_write" | "__minst_io_ewrite" => (1, Some(TypeExpr::Unit(span))),
            "__minst_hash_str" => (2, Some(named("u64"))),
            "__minst_net_parse_ipv4_endpoint" => (1, Some(res_ty(named("u64")))),
            "__minst_net_tcp_connect" => (3, Some(res_ty(named("i64")))),
            "__minst_net_tcp_send" | "__minst_net_tcp_send_str" => {
                (2, Some(res_ty(TypeExpr::Unit(span))))
            }
            "__minst_net_tcp_close" => (1, Some(TypeExpr::Unit(span))),
            "__minst_atomic_i64_new" | "__minst_atomic_i64_load" => (1, Some(named("i64"))),
            "__minst_atomic_i64_store" => (2, Some(TypeExpr::Unit(span))),
            "__minst_atomic_i64_fetch_add" | "__minst_atomic_i64_fetch_sub" => {
                (2, Some(named("i64")))
            }
            "__minst_atomic_i64_cas" => (3, Some(named("bool"))),
            "__minst_atomic_i64_free" => (1, Some(TypeExpr::Unit(span))),
            _ => return None,
        };
        if args.len() != expected_arity {
            self.error(
                "E204",
                span,
                format!(
                    "`{}` expects {} argument(s), found {}",
                    fname,
                    expected_arity,
                    args.len()
                ),
            );
        }
        Some(ret)
    }

    fn check_generic_instantiation(
        &mut self,
        call_args: Option<&[CallArg]>,
        callee_name: &str,
        sig: &FnSig,
        explicit_type_args: &[TypeExpr],
        arg_tys: &[Option<TypeExpr>],
        span: Span,
    ) -> Option<TypeExpr> {
        if let Some(args) = call_args {
            for ((mode, _), arg) in sig.params.iter().zip(args) {
                if *mode == ParamMode::ReadOnly {
                    self.borrow_projection(&arg.expr);
                }
            }
        }
        self.instantiate_signature(
            call_args,
            callee_name,
            sig,
            explicit_type_args,
            arg_tys,
            span,
        )
        .or(Some(TypeExpr::Unit(span)))
    }

    fn instantiate_signature(
        &mut self,
        call_args: Option<&[CallArg]>,
        callee_name: &str,
        sig: &FnSig,
        explicit_type_args: &[TypeExpr],
        arg_tys: &[Option<TypeExpr>],
        span: Span,
    ) -> Option<TypeExpr> {
        if sig.immediate_flag
            && !matches!(
                call_args.and_then(|a| a.get(1)).map(|a| &a.expr),
                Some(Expr::Bool(..))
            )
        {
            self.error(
                "E207",
                span,
                "the zero-input flag of a leading/trailing zero count must be a boolean literal",
            );
        }
        let mut subst: HashMap<_, _> = sig.owner_args.iter().cloned().collect();
        if !explicit_type_args.is_empty() {
            if sig.generic_params.is_empty() {
                self.error(
                    "E212",
                    span,
                    format!("`{}` does not take generic type arguments", callee_name),
                );
                return sig.ret_ty.as_ref().map(|t| substitute_type_expr(t, &subst));
            }
            if explicit_type_args.len() != sig.generic_params.len() {
                self.error(
                    "E212",
                    span,
                    format!(
                        "`{}` expects {} generic type argument(s), found {}",
                        callee_name,
                        sig.generic_params.len(),
                        explicit_type_args.len()
                    ),
                );
            }
        }

        let gp_names: HashSet<&str> = sig
            .generic_params
            .iter()
            .map(|gp| gp.name.as_str())
            .collect();
        for (gp, ta) in sig.generic_params.iter().zip(explicit_type_args.iter()) {
            subst.insert(gp.name.clone(), ta.clone());
        }
        self.infer_parameters(
            sig.params
                .iter()
                .zip(arg_tys)
                .enumerate()
                .map(|(i, ((_, ty), actual))| {
                    (
                        ty,
                        actual.as_ref(),
                        call_args.and_then(|args| args.get(i)).map(|a| &a.expr),
                    )
                }),
            &gp_names,
            &mut subst,
            span,
        );

        if explicit_type_args.is_empty()
            && let Some(gp) = sig
                .generic_params
                .iter()
                .find(|p| !subst.contains_key(&p.name))
        {
            self.error_hint(
                "E212",
                span,
                format!(
                    "cannot infer type argument `{}` for `{callee_name}`",
                    gp.name
                ),
                "supply explicit type arguments at the call site",
            );
        }
        for (i, ((_, pty), aty_opt)) in sig.params.iter().zip(arg_tys.iter()).enumerate() {
            // Check context-sensitive constructors and numeric literals once,
            // after both explicit and inferred type arguments are available.
            let sub_pty = substitute_type_expr(pty, &subst);
            self.check_argument_type(
                callee_name,
                &sub_pty,
                aty_opt.as_ref(),
                call_args.and_then(|args| args.get(i)),
                span,
            );
        }

        for gp in &sig.generic_params {
            if let Some(concrete) = subst.get(&gp.name) {
                self.check_bound_argument(callee_name, gp, concrete, span);
            }
        }

        self.request_instance(sig, &subst);
        sig.ret_ty
            .as_ref()
            .map(|rt| substitute_type_expr(rt, &subst))
    }

    fn types_compatible(&self, expected: &TypeExpr, actual: &TypeExpr) -> bool {
        // A generic parameter is a rigid type in the defining body. Trait
        // bounds permit operations, not implicit conversions to other types.
        match (expected, actual) {
            (TypeExpr::Unit(_), TypeExpr::Unit(_)) => true,
            (TypeExpr::List(a, _), TypeExpr::List(b, _)) => self.types_compatible(a, b),
            (TypeExpr::Optional(a, _), TypeExpr::Optional(b, _)) => self.types_compatible(a, b),
            (
                TypeExpr::Named {
                    name: en, args: ea, ..
                },
                TypeExpr::Named {
                    name: an, args: aa, ..
                },
            ) => {
                if !self.same_declaration(en, an) || ea.len() != aa.len() {
                    return false;
                }
                ea.iter()
                    .zip(aa.iter())
                    .all(|(x, y)| self.types_compatible(x, y))
            }
            _ => false,
        }
    }

    fn type_satisfies_bound(&self, ty: &TypeExpr, bound: &str) -> bool {
        if bound == "Share" {
            return self.is_share_type(ty);
        }
        // Generic type parameter in current scope
        if let TypeExpr::Named { name, args, .. } = ty
            && args.is_empty()
            && let Some(gp_bounds) = self.current_generics.get(name)
        {
            return bound == "Eq"
                || gp_bounds.iter().any(|b| {
                    b == bound || (b == "Integer" && matches!(bound, "Copy" | "Numeric" | "Ord"))
                });
        }

        match bound {
            "Eq" => true,
            "Copy" => ty.is_copy_primitive(),
            "Integer" => is_int_type_expr(ty),
            "Numeric" => is_int_type_expr(ty) || named(ty, "f32") || named(ty, "f64"),
            "Ord" => {
                named(ty, "str") || (ty.is_copy_primitive() && !matches!(ty, TypeExpr::Unit(_)))
            }
            user_trait => match ty {
                TypeExpr::Named { name, .. } => self
                    .declared_type(name)
                    .map(|t| &t.traits)
                    .is_some_and(|traits| {
                        traits.iter().any(|t| self.same_declaration(t, user_trait))
                    }),
                _ => false,
            },
        }
    }

    // Apply contextual validation only with the final parameter type. Builtin
    // methods don't pass through generic instantiation; share this check with
    // them so push/insert/remove cannot skip integer and float bounds.
    fn check_argument_type(
        &mut self,
        callee: &str,
        expected: &TypeExpr,
        actual: Option<&TypeExpr>,
        arg: Option<&CallArg>,
        span: Span,
    ) {
        if let Some(a) = arg {
            self.check_value_context(&a.expr, Some(expected));
        }
        if let Some(actual) = actual
            && !self.types_compatible(expected, actual)
            && !arg.is_some_and(|a| self.contextual(&a.expr, expected))
        {
            self.error(
                "E207",
                arg.map_or(span, |a| a.span),
                format!(
                    "argument type mismatch in `{callee}`: expected `{}`, found `{}`",
                    format_type_expr(expected),
                    format_type_expr(actual)
                ),
            );
        }
    }

    fn check_call_args(
        &mut self,
        callee_name: &str,
        params: &[(ParamMode, TypeExpr)],
        args: &[CallArg],
        span: Span,
    ) {
        if params.len() != args.len() {
            if params.len() > args.len()
                && let Some(sites) = &mut self.expandable_args
            {
                // With one missing argument the two comparisons must
                // occupy consecutive boolean slots at this exact position.
                for (i, arg) in args.iter().enumerate() {
                    if let Expr::Call { callee, .. } = &arg.expr
                        && let Expr::TypeApp { expr, .. } = callee.as_ref()
                        && (params.len() > args.len() + 1
                            || params[i..=i + 1].iter().all(|(_, ty)| {
                                matches!(ty, TypeExpr::Named { name, .. } if name == "bool")
                            }))
                    {
                        sites.insert(expr.span());
                    }
                }
            }
            self.error(
                "E204",
                span,
                format!(
                    "`{}` expects {} argument(s), found {}",
                    callee_name,
                    params.len(),
                    args.len()
                ),
            );
            return;
        }
        for ((pmode, _), arg) in params.iter().zip(args.iter()) {
            match (pmode, arg.mode) {
                (ParamMode::ReadOnly, ArgMode::Take) => self.error_hint(
                    "E203",
                    arg.span,
                    "unexpected `take` on a read-only argument",
                    "remove `take` to borrow the argument",
                ),
                (ParamMode::Take, ArgMode::Normal)
                    if self.is_place(&arg.expr) && !self.expr_is_copy(&arg.expr) =>
                {
                    self.error_hint(
                        "E203",
                        arg.span,
                        format!("argument to `{callee_name}` must be marked `take`"),
                        "pass `take value` to move it or `clone(value)` to keep the original",
                    )
                }
                (ParamMode::Mut, ArgMode::Mut) => {}
                (ParamMode::Mut, _) => {
                    let writable = arg
                        .expr
                        .place_root()
                        .and_then(|root| self.lookup_local(root))
                        .is_some_and(|b| b.mutable);
                    self.error_hint(
                        "E203",
                        arg.span,
                        format!("argument to `{}` must be marked `mut`", callee_name),
                        if !writable {
                            "pass a mutable local, field or indexed element with `mut`"
                        } else if arg.mode == ArgMode::Take {
                            "replace `take` with `mut` at the call site"
                        } else {
                            "prefix this argument with `mut` at the call site or use `mut _` for a pipeline input"
                        },
                    );
                }
                (ParamMode::ReadOnly, ArgMode::Mut) | (ParamMode::Take, ArgMode::Mut) => {
                    self.error_hint(
                        "E203",
                        arg.span,
                        format!("unexpected `mut` on argument to `{}`", callee_name),
                        "remove `mut` from this argument",
                    );
                }
                _ => {}
            }
        }
    }

    fn finish_call_borrows_and_moves(
        &mut self,
        receiver: Option<(&Expr, AccessKind, Span)>,
        params: &[(ParamMode, TypeExpr)],
        args: &[CallArg],
    ) {
        let mut accesses: Vec<(PlacePath, AccessKind, Span)> = Vec::new();
        let mut moves_to_apply: Vec<(&Expr, Span)> = Vec::new();
        if let Some((obj, kind, rspan)) = receiver
            && let Some(place) = self.local_path(obj)
        {
            if kind == AccessKind::Take {
                moves_to_apply.push((obj, rspan));
            }
            accesses.push((place, kind, rspan));
        }

        for (idx, arg) in args.iter().enumerate() {
            let pmode = params.get(idx).map(|(m, _)| *m);
            let is_mut = arg.mode == ArgMode::Mut || pmode == Some(ParamMode::Mut);
            let is_take = arg.mode == ArgMode::Take || pmode == Some(ParamMode::Take);
            let copy_val = self.expr_is_copy(&arg.expr);

            let kind = if is_mut {
                AccessKind::Mut
            } else if is_take && !copy_val {
                AccessKind::Take
            } else {
                AccessKind::Read
            };

            if let Some(place) = self.local_path(&arg.expr) {
                accesses.push((place, kind, arg.span));
                if kind == AccessKind::Take {
                    moves_to_apply.push((&arg.expr, arg.span));
                }
            }
        }

        // Check pairwise aliasing (Law of Exclusivity: no overlap if either side is Mut or Take)
        let mut reported: HashSet<usize> = HashSet::new();
        for i in 0..accesses.len() {
            for j in (i + 1)..accesses.len() {
                if reported.contains(&j) {
                    continue;
                }
                let (ref pa, ka, _) = accesses[i];
                let (ref pb, kb, sb) = accesses[j];
                if ka == AccessKind::Read && kb == AccessKind::Read {
                    continue;
                }
                if places_overlap(pa, pb) {
                    reported.insert(j);
                    let target_name = format_place(pb);
                    let (msg, hint) = match (ka, kb) {
                        (AccessKind::Mut, AccessKind::Mut) => (
                            format!(
                                "cannot mutably borrow `{}` more than once in the same call",
                                target_name
                            ),
                            "use distinct variables or disjoint struct fields (e.g. `mut p.x, mut p.y`), or bind a copy into a separate `let` first",
                        ),
                        (AccessKind::Take, AccessKind::Take) => (
                            format!(
                                "cannot move `{}` more than once in the same call",
                                target_name
                            ),
                            "pass without `take` to borrow read-only, or create a separate value",
                        ),
                        (AccessKind::Take, _) | (_, AccessKind::Take) => (
                            format!(
                                "cannot move `{}` while it is also borrowed in the same call",
                                target_name
                            ),
                            "pass without `take` to borrow read-only, or finish borrowing before calling with `take`",
                        ),
                        _ => (
                            format!(
                                "cannot borrow `{}` as both mutable and read-only in the same call",
                                target_name
                            ),
                            "bind the read-only value into a separate `let` before calling with `mut`",
                        ),
                    };
                    self.error_hint("E214", sb, msg, hint);
                }
            }
        }

        // Apply moves for non-Copy `take` arguments
        for (expr, mspan) in moves_to_apply {
            match expr {
                Expr::Ident(name, _) => {
                    self.mark_binding_moved(name, mspan);
                }
                Expr::Member { .. } | Expr::Index { .. } => {
                    if let Some(root) = expr.place_root()
                        && self.lookup_local(root).is_some()
                    {
                        self.error_hint(
                            "E215",
                            mspan,
                            format!("cannot move field or element out of `{}`", root),
                            "borrow without `take` or move the whole value instead",
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn is_copy_type(&self, ty: Option<&TypeExpr>) -> bool {
        ty.is_some_and(|t| self.type_satisfies_bound(t, "Copy"))
    }

    fn expr_is_copy(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Int(_, _) | Expr::Float(_, _) | Expr::Bool(_, _) | Expr::Char(_, _) => true,
            Expr::Ident(name, _) => self.lookup_local(name).map_or_else(
                || self.symbols.constants.contains_key(name),
                |b| self.is_copy_type(b.ty.as_ref()),
            ),
            Expr::Member { object, field, .. } => {
                if let Expr::Ident(alias, _) = object.as_ref()
                    && self.lookup_local(alias).is_none()
                    && self
                        .imports
                        .get(alias)
                        .and_then(|id| self.registry.get(id))
                        .is_some_and(|module| module.constants.contains_key(field))
                {
                    return true;
                }
                // Expression checking has already substituted generic fields and
                // resolved module aliases. Do not re-infer from a raw declaration.
                self.is_copy_type(self.checked.get(&expr.id()))
            }
            Expr::Index { .. } => self.is_copy_type(self.checked.get(&expr.id())),
            _ => false,
        }
    }

    fn function_names(&self) -> impl Iterator<Item = &str> {
        self.symbols.functions.keys().map(String::as_str).chain([
            "print",
            "eprint",
            "len",
            "is_empty",
            "contains",
            "get",
            "size_of",
            "parse",
            "clone",
            "replace",
            "swap",
            "map",
            "try_map",
            "filter_map",
            "tap",
            "filter",
            "fold",
            "any",
            "all",
        ])
    }

    fn suggest_ident(&self, query: &str) -> Option<String> {
        let names = self
            .scopes
            .iter()
            .flat_map(|scope| scope.keys())
            .chain(self.symbols.constants.keys())
            .chain(self.symbols.types.keys())
            .chain(self.symbols.enums.keys())
            .chain(self.imports.keys().filter(|k| !k.starts_with('$')))
            .map(String::as_str)
            .chain(self.function_names())
            .chain(["Map"]);
        crate::diagnostic::suggest_closest(query, names)
    }

    fn suggest_fn(&self, query: &str) -> Option<String> {
        crate::diagnostic::suggest_closest(query, self.function_names())
    }

    fn suggest_module_fn(&self, target_mod: &str, query: &str) -> Option<String> {
        let st = self.registry.get(target_mod)?;
        let cands = st
            .functions
            .iter()
            .filter(|(_, sig)| sig.is_pub || target_mod == self.module_id)
            .map(|(k, _)| k.as_str());
        crate::diagnostic::suggest_closest(query, cands)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccessKind {
    Read,
    Mut,
    Take,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathSeg {
    Field(String),
    Index,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlacePath {
    root: String,
    segs: Vec<PathSeg>,
}

fn extract_place(expr: &Expr) -> Option<PlacePath> {
    match expr {
        Expr::Ident(name, _) => Some(PlacePath {
            root: name.clone(),
            segs: Vec::new(),
        }),
        Expr::Member { object, field, .. } => {
            let mut p = extract_place(object)?;
            p.segs.push(PathSeg::Field(field.clone()));
            Some(p)
        }
        Expr::Index { object, .. } => {
            let mut p = extract_place(object)?;
            p.segs.push(PathSeg::Index);
            Some(p)
        }
        _ => None,
    }
}

fn places_overlap(a: &PlacePath, b: &PlacePath) -> bool {
    if a.root != b.root {
        return false;
    }
    for (sa, sb) in a.segs.iter().zip(b.segs.iter()) {
        match (sa, sb) {
            (PathSeg::Field(fa), PathSeg::Field(fb)) => {
                if fa != fb {
                    return false;
                }
            }
            (PathSeg::Index, _) | (_, PathSeg::Index) => return true,
        }
    }
    true
}

fn format_place(p: &PlacePath) -> String {
    let mut out = p.root.clone();
    for seg in &p.segs {
        match seg {
            PathSeg::Field(f) => {
                out.push('.');
                out.push_str(f);
            }
            PathSeg::Index => out.push_str("[...]"),
        }
    }
    out
}

fn named(ty: &TypeExpr, expected: &str) -> bool {
    matches!(ty,TypeExpr::Named{name,args,..} if name==expected && args.is_empty())
}

fn fn_sig(f: &FnDecl, module: &str, generic_owner: bool) -> FnSig {
    FnSig {
        instance: specialize::Instance::new(module, f, generic_owner),
        immediate_flag: false,
        owner_args: Vec::new(),
        is_pub: f.is_pub,
        generic_params: f.generic_params.clone(),
        receiver: f.receiver,
        params: f.params.iter().map(|p| (p.mode, p.ty.clone())).collect(),
        ret_ty: f.ret_ty.clone(),
    }
}

fn is_builtin_trait(name: &str) -> bool {
    matches!(name, "Eq" | "Drop") || is_inferred_bound(name)
}

fn is_inferred_bound(name: &str) -> bool {
    matches!(name, "Ord" | "Copy" | "Numeric" | "Integer" | "Share")
}

fn is_int_type_expr(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::Named { name, args, .. }
            if args.is_empty() && crate::numeric::int_bounds(name).is_some()
    )
}

fn is_parseable_type_name(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "f32"
            | "f64"
    )
}

pub(crate) fn substitute_type_expr(ty: &TypeExpr, subst: &HashMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Unit(s) => TypeExpr::Unit(*s),
        TypeExpr::List(inner, s) => {
            TypeExpr::List(Box::new(substitute_type_expr(inner, subst)), *s)
        }
        TypeExpr::Optional(inner, s) => {
            TypeExpr::Optional(Box::new(substitute_type_expr(inner, subst)), *s)
        }
        TypeExpr::Named { name, args, span } => {
            if args.is_empty()
                && let Some(rep) = subst.get(name)
            {
                return rep.clone();
            }
            TypeExpr::Named {
                name: name.clone(),
                args: args
                    .iter()
                    .map(|a| substitute_type_expr(a, subst))
                    .collect(),
                span: *span,
            }
        }
    }
}

pub fn format_type_expr(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Unit(_) => "()".to_string(),
        TypeExpr::List(inner, _) => format!("[{}]", format_type_expr(inner)),
        TypeExpr::Optional(inner, _) => format!("{}?", format_type_expr(inner)),
        TypeExpr::Named { name, args, .. } => {
            if args.is_empty() {
                name.clone()
            } else {
                let parts: Vec<String> = args.iter().map(format_type_expr).collect();
                format!("{}<{}>", name, parts.join(", "))
            }
        }
    }
}
