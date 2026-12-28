//! Loans last until the enclosing expression, call, or iteration completes.
//! A binding ID distinguishes shadowed names, including same-scope rebindings.
use super::*;

impl Checker<'_> {
    // A temporary with user-defined cleanup cannot be dismantled. Defer
    // the move error until we know if the field is simply a path to another
    // field, or an argument/receiver that is only read during a call.
    pub(super) fn check_projection(&mut self, expr: &Expr, ty: &TypeExpr) {
        let object = match expr {
            Expr::Member { object, .. } | Expr::Index { object, .. } => object,
            _ => return,
        };
        let owner = if let Some(projection) = self.plan.projections.get(&object.id()) {
            self.projected_moves.remove(&object.id());
            projection.owner
        } else if let Some(TypeExpr::Named { name, .. }) = self.checked.get(&object.id())
            && self
                .declared_type(name)
                .is_some_and(|info| is_destructor(&info.traits, "drop"))
            && !self.is_place(object)
        {
            object.id()
        } else {
            return;
        };
        self.plan.projections.insert(
            expr.id(),
            crate::typed::Projection {
                owner,
                borrow: false,
            },
        );
        if self.type_has_custom_drop(ty) {
            self.projected_moves.insert(expr.id(), expr.span());
        }
    }

    /// A projected borrow is subject to the same transfer restrictions as
    /// a named place, even though the parent is a temporary.
    pub(super) fn borrow_projection(&mut self, expr: &Expr) -> bool {
        let Some(projection) = self.plan.projections.get_mut(&expr.id()) else {
            return false;
        };
        projection.borrow = true;
        self.projected_moves.remove(&expr.id());
        true
    }

    pub(super) fn finish_projections(&mut self) {
        if self.projected_moves.is_empty() {
            return;
        }
        let mut spans: Vec<_> = self.projected_moves.drain().map(|(_, span)| span).collect();
        spans.sort_by_key(|s| s.offset);
        for span in spans {
            self.error_hint(
                "E215",
                span,
                "cannot move a field out of a temporary with a Drop destructor",
                "borrow the field or bind the owner to a local before accessing it",
            );
        }
    }

    pub(super) fn check_worker(
        &mut self,
        callback: &CallArg,
        params: &[Option<TypeExpr>],
    ) -> Option<TypeExpr> {
        self.workers.push((self.next_binding, callback.expr.id()));
        let result =
            self.check_callback_arg(&callback.expr, params, Invocation::Repeated, callback.span);
        self.workers.pop();
        result
    }

    pub(super) fn loan(&mut self, expr: &Expr) {
        if let Some(place) = extract_place(expr)
            && let Some(binding) = self.lookup_local(&place.root)
        {
            self.loans.push((binding.id, place));
        }
    }

    pub(super) fn mark_borrowed(&mut self, name: &str) {
        if let Some(binding) = self.lookup_local_mut(name) {
            binding.borrowed = true;
        }
    }

    pub(super) fn check_loan_write(&mut self, target: &PlacePath, span: Span) {
        let Some(binding) = self.lookup_local(&target.root) else {
            return;
        };
        if self
            .workers
            .last()
            .is_some_and(|(start, _)| binding.id <= *start)
        {
            self.error_hint(
                "E214",
                span,
                format!("worker cannot mutate or move captured `{}`", target.root),
                "use a worker-local value or synchronize access with std.thread.AtomicI64",
            );
            return;
        }
        if let Some((_, loan)) = self
            .loans
            .iter()
            .rev()
            .find(|(id, path)| *id == binding.id && places_overlap(path, target))
        {
            self.error_hint(
                "E214",
                span,
                format!(
                    "cannot change `{}` while `{}` is borrowed",
                    format_place(target),
                    format_place(loan)
                ),
                "finish the borrow first or iterate over an independent copy",
            );
        }
    }
}
