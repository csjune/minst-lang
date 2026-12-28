//! Minst external declarations and compiler-supplied LLVM units share a
//! single symbol namespace. Record the defining module for diagnostics.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::*;
use crate::diagnostic::{Diagnostic, Span};
use std::collections::HashMap;

pub(super) enum ExternalInputs<'a> {
    Expressions(&'a [CallArg]),
    Callback(Vec<(String, IrType)>),
}

pub(super) struct Declaration {
    pub(super) line: String,
    pub(super) embedded: bool,
    source: Option<(String, Span, Vec<ParamMode>)>,
}

impl LlvmCodegen<'_> {
    pub(super) fn ensure_decl(&mut self, symbol: &str, line: &str) {
        self.register_declaration(symbol, line, None, false);
    }

    // Only read the single-line declarations of our bundled IR fragments.
    // Definitions stay in the fragment, with the original attributes.
    pub(super) fn register_embedded(&mut self, ir: &str) {
        for line in ir.lines().filter(|line| line.starts_with("declare ")) {
            if let Some((_, signature)) = line.split_once('@')
                && let Some((name, _)) = signature.split_once('(')
            {
                self.register_declaration(name, line, None, true);
            }
        }
    }

    fn register_declaration(
        &mut self,
        name: &str,
        line: &str,
        source: Option<(&str, &ExternFnDecl)>,
        embedded: bool,
    ) {
        let source = source.map(|(module, ef)| {
            (
                module.to_string(),
                ef.span,
                ef.params.iter().map(|p| p.mode).collect::<Vec<_>>(),
            )
        });
        let collides = name.strip_prefix("minst_fn_").is_some_and(|n| {
            self.mod_fn_decls
                .contains_key(&(String::new(), n.to_owned()))
        });
        let site = if collides {
            source.as_ref()
        } else if let Some(prev) = self.declarations.get_mut(name) {
            let different_modes =
                matches!((&prev.source, &source), (Some((_, _, a)), Some((_, _, b))) if a != b);
            if prev.line.trim_end_matches(" nounwind") == line.trim_end_matches(" nounwind")
                && !different_modes
            {
                if prev.source.is_none() {
                    prev.source = source;
                }
                prev.embedded |= embedded;
                return;
            }
            source.as_ref().or(prev.source.as_ref())
        } else {
            self.declarations.insert(
                name.into(),
                Declaration {
                    line: line.into(),
                    embedded,
                    source,
                },
            );
            return;
        };
        let (file, span) = site
            .map(|(module, span, _)| {
                (
                    self.module_files
                        .get(module)
                        .map_or(self.file, String::as_str),
                    *span,
                )
            })
            .unwrap_or((self.file, Span::new(1, 1, 0, 1)));
        self.diagnostics.push(Diagnostic::error(
            "E304",
            file,
            span,
            format!("conflicting declaration for LLVM symbol `{name}`"),
        ));
    }

    pub(super) fn emit_extern_call(
        &mut self,
        fb: &mut FnBuilder,
        module: &str,
        ef: &ExternFnDecl,
        inputs: ExternalInputs<'_>,
    ) -> (String, IrType) {
        let empty = HashMap::new();
        let param_tys: Vec<_> = ef
            .params
            .iter()
            .map(|p| self.resolve_type_in_mod(module, &p.ty, &empty))
            .collect();
        let ret_ty = ef
            .ret_ty
            .as_ref()
            .map(|t| self.resolve_type_in_mod(module, t, &empty))
            .unwrap_or(IrType::Unit);

        self.check_external_layout(&param_tys, &ret_ty, ef.span);
        let layouts: Vec<_> = ef
            .params
            .iter()
            .zip(&param_tys)
            .map(|(p, ty)| {
                if p.mode == ParamMode::Mut {
                    "ptr".to_string()
                } else {
                    ty.llvm_val_ty()
                }
            })
            .collect();
        let decl_line = format!(
            "declare {} @{}({}) nounwind",
            ret_ty.llvm_ret_ty(),
            ef.name,
            layouts.join(", ")
        );
        if !self.emitted_helpers.contains(&ef.name) {
            self.register_declaration(&ef.name, &decl_line, Some((module, ef)), false);
        }

        let mut cleanup = Vec::new();
        let mut values = Vec::with_capacity(param_tys.len());
        match inputs {
            ExternalInputs::Callback(bound) => {
                // Callback operands are already borrowed by the enclosing operation.
                for ((value, ty), target) in bound.into_iter().zip(&param_tys) {
                    values.push(self.coerce_value(fb, value, &ty, target));
                }
            }
            ExternalInputs::Expressions(args) => {
                let mut transfers = Vec::new();
                for (i, ((arg, param), target)) in
                    args.iter().zip(&ef.params).zip(&param_tys).enumerate()
                {
                    let expr = &arg.expr;
                    let (value, ty) = match param.mode {
                        ParamMode::Mut => {
                            let Some((ptr, _)) = self.emit_lvalue_ptr(fb, expr) else {
                                self.error("E304", arg.span, "mutable argument requires a place");
                                return ("0".into(), IrType::Unit);
                            };
                            values.push(ptr);
                            continue;
                        }
                        ParamMode::ReadOnly => {
                            self.emit_read_value(fb, expr, Some(target), &mut cleanup)
                        }
                        ParamMode::Take => {
                            let (value, ty) = self.emit_expr(fb, expr, Some(target));
                            if self.needs_drop(target) {
                                if fb.is_place(expr) {
                                    transfers.push((i, expr, ty.clone()));
                                } else if i + 1 < args.len() {
                                    self.protect_pending(fb, &value, &ty);
                                }
                            }
                            (value, ty)
                        }
                    };
                    values.push(self.coerce_value(fb, value, &ty, target));
                }
                // Later arguments may propagate an error. Commit named moves only
                // after every operand has completed, just as for a source call.
                for (i, expr, ty) in transfers {
                    let value = std::mem::take(&mut values[i]);
                    values[i] = self.transfer_value(fb, expr, value, &ty, &param_tys[i]);
                }
            }
        }

        let args = layouts
            .iter()
            .zip(values)
            .map(|(layout, value)| format!("{layout} {value}"))
            .collect::<Vec<_>>()
            .join(", ");
        let call = format!("call {} @{}({args})", ret_ty.llvm_ret_ty(), ef.name);
        let result = if ret_ty == IrType::Unit {
            fb.emit(call);
            "0".to_string()
        } else {
            let result = fb.tmp();
            fb.emit(format!("{result} = {call}"));
            result
        };
        self.release_read_args(fb, cleanup);
        (result, ret_ty)
    }
}
