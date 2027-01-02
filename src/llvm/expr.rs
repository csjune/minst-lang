use std::collections::HashMap;

use crate::ast::*;
use crate::diagnostic::Span;

use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    pub(super) fn coerce_value(
        &mut self,
        fb: &mut FnBuilder,
        val: String,
        from: &IrType,
        to: &IrType,
    ) -> String {
        if from == to {
            return val;
        }
        match (from, to) {
            (IrType::Int(fk), IrType::Int(tk)) => {
                if fk.bits() == tk.bits() {
                    val
                } else if fk.bits() < tk.bits() {
                    let tmp = fb.tmp();
                    let op = if fk.is_signed() { "sext" } else { "zext" };
                    fb.emit(format!(
                        "{} = {} {} {} to {}",
                        tmp,
                        op,
                        fk.llvm_ty(),
                        val,
                        tk.llvm_ty()
                    ));
                    tmp
                } else {
                    let tmp = fb.tmp();
                    fb.emit(format!(
                        "{} = trunc {} {} to {}",
                        tmp,
                        fk.llvm_ty(),
                        val,
                        tk.llvm_ty()
                    ));
                    tmp
                }
            }
            (IrType::Float(FloatKind::F32), IrType::Float(FloatKind::F64)) => {
                let tmp = fb.tmp();
                fb.emit(format!("{} = fpext float {} to double", tmp, val));
                tmp
            }
            (IrType::Float(FloatKind::F64), IrType::Float(FloatKind::F32)) => {
                let tmp = fb.tmp();
                fb.emit(format!("{} = fptrunc double {} to float", tmp, val));
                tmp
            }
            _ => {
                // Fail closed if an unchecked AST reaches lowering. Never label
                // a value of the wrong LLVM representation as the target type.
                self.error(
                    "E304",
                    crate::diagnostic::Span::default(),
                    format!("invalid internal conversion from {from:?} to {to:?}"),
                );
                "zeroinitializer".to_owned()
            }
        }
    }

    pub(super) fn make_str_const(&mut self, fb: &mut FnBuilder, s: &str) -> String {
        let (sym, len) = self.intern_string(s);
        let r0 = fb.tmp();
        let r1 = fb.tmp();
        fb.emit(format!(
            "{} = insertvalue %MinstStr zeroinitializer, ptr {}, 0",
            r0, sym
        ));
        fb.emit(format!(
            "{} = insertvalue %MinstStr {}, i64 {}, 1",
            r1, r0, len
        ));
        r1
    }

    /// Read a projection without copying its resource. The owner remains
    /// pending on early exits and is released by the caller on success.
    pub(super) fn observe_value(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        expected: Option<&IrType>,
        owner: &mut Option<(String, IrType)>,
    ) -> (String, IrType) {
        if let Some(path) = self.projection(expr).filter(|p| p.borrow)
            && let Some(((ptr, ty), slot)) = self.projection_ptr(fb, expr, path.owner)
        {
            *owner = Some(slot);
            let mut value = fb.tmp();
            fb.emit(format!("{value} = load {}, ptr {ptr}", ty.llvm_val_ty()));
            self.check_expression(fb, expr, &mut value, &ty);
            (value, ty)
        } else {
            self.emit_expr(fb, expr, expected)
        }
    }

    pub(super) fn display_piece(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        previous: Option<&(String, bool)>,
        snapshot: bool,
    ) -> (String, bool) {
        fb.push_scope();
        if let Some((prev, true)) = previous {
            self.protect_pending(fb, prev, &IrType::Str);
        }
        let mut owner = None;
        let (v, ty) = self.observe_value(fb, expr, None, &mut owner);
        fb.pop_scope();
        let piece = if ty == IrType::Str {
            if owner.is_some() || (snapshot && fb.is_place(expr)) {
                (self.emit_deep_copy(fb, v, &ty), true)
            } else {
                (v, !fb.is_place(expr))
            }
        } else {
            let formatted = self.format_value_to_str(fb, v.clone(), &ty);
            if owner.is_none() {
                self.drop_if_temp(fb, expr, v, &ty);
            }
            (formatted, true)
        };
        if let Some((ptr, ty)) = owner {
            self.emit_drop_slot(fb, &ptr, &ty);
        }
        piece
    }

    pub(super) fn emit_append_expr_to_buf(&mut self, fb: &mut FnBuilder, buf: &str, expr: &Expr) {
        fb.push_scope();
        let mut owner = None;
        let (v, ty) = self.observe_value(fb, expr, None, &mut owner);
        fb.pop_scope();
        if fb.terminated {
            return;
        }
        match &ty {
            IrType::Str => {
                let p = fb.tmp();
                let len = fb.tmp();
                fb.emit(format!("{} = extractvalue %MinstStr {}, 0", p, v));
                fb.emit(format!("{} = extractvalue %MinstStr {}, 1", len, v));
                fb.emit(format!(
                    "call void @__minst_buf_push_slice(ptr {}, ptr {}, i64 {})",
                    buf, p, len
                ));
                if owner.is_none() {
                    self.drop_if_temp(fb, expr, v, &ty);
                }
            }
            IrType::Bool => {
                let p = fb.tmp();
                let len = fb.tmp();
                fb.emit(format!(
                    "{} = select i1 {}, ptr @.fmt_true, ptr @.fmt_false",
                    p, v
                ));
                fb.emit(format!("{} = select i1 {}, i64 4, i64 5", len, v));
                fb.emit(format!(
                    "call void @__minst_buf_push_slice(ptr {}, ptr {}, i64 {})",
                    buf, p, len
                ));
            }
            IrType::Char => {
                fb.emit(format!(
                    "call void @__minst_buf_push_char(ptr {}, i32 {})",
                    buf, v
                ));
            }
            IrType::Int(k) => {
                let target = if k.is_signed() {
                    IrType::Int(IntKind::I64)
                } else {
                    IrType::Int(IntKind::U64)
                };
                let v64 = self.coerce_value(fb, v, &ty, &target);
                let helper = if k.is_signed() {
                    "@lml_fmt_i64"
                } else {
                    "@lml_fmt_u64"
                };
                fb.emit(format!("call void {}(ptr {}, i64 {})", helper, buf, v64));
            }
            IrType::Float(_) => {
                let v64 = self.coerce_value(fb, v, &ty, &IrType::Float(FloatKind::F64));
                fb.emit(format!(
                    "call void @lml_fmt_f64_general(ptr {}, double {}, i32 6)",
                    buf, v64
                ));
            }
            _ => {
                let (sym, len) = self.intern_string(&format!("<{}>", ty.mangle()));
                fb.emit(format!(
                    "call void @__minst_buf_push_slice(ptr {}, ptr {}, i64 {})",
                    buf, sym, len
                ));
                if owner.is_none() {
                    self.drop_if_temp(fb, expr, v, &ty);
                }
            }
        }
        if let Some((ptr, oty)) = owner {
            self.emit_drop_slot(fb, &ptr, &oty);
        }
    }

    pub(super) fn format_value_to_str(
        &mut self,
        fb: &mut FnBuilder,
        val: String,
        ty: &IrType,
    ) -> String {
        match ty {
            IrType::Str => val,
            IrType::Bool => {
                let r = fb.tmp();
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_fmt_bool(i1 {})",
                    r, val
                ));
                r
            }
            IrType::Char => {
                let r = fb.tmp();
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_fmt_char(i32 {})",
                    r, val
                ));
                r
            }
            IrType::Int(k) => {
                let target = if k.is_signed() {
                    IrType::Int(IntKind::I64)
                } else {
                    IrType::Int(IntKind::U64)
                };
                let v64 = self.coerce_value(fb, val, ty, &target);
                let helper = if k.is_signed() {
                    "@__minst_fmt_i64"
                } else {
                    "@__minst_fmt_u64"
                };
                let r = fb.tmp();
                fb.emit(format!("{} = call %MinstStr {}(i64 {})", r, helper, v64));
                r
            }
            IrType::Float(_) => {
                let v64 = self.coerce_value(fb, val, ty, &IrType::Float(FloatKind::F64));
                let r = fb.tmp();
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_fmt_f64(double {})",
                    r, v64
                ));
                r
            }
            _ => self.make_str_const(fb, &format!("<{}>", ty.mangle())),
        }
    }

    fn emit_constant(
        &mut self,
        fb: &mut FnBuilder,
        module: String,
        name: &str,
    ) -> Option<(String, IrType)> {
        let decl = self.constants.get(&(module, name.to_owned()))?.clone();
        let ty = self.resolve_type(&decl.ty, &HashMap::new());
        // The parser folds constants to scalar or string literals. Their
        // IDs belong to the declaring module, outside the caller's plan.
        Some(self.emit_expr_inner(fb, &decl.value, Some(&ty)))
    }

    // Temporary obligations are lexical during IR construction: an early exit
    // emitted while evaluating a sibling sees the already-owned values. Normal
    // completion transfers ownership to the aggregate, without another drop.
    pub(super) fn protect_pending(&self, fb: &mut FnBuilder, v: &str, ty: &IrType) {
        if self.needs_drop(ty) {
            fb.pin_temporary("pending", v, ty);
        }
    }

    /// Keep a temporary alive across sibling evaluation. The enclosing
    /// expression's pending scope only drops it on an early exit; the normal
    /// path transfers or drops the value after its last use.
    pub(super) fn protect_temporary(
        &self,
        fb: &mut FnBuilder,
        expr: &Expr,
        value: &str,
        ty: &IrType,
    ) {
        if !fb.is_place(expr) {
            self.protect_pending(fb, value, ty);
        }
    }

    pub(super) fn emit_expr(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        expected: Option<&IrType>,
    ) -> (String, IrType) {
        // Specialize the verified layout *before* evaluating the first child.
        // The caller supplies a hint, not permission to change the checked
        // width. Synthetic nodes may lack a plan entry.
        let resolved = self
            .plan
            .get(&self.current_mod)
            .and_then(|module| module.values.get(&expr.id()))
            .cloned()
            .map(|ty| self.resolve_type(&ty, &fb.subst));
        let expected = resolved.as_ref().or(expected);
        if matches!(expr, Expr::List(..) | Expr::Call { .. } | Expr::Str(..)) {
            self.memory_site(fb, expr.span());
        }
        let mut result = if let Some(projection) = self.projection(expr) {
            fb.push_scope();
            let Some(((ptr, ty), _)) = self.projection_ptr(fb, expr, projection.owner) else {
                fb.pop_scope();
                self.error("E304", expr.span(), "missing temporary field path");
                return ("0".into(), IrType::Unit);
            };
            let value = fb.tmp();
            fb.emit(format!("{value} = load {}, ptr {ptr}", ty.llvm_val_ty()));
            let result = self.emit_deep_copy(fb, value, &ty);
            self.emit_drop_top_scope(fb);
            fb.pop_scope();
            (result, ty)
        } else if matches!(
            expr,
            Expr::List(..) | Expr::StructLit { .. } | Expr::Call { .. } | Expr::Index { .. }
        ) {
            fb.push_scope();
            let result = self.emit_expr_inner(fb, expr, expected);
            fb.pop_scope();
            result
        } else {
            self.emit_expr_inner(fb, expr, expected)
        };
        self.check_expression(fb, expr, &mut result.0, &result.1);
        if let Some(ty) = resolved
            && ty != result.1
        {
            self.error(
                "E304",
                expr.span(),
                format!(
                    "expression type diverged from the checked plan: expected {ty:?}, emitted {:?}",
                    result.1
                ),
            );
        }
        result
    }

    fn emit_record(
        &mut self,
        fb: &mut FnBuilder,
        expected: Option<&IrType>,
        base: Option<&Expr>,
        fields: &[(String, Expr, Span)],
        span: Span,
    ) -> (String, IrType) {
        // The checked layout already includes inferred arguments, aliases and
        // the current specialization. Evaluate each initializer in source order.
        let Some(ty @ IrType::Struct(key)) = expected else {
            self.error("E304", span, "missing checked record type");
            return ("0".into(), IrType::Unit);
        };
        let lty = ty.llvm_val_ty();
        let snapshot = if let Some(source) = base {
            let (input, actual) = self.emit_expr(fb, source, Some(ty));
            if &actual != ty {
                self.error("E304", span, "record update changed the checked type");
                return ("zeroinitializer".into(), ty.clone());
            }
            if self.has_custom_drop(ty) {
                self.error("E215", span, "cannot copy a move-only record");
                return ("zeroinitializer".into(), ty.clone());
            }
            let value = self.emit_owned_value(fb, source, input, ty);
            let slot = fb.alloca("record_update", &lty);
            fb.store_value(ty, &value, &slot);
            // The expression scope owns the entire current snapshot on early exit.
            if self.needs_drop(ty) {
                fb.register_owned(slot.clone(), ty.clone());
            }
            Some(slot)
        } else {
            None
        };
        let mut record = "zeroinitializer".to_string();
        for (name, expr, site) in fields {
            let Some(layout) = self.struct_layouts.get(key) else {
                self.error("E304", span, "missing checked record layout");
                return ("zeroinitializer".into(), ty.clone());
            };
            let Some(&index) = layout.field_indices.get(name) else {
                self.error("E304", *site, format!("missing checked field `{name}`"));
                continue;
            };
            let field = layout.field_types[index].1.clone();
            let (value, actual) = self.emit_expr(fb, expr, Some(&field));
            let value = self.coerce_value(fb, value, &actual, &field);
            let value = self.emit_owned_value(fb, expr, value, &field);
            if let Some(slot) = &snapshot {
                let ptr = fb.tmp();
                fb.emit(format!(
                    "{ptr} = getelementptr inbounds {lty}, ptr {slot}, i32 0, i32 {index}"
                ));
                if self.needs_drop(&field) {
                    self.emit_drop_slot(fb, &ptr, &field);
                }
                fb.store_value(&field, &value, &ptr);
            } else {
                // Partial construction owns just the fields installed so far.
                self.protect_pending(fb, &value, &field);
                let next = fb.tmp();
                fb.emit(format!(
                    "{next} = insertvalue {lty} {record}, {} {value}, {index}",
                    field.llvm_val_ty()
                ));
                record = next;
            }
        }
        if let Some(slot) = snapshot {
            record = fb.tmp();
            fb.emit(format!("{record} = load {lty}, ptr {slot}"));
        }
        (record, ty.clone())
    }

    // Assertions can retain the evaluated scalar operands for the failure
    // branch. Never reevaluate a call, move or short-circuited expression.
    pub(super) fn emit_binary_expr(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        expected: Option<&IrType>,
        observe: impl FnOnce(BinaryOp, &IrType, &str, &str),
    ) -> (String, IrType) {
        let Expr::Binary {
            op,
            left,
            right,
            span,
        } = expr
        else {
            unreachable!()
        };
        // Short-circuit logical && and ||
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            return self.emit_short_circuit(fb, *op, left, right);
        }
        let left_exp = expected.filter(|_| op.propagates_width());
        let operand = self
            .plan
            .get(&self.current_mod)
            .and_then(|m| m.operands.get(&span.id))
            .cloned()
            .map(|t| self.resolve_type(&t, &fb.subst));
        fb.push_scope();
        let mut cleanup = Vec::new();
        let (lv, lt) = self.emit_read_value(fb, left, operand.as_ref().or(left_exp), &mut cleanup);
        let (rv, rt) = self.emit_read_value(fb, right, Some(&lt), &mut cleanup);
        fb.pop_scope();
        if let Some(checked) = &operand
            && (&lt != checked || &rt != checked)
        {
            self.error(
                "E304",
                span.source,
                "comparison diverged from its checked operand type",
            );
            return ("false".into(), IrType::Bool);
        }
        let rv = self.coerce_value(fb, rv, &rt, &lt);
        observe(*op, &lt, &lv, &rv);
        let res = self.emit_binary_op(fb, *op, lv, rv, &lt);
        self.release_read_args(fb, cleanup);
        res
    }

    fn emit_expr_inner(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        expected: Option<&IrType>,
    ) -> (String, IrType) {
        match expr {
            Expr::Int(lit, _) => {
                let ty = match expected {
                    Some(t @ IrType::Int(_)) => t.clone(),
                    _ => IrType::Int(IntKind::I32),
                };
                (lit.clone(), ty)
            }
            Expr::Float(lit, _) => {
                let ty = match expected {
                    Some(t @ IrType::Float(_)) => t.clone(),
                    _ => IrType::Float(FloatKind::F64),
                };
                let value = match ty {
                    IrType::Float(FloatKind::F32) => {
                        lit.parse::<f32>().expect("validated float") as f64
                    }
                    _ => lit.parse::<f64>().expect("validated float"),
                };
                let val_str = format!("0x{:016X}", value.to_bits());
                (val_str, ty)
            }
            Expr::Bool(b, _) => (b.to_string(), IrType::Bool),
            Expr::Char(c, _) => ((*c as u32).to_string(), IrType::Char),
            Expr::Str(parts, _) => {
                if parts.is_empty() {
                    return (self.make_str_const(fb, ""), IrType::Str);
                }
                if parts.iter().all(|p| matches!(p, StrPart::Literal(_))) {
                    let mut folded = String::new();
                    for part in parts {
                        if let StrPart::Literal(s) = part {
                            folded.push_str(s);
                        }
                    }
                    return (self.make_str_const(fb, &folded), IrType::Str);
                }
                if parts.len() == 1 {
                    let StrPart::Expr(e) = &parts[0] else {
                        unreachable!()
                    };
                    let (piece, _) = self.display_piece(fb, e, None, true);
                    return (piece, IrType::Str);
                }
                // Multi-part interpolation: accumulate directly into a single
                // LmlByteBuf to avoid intermediate %MinstStr allocations and O(k^2) copies.
                fb.push_scope();
                let buf = fb.alloca("interp_buf", "%struct.LmlByteBuf");
                fb.emit(format!("call void @lml_buf_init(ptr {})", buf));
                fb.register_owned_buf(buf.clone());
                for part in parts {
                    if fb.terminated {
                        break;
                    }
                    match part {
                        StrPart::Literal(s) => {
                            if !s.is_empty() {
                                let (sym, len) = self.intern_string(s);
                                fb.emit(format!(
                                    "call void @__minst_buf_push_slice(ptr {}, ptr {}, i64 {})",
                                    buf, sym, len
                                ));
                            }
                        }
                        StrPart::Expr(e) => {
                            self.emit_append_expr_to_buf(fb, &buf, e);
                        }
                    }
                }
                // Transfer buffer ownership to @__minst_buf_to_str on normal completion;
                // early exits already freed it via ScopeOwned::ByteBuf.
                fb.pop_scope();
                let res = fb.tmp();
                fb.emit(format!(
                    "{} = call %MinstStr @__minst_buf_to_str(ptr {})",
                    res, buf
                ));
                (res, IrType::Str)
            }
            Expr::NoneLit(span) => {
                let opt_ty = match expected {
                    Some(t @ IrType::Option(_)) => t.clone(),
                    _ => {
                        self.error(
                            "E305",
                            span.source,
                            "cannot infer type for `none`; add a type annotation",
                        );
                        IrType::Option(Box::new(IrType::Unit))
                    }
                };
                ("zeroinitializer".to_string(), opt_ty)
            }
            Expr::SomeExpr(inner, _) => {
                let inner_exp = match expected {
                    Some(IrType::Option(t)) => Some(t.as_ref()),
                    _ => None,
                };
                let (v, vt) = self.emit_expr(fb, inner, inner_exp);
                let v = self.emit_owned_value(fb, inner, v, &vt);
                let (v, vt) = match inner_exp {
                    Some(t @ IrType::Int(_)) if matches!(vt, IrType::Int(_)) => {
                        (self.coerce_value(fb, v, &vt, t), t.clone())
                    }
                    _ => (v, vt),
                };
                let opt_ty = IrType::Option(Box::new(vt.clone()));
                let olty = opt_ty.llvm_val_ty();
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    r0, olty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, {} {}, 1",
                    r1,
                    olty,
                    r0,
                    vt.llvm_val_ty(),
                    v
                ));
                (r1, opt_ty)
            }
            Expr::OkExpr(inner, span) => {
                let (ok_exp, err_ty) = match expected {
                    Some(IrType::Result(o, e)) => (Some(o.as_ref()), e.as_ref().clone()),
                    _ => {
                        self.error(
                            "E305",
                            span.source,
                            "cannot infer Result error type for `ok(...)`",
                        );
                        (None, IrType::Unit)
                    }
                };
                let (v, vt) = self.emit_expr(fb, inner, ok_exp);
                let v = self.emit_owned_value(fb, inner, v, &vt);
                let res_ty = IrType::Result(Box::new(vt.clone()), Box::new(err_ty));
                let rlty = res_ty.llvm_val_ty();
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 0, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, {} {}, 1",
                    r1,
                    rlty,
                    r0,
                    vt.llvm_val_ty(),
                    v
                ));
                (r1, res_ty)
            }
            Expr::ErrExpr(inner, span) => {
                let (ok_ty, err_exp) = match expected {
                    Some(IrType::Result(o, e)) => (o.as_ref().clone(), Some(e.as_ref())),
                    _ => {
                        self.error(
                            "E305",
                            span.source,
                            "cannot infer Result ok type for `err(...)`",
                        );
                        (IrType::Unit, None)
                    }
                };
                let (v, vt) = self.emit_expr(fb, inner, err_exp);
                let v = self.emit_owned_value(fb, inner, v, &vt);
                let res_ty = IrType::Result(Box::new(ok_ty), Box::new(vt.clone()));
                let rlty = res_ty.llvm_val_ty();
                let r0 = fb.tmp();
                let r1 = fb.tmp();
                fb.emit(format!(
                    "{} = insertvalue {} zeroinitializer, i8 1, 0",
                    r0, rlty
                ));
                fb.emit(format!(
                    "{} = insertvalue {} {}, {} {}, 2",
                    r1,
                    rlty,
                    r0,
                    vt.llvm_val_ty(),
                    v
                ));
                (r1, res_ty)
            }
            Expr::Ident(name, span) => {
                let Some(slot) = fb.lookup(name).cloned() else {
                    if let Some(value) = self.emit_constant(fb, self.current_mod.clone(), name) {
                        return value;
                    }
                    self.error(
                        "E306",
                        span.source,
                        format!("unresolved identifier `{}`", name),
                    );
                    return ("0".to_string(), IrType::Unit);
                };
                if slot.ty == IrType::Unit {
                    return ("0".to_string(), IrType::Unit);
                }
                let val = fb.tmp();
                fb.emit(format!(
                    "{} = load {}, ptr {}",
                    val,
                    slot.ty.llvm_val_ty(),
                    slot.ptr
                ));
                (val, slot.ty)
            }
            Expr::List(elems, span) => {
                let Some(IrType::List(item)) = expected else {
                    self.error("E304", span.source, "missing checked list layout");
                    return (
                        "zeroinitializer".into(),
                        IrType::List(Box::new(IrType::Unit)),
                    );
                };
                let ety = item.as_ref().clone();
                if elems.is_empty() {
                    return ("zeroinitializer".into(), IrType::List(Box::new(ety)));
                }
                let mut vals = Vec::with_capacity(elems.len());
                for e in elems {
                    let (v, vt) = self.emit_expr(fb, e, Some(&ety));
                    let v = self.coerce_value(fb, v, &vt, &ety);
                    let v = self.emit_owned_value(fb, e, v, &ety);
                    if vals.len() + 1 < elems.len() {
                        self.protect_pending(fb, &v, &ety);
                    }
                    vals.push(v);
                }
                let elty = ety.llvm_val_ty();
                let n = vals.len().to_string();
                let (buf, _) = self.allocate_list_buffer(fb, &elty, &n);
                for (i, v) in vals.into_iter().enumerate() {
                    let gep = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                        gep, elty, buf, i
                    ));
                    fb.store_value(&ety, &v, &gep);
                }
                (fb.full_list(&buf, &n), IrType::List(Box::new(ety)))
            }
            Expr::StructLit {
                base, fields, span, ..
            } => self.emit_record(fb, expected, base.as_deref(), fields, span.source),
            Expr::Unary { op, expr, .. } => {
                let (v, vt) = self.emit_expr(fb, expr, expected);
                match op {
                    UnaryOp::Not => {
                        let r = fb.tmp();
                        match vt {
                            IrType::Int(k) => {
                                fb.emit(format!("{} = xor {} {}, -1", r, k.llvm_ty(), v));
                                (r, vt)
                            }
                            IrType::Bool => {
                                fb.emit(format!("{} = xor i1 {}, true", r, v));
                                (r, IrType::Bool)
                            }
                            _ => {
                                self.error("E304", expr.span(), "invalid checked operand for `!`");
                                ("false".into(), IrType::Bool)
                            }
                        }
                    }
                    UnaryOp::Neg => {
                        let r = fb.tmp();
                        match vt {
                            IrType::Float(k) => {
                                fb.emit(format!("{} = fneg {} {}", r, k.llvm_ty(), v));
                            }
                            IrType::Int(_) => {
                                fb.emit(format!("{} = sub {} 0, {}", r, vt.llvm_val_ty(), v));
                            }
                            _ => {
                                self.error("E304", expr.span(), "invalid checked operand for `-`");
                                return ("poison".into(), vt);
                            }
                        }
                        (r, vt)
                    }
                }
            }
            Expr::Binary { .. } => self.emit_binary_expr(fb, expr, expected, |_, _, _, _| {}),
            Expr::Member {
                object,
                field,
                span,
            } => {
                // Generic unit enum variant `MyOpt<i32>.Empty` or `mod.MyOpt<i32>.Empty`
                if let Expr::TypeApp { expr, .. } = object.as_ref()
                    && let Some(name) = expr.type_path()
                    && let Some(v) = self.try_emit_enum_ctor(
                        fb,
                        &self.resolve_type_key(&name),
                        field,
                        &[],
                        expected,
                        span.source,
                    )
                {
                    return v;
                }

                if let Expr::Member {
                    object: mod_obj,
                    field: ename,
                    ..
                } = object.as_ref()
                    && let Expr::Ident(alias, _) = mod_obj.as_ref()
                    && fb.lookup(alias).is_none()
                    && let Some(target_mod) = self.resolve_import_mod(alias)
                {
                    let ekey = mangle_type_name(&target_mod, ename);
                    let resolved_ekey = if self.enum_layouts.contains_key(&ekey) {
                        Some(ekey)
                    } else if let Some(IrType::Enum(exp_key)) = expected {
                        if self.mono_type_base.get(exp_key).map(String::as_str)
                            == Some(ekey.as_str())
                        {
                            Some(exp_key.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(ekey) = resolved_ekey
                        && let Some(v) =
                            self.try_emit_enum_ctor(fb, &ekey, field, &[], expected, span.source)
                    {
                        return v;
                    }
                }
                // Unit enum variant `Status.Idle` (or expected-type generic `MyOpt.Empty`)
                if let Expr::Ident(ename, _) = object.as_ref()
                    && fb.lookup(ename).is_none()
                {
                    if let Some(module) = self.resolve_import_mod(ename)
                        && let Some(value) = self.emit_constant(fb, module, field)
                    {
                        return value;
                    }
                    let ekey = self.resolve_type_key(ename);
                    let resolved_ekey = if self.enum_layouts.contains_key(&ekey) {
                        Some(ekey)
                    } else if let Some(IrType::Enum(exp_key)) = expected {
                        if self.mono_type_base.get(exp_key).map(String::as_str)
                            == Some(ekey.as_str())
                        {
                            Some(exp_key.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(ekey) = resolved_ekey
                        && let Some(v) =
                            self.try_emit_enum_ctor(fb, &ekey, field, &[], expected, span.source)
                    {
                        return v;
                    }
                }
                let (obj_val, obj_ty) = self.emit_expr(fb, object, None);
                if let IrType::Struct(sname) = obj_ty
                    && let Some(layout) = self.struct_layouts.get(&sname).cloned()
                    && let Some(&fidx) = layout.field_indices.get(field)
                {
                    let fty = layout.field_types[fidx].1.clone();
                    let r = fb.tmp();
                    fb.emit(format!(
                        "{} = extractvalue %type.{} {}, {}",
                        r, sname, obj_val, fidx
                    ));
                    if !fb.is_place(object) {
                        if self.has_custom_drop_struct(&sname) {
                            let owned = self.emit_deep_copy(fb, r, &fty);
                            self.emit_drop_val(fb, obj_val, &IrType::Struct(sname));
                            return (owned, fty);
                        }
                        self.drop_fields(fb, &sname, &obj_val, Some(fidx));
                    }
                    return (r, fty);
                }
                self.error("E306", span.source, format!("unknown field `{}`", field));
                ("0".to_string(), IrType::Unit)
            }
            Expr::Index { object, index, .. } => {
                let (list_val, list_ty) = self.emit_expr(fb, object, None);
                self.protect_temporary(fb, object, &list_val, &list_ty);
                let IrType::List(elem_ty) = list_ty else {
                    self.error("E304", object.span(), "indexing requires a list `[T]`");
                    return ("0".to_string(), IrType::Unit);
                };
                let (idx_val, idx_ty) = self.emit_expr(fb, index, Some(&IrType::Int(IntKind::I64)));
                let idx64 = self.coerce_value(fb, idx_val, &idx_ty, &IrType::Int(IntKind::I64));
                let data = fb.tmp();
                let len = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue %MinstList {}, 0",
                    data, list_val
                ));
                fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, list_val));
                self.emit_bounds_check(fb, &idx64, &len);
                let gep = fb.tmp();
                let elty = elem_ty.llvm_val_ty();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    gep, elty, data, idx64
                ));
                let item = fb.tmp();
                fb.emit(format!("{} = load {}, ptr {}", item, elty, gep));
                if !fb.is_place(object) {
                    self.drop_list_elements(fb, &elem_ty, &data, &len, Some(&idx64));
                    fb.emit(format!("call void @__minst_free(ptr {data})"));
                }
                (item, *elem_ty)
            }
            Expr::Chain(receiver, access, span) => {
                fb.push_scope();
                let mut owner = None;
                let (value, ty) = self.observe_value(fb, receiver, None, &mut owner);
                let IrType::Option(ref inner) = ty else {
                    fb.pop_scope();
                    self.error("E304", span.source, "`?.` requires an optional");
                    return ("0".into(), IrType::Unit);
                };
                let (yes, no, end) = (
                    fb.label("chain.some"),
                    fb.label("chain.none"),
                    fb.label("chain.end"),
                );
                let opt = ty.llvm_val_ty();
                let tag = fb.tmp();
                let test = fb.tmp();
                fb.emit(format!("{tag} = extractvalue {opt} {value}, 0"));
                fb.emit(format!("{test} = icmp eq i8 {tag}, 1"));
                fb.emit(format!("br i1 {test}, label %{yes}, label %{no}"));
                fb.start_block(&yes);
                fb.push_scope();
                let payload = fb.tmp();
                let ll = inner.llvm_val_ty();
                let slot = fb.alloca("receiver", &ll);
                fb.emit(format!("{payload} = extractvalue {opt} {value}, 1"));
                fb.emit(format!("store {ll} {payload}, ptr {slot}"));
                if owner.is_none() && !fb.is_place(receiver) {
                    fb.register_owned(slot.clone(), *inner.clone());
                }
                fb.define(
                    format!("$chain{}", span.source.offset),
                    VarSlot {
                        ptr: slot,
                        ty: *inner.clone(),
                        owned: false,
                        drop_flag: None,
                    },
                );
                let (v, t) = self.emit_expr(fb, access, None);
                let v = self.emit_owned_value(fb, access, v, &t);
                let (present, out) = if matches!(t, IrType::Option(_)) {
                    (v, t)
                } else {
                    let lt = t.llvm_val_ty();
                    let out = IrType::Option(Box::new(t));
                    let l = out.llvm_val_ty();
                    let marked = fb.tmp();
                    let wrapped = fb.tmp();
                    fb.emit(format!(
                        "{marked} = insertvalue {l} zeroinitializer, i8 1, 0"
                    ));
                    fb.emit(format!("{wrapped} = insertvalue {l} {marked}, {lt} {v}, 1"));
                    (wrapped, out)
                };
                let l = out.llvm_val_ty();
                let result = fb.alloca("chain", &l);
                fb.emit(format!("store {l} {present}, ptr {result}"));
                self.emit_drop_top_scope(fb);
                fb.pop_scope();
                fb.emit(format!("br label %{end}"));
                fb.start_block(&no);
                fb.emit(format!("store {l} zeroinitializer, ptr {result}"));
                fb.emit(format!("br label %{end}"));
                fb.start_block(&end);
                self.emit_drop_top_scope(fb);
                fb.pop_scope();
                let r = fb.tmp();
                fb.emit(format!("{r} = load {l}, ptr {result}"));
                (r, out)
            }
            Expr::Fallback {
                input: lhs,
                default: rhs,
                span,
                ..
            } => {
                let optional = expected.cloned().map(|t| IrType::Option(Box::new(t)));
                let (input, ty) = self.emit_expr(fb, lhs, optional.as_ref());
                let IrType::Option(ref inner) = ty else {
                    self.error("E304", span.source, "`??` needs an optional input");
                    return ("0".into(), IrType::Unit);
                };
                let opt = ty.llvm_val_ty();
                let lty = inner.llvm_val_ty();
                let result = fb.alloca("fallback", &lty);
                let present = fb.label("fallback.some");
                let absent = fb.label("fallback.none");
                let end = fb.label("fallback.end");
                let tag = fb.tmp();
                let has_value = fb.tmp();
                fb.emit(format!("{tag} = extractvalue {opt} {input}, 0"));
                fb.emit(format!("{has_value} = icmp eq i8 {tag}, 1"));
                fb.emit(format!(
                    "br i1 {has_value}, label %{present}, label %{absent}"
                ));
                fb.start_block(&present);
                let value = fb.tmp();
                fb.emit(format!("{value} = extractvalue {opt} {input}, 1"));
                let value = if fb.is_place(lhs) {
                    self.emit_deep_copy(fb, value, inner)
                } else {
                    value
                };
                fb.emit(format!("store {lty} {value}, ptr {result}"));
                fb.emit(format!("br label %{end}"));
                fb.start_block(&absent);
                let (fallback, actual) = self.emit_expr(fb, rhs, Some(inner));
                let fallback = self.coerce_value(fb, fallback, &actual, inner);
                let fallback = self.emit_owned_value(fb, rhs, fallback, inner);
                fb.emit(format!("store {lty} {fallback}, ptr {result}"));
                fb.emit(format!("br label %{end}"));
                fb.start_block(&end);
                let out = fb.tmp();
                fb.emit(format!("{out} = load {lty}, ptr {result}"));
                (out, (**inner).clone())
            }
            Expr::Try(inner, span) => {
                let target = fb.lambda_returns.last().cloned();
                let ret = target
                    .as_ref()
                    .and_then(|t| t.ret_ty.clone())
                    .unwrap_or_else(|| fb.ret_ty.clone());
                let inner_expected = match (expected, &ret) {
                    (Some(ok_ty), IrType::Result(_, err_ty)) => {
                        Some(IrType::Result(Box::new(ok_ty.clone()), err_ty.clone()))
                    }
                    (Some(ok_ty), IrType::Option(_)) => {
                        Some(IrType::Option(Box::new(ok_ty.clone())))
                    }
                    _ => None,
                };
                let (val, vty) = self.emit_expr(fb, inner, inner_expected.as_ref());
                let vlty = vty.llvm_val_ty();
                let inner_is_place = fb.is_place(inner);
                match vty {
                    IrType::Option(ok_ty) => {
                        let tag = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 0", tag, vlty, val));
                        let is_some = fb.tmp();
                        fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                        let ok_lbl = fb.label("try.ok");
                        let none_lbl = fb.label("try.none");
                        fb.emit(format!(
                            "br i1 {}, label %{}, label %{}",
                            is_some, ok_lbl, none_lbl
                        ));
                        fb.start_block(&none_lbl);
                        self.propagate_failure(fb, &ret, "zeroinitializer");
                        fb.terminated = true;
                        fb.start_block(&ok_lbl);
                        let payload = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 1", payload, vlty, val));
                        let payload = if inner_is_place {
                            self.emit_deep_copy(fb, payload, &ok_ty)
                        } else {
                            payload
                        };
                        (payload, *ok_ty)
                    }
                    IrType::Result(ok_ty, err_ty) => {
                        let tag = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 0", tag, vlty, val));
                        let is_ok = fb.tmp();
                        fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                        let ok_lbl = fb.label("try.ok");
                        let err_lbl = fb.label("try.err");
                        fb.emit(format!(
                            "br i1 {}, label %{}, label %{}",
                            is_ok, ok_lbl, err_lbl
                        ));
                        fb.start_block(&err_lbl);
                        let err_val = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 2", err_val, vlty, val));
                        let err_val = if inner_is_place {
                            self.emit_deep_copy(fb, err_val, &err_ty)
                        } else {
                            err_val
                        };
                        let ret_lty = ret.llvm_val_ty();
                        let r0 = fb.tmp();
                        let r1 = fb.tmp();
                        fb.emit(format!(
                            "{} = insertvalue {} zeroinitializer, i8 1, 0",
                            r0, ret_lty
                        ));
                        fb.emit(format!(
                            "{} = insertvalue {} {}, {} {}, 2",
                            r1,
                            ret_lty,
                            r0,
                            err_ty.llvm_val_ty(),
                            err_val
                        ));
                        self.propagate_failure(fb, &ret, &r1);
                        fb.terminated = true;
                        fb.start_block(&ok_lbl);
                        let payload = fb.tmp();
                        fb.emit(format!("{} = extractvalue {} {}, 1", payload, vlty, val));
                        let payload = if inner_is_place {
                            self.emit_deep_copy(fb, payload, &ok_ty)
                        } else {
                            payload
                        };
                        (payload, *ok_ty)
                    }
                    _ => {
                        self.error(
                            "E304",
                            span.source,
                            "`?` requires an Option (`T?`) or `Result`",
                        );
                        ("0".to_string(), IrType::Unit)
                    }
                }
            }
            Expr::MatchExpr { expr, arms, .. } => self.emit_match(fb, expr, arms, expected, true),
            Expr::Call { callee, args, span } => {
                self.emit_call(fb, callee, args, expected, span.source)
            }
            Expr::Lambda { span, .. } => {
                self.error(
                    "E307",
                    span.source,
                    "lambdas must be passed directly to a call (`map`, `filter`, `fold`, `any`, `all`) or `|>` pipeline",
                );
                ("0".to_string(), IrType::Unit)
            }
            Expr::TypeApp { span, .. } => {
                self.error(
                    "E306",
                    span.source,
                    "generic type arguments `<T>` must be attached to a call, callback, or `Map<K, V>.new()`",
                );
                ("0".to_string(), IrType::Unit)
            }
            Expr::Cast { expr, ty, .. } => {
                let target = self.resolve_type(ty, &fb.subst);
                // The checked source type is independent of the destination.
                let (val, src_ty) = self.emit_expr(fb, expr, None);
                let converted = self.emit_cast(fb, val, &src_ty, &target);
                (converted, target)
            }
            Expr::UnitLit(_) => ("0".to_string(), IrType::Unit),
            Expr::Range { span, .. } => {
                self.error(
                    "E304",
                    span.source,
                    "ranges can only be used in `for` loops",
                );
                ("0".to_string(), IrType::Unit)
            }
        }
    }

    fn propagate_failure(&mut self, fb: &mut FnBuilder, ty: &IrType, value: &str) {
        let lty = ty.llvm_val_ty();
        if let Some(target) = fb.lambda_returns.last().cloned() {
            if let Some(slot) = target.res_slot {
                fb.emit(format!("store {lty} {value}, ptr {slot}"));
                self.emit_drop_scopes_from(fb, target.scope_depth);
                fb.emit(format!("br label %{}", target.end_label));
            } else {
                self.error(
                    "E304",
                    Default::default(),
                    "unresolved callback propagation target",
                );
            }
        } else {
            self.emit_drop_scopes_from(fb, 0);
            fb.emit(format!("ret {lty} {value}"));
        }
    }

    pub(super) fn emit_short_circuit(
        &mut self,
        fb: &mut FnBuilder,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
    ) -> (String, IrType) {
        let res_ptr = fb.alloca("sc", "i1");
        let (lv, _) = self.emit_expr(fb, left, Some(&IrType::Bool));
        fb.emit(format!("store i1 {}, ptr {}", lv, res_ptr));
        let rhs_lbl = fb.label("sc.rhs");
        let end_lbl = fb.label("sc.end");
        if op == BinaryOp::And {
            fb.emit(format!(
                "br i1 {}, label %{}, label %{}",
                lv, rhs_lbl, end_lbl
            ));
        } else {
            fb.emit(format!(
                "br i1 {}, label %{}, label %{}",
                lv, end_lbl, rhs_lbl
            ));
        }
        fb.start_block(&rhs_lbl);
        let (rv, _) = self.emit_expr(fb, right, Some(&IrType::Bool));
        fb.emit(format!("store i1 {}, ptr {}", rv, res_ptr));
        fb.emit(format!("br label %{}", end_lbl));
        fb.start_block(&end_lbl);
        let out = fb.tmp();
        fb.emit(format!("{} = load i1, ptr {}", out, res_ptr));
        (out, IrType::Bool)
    }

    pub(super) fn emit_sizeof(&self, fb: &mut FnBuilder, llvm_ty: &str) -> String {
        let p = fb.tmp();
        let sz = fb.tmp();
        fb.emit(format!(
            "{} = getelementptr {}, ptr null, i32 1",
            p, llvm_ty
        ));
        fb.emit(format!("{} = ptrtoint ptr {} to i64", sz, p));
        sz
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn multi_part_interpolation_and_print_use_single_byte_buf() {
        let out = crate::compile_to_llvm_ir(
            "interp.ms",
            r#"fn build(a: i32, b: str, c: bool) -> str {
    print("vals:", a, b, c)
    return "a={a}, b={b}, c={c}, end"
}
fn main() { let _ = build(1, "x", true) }"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        let body = ir
            .split_once("define %MinstStr @minst_fn_build(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(!body.contains("@__minst_str_concat("));
        assert_eq!(body.matches("@lml_buf_init(").count(), 2);
        assert_eq!(body.matches("@__minst_buf_to_str(").count(), 2);
        assert!(body.contains("@lml_fmt_i64("));
    }
}
