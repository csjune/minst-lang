//! Structural facts about an owned value, not permissions a user can assert.
//! `copyable` means a deep value copy is safe, not the primitive `Copy` ABI.
use super::*;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Flags {
    copyable: bool,
    send: bool,
    share: bool,
    freeze: bool,
    thread_local: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Capabilities {
    flags: Flags,
    // First offending path, preferring a concrete thread-affine resource.
    reason: String,
}

type Environment = HashMap<String, Capabilities>;
// Limit work for shared field graphs. Never cache a result derived via
// an active ancestor: that ancestor's other fields can still add restrictions.
#[derive(Default)]
struct Inference {
    active: HashSet<(String, Vec<Flags>)>,
    complete: HashMap<(String, Vec<Capabilities>), Capabilities>,
    back_edges: usize,
}

impl Capabilities {
    fn plain() -> Self {
        Self {
            flags: Flags {
                copyable: true,
                send: true,
                share: true,
                freeze: true,
                thread_local: false,
            },
            reason: String::new(),
        }
    }

    fn restricted(reason: String, thread_local: bool, copyable: bool) -> Self {
        Self {
            flags: Flags {
                copyable,
                send: false,
                share: false,
                freeze: false,
                thread_local,
            },
            reason,
        }
    }

    fn include(&mut self, edge: &str, child: &Self) {
        let a = &mut self.flags;
        let b = child.flags;
        if (a.share && !b.share) || (a.send && !b.send) || (!a.thread_local && b.thread_local) {
            self.reason = format!("{edge}{}", child.reason);
        }
        a.copyable &= b.copyable;
        a.send &= b.send;
        a.share &= b.share;
        a.freeze &= b.freeze;
        a.thread_local |= b.thread_local;
    }
}

impl Checker<'_> {
    pub(super) fn is_share_type(&self, ty: &TypeExpr) -> bool {
        self.capabilities(ty).flags.share
    }

    pub(super) fn type_has_custom_drop(&self, ty: &TypeExpr) -> bool {
        !self.capabilities(ty).flags.copyable
    }

    pub(super) fn check_parallel_input(&mut self, element: &TypeExpr, span: Span) {
        let caps = self.capabilities(element);
        if !caps.flags.share {
            self.error_hint(
                "E214",
                span,
                format!("parallel_map requires Share input: element{}", caps.reason),
                "map plain data or use a sequential map for unshareable elements",
            );
        }
    }

    pub(super) fn check_parallel_list(
        &mut self,
        name: &str,
        input: TypeExpr,
        callback: &CallArg,
        span: Span,
    ) -> Option<TypeExpr> {
        let output = self.check_worker(callback, &[Some(input)])?;
        let caps = self.capabilities(&output);
        if !caps.flags.send {
            self.error_hint(
                "E214",
                callback.span,
                format!("{name} requires a Send result: output{}", caps.reason),
                "return transferable data and keep thread-local resources on their creating thread",
            );
        }
        Some(TypeExpr::List(Box::new(output), span))
    }

    pub(super) fn check_capture(&mut self, name: &str, binding: &LocalBinding, span: Span) {
        let mut captured = false;
        for &(start, id) in self.workers.iter().rev() {
            if binding.id > start {
                break;
            }
            self.plan
                .worker_captures
                .entry(id)
                .or_default()
                .insert(name.to_owned());
            captured = true;
        }
        if !captured {
            return;
        }
        let Some(ty) = &binding.ty else {
            self.error(
                "E214",
                span,
                "cannot establish the type of a worker capture",
            );
            return;
        };
        let caps = self.capabilities(ty);
        if !caps.flags.share {
            self.error_hint("E214", span,
                format!("worker cannot share `{name}`: {name}{}", caps.reason),
                "pass plain data instead; keep thread-local resources on their creating thread or use std.thread.AtomicI64 for shared counters");
        }
    }

    fn capabilities(&self, ty: &TypeExpr) -> Capabilities {
        self.infer_capabilities(ty, &Environment::new(), &mut Inference::default())
    }

    fn infer_capabilities(
        &self,
        ty: &TypeExpr,
        env: &Environment,
        graph: &mut Inference,
    ) -> Capabilities {
        let mut result = Capabilities::plain();
        let (name, args) = match ty {
            TypeExpr::Unit(_) => return result,
            TypeExpr::List(t, _) | TypeExpr::Optional(t, _) => {
                let edge = if matches!(ty, TypeExpr::List(..)) {
                    "[]"
                } else {
                    "?"
                };
                result.include(edge, &self.infer_capabilities(t, env, graph));
                return result;
            }
            TypeExpr::Named { name, args, .. } => (name, args),
        };
        if let Some(value) = env.get(name) {
            return value.clone();
        }
        if env.is_empty()
            && let Some(bounds) = self.current_generics.get(name)
        {
            // Generic code cannot assume an arbitrary T is safe to share. Deep
            // copy legality for T is still checked again at specialization.
            if bounds
                .iter()
                .any(|b| matches!(b.as_str(), "Numeric" | "Integer" | "Copy" | "Ord"))
            {
                return result;
            }
            let copyable = !self.specialization.get(name).is_some_and(|a| a.move_only);
            if bounds.iter().any(|b| b == "Share") {
                // A read-only guarantee does not imply permission to transfer
                // ownership, freeze interior state, or duplicate a resource.
                result.flags.copyable = copyable;
                result.flags.send = false;
                result.flags.freeze = false;
                result.reason = format!(": `{name}: Share` does not establish Send");
                return result;
            }
            return Capabilities::restricted(
                format!(": `{name}` has no bound establishing Send and Share"),
                false,
                copyable,
            );
        }
        let actual: Vec<_> = args
            .iter()
            .map(|t| self.infer_capabilities(t, env, graph))
            .collect();
        if matches!(name.as_str(), "Map" | "Result") {
            let edges = if name == "Map" {
                [".key", ".value"]
            } else {
                [".ok", ".err"]
            };
            for (edge, arg) in edges.iter().zip(actual.iter()) {
                result.include(edge, arg);
            }
            return result;
        }
        let (module, item) = match name.split_once('.') {
            Some((alias, item)) => (self.imports.get(alias).map_or("", String::as_str), item),
            None => (self.module_id.as_str(), name.as_str()),
        };
        let table = if module == self.module_id {
            &self.symbols
        } else if let Some(t) = self.registry.get(module) {
            t
        } else {
            return result;
        };
        let record = table.types.get(item);
        let variants = table.enums.get(item);
        let params = if let Some(info) = record {
            &info.generic_params
        } else if let Some(info) = variants {
            &info.generic_params
        } else {
            return result;
        };
        match (module, item) {
            ("std.thread", "AtomicI64") => {
                result.flags.copyable = false;
                result.flags.freeze = false;
                return result;
            }
            ("std.window", "Window") | ("std.audio", "Playback") => {
                return Capabilities::restricted(
                    format!(": `{module}.{item}` is thread-local (!Send, !Share)"),
                    true,
                    false,
                );
            }
            _ => {}
        }
        // Key recursion by capabilities, not just the type name (which misses
        // nested specializations), nor by ever-growing source type arguments.
        let key = (name.clone(), actual.iter().map(|c| c.flags).collect());
        let memo = (name.clone(), actual.clone());
        if let Some(caps) = graph.complete.get(&memo) {
            return caps.clone();
        }
        if !graph.active.insert(key.clone()) {
            graph.back_edges += 1;
            return result;
        }
        let before = graph.back_edges;
        let fields = params.iter().map(|p| p.name.clone()).zip(actual).collect();
        if let Some(info) = record {
            if info.traits.iter().any(|tr| tr == "Drop") {
                result = Capabilities::restricted(
                    format!(": `{name}` owns a Drop resource (!Send, !Share)"),
                    false,
                    false,
                );
            }
            for field in &info.field_order {
                if let Some(ty) = info.fields.get(field) {
                    result.include(
                        &format!(".{field}"),
                        &self.infer_capabilities(ty, &fields, graph),
                    );
                }
            }
        } else if let Some(info) = variants {
            let mut names: Vec<_> = info.variants.keys().collect();
            names.sort();
            for variant in names {
                for (index, ty) in info.variants[variant].iter().enumerate() {
                    result.include(
                        &format!(".{variant}.{index}"),
                        &self.infer_capabilities(ty, &fields, graph),
                    );
                }
            }
        }
        graph.active.remove(&key);
        if graph.back_edges == before {
            graph.complete.insert(memo, result.clone());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_parameter_does_not_imply_send_freeze_or_primitive_copy() {
        let mut c = Checker::new("generic.ms");
        c.current_generics.insert("T".into(), vec!["Share".into()]);
        let ty = TypeExpr::Named {
            name: "T".into(),
            args: Vec::new(),
            span: Span::new(1, 1, 0, 1),
        };
        let caps = c.capabilities(&ty).flags;
        assert!(caps.share && !caps.send && !caps.freeze);
        assert!(!c.type_satisfies_bound(&ty, "Copy"));
        assert!(c.type_satisfies_bound(&TypeExpr::List(Box::new(ty.clone()), ty.span()), "Share"));
    }

    #[test]
    fn structural_facts_distinguish_atomic_share_from_deep_freeze() {
        let source = r#"use std.thread as t
use std.window as w
use std.fs
type Pair<T> { a: T, b: T }
enum Tree<T> { Branch([Tree<T>]), Leaf(T) }
type Cases {
    plain: Pair<Tree<Map<str, i32?>>>
    atomic: Pair<Pair<t.AtomicI64>>
    handle: fs.File
    affine: Result<t.AtomicI64, [Tree<w.Window>?]>
}
fn main() {}"#;
        let (loaded, errors) = crate::module::load_program("facts.ms", source);
        assert!(errors.is_empty(), "{errors:?}");
        let (tables, errors, _) = analyze(&loaded, false);
        assert!(errors.is_empty(), "{errors:?}");
        let mut c = Checker::new("facts.ms");
        let modules = loaded.index();
        c.imports = modules.type_imports(&loaded.modules[0]);
        c.load_type_views(&modules, &tables);
        c.symbols = tables[""].clone();
        let facts = |field: &str| {
            c.capabilities(&c.symbols.types["Cases"].fields[field])
                .flags
        };
        assert_eq!(facts("plain"), Capabilities::plain().flags);
        let atomic = facts("atomic");
        assert!(
            atomic.share
                && atomic.send
                && !atomic.freeze
                && !atomic.copyable
                && !atomic.thread_local
        );
        let handle = facts("handle");
        assert!(
            !handle.share
                && !handle.send
                && !handle.freeze
                && !handle.copyable
                && !handle.thread_local
        );
        assert_eq!(
            facts("affine"),
            Flags {
                thread_local: true,
                ..handle
            }
        );
    }
}
