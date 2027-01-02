use crate::ast::*;

use super::LlvmCodegen;
use super::types::*;

impl<'a> LlvmCodegen<'a> {
    pub(super) fn emit_block(&mut self, fb: &mut FnBuilder, block: &Block) {
        fb.push_scope();
        for stmt in &block.stmts {
            if fb.terminated {
                break;
            }
            self.emit_stmt(fb, stmt);
        }
        if fb.scope_owned.last().is_some_and(|s| !s.is_empty()) {
            self.memory_site(fb, block.span);
        }
        self.emit_drop_top_scope(fb);
        fb.pop_scope();
    }

    pub(super) fn emit_stmt(&mut self, fb: &mut FnBuilder, stmt: &Stmt) {
        match stmt {
            Stmt::LetElse {
                pattern,
                value,
                otherwise,
                span,
            } => {
                let (raw, ty) = self.emit_expr(fb, value, None);
                // Keep a snapshot in this scope so later mutation of the original
                // cannot invalidate the bound payload. A temporary transfers directly.
                let borrow = matches!(value, Expr::Ident(..))
                    && !self.has_custom_drop(&ty)
                    && self
                        .plan
                        .get(&self.current_mod)
                        .and_then(|m| m.bindings.get(span))
                        .is_some_and(|b| b.mode == crate::typed::Ownership::Borrowed);
                let raw = if borrow {
                    raw
                } else {
                    self.emit_owned_value(fb, value, raw, &ty)
                };
                if let Some(cond) = self.emit_pattern_check(fb, pattern, &raw, &ty) {
                    let success = fb.label("pattern.success");
                    let failure = fb.label("pattern.failure");
                    fb.emit(format!("br i1 {cond}, label %{success}, label %{failure}"));
                    fb.start_block(&failure);
                    // The failure edge still owns the undivided snapshot.
                    fb.push_scope();
                    if !borrow {
                        self.protect_pending(fb, &raw, &ty);
                    }
                    self.emit_block(fb, otherwise);
                    fb.pop_scope();
                    if !fb.terminated {
                        fb.emit("unreachable".into());
                    }
                    fb.start_block(&success);
                }
                self.bind_pattern_llvm(fb, pattern, &raw, &ty, !borrow);
            }
            Stmt::Let {
                name, ty, value, ..
            } => {
                let expected = ty.as_ref().map(|t| self.resolve_type(t, &fb.subst));
                let (val, val_ty) = self.emit_expr(fb, value, expected.as_ref());
                let final_ty = expected.unwrap_or(val_ty.clone());
                let val = self.coerce_value(fb, val, &val_ty, &final_ty);
                let val = self.emit_owned_value(fb, value, val, &final_ty);
                self.bind_local(fb, name, &val, final_ty, true);
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let Some((ptr, target_ty)) = self.emit_lvalue_ptr(fb, target) else {
                    self.error("E304", target.span(), "invalid assignment target");
                    return;
                };
                let (rhs, rhs_ty) = self.emit_expr(fb, value, Some(&target_ty));
                let rhs = self.coerce_value(fb, rhs, &rhs_ty, &target_ty);
                let lty = target_ty.llvm_val_ty();
                let final_val = if let Some(bin_op) = op.binary() {
                    let cur = fb.tmp();
                    fb.emit(format!("{} = load {}, ptr {}", cur, lty, ptr));
                    let (res, _) = self.emit_binary_op(fb, bin_op, cur, rhs.clone(), &target_ty);
                    self.drop_if_temp(fb, value, rhs, &target_ty);
                    res
                } else {
                    self.emit_owned_value(fb, value, rhs, &target_ty)
                };
                let target_flag = if let Expr::Ident(tname, _) = target {
                    fb.lookup(tname).and_then(|s| s.drop_flag.clone())
                } else {
                    None
                };
                if self.needs_drop(&target_ty) {
                    if let Some(ref fp) = target_flag {
                        self.emit_drop_slot_flagged(fb, &ptr, &target_ty, Some(fp));
                        fb.store_value(&target_ty, &final_val, &ptr);
                        fb.emit(format!("store i1 true, ptr {}", fp));
                    } else {
                        let old_val = fb.tmp();
                        fb.emit(format!("{} = load {}, ptr {}", old_val, lty, ptr));
                        fb.store_value(&target_ty, &final_val, &ptr);
                        self.emit_drop_val(fb, old_val, &target_ty);
                    }
                } else {
                    fb.store_value(&target_ty, &final_val, &ptr);
                }
            }
            Stmt::Return { value, span } => {
                if !fb.lambda_returns.is_empty() {
                    self.emit_callback_return(fb, value.as_ref());
                    return;
                }
                if let Some(v) = value {
                    let expected = fb.ret_ty.clone();
                    let (val, vty) = self.emit_expr(fb, v, Some(&expected));
                    let val = self.coerce_value(fb, val, &vty, &expected);
                    let val = self.transfer_value(fb, v, val, &vty, &expected);
                    self.memory_site(fb, *span);
                    self.emit_drop_scopes_from(fb, 0);
                    if expected == IrType::Unit {
                        fb.emit("ret void".to_string());
                    } else {
                        fb.emit(format!("ret {} {}", expected.llvm_val_ty(), val));
                    }
                } else {
                    self.memory_site(fb, *span);
                    self.emit_drop_scopes_from(fb, 0);
                    fb.emit("ret void".to_string());
                }
                fb.terminated = true;
            }
            Stmt::If {
                cond,
                then_block,
                else_branch,
                ..
            } => {
                let (cval, _) = self.emit_expr(fb, cond, Some(&IrType::Bool));
                let then_lbl = fb.label("if.then");
                let else_lbl = fb.label("if.else");
                let end_lbl = fb.label("if.end");

                let false_target = if else_branch.is_some() {
                    else_lbl.clone()
                } else {
                    end_lbl.clone()
                };
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    cval, then_lbl, false_target
                ));

                fb.start_block(&then_lbl);
                self.emit_block(fb, then_block);
                let then_term = fb.terminated;
                if !then_term {
                    fb.emit(format!("br label %{}", end_lbl));
                }

                let mut else_term = false;
                if let Some(eb) = else_branch {
                    fb.start_block(&else_lbl);
                    match eb {
                        ElseBranch::Block(b) => self.emit_block(fb, b),
                        ElseBranch::If(s) => self.emit_stmt(fb, s),
                    }
                    else_term = fb.terminated;
                    if !else_term {
                        fb.emit(format!("br label %{}", end_lbl));
                    }
                }

                if !(then_term && else_term && else_branch.is_some()) {
                    fb.start_block(&end_lbl);
                } else {
                    fb.terminated = true;
                }
            }
            Stmt::While { cond, body, .. } => {
                let cond_lbl = fb.label("while.cond");
                let body_lbl = fb.label("while.body");
                let end_lbl = fb.label("while.end");

                fb.emit(format!("br label %{}", cond_lbl));
                fb.start_block(&cond_lbl);
                let (cval, _) = self.emit_expr(fb, cond, Some(&IrType::Bool));
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    cval, body_lbl, end_lbl
                ));

                fb.start_block(&body_lbl);
                let depth = fb.scopes.len();
                fb.loops.push(LoopLabels {
                    cond_label: cond_lbl.clone(),
                    end_label: end_lbl.clone(),
                    scope_depth: depth,
                });
                self.emit_block(fb, body);
                fb.loops.pop();
                if !fb.terminated {
                    fb.emit(format!("br label %{}", cond_lbl));
                }

                fb.start_block(&end_lbl);
            }
            Stmt::Loop { body, .. } => {
                let body_lbl = fb.label("loop.body");
                let end_lbl = fb.label("loop.end");
                fb.emit(format!("br label %{}", body_lbl));
                fb.start_block(&body_lbl);
                let depth = fb.scopes.len();
                fb.loops.push(LoopLabels {
                    cond_label: body_lbl.clone(),
                    end_label: end_lbl.clone(),
                    scope_depth: depth,
                });
                self.emit_block(fb, body);
                fb.loops.pop();
                if !fb.terminated {
                    fb.emit(format!("br label %{}", body_lbl));
                }
                fb.start_block(&end_lbl);
            }
            Stmt::For {
                key,
                var,
                iter,
                body,
                ..
            } => {
                if let Expr::Range {
                    start,
                    end,
                    inclusive,
                    ..
                } = iter
                {
                    // A literal is side-effect-free; use the other bound's width without
                    // evaluating a user expression twice or reordering two calls.
                    let (s_val, e_val, idx_ty) = if crate::numeric::integer_literal(start) {
                        let (hi, ty) = self.emit_expr(fb, end, None);
                        let (lo, _) = self.emit_expr(fb, start, Some(&ty));
                        (lo, hi, ty)
                    } else {
                        let (lo, ty) = self.emit_expr(fb, start, None);
                        let (hi, _) = self.emit_expr(fb, end, Some(&ty));
                        (lo, hi, ty)
                    };
                    let lty = idx_ty.llvm_val_ty();
                    let is_signed = matches!(idx_ty, IrType::Int(k) if k.is_signed());

                    let cur_ptr = fb.alloca(var, &lty);
                    fb.emit(format!("store {} {}, ptr {}", lty, s_val, cur_ptr));

                    let cond_lbl = fb.label("for.cond");
                    let body_lbl = fb.label("for.body");
                    let step_lbl = fb.label("for.step");
                    let end_lbl = fb.label("for.end");

                    fb.emit(format!("br label %{}", cond_lbl));
                    fb.start_block(&cond_lbl);
                    let cur = fb.tmp();
                    fb.emit(format!("{} = load {}, ptr {}", cur, lty, cur_ptr));
                    let cmp_op = match (*inclusive, is_signed) {
                        (true, true) => "sle",
                        (true, false) => "ule",
                        (false, true) => "slt",
                        (false, false) => "ult",
                    };
                    let cmp = fb.tmp();
                    fb.emit(format!(
                        "{} = icmp {} {} {}, {}",
                        cmp, cmp_op, lty, cur, e_val
                    ));
                    fb.emit(format!(
                        "br i1 {}, label %{}, label %{}",
                        cmp, body_lbl, end_lbl
                    ));

                    fb.start_block(&body_lbl);
                    let depth = fb.scopes.len();
                    fb.push_scope();
                    fb.define(
                        var.clone(),
                        VarSlot {
                            ptr: cur_ptr.clone(),
                            ty: idx_ty.clone(),
                            owned: false,
                            drop_flag: None,
                        },
                    );
                    fb.loops.push(LoopLabels {
                        cond_label: step_lbl.clone(),
                        end_label: end_lbl.clone(),
                        scope_depth: depth,
                    });
                    for s in &body.stmts {
                        if fb.terminated {
                            break;
                        }
                        self.emit_stmt(fb, s);
                    }
                    fb.loops.pop();
                    self.emit_drop_top_scope(fb);
                    fb.pop_scope();
                    if !fb.terminated {
                        fb.emit(format!("br label %{}", step_lbl));
                    }

                    fb.start_block(&step_lbl);
                    let c2 = fb.tmp();
                    fb.emit(format!("{} = load {}, ptr {}", c2, lty, cur_ptr));
                    if *inclusive {
                        // Stop before incrementing MAX, including on a `continue` edge.
                        let last = fb.tmp();
                        let inc = fb.label("for.inc");
                        fb.emit(format!("{last} = icmp eq {lty} {c2}, {e_val}"));
                        fb.emit(format!("br i1 {last}, label %{end_lbl}, label %{inc}"));
                        fb.start_block(&inc);
                    }
                    let next = fb.tmp();
                    fb.emit(format!("{} = add {} {}, 1", next, lty, c2));
                    fb.emit(format!("store {} {}, ptr {}", lty, next, cur_ptr));
                    fb.emit(format!("br label %{}", cond_lbl));

                    fb.start_block(&end_lbl);
                } else {
                    fb.push_scope();
                    let mut owner = None;
                    let (collection, ty) = self.observe_value(fb, iter, None, &mut owner);
                    let (key_ty, elem_ty, stride, len_field) = match &ty {
                        IrType::List(t) => (
                            IrType::Int(IntKind::Usize),
                            (**t).clone(),
                            t.llvm_val_ty(),
                            1,
                        ),
                        IrType::Map(k, v) if key.is_some() => (
                            (**k).clone(),
                            (**v).clone(),
                            format!("{{ i8, {}, {} }}", k.llvm_val_ty(), v.llvm_val_ty()),
                            2,
                        ),
                        _ => {
                            self.error("E304", iter.span(), "invalid collection for iteration");
                            fb.pop_scope();
                            return;
                        }
                    };
                    let lty = ty.llvm_val_ty();
                    if owner.is_none() {
                        self.protect_temporary(fb, iter, &collection, &ty);
                    }
                    let data_ptr = fb.tmp();
                    let len_val = fb.tmp();
                    fb.emit(format!("{data_ptr} = extractvalue {lty} {collection}, 0"));
                    fb.emit(format!(
                        "{len_val} = extractvalue {lty} {collection}, {len_field}"
                    ));

                    let idx_ptr = fb.alloca("for_idx", "i64");
                    fb.emit(format!("store i64 0, ptr {}", idx_ptr));

                    let elem_lty = elem_ty.llvm_val_ty();
                    let elem_slot = fb.alloca(var, &elem_lty);

                    let cond_lbl = fb.label("for.cond");
                    let body_lbl = fb.label("for.body");
                    let step_lbl = fb.label("for.step");
                    let end_lbl = fb.label("for.end");

                    fb.emit(format!("br label %{}", cond_lbl));
                    fb.start_block(&cond_lbl);
                    let idx = fb.tmp();
                    fb.emit(format!("{} = load i64, ptr {}", idx, idx_ptr));
                    let cond = fb.tmp();
                    fb.emit(format!("{} = icmp slt i64 {}, {}", cond, idx, len_val));
                    fb.emit(format!(
                        "br i1 {}, label %{}, label %{}",
                        cond, body_lbl, end_lbl
                    ));

                    fb.start_block(&body_lbl);
                    let gep = fb.tmp();
                    fb.emit(format!(
                        "{gep} = getelementptr inbounds {stride}, ptr {data_ptr}, i64 {idx}"
                    ));
                    let mut key_value = idx;
                    let item = fb.tmp();
                    if matches!(ty, IrType::Map(..)) {
                        // Entry count includes tombstones. Never read a removed payload.
                        let tag = fb.tmp();
                        let live = fb.tmp();
                        let live_lbl = fb.label("for.live");
                        fb.emit(format!("{tag} = load i8, ptr {gep}"));
                        fb.emit(format!("{live} = icmp eq i8 {tag}, 1"));
                        fb.emit(format!(
                            "br i1 {live}, label %{live_lbl}, label %{step_lbl}"
                        ));
                        fb.start_block(&live_lbl);
                        let entry = fb.tmp();
                        key_value = fb.tmp();
                        fb.emit(format!("{entry} = load {stride}, ptr {gep}"));
                        fb.emit(format!("{key_value} = extractvalue {stride} {entry}, 1"));
                        fb.emit(format!("{item} = extractvalue {stride} {entry}, 2"));
                    } else {
                        fb.emit(format!("{item} = load {elem_lty}, ptr {gep}"));
                    }
                    fb.emit(format!("store {elem_lty} {item}, ptr {elem_slot}"));
                    let depth = fb.scopes.len();
                    fb.push_scope();
                    if let Some(name) = key {
                        let lty = key_ty.llvm_val_ty();
                        let ptr = fb.alloca(name, &lty);
                        fb.emit(format!("store {lty} {key_value}, ptr {ptr}"));
                        fb.define(
                            name.clone(),
                            VarSlot {
                                ptr,
                                ty: key_ty,
                                owned: false,
                                drop_flag: None,
                            },
                        );
                    }
                    fb.define(
                        var.clone(),
                        VarSlot {
                            ptr: elem_slot,
                            ty: elem_ty,
                            owned: false,
                            drop_flag: None,
                        },
                    );
                    fb.loops.push(LoopLabels {
                        cond_label: step_lbl.clone(),
                        end_label: end_lbl.clone(),
                        scope_depth: depth,
                    });
                    for s in &body.stmts {
                        if fb.terminated {
                            break;
                        }
                        self.emit_stmt(fb, s);
                    }
                    fb.loops.pop();
                    self.emit_drop_top_scope(fb);
                    fb.pop_scope();
                    if !fb.terminated {
                        fb.emit(format!("br label %{}", step_lbl));
                    }

                    fb.start_block(&step_lbl);
                    let i2 = fb.tmp();
                    fb.emit(format!("{} = load i64, ptr {}", i2, idx_ptr));
                    let next = fb.tmp();
                    fb.emit(format!("{} = add i64 {}, 1", next, i2));
                    fb.emit(format!("store i64 {}, ptr {}", next, idx_ptr));
                    fb.emit(format!("br label %{}", cond_lbl));

                    fb.start_block(&end_lbl);
                    self.emit_drop_top_scope(fb);
                    fb.pop_scope();
                }
            }
            Stmt::Match { expr, arms, .. } => {
                self.emit_match(fb, expr, arms, None, false);
            }
            Stmt::Assert { cond, span } => self.emit_assert(fb, cond, *span),
            Stmt::Break(_) => {
                if let Some(l) = fb.loops.last().cloned() {
                    self.emit_drop_scopes_from(fb, l.scope_depth);
                    fb.emit(format!("br label %{}", l.end_label));
                    fb.terminated = true;
                }
            }
            Stmt::Continue(_) => {
                if let Some(l) = fb.loops.last().cloned() {
                    self.emit_drop_scopes_from(fb, l.scope_depth);
                    fb.emit(format!("br label %{}", l.cond_label));
                    fb.terminated = true;
                }
            }
            Stmt::Expr(e, _) => {
                if self.observe_place(fb, e).is_some() {
                    return;
                }
                let (v, vt) = self.emit_expr(fb, e, None);
                self.drop_if_temp(fb, e, v, &vt);
            }
        }
    }

    pub(super) fn emit_match(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        arms: &[MatchArm],
        expected: Option<&IrType>,
        want_value: bool,
    ) -> (String, IrType) {
        fb.push_scope();
        let mut owner = None;
        let (scrut_val, scrut_ty) = self.observe_value(fb, expr, None, &mut owner);
        // A projected field remains in its parent through the entire arm.
        // Only a standalone temporary transfers payloads to pattern bindings.
        let owns = owner.is_none() && !fb.is_place(expr);
        let end_lbl = fb.label("match.end");
        let mut res_slot = if want_value {
            expected
                .filter(|t| **t != IrType::Unit)
                .map(|t| (fb.alloca("match_res", &t.llvm_val_ty()), t.clone()))
        } else {
            None
        };

        let mut any_reaches_end = false;
        // The slot may only be discovered in a later arm. Check *all* live
        // predecessors, including ones emitted before the first store.
        let mut missing_store = None;

        for (idx, arm) in arms.iter().enumerate() {
            let arm_body_lbl = fb.label(&format!("match.arm.{}", idx));
            let next_lbl = fb.label(&format!("match.next.{}", idx));

            let cond = self.emit_pattern_check(fb, &arm.pattern, &scrut_val, &scrut_ty);
            if let Some(c) = cond {
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    c, arm_body_lbl, next_lbl
                ));
            } else {
                fb.emit(format!("br label %{}", arm_body_lbl));
            }

            fb.start_block(&arm_body_lbl);
            fb.push_scope();
            self.bind_pattern_llvm(fb, &arm.pattern, &scrut_val, &scrut_ty, owns);
            let mut stored = false;
            match &arm.body {
                MatchBody::Expr(e) => {
                    let arm_expected = res_slot
                        .as_ref()
                        .map(|(_, t)| t.clone())
                        .or_else(|| expected.cloned());
                    let (v, vt) = self.emit_expr(fb, e, arm_expected.as_ref());
                    if want_value && res_slot.is_none() && vt != IrType::Unit {
                        let slot = fb.alloca("match_res", &vt.llvm_val_ty());
                        res_slot = Some((slot, vt.clone()));
                    }
                    if let Some((ref slot, ref rty)) = res_slot {
                        if vt != IrType::Unit {
                            let v = self.coerce_value(fb, v, &vt, rty);
                            let v = self.emit_owned_value(fb, e, v, rty);
                            fb.emit(format!("store {} {}, ptr {}", rty.llvm_val_ty(), v, slot));
                            stored = true;
                        }
                    } else {
                        self.drop_if_temp(fb, e, v, &vt);
                    }
                }
                MatchBody::Block(b) => {
                    for s in &b.stmts {
                        if fb.terminated {
                            break;
                        }
                        self.emit_stmt(fb, s);
                    }
                    // A loop without break still emits a synthetic exit label.
                    if !fb.terminated && crate::checker::block_always_diverges(b) {
                        fb.emit("unreachable".to_string());
                        fb.terminated = true;
                    }
                }
            }
            self.emit_drop_top_scope(fb);
            fb.pop_scope();
            if !fb.terminated {
                if want_value && !stored {
                    missing_store = Some(arm.span);
                }
                any_reaches_end = true;
                fb.emit(format!("br label %{}", end_lbl));
            }

            fb.start_block(&next_lbl);
        }

        // Fallthrough if no arm matched (unreachable for exhaustive match)
        fb.emit("unreachable".to_string());
        fb.terminated = true;

        if any_reaches_end {
            fb.start_block(&end_lbl);
            self.emit_drop_top_scope(fb);
        }
        fb.pop_scope();
        if any_reaches_end {
            if let Some((slot, rty)) = res_slot {
                if let Some(span) = missing_store {
                    self.error(
                        "E304",
                        span,
                        "match result is not initialized on every incoming edge",
                    );
                    return ("poison".into(), rty);
                }
                let out = fb.tmp();
                fb.emit(format!(
                    "{} = load {}, ptr {}",
                    out,
                    rty.llvm_val_ty(),
                    slot
                ));
                (out, rty)
            } else {
                ("0".to_string(), IrType::Unit)
            }
        } else {
            // The parent expression may still lower operands that open their
            // own blocks. Keep its SSA definitions together in a continuation
            // with no predecessors. All real paths already ran their cleanup.
            if want_value {
                fb.start_block(&end_lbl);
            }
            (
                "zeroinitializer".to_string(),
                res_slot
                    .map(|(_, t)| t)
                    .or_else(|| expected.cloned())
                    .unwrap_or(IrType::Unit),
            )
        }
    }

    pub(super) fn emit_pattern_check(
        &mut self,
        fb: &mut FnBuilder,
        pat: &Pattern,
        val: &str,
        ty: &IrType,
    ) -> Option<String> {
        fn pattern_needs_check(pat: &Pattern) -> bool {
            !matches!(pat, Pattern::Wildcard(_) | Pattern::Ident(_, _))
        }

        match pat {
            Pattern::Wildcard(_) | Pattern::Ident(_, _) => None,
            Pattern::NonePat(_) => {
                let tag = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 0",
                    tag,
                    ty.llvm_val_ty(),
                    val
                ));
                let cmp = fb.tmp();
                fb.emit(format!("{} = icmp eq i8 {}, 0", cmp, tag));
                Some(cmp)
            }
            Pattern::SomePat(inner, _) => {
                let tag = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 0",
                    tag,
                    ty.llvm_val_ty(),
                    val
                ));
                let is_some = fb.tmp();
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_some, tag));
                if !pattern_needs_check(inner) {
                    return Some(is_some);
                }
                let IrType::Option(inner_ty) = ty else {
                    return Some(is_some);
                };
                let false_pred = fb.current_block.clone();
                let inner_lbl = fb.label("pat.some");
                let done_lbl = fb.label("pat.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_some, inner_lbl, done_lbl
                ));
                fb.start_block(&inner_lbl);
                let payload = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 1",
                    payload,
                    ty.llvm_val_ty(),
                    val
                ));
                let sub = self
                    .emit_pattern_check(fb, inner, &payload, inner_ty)
                    .unwrap_or_else(|| "true".to_string());
                let inner_end = fb.current_block.clone();
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&done_lbl);
                let res = fb.tmp();
                fb.emit(format!(
                    "{} = phi i1 [ false, %{} ], [ {}, %{} ]",
                    res, false_pred, sub, inner_end
                ));
                Some(res)
            }
            Pattern::OkPat(inner, _) => {
                let tag = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 0",
                    tag,
                    ty.llvm_val_ty(),
                    val
                ));
                let is_ok = fb.tmp();
                fb.emit(format!("{} = icmp eq i8 {}, 0", is_ok, tag));
                if !pattern_needs_check(inner) {
                    return Some(is_ok);
                }
                let IrType::Result(ok_ty, _) = ty else {
                    return Some(is_ok);
                };
                let false_pred = fb.current_block.clone();
                let inner_lbl = fb.label("pat.ok");
                let done_lbl = fb.label("pat.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_ok, inner_lbl, done_lbl
                ));
                fb.start_block(&inner_lbl);
                let payload = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 1",
                    payload,
                    ty.llvm_val_ty(),
                    val
                ));
                let sub = self
                    .emit_pattern_check(fb, inner, &payload, ok_ty)
                    .unwrap_or_else(|| "true".to_string());
                let inner_end = fb.current_block.clone();
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&done_lbl);
                let res = fb.tmp();
                fb.emit(format!(
                    "{} = phi i1 [ false, %{} ], [ {}, %{} ]",
                    res, false_pred, sub, inner_end
                ));
                Some(res)
            }
            Pattern::ErrPat(inner, _) => {
                let tag = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 0",
                    tag,
                    ty.llvm_val_ty(),
                    val
                ));
                let is_err = fb.tmp();
                fb.emit(format!("{} = icmp eq i8 {}, 1", is_err, tag));
                if !pattern_needs_check(inner) {
                    return Some(is_err);
                }
                let IrType::Result(_, err_ty) = ty else {
                    return Some(is_err);
                };
                let false_pred = fb.current_block.clone();
                let inner_lbl = fb.label("pat.err");
                let done_lbl = fb.label("pat.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    is_err, inner_lbl, done_lbl
                ));
                fb.start_block(&inner_lbl);
                let payload = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue {} {}, 2",
                    payload,
                    ty.llvm_val_ty(),
                    val
                ));
                let sub = self
                    .emit_pattern_check(fb, inner, &payload, err_ty)
                    .unwrap_or_else(|| "true".to_string());
                let inner_end = fb.current_block.clone();
                fb.emit(format!("br label %{}", done_lbl));
                fb.start_block(&done_lbl);
                let res = fb.tmp();
                fb.emit(format!(
                    "{} = phi i1 [ false, %{} ], [ {}, %{} ]",
                    res, false_pred, sub, inner_end
                ));
                Some(res)
            }
            Pattern::Variant {
                enum_name,
                variant,
                args,
                ..
            } => {
                let ekey = if let IrType::Enum(actual) = ty {
                    actual.clone()
                } else {
                    self.resolve_type_key(enum_name)
                };
                let vl = self
                    .enum_layouts
                    .get(&ekey)
                    .and_then(|el| el.variants.get(variant))
                    .cloned()?;
                let elty = ty.llvm_val_ty();
                let tag = fb.tmp();
                fb.emit(format!("{} = extractvalue {} {}, 0", tag, elty, val));
                let tag_ok = fb.tmp();
                fb.emit(format!("{} = icmp eq i32 {}, {}", tag_ok, tag, vl.tag));
                let checked: Vec<(usize, &Pattern, &IrType)> = args
                    .iter()
                    .zip(vl.field_types.iter())
                    .enumerate()
                    .filter(|(_, (sub_pat, _))| pattern_needs_check(sub_pat))
                    .map(|(i, (sub_pat, fty))| (i, sub_pat, fty))
                    .collect();
                if checked.is_empty() {
                    return Some(tag_ok);
                }
                let mut false_preds = vec![fb.current_block.clone()];
                let inner_lbl = fb.label("pat.var");
                let done_lbl = fb.label("pat.done");
                fb.emit(format!(
                    "br i1 {}, label %{}, label %{}",
                    tag_ok, inner_lbl, done_lbl
                ));
                fb.start_block(&inner_lbl);
                let slot = fb.alloca("pat_enum", &elty);
                fb.emit(format!("store {} {}, ptr {}", elty, val, slot));
                let pay_ptr = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    pay_ptr, elty, slot
                ));
                let tup_lty = vl.payload_llvm_ty();
                for (pos, (i, sub_pat, fty)) in checked.iter().enumerate() {
                    let fp = fb.tmp();
                    let fv = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                        fp, tup_lty, pay_ptr, i
                    ));
                    fb.emit(format!("{} = load {}, ptr {}", fv, fty.llvm_val_ty(), fp));
                    let sc = self
                        .emit_pattern_check(fb, sub_pat, &fv, fty)
                        .unwrap_or_else(|| "true".to_string());
                    if pos + 1 < checked.len() {
                        false_preds.push(fb.current_block.clone());
                        let next_lbl = fb.label("pat.field");
                        fb.emit(format!(
                            "br i1 {}, label %{}, label %{}",
                            sc, next_lbl, done_lbl
                        ));
                        fb.start_block(&next_lbl);
                    } else {
                        let last_pred = fb.current_block.clone();
                        fb.emit(format!("br label %{}", done_lbl));
                        fb.start_block(&done_lbl);
                        let mut incoming: Vec<String> = false_preds
                            .iter()
                            .map(|p| format!("[ false, %{} ]", p))
                            .collect();
                        incoming.push(format!("[ {}, %{} ]", sc, last_pred));
                        let res = fb.tmp();
                        fb.emit(format!("{} = phi i1 {}", res, incoming.join(", ")));
                        return Some(res);
                    }
                }
                unreachable!()
            }
            Pattern::Int(lit, _) => {
                let cmp = fb.tmp();
                fb.emit(format!("{cmp} = icmp eq {} {val}, {lit}", ty.llvm_val_ty()));
                Some(cmp)
            }
            Pattern::Bool(b, _) => {
                let cmp = fb.tmp();
                fb.emit(format!("{} = icmp eq i1 {}, {}", cmp, val, b));
                Some(cmp)
            }
            Pattern::Char(c, _) => {
                let cmp = fb.tmp();
                fb.emit(format!("{} = icmp eq i32 {}, {}", cmp, val, *c as u32));
                Some(cmp)
            }
            Pattern::Str(s, _) => {
                let lit_val = self.make_str_const(fb, s);
                let eq = fb.tmp();
                fb.emit(format!(
                    "{} = call i1 @__minst_str_eq(%MinstStr {}, %MinstStr {})",
                    eq, val, lit_val
                ));
                Some(eq)
            }
        }
    }

    // Destructure a successful match into independent cleanup obligations.
    // The leaves partition the active variant, including ignored siblings.
    // Borrowing a named scrutinee never installs a second owner.
    fn bind_pattern_llvm(
        &mut self,
        fb: &mut FnBuilder,
        pat: &Pattern,
        val: &str,
        ty: &IrType,
        owns: bool,
    ) {
        match pat {
            Pattern::Wildcard(_) | Pattern::Str(_, _) => {
                if owns {
                    self.protect_pending(fb, val, ty);
                }
            }
            Pattern::Int(_, _)
            | Pattern::Bool(_, _)
            | Pattern::Char(_, _)
            | Pattern::NonePat(_) => {}
            Pattern::Ident(name, _) => self.bind_local(fb, name, val, ty.clone(), owns),
            Pattern::SomePat(inner, _) => {
                if let IrType::Option(inner_ty) = ty {
                    let payload = fb.tmp();
                    fb.emit(format!(
                        "{} = extractvalue {} {}, 1",
                        payload,
                        ty.llvm_val_ty(),
                        val
                    ));
                    self.bind_pattern_llvm(fb, inner, &payload, inner_ty, owns);
                }
            }
            Pattern::OkPat(inner, _) => {
                if let IrType::Result(ok_ty, _) = ty {
                    let payload = fb.tmp();
                    fb.emit(format!(
                        "{} = extractvalue {} {}, 1",
                        payload,
                        ty.llvm_val_ty(),
                        val
                    ));
                    self.bind_pattern_llvm(fb, inner, &payload, ok_ty, owns);
                }
            }
            Pattern::ErrPat(inner, _) => {
                if let IrType::Result(_, err_ty) = ty {
                    let payload = fb.tmp();
                    fb.emit(format!(
                        "{} = extractvalue {} {}, 2",
                        payload,
                        ty.llvm_val_ty(),
                        val
                    ));
                    self.bind_pattern_llvm(fb, inner, &payload, err_ty, owns);
                }
            }
            Pattern::Variant {
                enum_name,
                variant,
                args,
                ..
            } => {
                let ekey = if let IrType::Enum(actual) = ty {
                    actual.clone()
                } else {
                    self.resolve_type_key(enum_name)
                };
                if let Some(vl) = self
                    .enum_layouts
                    .get(&ekey)
                    .and_then(|el| el.variants.get(variant))
                    .cloned()
                    && vl.has_payload()
                {
                    let elty = ty.llvm_val_ty();
                    let slot = fb.alloca("bind_enum", &elty);
                    fb.emit(format!("store {} {}, ptr {}", elty, val, slot));
                    let pay_ptr = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                        pay_ptr, elty, slot
                    ));
                    let tup_lty = vl.payload_llvm_ty();
                    for (i, (sub_pat, fty)) in args.iter().zip(vl.field_types.iter()).enumerate() {
                        let fp = fb.tmp();
                        let fv = fb.tmp();
                        fb.emit(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                            fp, tup_lty, pay_ptr, i
                        ));
                        fb.emit(format!("{} = load {}, ptr {}", fv, fty.llvm_val_ty(), fp));
                        self.bind_pattern_llvm(fb, sub_pat, &fv, fty, owns);
                    }
                }
            }
        }
    }

    pub(super) fn projection(&self, expr: &Expr) -> Option<crate::typed::Projection> {
        self.plan
            .get(&self.current_mod)?
            .projections
            .get(&expr.id())
            .copied()
    }

    // A projected borrow must keep its owner alive through index expressions,
    // method arguments and the call. Its pending obligation handles any early
    // exit. The caller releases the slot after a successful read.
    pub(super) fn projection_ptr(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        root: ExprId,
    ) -> Option<((String, IrType), (String, IrType))> {
        let mut owner = expr;
        while owner.id() != root {
            owner = match owner {
                Expr::Member { object, .. } | Expr::Index { object, .. } => object,
                _ => return None,
            };
        }
        let (value, ty) = self.emit_expr(fb, owner, None);
        let slot = fb.pin_temporary("owner", &value, &ty);
        let field = self.place_ptr(fb, expr, Some((root, &slot, &ty)))?;
        Some((field, (slot, ty)))
    }

    pub(super) fn emit_read_ptr(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        cleanup: &mut Option<(String, IrType)>,
    ) -> Option<(String, IrType)> {
        if let Some(projection) = self.projection(expr).filter(|p| p.borrow) {
            let (field, owner) = self.projection_ptr(fb, expr, projection.owner)?;
            *cleanup = Some(owner);
            Some(field)
        } else {
            self.emit_lvalue_ptr(fb, expr)
        }
    }

    pub(super) fn emit_lvalue_ptr(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
    ) -> Option<(String, IrType)> {
        self.place_ptr(fb, expr, None)
    }

    fn place_ptr(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        temporary: Option<(ExprId, &str, &IrType)>,
    ) -> Option<(String, IrType)> {
        if let Some((root, slot, ty)) = temporary
            && expr.id() == root
        {
            return Some((slot.into(), ty.clone()));
        }
        match expr {
            Expr::Ident(name, _) => {
                let slot = fb.lookup(name)?.clone();
                Some((slot.ptr, slot.ty))
            }
            Expr::Member { object, field, .. } => {
                let (base_ptr, base_ty) = self.place_ptr(fb, object, temporary)?;
                if let IrType::Struct(sname) = base_ty {
                    let layout = self.struct_layouts.get(&sname)?.clone();
                    let &fidx = layout.field_indices.get(field)?;
                    let fty = layout.field_types[fidx].1.clone();
                    let gep = fb.tmp();
                    fb.emit(format!(
                        "{} = getelementptr inbounds %type.{}, ptr {}, i32 0, i32 {}",
                        gep, sname, base_ptr, fidx
                    ));
                    Some((gep, fty))
                } else {
                    None
                }
            }
            Expr::Index { object, index, .. } => {
                let (list_ptr, list_ty) = self.place_ptr(fb, object, temporary)?;
                let IrType::List(elem_ty) = list_ty else {
                    return None;
                };
                let (idx_val, idx_ty) = self.emit_expr(fb, index, Some(&IrType::Int(IntKind::I64)));
                let idx64 = self.coerce_value(fb, idx_val, &idx_ty, &IrType::Int(IntKind::I64));
                let list_val = fb.tmp();
                fb.emit(format!("{} = load %MinstList, ptr {}", list_val, list_ptr));
                let data = fb.tmp();
                let len = fb.tmp();
                fb.emit(format!(
                    "{} = extractvalue %MinstList {}, 0",
                    data, list_val
                ));
                fb.emit(format!("{} = extractvalue %MinstList {}, 1", len, list_val));
                self.check_buffer(fb, &data, &len);
                self.emit_bounds_check(fb, &idx64, &len);
                let gep = fb.tmp();
                fb.emit(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i64 {}",
                    gep,
                    elem_ty.llvm_val_ty(),
                    data,
                    idx64
                ));
                Some((gep, *elem_ty))
            }
            _ => None,
        }
    }

    pub(super) fn emit_bounds_check(&mut self, fb: &mut FnBuilder, idx64: &str, len64: &str) {
        let neg = fb.tmp();
        let oob = fb.tmp();
        let bad = fb.tmp();
        fb.emit(format!("{} = icmp slt i64 {}, 0", neg, idx64));
        fb.emit(format!("{} = icmp sge i64 {}, {}", oob, idx64, len64));
        fb.emit(format!("{} = or i1 {}, {}", bad, neg, oob));
        let fail_lbl = fb.label("bounds.fail");
        let ok_lbl = fb.label("bounds.ok");
        fb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            bad, fail_lbl, ok_lbl
        ));
        fb.start_block(&fail_lbl);
        fb.emit(format!(
            "call void @__minst_bounds_fail(i64 {}, i64 {})",
            idx64, len64
        ));
        fb.emit("unreachable".to_string());
        fb.terminated = true;
        fb.start_block(&ok_lbl);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nested_patterns_short_circuit_on_tag_before_reading_payload() {
        let out = crate::compile_to_llvm_ir(
            "pat.ms",
            r#"enum V { Num(i64), Text(str) }
fn classify(v: V, o: str?) -> i32 {
    match o {
        some("hit") => return 1
        _ => {}
    }
    match v {
        V.Text("hi") => return 2
        V.Num(7) => return 3
        _ => return 0
    }
}
fn main() { let _ = classify(V.Num(7), none) }"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        let body = ir
            .split_once("define i32 @minst_fn_classify(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(body.contains("pat.some."));
        assert!(body.contains("pat.var."));
        assert!(body.contains("phi i1 [ false, %"));
    }
}
