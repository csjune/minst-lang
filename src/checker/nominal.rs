//! Record and enum names are local to their defining module. Resolve them at
//! the import boundary, *before* substituting a caller's type arguments.
use super::*;

#[derive(PartialEq, Eq)]
struct DeclId<'a> {
    module: &'a str,
    name: &'a str,
}

impl<'a> Checker<'a> {
    fn declaration<'b>(&'b self, name: &'b str) -> DeclId<'b> {
        match name.split_once('.') {
            Some((alias, item)) if self.imports.contains_key(alias) => DeclId {
                module: &self.imports[alias],
                name: item,
            },
            _ => DeclId {
                module: &self.module_id,
                name,
            },
        }
    }

    pub(super) fn same_declaration(&self, a: &str, b: &str) -> bool {
        a == b || self.declaration(a) == self.declaration(b)
    }

    pub(super) fn check_field_visibility(
        &mut self,
        owner: &str,
        info: &TypeInfo,
        field: Option<&str>,
        span: Span,
    ) {
        if self.declaration(owner).module == self.module_id {
            return;
        }
        let detail = match field {
            Some(f) if info.public_fields.contains(f) => return,
            Some(f) => format!("field `{owner}.{f}` is private"),
            None if info.public_fields.len() == info.fields.len() => return,
            None => format!(
                "cannot construct or update `{owner}` outside its module: it has private fields"
            ),
        };
        self.error_hint(
            "E216",
            span,
            detail,
            "use a public constructor or method, or export the field with `pub`",
        );
    }

    // Resolve declaration-site types even for never-instantiated or unused items.
    pub(super) fn check_items(&mut self, program: &'a Program) {
        self.index_values(program);
        for item in &program.items {
            match item {
                Item::Fn(f) => {
                    if self.module_id.is_empty() && f.name == "main" {
                        self.check_entry(f);
                    }
                    self.check_fn(f, None);
                }
                Item::Type(t) => {
                    self.check_decl_types(
                        &t.generic_params,
                        t.fields.iter().map(|field| &field.ty),
                    );
                    for method in &t.methods {
                        self.check_fn(method, Some(&t.name));
                    }
                }
                Item::Enum(e) => self.check_decl_types(
                    &e.generic_params,
                    e.variants.iter().flat_map(|v| v.fields.iter()),
                ),
                Item::ExternFn(f) => {
                    self.check_external_abi(f);
                    self.check_parameters(&f.params);
                    self.check_decl_types(&[], f.params.iter().map(|p| &p.ty).chain(&f.ret_ty))
                }
                Item::Trait(t) => {
                    self.declare_generics(&t.generic_params);
                    let owner = self.current_generics.clone();
                    for f in &t.methods {
                        self.current_generics.clone_from(&owner);
                        self.declare_generics(&f.generic_params);
                        self.check_parameters(&f.params);
                        for ty in f.params.iter().map(|p| &p.ty).chain(&f.ret_ty) {
                            self.check_type_ref(ty);
                        }
                    }
                    self.current_generics.clear();
                }
                Item::Const(c) => self.check_type_ref(&c.ty),
                Item::Test(td) => self.check_test(td),
                Item::Use(_) => {}
            }
        }
        self.check_recursion(program);
    }

    pub(super) fn check_entry(&mut self, f: &FnDecl) {
        let valid_return = match &f.ret_ty {
            None | Some(TypeExpr::Unit(_)) => true,
            Some(TypeExpr::Named { name, args, .. }) if name == "Result" => {
                matches!(args.as_slice(), [TypeExpr::Unit(_), err] if named(err, "str"))
            }
            _ => false,
        };
        if f.name != "main" && !valid_return {
            self.error(
                "E207",
                f.name_span,
                "test must return `()` or `Result<(), str>`",
            );
        } else if f.name == "main"
            && (!f.params.is_empty() || !f.generic_params.is_empty() || !valid_return)
        {
            self.error(
                "E207",
                f.name_span,
                format!("`{}` must have no parameters or type parameters and return `()` or `Result<(), str>`", f.name),
            );
        }
    }

    pub(super) fn type_name_taken(&self, name: &str) -> bool {
        builtin_type_arity(name).is_some()
            || self.symbols.types.contains_key(name)
            || self.symbols.enums.contains_key(name)
    }

    // The declaration pass has already indexed forward trait references.
    // Check the binder itself even for empty and unused declarations.
    pub(super) fn declare_generics(&mut self, params: &[GenericParam]) {
        for gp in params {
            if self.current_generics.contains_key(&gp.name) || self.type_name_taken(&gp.name) {
                self.error(
                    "E200",
                    gp.span,
                    format!("duplicate or reserved generic parameter `{}`", gp.name),
                );
                continue;
            }
            for bound in &gp.bounds {
                self.check_trait_ref(bound, gp.span);
            }
            self.current_generics
                .insert(gp.name.clone(), gp.bounds.clone());
        }
    }

    fn check_decl_types<'b>(
        &mut self,
        params: &[GenericParam],
        types: impl Iterator<Item = &'b TypeExpr>,
    ) {
        self.declare_generics(params);
        for ty in types {
            self.check_type_ref(ty);
        }
        self.current_generics.clear();
    }

    fn declaration_table(&self, decl: &DeclId<'_>) -> Option<&SymbolTable> {
        if decl.module == self.module_id {
            Some(&self.symbols)
        } else {
            self.registry.get(decl.module)
        }
    }

    pub(super) fn declared_type(&self, name: &str) -> Option<&TypeInfo> {
        let decl = self.declaration(name);
        self.declaration_table(&decl)?.types.get(decl.name)
    }

    pub(super) fn declared_enum(&self, name: &str) -> Option<&EnumInfo> {
        let decl = self.declaration(name);
        self.declaration_table(&decl)?.enums.get(decl.name)
    }

    pub(super) fn declared_trait(&self, name: &str) -> Option<&TraitInfo> {
        let decl = self.declaration(name);
        self.declaration_table(&decl)?
            .traits
            .get(decl.name)
            .filter(|t| t.arity == 0)
    }

    pub(super) fn check_bound_argument(
        &mut self,
        owner: &str,
        gp: &GenericParam,
        ty: &TypeExpr,
        span: Span,
    ) {
        for bound in &gp.bounds {
            if !self.type_satisfies_bound(ty, bound) {
                let name = format_type_expr(ty);
                let hint = if self.current_generics.contains_key(&name) {
                    format!("add `: {bound}` to generic parameter `{name}`")
                } else if bound == "Share" {
                    "use a type whose fields and payloads can all be shared between workers".into()
                } else if self.symbols.types.contains_key(&name) && !is_inferred_bound(bound) {
                    format!("add `: {bound}` to `type {name}` and implement its required methods")
                } else {
                    format!("pass a type that implements `{bound}` for `{}`", gp.name)
                };
                self.error_hint(
                    "E211",
                    span,
                    format!(
                        "type `{name}` does not satisfy trait bound `{bound}` required by `{owner}`"
                    ),
                    hint,
                );
            }
        }
    }

    pub(super) fn check_nominal_bounds(
        &mut self,
        owner: &str,
        params: &[GenericParam],
        args: &[TypeExpr],
        span: Span,
    ) {
        if params.len() == args.len() {
            for (gp, arg) in params.iter().zip(args) {
                self.check_bound_argument(owner, gp, arg, span);
            }
        }
    }

    pub(super) fn check_type_ref(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Unit(_) => (),
            TypeExpr::Optional(t, _) | TypeExpr::List(t, _) => self.check_type_ref(t),
            TypeExpr::Named { name, args, span } => {
                let arity = if let Some(arity) = builtin_type_arity(name) {
                    Some(arity)
                } else if self.current_generics.contains_key(name) {
                    Some(0)
                } else if let Some((alias, _)) = name.split_once('.')
                    && !self.imports.contains_key(alias)
                {
                    self.error(
                        "E217",
                        *span,
                        format!("unknown module alias `{alias}` in type `{name}`"),
                    );
                    None
                } else if let Some(t) = self.resolve_type_info(name, *span) {
                    self.check_nominal_bounds(name, &t.generic_params, args, *span);
                    Some(t.generic_params.len())
                } else if let Some(t) = self.resolve_enum_info(name, *span) {
                    self.check_nominal_bounds(name, &t.generic_params, args, *span);
                    Some(t.generic_params.len())
                } else {
                    self.error("E206", *span, format!("unknown type `{name}`"));
                    None
                };
                if let Some(n) = arity
                    && n != args.len()
                {
                    self.error(
                        "E212",
                        *span,
                        format!(
                            "type `{name}` expects {n} type argument(s), found {}",
                            args.len()
                        ),
                    );
                }
                for arg in args {
                    self.check_type_ref(arg);
                }
            }
        }
    }

    pub(super) fn load_type_views(
        &mut self,
        modules: &crate::module::ModuleIndex<'_>,
        registry: &HashMap<String, SymbolTable>,
    ) {
        let mut aliases = HashMap::<&str, &str>::new();
        for (alias, id) in &self.imports {
            let key = aliases.entry(id).or_insert(alias);
            *key = (*key).min(alias.as_str());
        }
        for (id, &alias) in &aliases {
            let Some(module) = modules.get(id) else {
                continue;
            };
            let definitions = &registry[&module.id];
            let view = ImportView {
                alias,
                definitions,
                imports: &module.imports,
                aliases: &aliases,
            };
            let mut table = definitions.clone();
            for (_, ty) in table.constants.values_mut() {
                view.ty(ty, &[], &[]);
            }
            for f in table.functions.values_mut() {
                view.function(f, &[]);
            }
            for t in table.types.values_mut() {
                view.bounds(&mut t.generic_params);
                view.traits(&mut t.traits);
                for ty in t.fields.values_mut() {
                    view.ty(ty, &t.generic_params, &[]);
                }
                for method in t.methods.values_mut() {
                    view.function(method, &t.generic_params);
                }
            }
            for e in table.enums.values_mut() {
                view.bounds(&mut e.generic_params);
                for field in e.variants.values_mut().flatten() {
                    view.ty(field, &e.generic_params, &[]);
                }
            }
            self.registry.insert(module.id.clone(), table);
        }
    }
}

fn builtin_type_arity(name: &str) -> Option<usize> {
    match name {
        "Map" | "Result" => Some(2),
        "str" | "char" | "bool" | "f32" | "f64" => Some(0),
        _ if crate::numeric::int_bounds(name).is_some() => Some(0),
        _ => None,
    }
}

struct ImportView<'a> {
    alias: &'a str,
    definitions: &'a SymbolTable,
    imports: &'a HashMap<String, String>,
    aliases: &'a HashMap<&'a str, &'a str>,
}
impl ImportView<'_> {
    fn traits(&self, names: &mut [String]) {
        for name in names {
            if self.definitions.traits.contains_key(name) && !is_builtin_trait(name) {
                *name = format!("{}.{name}", self.alias);
            }
        }
    }

    fn bounds(&self, params: &mut [GenericParam]) {
        for gp in params {
            self.traits(&mut gp.bounds);
        }
    }

    fn function(&self, sig: &mut FnSig, owner: &[GenericParam]) {
        self.bounds(&mut sig.generic_params);
        for (_, ty) in &mut sig.params {
            self.ty(ty, owner, &sig.generic_params);
        }
        if let Some(ty) = &mut sig.ret_ty {
            self.ty(ty, owner, &sig.generic_params);
        }
    }

    fn ty(&self, ty: &mut TypeExpr, owner: &[GenericParam], params: &[GenericParam]) {
        match ty {
            TypeExpr::Named { name, args, .. } => {
                if let Some((namespace, item)) = name.split_once('.') {
                    if let Some(alias) = self
                        .imports
                        .get(namespace)
                        .and_then(|id| self.aliases.get(id.as_str()))
                    {
                        *name = format!("{alias}.{item}");
                    }
                } else if (self.definitions.types.contains_key(name)
                    || self.definitions.enums.contains_key(name))
                    && !owner.iter().chain(params).any(|p| p.name == *name)
                {
                    *name = format!("{}.{name}", self.alias);
                }
                for arg in args {
                    self.ty(arg, owner, params);
                }
            }
            TypeExpr::Optional(t, _) | TypeExpr::List(t, _) => self.ty(t, owner, params),
            TypeExpr::Unit(_) => (),
        }
    }
}

impl Checker<'_> {
    pub(super) fn unify_type_expr(
        &self,
        param_ty: &TypeExpr,
        actual_ty: &TypeExpr,
        subst: &mut HashMap<String, TypeExpr>,
        gp_names: &HashSet<&str>,
    ) {
        match (param_ty, actual_ty) {
            (TypeExpr::Named { name, args, .. }, act) if args.is_empty() => {
                if gp_names.contains(name.as_str()) {
                    subst.entry(name.clone()).or_insert_with(|| act.clone());
                }
            }
            (TypeExpr::List(p_in, _), TypeExpr::List(a_in, _))
            | (TypeExpr::Optional(p_in, _), TypeExpr::Optional(a_in, _)) => {
                self.unify_type_expr(p_in, a_in, subst, gp_names);
            }
            (
                TypeExpr::Named {
                    name: pn,
                    args: pargs,
                    ..
                },
                TypeExpr::Named {
                    name: an,
                    args: aargs,
                    ..
                },
            ) if self.same_declaration(pn, an) && pargs.len() == aargs.len() => {
                for (p, a) in pargs.iter().zip(aargs.iter()) {
                    self.unify_type_expr(p, a, subst, gp_names);
                }
            }
            _ => {}
        }
    }
}
