//! Joined lml workers. The caller keeps all borrowed storage alive until the
//! range completes. Only the assigned worker writes each uninitialized slot.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::*;
use crate::diagnostic::Span;

impl LlvmCodegen<'_> {
    pub(super) fn emit_parallel_list(
        &mut self,
        fb: &mut FnBuilder,
        input: &Expr,
        callback: &Expr,
        expected: Option<&IrType>,
        span: Span,
    ) -> (String, IrType) {
        let mut cleanup = Vec::new();
        let Some(IrType::List(result)) = expected else {
            self.error("E304", span, "missing parallel output layout");
            return ("0".into(), IrType::Unit);
        };
        let (value, ty) = self.emit_read_value(fb, input, None, &mut cleanup);
        let len = fb.tmp();
        let source = match ty {
            IrType::List(elem) => {
                fb.emit(format!("{len} = extractvalue %MinstList {value}, 1"));
                Some((value, *elem))
            }
            IrType::Int(IntKind::Usize) => {
                // lml ranges have signed endpoints, even for zero-sized results.
                fb.emit(format!(
                    "{len} = call i64 @__minst_size_add(i64 {value}, i64 0)"
                ));
                None
            }
            _ => {
                self.error("E304", span, "missing parallel input layout");
                return ("0".into(), IrType::Unit);
            }
        };
        let empty = fb.tmp();
        let run = fb.label("pmap.run");
        let join = fb.label("pmap.join");
        let out = fb.alloca("pmap", "%MinstList");
        fb.emit(format!("store %MinstList zeroinitializer, ptr {out}"));
        fb.emit(format!("{empty} = icmp eq i64 {len}, 0"));
        fb.emit(format!("br i1 {empty}, label %{join}, label %{run}"));

        fb.start_block(&run);
        let layout = result.llvm_val_ty();
        let stride = self.emit_sizeof(fb, &layout);
        let bytes = fb.tmp();
        let buffer = fb.tmp();
        fb.emit(format!(
            "{bytes} = call i64 @__minst_size_mul(i64 {len}, i64 {stride})"
        ));
        fb.emit(format!("{buffer} = call ptr @__minst_alloc(i64 {bytes})"));

        // Aim for eight ranges per participant. lml clamps zero to one.
        self.ensure_decl(
            "lml_parallel_num_threads",
            "declare i32 @lml_parallel_num_threads() nounwind",
        );
        let threads = fb.tmp();
        let count = fb.tmp();
        let ranges = fb.tmp();
        let chunk = fb.tmp();
        fb.emit(format!("{threads} = call i32 @lml_parallel_num_threads()"));
        fb.emit(format!("{count} = zext i32 {threads} to i64"));
        fb.emit(format!("{ranges} = shl i64 {count}, 3"));
        fb.emit(format!("{chunk} = udiv i64 {len}, {ranges}"));

        let range = ["0", &len, &chunk];
        let store = |cg: &mut Self, worker: &mut FnBuilder, index: &str, dst: String, argument| {
            let (value, actual) =
                cg.eval_callable(worker, callback, vec![argument], Some(result), span);
            let value = cg.coerce_value(worker, value, &actual, result);
            let slot = worker.tmp();
            worker.emit(format!(
                "{slot} = getelementptr inbounds {layout}, ptr {dst}, i64 {index}"
            ));
            worker.store_value(result, &value, &slot);
        };
        if let Some((list, elem)) = source {
            let data = fb.tmp();
            fb.emit(format!("{data} = extractvalue %MinstList {list}, 0"));
            self.emit_parallel_range(
                fb,
                callback.id(),
                range,
                [&data, &buffer],
                |cg, worker, index, [src, dst]| {
                    let input_layout = elem.llvm_val_ty();
                    let ptr = worker.tmp();
                    let item = worker.tmp();
                    worker.emit(format!(
                        "{ptr} = getelementptr inbounds {input_layout}, ptr {src}, i64 {index}"
                    ));
                    worker.emit(format!("{item} = load {input_layout}, ptr {ptr}"));
                    store(cg, worker, index, dst, (item, elem));
                },
            );
        } else {
            self.emit_parallel_range(
                fb,
                callback.id(),
                range,
                [&buffer],
                |cg, worker, index, [dst]| {
                    store(
                        cg,
                        worker,
                        index,
                        dst,
                        (index.to_owned(), IrType::Int(IntKind::Usize)),
                    );
                },
            );
        }

        // Every index has one owner now. Publish the length only after join.
        let a = fb.tmp();
        let b = fb.tmp();
        let c = fb.tmp();
        fb.emit(format!(
            "{a} = insertvalue %MinstList zeroinitializer, ptr {buffer}, 0"
        ));
        fb.emit(format!("{b} = insertvalue %MinstList {a}, i64 {len}, 1"));
        fb.emit(format!("{c} = insertvalue %MinstList {b}, i64 {len}, 2"));
        fb.emit(format!("store %MinstList {c}, ptr {out}"));
        fb.emit(format!("br label %{join}"));
        fb.start_block(&join);
        self.release_read_args(fb, cleanup);
        let value = fb.tmp();
        fb.emit(format!("{value} = load %MinstList, ptr {out}"));
        (value, IrType::List(result.clone()))
    }

    pub(super) fn emit_parallel_for(
        &mut self,
        fb: &mut FnBuilder,
        args: &[CallArg],
        span: Span,
    ) -> (String, IrType) {
        let (sv, st) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I64)));
        let (ev, et) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I64)));
        let (cv, ct) = self.emit_expr(fb, &args[2].expr, Some(&IrType::Int(IntKind::I64)));
        let start64 = self.coerce_value(fb, sv, &st, &IrType::Int(IntKind::I64));
        let end64 = self.coerce_value(fb, ev, &et, &IrType::Int(IntKind::I64));
        let chunk64 = self.coerce_value(fb, cv, &ct, &IrType::Int(IntKind::I64));

        let callback = &args[3].expr;
        self.emit_parallel_range(
            fb,
            callback.id(),
            [&start64, &end64, &chunk64],
            [],
            |cg, worker, index, []| {
                let mut params = vec![(index.to_owned(), IrType::Int(IntKind::I64))];
                if matches!(callback, Expr::Lambda { params, .. } if params.len() == 2) {
                    params.push(("%p_tid".to_owned(), IrType::Int(IntKind::I32)));
                }
                let (value, ty) = cg.eval_callable(worker, callback, params, None, span);
                cg.emit_drop_val(worker, value, &ty);
            },
        );
        ("0".into(), IrType::Unit)
    }

    fn emit_parallel_range<const N: usize>(
        &mut self,
        fb: &mut FnBuilder,
        callback: ExprId,
        [start, end, chunk]: [&str; 3],
        buffers: [&str; N],
        emit_item: impl FnOnce(&mut Self, &mut FnBuilder, &str, [String; N]),
    ) {
        self.ensure_decl(
            "lml_parallel_for",
            "declare void @lml_parallel_for(i64, i64, i64, ptr, ptr) nounwind",
        );
        let (mut wfb, ctx, pointers) = self.begin_worker(fb, callback, buffers);
        let worker_sym = format!("__minst_pfor_{}", self.parallel_counter);
        self.parallel_counter += 1;

        let idx_slot = wfb.alloca("pf_i", "i64");
        wfb.emit(format!("store i64 %p_start, ptr {}", idx_slot));
        let cond_lbl = wfb.label("pf.cond");
        let body_lbl = wfb.label("pf.body");
        let step_lbl = wfb.label("pf.step");
        let done_lbl = wfb.label("pf.done");
        wfb.emit(format!("br label %{}", cond_lbl));

        wfb.start_block(&cond_lbl);
        let cur_i = wfb.tmp();
        let more = wfb.tmp();
        wfb.emit(format!("{} = load i64, ptr {}", cur_i, idx_slot));
        wfb.emit(format!("{} = icmp slt i64 {}, %p_end", more, cur_i));
        wfb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            more, body_lbl, done_lbl
        ));

        wfb.start_block(&body_lbl);
        emit_item(self, &mut wfb, &cur_i, pointers);
        wfb.emit(format!("br label %{}", step_lbl));

        wfb.start_block(&step_lbl);
        let next_i = wfb.tmp();
        wfb.emit(format!("{} = add i64 {}, 1", next_i, cur_i));
        wfb.emit(format!("store i64 {}, ptr {}", next_i, idx_slot));
        wfb.emit(format!("br label %{}", cond_lbl));

        wfb.start_block(&done_lbl);
        self.finish_worker(wfb, &worker_sym, "i64 %p_start, i64 %p_end");
        fb.emit(format!(
            "call void @lml_parallel_for(i64 {start}, i64 {end}, i64 {chunk}, ptr @{worker_sym}, ptr {ctx})"
        ));
    }

    pub(super) fn emit_parallel_for_2d(
        &mut self,
        fb: &mut FnBuilder,
        args: &[CallArg],
        span: Span,
    ) -> (String, IrType) {
        self.ensure_decl(
            "lml_parallel_for_2d",
            "declare void @lml_parallel_for_2d(i32, i32, i32, i32, ptr, ptr) nounwind",
        );
        let (x0v, x0t) = self.emit_expr(fb, &args[0].expr, Some(&IrType::Int(IntKind::I32)));
        let (y0v, y0t) = self.emit_expr(fb, &args[1].expr, Some(&IrType::Int(IntKind::I32)));
        let (x1v, x1t) = self.emit_expr(fb, &args[2].expr, Some(&IrType::Int(IntKind::I32)));
        let (y1v, y1t) = self.emit_expr(fb, &args[3].expr, Some(&IrType::Int(IntKind::I32)));
        let x0 = self.coerce_value(fb, x0v, &x0t, &IrType::Int(IntKind::I32));
        let y0 = self.coerce_value(fb, y0v, &y0t, &IrType::Int(IntKind::I32));
        let x1 = self.coerce_value(fb, x1v, &x1t, &IrType::Int(IntKind::I32));
        let y1 = self.coerce_value(fb, y1v, &y1t, &IrType::Int(IntKind::I32));

        let (mut wfb, ctx_ptr, []) = self.begin_worker(fb, args[4].expr.id(), []);
        let worker_sym = format!("__minst_pfor2d_{}", self.parallel_counter);
        self.parallel_counter += 1;

        let y_slot = wfb.alloca("pf_y", "i32");
        let x_slot = wfb.alloca("pf_x", "i32");
        wfb.emit(format!("store i32 %by0, ptr {}", y_slot));
        let y_cond = wfb.label("pf2.ycond");
        let y_body = wfb.label("pf2.ybody");
        let x_cond = wfb.label("pf2.xcond");
        let x_body = wfb.label("pf2.xbody");
        let x_step = wfb.label("pf2.xstep");
        let y_step = wfb.label("pf2.ystep");
        let done_lbl = wfb.label("pf2.done");
        wfb.emit(format!("br label %{}", y_cond));

        wfb.start_block(&y_cond);
        let cy = wfb.tmp();
        let ymore = wfb.tmp();
        wfb.emit(format!("{} = load i32, ptr {}", cy, y_slot));
        wfb.emit(format!("{} = icmp slt i32 {}, %by1", ymore, cy));
        wfb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            ymore, y_body, done_lbl
        ));

        wfb.start_block(&y_body);
        wfb.emit(format!("store i32 %bx0, ptr {}", x_slot));
        wfb.emit(format!("br label %{}", x_cond));

        wfb.start_block(&x_cond);
        let cx = wfb.tmp();
        let xmore = wfb.tmp();
        wfb.emit(format!("{} = load i32, ptr {}", cx, x_slot));
        wfb.emit(format!("{} = icmp slt i32 {}, %bx1", xmore, cx));
        wfb.emit(format!(
            "br i1 {}, label %{}, label %{}",
            xmore, x_body, y_step
        ));

        wfb.start_block(&x_body);
        let cb_args = match &args[4].expr {
            Expr::Lambda { params, .. } if params.len() == 3 => vec![
                (cx.clone(), IrType::Int(IntKind::I32)),
                (cy.clone(), IrType::Int(IntKind::I32)),
                ("%p_tid".to_string(), IrType::Int(IntKind::I32)),
            ],
            _ => vec![
                (cx.clone(), IrType::Int(IntKind::I32)),
                (cy.clone(), IrType::Int(IntKind::I32)),
            ],
        };
        let (res_v, res_ty) = self.eval_callable(&mut wfb, &args[4].expr, cb_args, None, span);
        self.emit_drop_val(&mut wfb, res_v, &res_ty);
        wfb.emit(format!("br label %{}", x_step));

        wfb.start_block(&x_step);
        let nx = wfb.tmp();
        wfb.emit(format!("{} = add i32 {}, 1", nx, cx));
        wfb.emit(format!("store i32 {}, ptr {}", nx, x_slot));
        wfb.emit(format!("br label %{}", x_cond));

        wfb.start_block(&y_step);
        let ny = wfb.tmp();
        wfb.emit(format!("{} = add i32 {}, 1", ny, cy));
        wfb.emit(format!("store i32 {}, ptr {}", ny, y_slot));
        wfb.emit(format!("br label %{}", y_cond));

        wfb.start_block(&done_lbl);
        self.finish_worker(wfb, &worker_sym, "i32 %bx0, i32 %by0, i32 %bx1, i32 %by1");
        fb.emit(format!(
            "call void @lml_parallel_for_2d(i32 {}, i32 {}, i32 {}, i32 {}, ptr @{}, ptr {})",
            x0, y0, x1, y1, worker_sym, ctx_ptr
        ));
        ("0".to_string(), IrType::Unit)
    }

    // Pack only the bindings selected by the checker and the explicit map
    // buffers. All pointers are unpacked once per range, outside its loop.
    fn begin_worker<const N: usize>(
        &self,
        fb: &mut FnBuilder,
        callback: ExprId,
        buffers: [&str; N],
    ) -> (FnBuilder, String, [String; N]) {
        let mut wfb = FnBuilder::new(IrType::Unit);
        wfb.subst = fb.subst.clone();
        wfb.push_scope();
        let mut names: Vec<_> = self.plan[&self.current_mod]
            .worker_captures
            .get(&callback)
            .into_iter()
            .flatten()
            .collect();
        names.sort_unstable();
        let count = names.len() + N;
        let layout = format!("[{count} x ptr]");
        let context = if count == 0 {
            "null".to_owned()
        } else {
            fb.alloca("pf_ctx", &layout)
        };
        let transfer = |fb: &mut FnBuilder, worker: &mut FnBuilder, index: usize, value: &str| {
            let field = fb.tmp();
            fb.emit(format!(
                "{field} = getelementptr inbounds {layout}, ptr {context}, i32 0, i32 {index}"
            ));
            fb.emit(format!("store ptr {value}, ptr {field}"));
            let source = worker.tmp();
            let ptr = worker.tmp();
            worker.emit(format!(
                "{source} = getelementptr inbounds {layout}, ptr %p_ctx, i32 0, i32 {index}"
            ));
            worker.emit(format!("{ptr} = load ptr, ptr {source}"));
            ptr
        };
        let pointers = std::array::from_fn(|i| transfer(fb, &mut wfb, i, buffers[i]));
        for (i, name) in names.into_iter().enumerate() {
            let slot = fb.lookup(name).expect("checked worker capture").clone();
            let ptr = transfer(fb, &mut wfb, N + i, &slot.ptr);
            wfb.define(
                name.clone(),
                VarSlot {
                    ptr,
                    ty: slot.ty,
                    owned: false,
                    drop_flag: None,
                },
            );
        }
        (wfb, context, pointers)
    }

    fn finish_worker(&mut self, mut wfb: FnBuilder, symbol: &str, params: &str) {
        self.emit_drop_top_scope(&mut wfb);
        wfb.pop_scope();
        wfb.emit("ret void".to_string());
        self.finish_function(
            format!("define internal void @{symbol}({params}, i32 %p_tid, ptr %p_ctx) nounwind"),
            &wfb,
        );
    }
}
