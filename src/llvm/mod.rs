mod calls;
mod clone;
mod collections;
mod drop;
mod eq;
mod expr;
mod externs;
mod harness;
mod hash;
mod intrinsics;
mod layout;
mod memory;
mod native;
mod operators;
mod optimize;
mod parallel;
mod runtime;
mod stmt;
mod toolchain;
mod types;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::ast::*;
use crate::checker::SymbolTable;
use crate::diagnostic::{Diagnostic, Span};
use crate::module::LoadedProgram;

pub(crate) use harness::AssertionSite;
use harness::TestFunction;
pub use toolchain::{find_clang, find_lld_flag, find_opt};
use types::*;
pub use types::{FloatKind, IntKind, IrType};

#[derive(Debug, Clone)]
struct MonoRequest {
    module_id: String,
    llvm_name: String,
    decl: FnDecl,
    owner_type: Option<String>,
    subst: HashMap<String, IrType>,
}

pub struct LlvmCodegen<'a> {
    file: &'a str,
    memory_check: bool,
    test_stats: bool,
    test_sites: Option<&'a mut Vec<AssertionSite>>,
    source_layouts: HashSet<String>,
    module_files: HashMap<String, String>,
    plan: crate::typed::ProgramPlan,
    symbols: Option<&'a SymbolTable>,
    current_mod: String,
    module_imports: HashMap<String, HashMap<String, String>>,
    constants: HashMap<(String, String), ConstDecl>,
    mod_fn_decls: HashMap<(String, String), FnDecl>,
    mod_extern_decls: HashMap<(String, String), ExternFnDecl>,
    type_decls: HashMap<String, TypeDecl>,
    type_owner_mod: HashMap<String, String>,
    enum_decls: HashMap<String, EnumDecl>,
    enum_owner_mod: HashMap<String, String>,
    struct_layouts: HashMap<String, StructLayout>,
    enum_layouts: HashMap<String, EnumLayout>,
    mono_type_defs: Vec<String>,
    mono_type_subst: HashMap<String, HashMap<String, IrType>>,
    mono_type_base: HashMap<String, String>,

    declarations: BTreeMap<String, externs::Declaration>,
    emitted_helpers: HashSet<String>,
    globals: Vec<String>,
    native_globals: HashMap<native::NativeKey, String>,
    str_literals: HashMap<String, (String, usize)>,
    functions_ir: Vec<String>,
    emitted_monos: HashSet<String>,
    mono_queue: VecDeque<MonoRequest>,
    emitted_cloners: HashSet<String>,
    clone_queue: VecDeque<(String, IrType)>,
    emitted_eqs: HashSet<String>,
    eq_queue: VecDeque<(String, IrType)>,
    emitted_droppers: HashSet<String>,
    drop_queue: VecDeque<(String, IrType)>,
    emitted_hashers: HashSet<String>,
    hash_queue: VecDeque<(String, IrType)>,
    emitted_map_ops: HashSet<String>,
    map_op_queue: VecDeque<(String, String, IrType, IrType)>,
    parallel_counter: usize,

    pub diagnostics: Vec<Diagnostic>,
}

impl<'a> LlvmCodegen<'a> {
    pub fn new(file: &'a str, symbols: &'a SymbolTable, program: &Program) -> Self {
        let loaded = LoadedProgram::single(file, program.clone());
        let mut cg = Self::new_loaded(file, &loaded);
        cg.symbols = Some(symbols);
        cg
    }

    pub(crate) fn with_plan(mut self, plan: crate::typed::ProgramPlan) -> Self {
        self.plan = plan;
        self
    }

    pub fn new_loaded(file: &'a str, loaded: &LoadedProgram) -> Self {
        let mut module_imports = HashMap::new();
        let mut constants = HashMap::new();
        let mut mod_fn_decls = HashMap::new();
        let mut mod_extern_decls = HashMap::new();
        let mut type_decls = HashMap::new();
        let mut type_owner_mod = HashMap::new();
        let mut enum_decls = HashMap::new();
        let mut enum_owner_mod = HashMap::new();

        let modules = loaded.index();
        for m in &loaded.modules {
            module_imports.insert(m.id.clone(), modules.type_imports(m));
            for item in &m.program.items {
                match item {
                    Item::Const(c) => {
                        constants.insert((m.id.clone(), c.name.clone()), c.clone());
                    }
                    Item::Fn(f) => {
                        mod_fn_decls.insert((m.id.clone(), f.name.clone()), f.clone());
                    }
                    Item::ExternFn(ef) => {
                        mod_extern_decls.insert((m.id.clone(), ef.name.clone()), ef.clone());
                    }
                    Item::Type(t) => {
                        let key = mangle_type_name(&m.id, &t.name);
                        type_decls.insert(key.clone(), t.clone());
                        type_owner_mod.insert(key, m.id.clone());
                    }
                    Item::Enum(e) => {
                        let key = mangle_type_name(&m.id, &e.name);
                        enum_decls.insert(key.clone(), e.clone());
                        enum_owner_mod.insert(key, m.id.clone());
                    }
                    Item::Trait(_) | Item::Use(_) | Item::Test(_) => {}
                }
            }
        }

        Self {
            file,
            memory_check: false,
            test_stats: false,
            test_sites: None,
            source_layouts: HashSet::new(),
            module_files: loaded
                .modules
                .iter()
                .map(|m| (m.id.clone(), m.file.clone()))
                .collect(),
            symbols: None,
            plan: Default::default(),
            current_mod: String::new(),
            module_imports,
            constants,
            mod_fn_decls,
            mod_extern_decls,
            type_decls,
            type_owner_mod,
            enum_decls,
            enum_owner_mod,
            struct_layouts: HashMap::new(),
            enum_layouts: HashMap::new(),
            mono_type_defs: Vec::new(),
            mono_type_subst: HashMap::new(),
            mono_type_base: HashMap::new(),
            declarations: BTreeMap::new(),
            emitted_helpers: HashSet::from(["__minst_live_alloc_count".to_string()]),
            globals: Vec::new(),
            native_globals: HashMap::new(),
            str_literals: HashMap::new(),
            functions_ir: Vec::new(),
            emitted_monos: HashSet::new(),
            mono_queue: VecDeque::new(),
            emitted_cloners: HashSet::new(),
            clone_queue: VecDeque::new(),
            emitted_eqs: HashSet::new(),
            eq_queue: VecDeque::new(),
            emitted_droppers: HashSet::new(),
            drop_queue: VecDeque::new(),
            emitted_hashers: HashSet::new(),
            hash_queue: VecDeque::new(),
            emitted_map_ops: HashSet::new(),
            map_op_queue: VecDeque::new(),
            parallel_counter: 0,
            diagnostics: Vec::new(),
        }
    }

    pub(super) fn ensure_helper(&mut self, sym_key: &str, fn_ir: &str) {
        if self.emitted_helpers.insert(sym_key.to_string()) {
            self.functions_ir.push(fn_ir.to_string());
        }
    }

    pub(super) fn resolve_type_key(&self, raw_name: &str) -> String {
        self.resolve_type_key_in(&self.current_mod, raw_name)
    }

    fn resolve_type_key_in(&self, module: &str, raw_name: &str) -> String {
        if let Some((alias, tname)) = raw_name.split_once('.')
            && let Some(target_mod) = self.module_imports.get(module).and_then(|im| im.get(alias))
        {
            return mangle_type_name(target_mod, tname);
        }
        let local_key = mangle_type_name(module, raw_name);
        if self.type_decls.contains_key(&local_key) || self.enum_decls.contains_key(&local_key) {
            return local_key;
        }
        raw_name.to_string()
    }

    pub(super) fn resolve_import_mod(&self, alias: &str) -> Option<String> {
        self.module_imports
            .get(&self.current_mod)
            .and_then(|im| im.get(alias))
            .cloned()
    }

    // Direct users of the public AST API need the same checked plan as the
    // CLI and test runner. Never guess a layout from a literal during lowering.
    fn prepare_module(&mut self, loaded: &LoadedProgram) -> Result<(), Vec<Diagnostic>> {
        if self.plan.is_empty() {
            let (_, diagnostics, plan) = crate::checker::analyze(loaded, false);
            if !diagnostics.is_empty() {
                return Err(diagnostics);
            }
            self.plan = plan;
        }
        self.build_loaded_layouts(loaded);
        self.add_std_adapters(loaded);
        self.register_external_declarations(loaded);
        if !self.diagnostics.is_empty() {
            return Err(std::mem::take(&mut self.diagnostics));
        }
        Ok(())
    }

    pub fn emit_program(self, program: &Program) -> Result<String, Vec<Diagnostic>> {
        let loaded = LoadedProgram::single(self.file, program.clone());
        self.emit_loaded_program(&loaded)
    }

    pub fn emit_loaded_program(
        mut self,
        loaded: &LoadedProgram,
    ) -> Result<String, Vec<Diagnostic>> {
        self.prepare_module(loaded)?;

        self.emit_items(loaded, false);
        self.finish_module_ir(loaded)
    }

    pub(crate) fn with_test_options(
        mut self,
        stats: bool,
        sites: Option<&'a mut Vec<AssertionSite>>,
    ) -> Self {
        self.test_stats = stats;
        self.test_sites = sites;
        self
    }

    pub fn emit_test_harness(
        mut self,
        loaded: &LoadedProgram,
    ) -> Result<(String, Vec<String>), Vec<Diagnostic>> {
        self.prepare_module(loaded)?;
        let tests = self.emit_items(loaded, true);
        self.emit_test_main_dispatcher(&tests);
        let ir = self.finish_module_ir(loaded)?;
        Ok((ir, tests.into_iter().map(|test| test.name).collect()))
    }

    // A source-level call to main always has the ordinary source ABI.
    // Only the program wrapper or the test dispatcher exports minst_main.
    fn emit_items(&mut self, loaded: &LoadedProgram, tests: bool) -> Vec<TestFunction> {
        let mut test_infos = Vec::new();
        for m in &loaded.modules {
            self.current_mod = m.id.clone();
            for item in &m.program.items {
                match item {
                    Item::Fn(f) if f.generic_params.is_empty() => {
                        let llvm_name = mangle_fn_name(&m.id, &f.name);
                        self.emit_fn_instance(&llvm_name, f, None, &HashMap::new());
                        if !tests && m.id.is_empty() && f.name == "main" {
                            let ret_ty = f
                                .ret_ty
                                .as_ref()
                                .map(|t| self.resolve_type(t, &HashMap::new()))
                                .unwrap_or(IrType::Unit);
                            let mut fb = FnBuilder::new(IrType::Int(IntKind::I32));
                            self.emit_entry_call(&mut fb, &llvm_name, &ret_ty, "", true);
                            fb.emit("ret i32 0".into());
                            self.finish_entry(&fb);
                        }
                    }
                    Item::Type(t) if t.generic_params.is_empty() => {
                        let tkey = mangle_type_name(&m.id, &t.name);
                        for method in &t.methods {
                            if method.generic_params.is_empty() {
                                let llvm_name = mangle_method(&tkey, &method.name);
                                self.emit_fn_instance(
                                    &llvm_name,
                                    method,
                                    Some(&tkey),
                                    &HashMap::new(),
                                );
                            }
                        }
                    }
                    Item::Test(td) if tests && m.id.is_empty() => {
                        let idx = test_infos.len();
                        let sym = format!("__minst_test_{}", idx);
                        let ret_ty = td
                            .ret_ty
                            .as_ref()
                            .map(|t| self.resolve_type(t, &HashMap::new()))
                            .unwrap_or(IrType::Unit);
                        let params = td
                            .params
                            .iter()
                            .map(|p| self.resolve_type(&p.ty, &HashMap::new()))
                            .collect();
                        let synth = td.function(sym.clone());
                        self.emit_fn_instance(&sym, &synth, None, &HashMap::new());
                        test_infos.push(TestFunction {
                            name: td.name.clone(),
                            ret_ty,
                            params,
                        });
                    }
                    _ => {}
                }
            }
        }

        test_infos
    }

    pub(super) fn finish_module_ir(
        mut self,
        loaded: &LoadedProgram,
    ) -> Result<String, Vec<Diagnostic>> {
        // Drain monomorphized functions, deep-copy cloners, equality helpers, and RAII droppers
        loop {
            let mut progressed = false;
            while let Some(req) = self.mono_queue.pop_front() {
                progressed = true;
                let prev = std::mem::replace(&mut self.current_mod, req.module_id);
                self.emit_fn_instance(
                    &req.llvm_name,
                    &req.decl,
                    req.owner_type.as_deref(),
                    &req.subst,
                );
                self.current_mod = prev;
            }
            while let Some((sym, ty)) = self.clone_queue.pop_front() {
                progressed = true;
                self.emit_cloner_fn(&sym, &ty);
            }
            while let Some((sym, ty)) = self.eq_queue.pop_front() {
                progressed = true;
                self.emit_eq_fn(&sym, &ty);
            }
            while let Some((sym, ty)) = self.drop_queue.pop_front() {
                progressed = true;
                self.emit_dropper_fn(&sym, &ty);
            }
            while let Some((sym, ty)) = self.hash_queue.pop_front() {
                progressed = true;
                self.emit_hasher_fn(&sym, &ty);
            }
            while let Some((kind, sym, kty, vty)) = self.map_op_queue.pop_front() {
                progressed = true;
                self.emit_map_op_fn(&kind, &sym, &kty, &vty);
            }
            if !progressed {
                break;
            }
        }

        if !self.diagnostics.is_empty() {
            return Err(self.diagnostics);
        }

        let mut out = String::new();
        out.push_str(concat!(
            "; Generated by minst v",
            env!("CARGO_PKG_VERSION"),
            " (Direct LLVM 23 IR Backend)\n"
        ));
        out.push_str(&self.emit_runtime_preamble());
        if self.memory_check {
            out.push_str(include_str!("memory.ll"));
        }
        if self.test_stats {
            out.push_str(include_str!("stats.ll"));
        }
        if self.test_sites.is_some() {
            out.push_str(include_str!("assertion.ll"));
        }
        // LLVM requires a sized type before it can be passed by value.
        out.push_str(&self.emit_loaded_type_defs(loaded));
        for td in &self.mono_type_defs {
            out.push_str(td);
            out.push('\n');
        }
        out.push('\n');
        for d in self.declarations.values().filter(|d| d.needs_emission()) {
            out.push_str(&d.line);
            out.push('\n');
        }
        if !self.declarations.is_empty() {
            out.push('\n');
        }
        for g in &self.globals {
            out.push_str(g);
            out.push('\n');
        }
        out.push('\n');
        for f in &self.functions_ir {
            out.push_str(f);
            out.push('\n');
        }
        Ok(out)
    }

    pub(super) fn error(&mut self, code: &str, span: Span, msg: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(code, self.file, span, msg));
    }

    pub(super) fn intern_string(&mut self, s: &str) -> (String, usize) {
        if let Some(existing) = self.str_literals.get(s) {
            return existing.clone();
        }
        let id = self.str_literals.len();
        let sym = format!("@.str.{}", id);
        let bytes = s.as_bytes();
        let mut escaped = String::new();
        for &b in bytes {
            if (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\' {
                escaped.push(b as char);
            } else {
                escaped.push_str(&format!("\\{:02X}", b));
            }
        }
        escaped.push_str("\\00");
        let len = bytes.len();
        self.globals.push(format!(
            "{} = private unnamed_addr constant [{} x i8] c\"{}\"",
            sym,
            len + 1,
            escaped
        ));
        self.str_literals.insert(s.to_string(), (sym.clone(), len));
        (sym, len)
    }

    pub(super) fn request_mono(
        &mut self,
        module_id: &str,
        decl: &FnDecl,
        owner_type: Option<&str>,
        subst: HashMap<String, IrType>,
    ) -> String {
        let base = match owner_type {
            Some(t) => mangle_method(t, &decl.name),
            None => mangle_fn_name(module_id, &decl.name),
        };
        let llvm_name = if decl.generic_params.is_empty() {
            base // a non-generic method of a specialized record
        } else {
            let args: Vec<_> = decl
                .generic_params
                .iter()
                .map(|gp| subst.get(&gp.name).cloned().unwrap_or(IrType::Unit))
                .collect();
            specialize(format!("minst_g.{}.{base}", base.len()), &args)
        };
        if self.emitted_monos.insert(llvm_name.clone()) {
            self.mono_queue.push_back(MonoRequest {
                module_id: module_id.to_string(),
                llvm_name: llvm_name.clone(),
                decl: decl.clone(),
                owner_type: owner_type.map(ToString::to_string),
                subst,
            });
        }
        llvm_name
    }

    fn finish_function(&mut self, mut header: String, fb: &FnBuilder) {
        header.push_str(" {\nentry:\n");
        for line in fb.allocas.iter().chain(&fb.body) {
            if !line.ends_with(':') {
                header.push_str("  ");
            }
            header.push_str(line);
            header.push('\n');
        }
        header.push_str("}\n");
        self.functions_ir.push(header);
    }

    fn finish_entry(&mut self, fb: &FnBuilder) {
        let symbol = self.entry_symbol();
        self.finish_function(format!("define dso_local i32 @{symbol}() nounwind"), fb);
    }

    fn emit_entry_call(
        &mut self,
        fb: &mut FnBuilder,
        sym: &str,
        ret_ty: &IrType,
        args: &str,
        main: bool,
    ) {
        if *ret_ty == IrType::Unit {
            fb.emit(format!("call void @{sym}({args})"));
            return;
        }
        // The checker restricts both entry forms to unit or Result<(), str>.
        let rty = ret_ty.llvm_val_ty();
        let res = fb.tmp();
        let tag = fb.tmp();
        let ok = fb.tmp();
        fb.emit(format!("{res} = call {rty} @{sym}({args})"));
        fb.emit(format!("{tag} = extractvalue {rty} {res}, 0"));
        fb.emit(format!("{ok} = icmp eq i8 {tag}, 0"));
        let success = fb.label("entry.ok");
        let failure = fb.label("entry.err");
        fb.emit(format!("br i1 {ok}, label %{success}, label %{failure}"));
        fb.start_block(&failure);
        let message = fb.tmp();
        fb.emit(format!("{message} = extractvalue {rty} {res}, 2"));
        if main {
            let (prefix, len) = self.intern_string("error: ");
            fb.emit(format!(
                "call void @lml_stderr_write(ptr {prefix}, i32 {len})"
            ));
        }
        fb.emit(format!("call void @__minst_eprint(%MinstStr {message})"));
        self.emit_drop_val(fb, res.clone(), ret_ty);
        fb.emit("ret i32 1".into());
        fb.start_block(&success);
        self.emit_drop_val(fb, res, ret_ty);
    }

    // Receivers use exactly the same ABI and cleanup as ordinary parameters.
    fn bind_parameter(
        &self,
        fb: &mut FnBuilder,
        name: &str,
        mode: ParamMode,
        ty: IrType,
    ) -> String {
        let arg = format!("%arg_{name}");
        if mode == ParamMode::Mut || (mode == ParamMode::ReadOnly && !ty.is_copy()) {
            fb.borrowed_params.insert(name.to_owned());
            fb.define(
                name.to_owned(),
                VarSlot {
                    ptr: arg.clone(),
                    ty,
                    owned: false,
                    drop_flag: None,
                },
            );
            return format!("ptr {arg}");
        }

        let layout = ty.llvm_val_ty();
        self.bind_local(fb, name, &arg, ty, mode == ParamMode::Take);
        format!("{layout} {arg}")
    }

    // A named local, by-value parameter and destructured payload have
    // identical move and cleanup rules when they own the stored value.
    fn bind_local(&self, fb: &mut FnBuilder, name: &str, value: &str, ty: IrType, owns: bool) {
        let ptr = fb.alloca(name, &ty.llvm_val_ty());
        if ty != IrType::Unit {
            fb.store_value(&ty, value, &ptr);
        }
        let owned = owns && self.needs_drop(&ty);
        let drop_flag = if owned && (self.memory_check || self.has_custom_drop(&ty)) {
            let flag = fb.alloca("live", "i1");
            fb.emit(format!("store i1 true, ptr {flag}"));
            Some(flag)
        } else {
            None
        };
        if owned {
            fb.register_owned_flagged(ptr.clone(), ty.clone(), drop_flag.clone());
        }
        fb.define(
            name.to_owned(),
            VarSlot {
                ptr,
                ty,
                owned,
                drop_flag,
            },
        );
    }

    pub(super) fn emit_fn_instance(
        &mut self,
        llvm_name: &str,
        decl: &FnDecl,
        owner_type: Option<&str>,
        subst: &HashMap<String, IrType>,
    ) {
        let ret_ty = decl
            .ret_ty
            .as_ref()
            .map(|t| self.resolve_type(t, subst))
            .unwrap_or(IrType::Unit);

        let mut fb = FnBuilder::new(ret_ty.clone());
        fb.subst = subst.clone();
        fb.push_scope();

        let mut param_sigs = Vec::new();

        if let Some(mode) = decl.receiver.mode() {
            let owner = owner_type.expect("method owner");
            let ty = IrType::Struct(owner.to_string());
            param_sigs.push(self.bind_parameter(&mut fb, "self", mode, ty));
            if decl.name == "drop" && mode == ParamMode::Mut {
                self.check_destructor(&mut fb, owner);
            }
        }
        for (index, p) in decl.params.iter().enumerate() {
            let ty = self.resolve_type(&p.ty, subst);
            // Discards still have distinct ABI arguments and drop obligations.
            let discard;
            let name = if p.name == "_" {
                discard = format!("_.{index}");
                &discard
            } else {
                &p.name
            };
            param_sigs.push(self.bind_parameter(&mut fb, name, p.mode, ty));
        }

        if let Some(body) = &decl.body {
            self.emit_function_body(&mut fb, body);
            if fb.scope_owned.iter().any(|s| !s.is_empty()) {
                self.memory_site(&mut fb, body.span);
            }
        }

        if !fb.terminated {
            self.emit_drop_scopes_from(&mut fb, 0);
            if ret_ty == IrType::Unit {
                fb.emit("ret void".to_string());
            } else {
                // Only a dead merge block can fall through after definite-return checking.
                fb.emit("unreachable".to_string());
            }
        }
        let header = format!(
            "define {} @{llvm_name}({}) nounwind",
            ret_ty.llvm_ret_ty(),
            param_sigs.join(", ")
        );
        self.finish_function(header, &fb);
    }
}
