//! Recheck generic bodies once per combination of ownership, parse support
//! and bound methods. Calls keep the caller's type inference and the callee's
//! declaration identity, including through import aliases and trait dispatch.
use super::*;
use std::collections::BTreeMap;

pub(super) type Arguments = BTreeMap<String, Argument>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Argument {
    pub(super) move_only: bool,
    pub(super) parseable: bool,
    methods: BTreeMap<String, Box<Instance>>,
    // An argument can pass through multiple generic bodies before a value
    // needs cleanup. Keep its defining-module obligations until that point.
    drops: Vec<Instance>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Instance {
    module: String,
    declaration: Span,
    formals: Vec<String>,
    arguments: Arguments,
    // Binding a concrete receiver to a trait does not call its methods.
    // Activate these edges only when dispatch actually selects this method.
    receiver_edges: Vec<recursion::Edge>,
}

#[derive(Default)]
struct Storage {
    seen: HashSet<String>,
    requests: Vec<Instance>,
}

impl Instance {
    pub(super) fn new(module: &str, f: &FnDecl, generic_owner: bool) -> Option<Box<Self>> {
        (f.body.is_some() && (generic_owner || !f.generic_params.is_empty())).then(|| {
            Box::new(Self {
                module: module.to_owned(),
                declaration: f.name_span,
                formals: f.generic_params.iter().map(|gp| gp.name.clone()).collect(),
                arguments: BTreeMap::new(),
                receiver_edges: Vec::new(),
            })
        })
    }

    fn bind_owner(
        &mut self,
        checker: &Checker<'_>,
        params: &[GenericParam],
        args: &[TypeExpr],
        covered: &HashSet<String>,
    ) {
        for (gp, ty) in params.iter().zip(args) {
            if let Some(caller) = checker.growth.function
                && self.module == checker.module_id
            {
                recursion::Edge::collect(
                    caller,
                    |n| checker.current_generics.contains_key(n),
                    self.declaration,
                    &gp.name,
                    ty,
                    |edge| self.receiver_edges.push(edge),
                );
            }
            if let Some(arg) = checker.specialized_argument(gp, ty, covered) {
                self.arguments.insert(gp.name.clone(), arg);
            }
        }
    }
}

impl Checker<'_> {
    fn specialized_argument(
        &self,
        gp: &GenericParam,
        ty: &TypeExpr,
        covered: &HashSet<String>,
    ) -> Option<Argument> {
        let move_only = self.type_has_custom_drop(ty);
        let mut methods = BTreeMap::new();
        if let TypeExpr::Named { name, args, .. } = ty {
            for bound in &gp.bounds {
                let Some(info) = self.declared_trait(bound) else {
                    continue;
                };
                for field in info.methods.keys() {
                    if let Some(instance) = self.specialized_method(name, field) {
                        methods.insert(field.clone(), instance);
                    } else if let Some(record) = self.declared_type(name)
                        && let Some(mut instance) =
                            record.methods.get(field).and_then(|m| m.instance.clone())
                    {
                        instance.bind_owner(self, &record.generic_params, args, covered);
                        methods.insert(field.clone(), instance);
                    }
                }
            }
        }
        let parseable = self.is_valid_parse_target(ty);
        if !move_only && methods.is_empty() && parseable {
            return None;
        }
        let mut storage = Storage::default();
        if self.has_generic_drop && move_only && !covered.contains(&format_type_expr(ty)) {
            // The enclosing walk has scheduled cleanup for visited fields.
            // Carry only the remaining obligations across the call.
            storage.seen.clone_from(covered);
            self.storage_drops(ty, &mut storage);
        }
        Some(Argument {
            move_only,
            parseable,
            methods,
            drops: storage.requests,
        })
    }

    pub(super) fn specialized_method(&self, owner: &str, name: &str) -> Option<Box<Instance>> {
        self.specialization.get(owner)?.methods.get(name).cloned()
    }

    pub(super) fn specialize_method(
        &self,
        sig: &FnSig,
        params: &[GenericParam],
        args: &[TypeExpr],
    ) -> FnSig {
        let mut method = sig.clone();
        method.owner_args = params
            .iter()
            .zip(args)
            .map(|(gp, arg)| (gp.name.clone(), arg.clone()))
            .collect();
        if let Some(request) = &mut method.instance {
            request.bind_owner(self, params, args, &HashSet::new());
        }
        method
    }

    fn record_argument(&mut self, request: &Instance, name: &str, ty: &TypeExpr) {
        if let Some(caller) = self.growth.function
            && request.module == self.module_id
        {
            recursion::Edge::collect(
                caller,
                |n| self.current_generics.contains_key(n),
                request.declaration,
                name,
                ty,
                |edge| self.growth.add(edge),
            );
        }
    }

    pub(super) fn request_instance(&mut self, sig: &FnSig, subst: &HashMap<String, TypeExpr>) {
        let Some(mut request) = sig.instance.clone() else {
            return;
        };
        // A trait method and its implementation can name their parameters differently.
        for (gp, name) in sig.generic_params.iter().zip(&request.formals) {
            if let Some(ty) = subst.get(&gp.name) {
                self.record_argument(&request, name, ty);
                if let Some(arg) = self.specialized_argument(gp, ty, &HashSet::new()) {
                    request.arguments.insert(name.clone(), arg);
                }
            }
        }
        self.queue_instance(*request);
    }

    fn queue_instance(&mut self, mut request: Instance) {
        if request.module == self.module_id {
            for edge in request.receiver_edges.drain(..) {
                self.growth.add(edge);
            }
        }
        if !request.arguments.is_empty() || !request.receiver_edges.is_empty() {
            self.instances.push(request);
        }
    }

    /// Only instantiated storage requires cleanup. A size query or a
    /// static method qualifier has no value of its own to destroy.
    pub(super) fn request_storage_drops(&mut self, f: &FnDecl, body: &Block) {
        let mut storage = Storage::default();
        let mut collect = |ty: &TypeExpr| self.storage_drops(ty, &mut storage);
        for p in &f.params {
            if p.mode == ParamMode::Take {
                collect(&p.ty);
            }
        }
        crate::typed::visit_block(body, &mut |e| {
            if let Some(ty) = self
                .plan
                .values
                .get(&e.id())
                .or_else(|| self.checked.get(&e.id()))
            {
                collect(ty);
            }
        });
        for request in storage.requests {
            self.queue_instance(request);
        }
    }

    fn storage_drops(&self, ty: &TypeExpr, storage: &mut Storage) {
        let (name, args) = match ty {
            TypeExpr::Unit(_) => return,
            TypeExpr::Optional(t, _) | TypeExpr::List(t, _) => {
                return self.storage_drops(t, storage);
            }
            TypeExpr::Named { name, args, .. } if matches!(name.as_str(), "Map" | "Result") => {
                for arg in args {
                    self.storage_drops(arg, storage);
                }
                return;
            }
            TypeExpr::Named { name, args, .. } => (name, args),
        };
        if let Some(argument) = self.specialization.get(name) {
            if !argument.drops.is_empty() && storage.seen.insert(name.clone()) {
                storage.requests.extend(argument.drops.iter().cloned());
            }
            return;
        }
        let record = self.declared_type(name);
        let variants = self.declared_enum(name);
        let params = if let Some(info) = record {
            &info.generic_params
        } else if let Some(info) = variants {
            &info.generic_params
        } else {
            return;
        };
        if params.len() != args.len() || !storage.seen.insert(format_type_expr(ty)) {
            return;
        }
        let subst = params
            .iter()
            .zip(args)
            .map(|(p, t)| (p.name.clone(), t.clone()))
            .collect();
        let mut visit =
            |field: &TypeExpr| self.storage_drops(&substitute_type_expr(field, &subst), storage);
        if let Some(info) = record {
            for field in &info.field_order {
                if let Some(ty) = info.fields.get(field) {
                    visit(ty);
                }
            }
            if is_destructor(&info.traits, "drop")
                && let Some(mut request) = info.methods.get("drop").and_then(|m| m.instance.clone())
            {
                request.bind_owner(self, params, args, &storage.seen);
                storage.requests.push(*request);
            }
        } else if let Some(info) = variants {
            let mut variants: Vec<_> = info.variants.keys().collect();
            variants.sort_unstable();
            for name in variants {
                for field in &info.variants[name] {
                    visit(field);
                }
            }
        }
    }
}

pub(super) fn check_instances<'a>(
    mut pending: Vec<Instance>,
    diagnostics: &mut Vec<Diagnostic>,
    mut module_checker: impl FnMut(&str) -> (&'a Program, Checker<'a>),
) {
    if pending.is_empty()
        || diagnostics
            .iter()
            .any(|d| d.severity == crate::diagnostic::Severity::Error)
    {
        return;
    }
    let mut checked = HashSet::new();
    let mut modules = HashMap::new();
    while let Some(mut instance) = pending.pop() {
        if !checked.insert(instance.clone()) {
            continue;
        }
        let (program, checker) = modules.entry(instance.module.clone()).or_insert_with(|| {
            let (program, mut c) = module_checker(&instance.module);
            c.index_values(program);
            (program, c)
        });
        for edge in instance.receiver_edges.drain(..) {
            checker.growth.add(edge);
        }
        let (owner, decl) = program
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name_span == instance.declaration => Some((None, f)),
                Item::Type(t) => t
                    .methods
                    .iter()
                    .find(|m| m.name_span == instance.declaration)
                    .map(|m| (Some(t.name.as_str()), m)),
                _ => None,
            })
            .expect("generic body in defining module");
        // Reuse only the module's immutable views. A specialized check must
        // never overwrite codegen evidence, lints or editor binding indexes.
        checker.plan = Default::default();
        checker.checked.clear();
        checker.pending.clear();
        checker.specialization = instance.arguments;
        checker.check_fn(decl, owner);
        checker.check_growth();
        if checker
            .diagnostics
            .iter()
            .all(|d| d.severity != crate::diagnostic::Severity::Error)
        {
            pending.append(&mut checker.instances);
        } else {
            checker.instances.clear();
        }
        for diagnostic in checker.diagnostics.drain(..) {
            if !diagnostics.contains(&diagnostic) {
                diagnostics.push(diagnostic);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn owner_type_arguments_stay_in_the_callers_scope() {
        for caller in ["U", "V"] {
            let src = r#"type Box<T> {
    value: T
    fn pick<U>(self, other: U) -> T { return self.value }
}
fn pick<X>(box: Box<X>) -> X { return box.pick(3) }
fn main() { print(pick(Box { value: "ok" })) }"#
                .replace('X', caller);
            let diagnostics = crate::check_source("owner.ms", &src);
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
        }
    }

    #[test]
    fn generic_parse_support_follows_forwarded_arguments() {
        for (target, supported) in [
            ("i32", true),
            ("f64", true),
            ("bool", true),
            ("char", false),
            ("str", false),
            ("[u8]", false),
            ("u8?", false),
            ("Result<i32, str>", false),
        ] {
            let src = format!(
                r#"fn read<T>(s: str) -> Result<T, str> {{ return parse<T>(s) }}
fn forward<U>(s: str) -> Result<U, str> {{ return read<U>(s) }}
fn main() {{ let _ = forward<{target}>("1") }}"#
            );
            let diagnostics = crate::check_source("parse.ms", &src);
            assert_eq!(
                diagnostics.is_empty(),
                supported,
                "{target}: {diagnostics:?}"
            );
            if !supported {
                assert!(diagnostics.iter().any(|d| d.code == "E213"));
            }
        }
    }
}
