//! Inline storage and monomorphization are separate constraints. A list
//! breaks a size cycle, but its element type must still have a finite set of
//! specializations, even when it is only used in a generic body.
use super::*;

type Inline = HashMap<String, Option<HashSet<usize>>>;

impl Checker<'_> {
    pub(super) fn check_recursion(&mut self, program: &Program) {
        let mut inline = Inline::new();
        for item in &program.items {
            let (name, span) = match item {
                Item::Type(t) => (&t.name, t.span),
                Item::Enum(e) => (&e.name, e.span),
                _ => continue,
            };
            if !inline.contains_key(name) && self.inline_slots(name, &mut inline).is_err() {
                self.error_hint(
                    "E207",
                    span,
                    format!("type `{name}` has an infinite inline layout"),
                    "break the recursive field path with a list or Map",
                );
            }
        }
        self.check_growth();
    }

    // Prove the set of field layouts finite across all modules before
    // specializing any destructor reached through those fields.
    pub(super) fn check_field_growth(&mut self, program: &Program) -> bool {
        let mut declarations = HashMap::new();
        for item in &program.items {
            let (name, params, span) = match item {
                Item::Type(t) => (&t.name, &t.generic_params, t.span),
                Item::Enum(e) => (&e.name, &e.generic_params, e.span),
                _ => continue,
            };
            if !params.is_empty() {
                declarations.insert(name.as_str(), (span, params.as_slice()));
            }
        }
        for item in &program.items {
            let (name, fields): (_, Vec<_>) = match item {
                Item::Type(t) => (&t.name, t.fields.iter().map(|f| &f.ty).collect()),
                Item::Enum(e) => (&e.name, e.variants.iter().flat_map(|v| &v.fields).collect()),
                _ => continue,
            };
            if let Some(&(span, params)) = declarations.get(name.as_str()) {
                for field in fields {
                    visit_named(field, false, &mut |target, args, _| {
                        if let Some(&(decl, slots)) = declarations.get(target) {
                            for (slot, arg) in slots.iter().zip(args) {
                                Edge::collect(
                                    span,
                                    |n| params.iter().any(|p| p.name == n),
                                    decl,
                                    &slot.name,
                                    arg,
                                    |edge| self.growth.add(edge),
                                );
                            }
                        }
                    });
                }
            }
        }
        self.check_growth()
    }

    pub(super) fn check_growth(&mut self) -> bool {
        if let Some(span) = self.growth.unbounded_cycle() {
            self.error_hint(
                "E212",
                span,
                "recursive specialization grows a type argument without bound",
                "reuse the type parameter unchanged on the recursive path",
            );
            return false;
        }
        true
    }

    // Compute which generic arguments a layout actually stores inline before
    // traversing them. Wrap<Wrap<i32>> is finite; Wrap<Self> depends on Wrap.
    fn inline_slots(&self, name: &str, memo: &mut Inline) -> Result<HashSet<usize>, ()> {
        if let Some(slots) = memo.get(name) {
            return slots.clone().ok_or(());
        }
        memo.insert(name.into(), None);
        let mut slots = HashSet::new();
        if let Some(info) = self.declared_type(name) {
            for field in info.fields.values() {
                self.inline_field(field, &info.generic_params, memo, &mut slots)?;
            }
        } else if let Some(info) = self.declared_enum(name) {
            for field in info.variants.values().flatten() {
                self.inline_field(field, &info.generic_params, memo, &mut slots)?;
            }
        }
        memo.insert(name.into(), Some(slots.clone()));
        Ok(slots)
    }

    fn inline_field(
        &self,
        ty: &TypeExpr,
        params: &[GenericParam],
        memo: &mut Inline,
        slots: &mut HashSet<usize>,
    ) -> Result<(), ()> {
        match ty {
            TypeExpr::Unit(_) | TypeExpr::List(..) => (),
            TypeExpr::Optional(t, _) => self.inline_field(t, params, memo, slots)?,
            TypeExpr::Named { name, args, .. } => {
                if let Some(i) = params.iter().position(|p| &p.name == name) {
                    slots.insert(i);
                } else if name == "Result" {
                    for arg in args {
                        self.inline_field(arg, params, memo, slots)?;
                    }
                } else if name != "Map" {
                    for i in self.inline_slots(name, memo)? {
                        if let Some(arg) = args.get(i) {
                            self.inline_field(arg, params, memo, slots)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn visit_named(ty: &TypeExpr, nested: bool, visit: &mut impl FnMut(&str, &[TypeExpr], bool)) {
    match ty {
        TypeExpr::Unit(_) => (),
        TypeExpr::Optional(t, _) | TypeExpr::List(t, _) => visit_named(t, true, visit),
        TypeExpr::Named { name, args, .. } => {
            visit(name, args, nested);
            for arg in args {
                visit_named(arg, true, visit);
            }
        }
    }
}

// A slot is specific to a declaration. Passing T on to U preserves its size.
// Passing [T] (or any other wrapper) increases it. Only a cycle containing
// such an increase creates infinitely many distinct monomorphizations.
type Slot = (Span, String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Edge {
    from: Slot,
    to: Slot,
    growth: Option<Span>,
}

impl Edge {
    pub(super) fn collect(
        caller: Span,
        generic: impl Fn(&str) -> bool,
        callee: Span,
        param: &str,
        arg: &TypeExpr,
        mut add: impl FnMut(Edge),
    ) {
        visit_named(arg, false, &mut |name, args, nested| {
            if args.is_empty() && generic(name) {
                add(Edge {
                    from: (caller, name.to_owned()),
                    to: (callee, param.to_owned()),
                    growth: nested.then(|| arg.span()),
                });
            }
        });
    }
}

#[derive(Default)]
pub(super) struct Growth {
    pub(super) function: Option<Span>,
    edges: HashMap<Slot, HashSet<Slot>>,
    growing: Vec<(Slot, Slot, Span)>,
}

impl Growth {
    pub(super) fn add(&mut self, edge: Edge) {
        let Edge { from, to, growth } = edge;
        self.edges
            .entry(from.clone())
            .or_default()
            .insert(to.clone());
        if let Some(span) = growth {
            self.growing.push((from, to, span));
        }
    }

    fn unbounded_cycle(&self) -> Option<Span> {
        for (source, target, span) in &self.growing {
            let mut seen = HashSet::new();
            let mut stack = vec![target];
            while let Some(slot) = stack.pop() {
                if slot == source {
                    return Some(*span);
                }
                if seen.insert(slot)
                    && let Some(next) = self.edges.get(slot)
                {
                    stack.extend(next);
                }
            }
        }
        None
    }
}
