//! Minst external declarations and compiler-supplied LLVM units share a
//! single symbol namespace. Record the defining module for diagnostics.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::*;
use crate::diagnostic::{Diagnostic, Span};
use crate::module::LoadedProgram;
use std::collections::HashMap;

pub(super) enum ExternalInputs<'a> {
    Expressions(&'a [CallArg]),
    Callback(Vec<(String, IrType)>),
}

// A source declaration constrains the ABI even if it never needs an IR
// declaration. A declaration in bundled IR takes precedence over both.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DeclarationUse {
    Unused,
    Required,
    Embedded,
}

pub(super) struct Declaration {
    pub(super) line: String,
    usage: DeclarationUse,
    source: Option<(String, Span, Vec<ParamMode>)>,
}

impl Declaration {
    pub(super) fn needs_emission(&self) -> bool {
        self.usage == DeclarationUse::Required
    }
}

struct ExternalSignature<'a> {
    param_tys: Vec<IrType>,
    ret_ty: IrType,
    layouts: Vec<String>,
    result_layout: String,
    symbol: Option<&'a str>,
}

impl LlvmCodegen<'_> {
    pub(super) fn register_external_declarations(&mut self, loaded: &LoadedProgram) {
        // Visit imports before the entry module so a local conflict points to
        // the local declaration, regardless of the order of call sites.
        for module in loaded.modules.iter().skip(1).chain(loaded.modules.first()) {
            if module.id == "std.native" {
                continue;
            }
            for item in &module.program.items {
                if let Item::ExternFn(ef) = item
                    && !matches!(ef.target, ExternalTarget::Indirect)
                {
                    self.external_signature(&module.id, ef, DeclarationUse::Unused);
                }
            }
        }
    }

    pub(super) fn ensure_decl(&mut self, symbol: &str, line: &str) {
        self.register_declaration(symbol, line, None, DeclarationUse::Required);
    }

    // Only read the single-line declarations of our bundled IR fragments.
    // Definitions stay in the fragment, with the original attributes.
    pub(super) fn register_embedded(&mut self, ir: &str) {
        for line in ir.lines().filter(|line| line.starts_with("declare ")) {
            if let Some((_, signature)) = line.split_once('@')
                && let Some((name, _)) = signature.split_once('(')
            {
                self.register_declaration(name, line, None, DeclarationUse::Embedded);
            }
        }
    }

    fn register_declaration(
        &mut self,
        name: &str,
        line: &str,
        source: Option<(&str, &ExternFnDecl)>,
        usage: DeclarationUse,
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
                prev.usage = prev.usage.max(usage);
                return;
            }
            source.as_ref().or(prev.source.as_ref())
        } else {
            self.declarations.insert(
                name.into(),
                Declaration {
                    line: line.into(),
                    usage,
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

    fn external_layout(&self, ty: &IrType, abi: ExternalAbi) -> String {
        match abi {
            ExternalAbi::Value => ty.llvm_ret_ty(),
            ExternalAbi::Pointer => "ptr".into(),
            ExternalAbi::Vector => {
                let IrType::Struct(key) = ty else {
                    unreachable!("checked vector")
                };
                let fields = &self.struct_layouts[key].field_types;
                format!("<{} x {}>", fields.len(), fields[0].1.llvm_val_ty())
            }
        }
    }

    // Vector parameters are ordinary homogeneous Minst records at every
    // source-level call site. Repack lanes without a host-dependent ABI cast.
    fn convert_external(
        &self,
        fb: &mut FnBuilder,
        value: &str,
        ty: &IrType,
        abi: ExternalAbi,
        outbound: bool,
    ) -> String {
        match abi {
            ExternalAbi::Value => value.to_owned(),
            ExternalAbi::Pointer => {
                let result = fb.tmp();
                if outbound {
                    fb.emit(format!("{result} = inttoptr i64 {value} to ptr"));
                } else {
                    fb.emit(format!("{result} = ptrtoint ptr {value} to i64"));
                }
                result
            }
            ExternalAbi::Vector => {
                let IrType::Struct(key) = ty else {
                    unreachable!("checked vector")
                };
                let fields = &self.struct_layouts[key].field_types;
                let lane = fields[0].1.llvm_val_ty();
                let record = ty.llvm_val_ty();
                let vector = self.external_layout(ty, abi);
                let mut result = String::from("poison");
                for i in 0..fields.len() {
                    let scalar = fb.tmp();
                    let next = fb.tmp();
                    if outbound {
                        fb.emit(format!("{scalar} = extractvalue {record} {value}, {i}"));
                        fb.emit(format!(
                            "{next} = insertelement {vector} {result}, {lane} {scalar}, i32 {i}"
                        ));
                    } else {
                        fb.emit(format!(
                            "{scalar} = extractelement {vector} {value}, i32 {i}"
                        ));
                        fb.emit(format!(
                            "{next} = insertvalue {record} {result}, {lane} {scalar}, {i}"
                        ));
                    }
                    result = next;
                }
                result
            }
        }
    }

    fn external_signature<'a>(
        &mut self,
        module: &str,
        ef: &'a ExternFnDecl,
        usage: DeclarationUse,
    ) -> ExternalSignature<'a> {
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

        if usage == DeclarationUse::Required {
            self.check_external_layout(&param_tys, &ret_ty, ef.span);
        }
        let layouts: Vec<_> = ef
            .params
            .iter()
            .zip(&param_tys)
            .zip(&ef.param_abi)
            .map(|((p, ty), abi)| {
                if p.mode == ParamMode::Mut {
                    "ptr".to_string()
                } else if *abi == ExternalAbi::Value {
                    ty.llvm_val_ty()
                } else {
                    self.external_layout(ty, *abi)
                }
            })
            .collect();
        let result_layout = self.external_layout(&ret_ty, ef.result_abi);
        let symbol = match &ef.target {
            ExternalTarget::Direct => Some(ef.name.as_str()),
            ExternalTarget::Symbol(name) => Some(name.as_str()),
            ExternalTarget::Indirect => None,
        };
        if let Some(name) = symbol
            && module != "std.native"
            && !self.emitted_helpers.contains(name)
        {
            let decl_line = format!(
                "declare {result_layout} @{name}({}) nounwind",
                layouts.join(", ")
            );
            self.register_declaration(name, &decl_line, Some((module, ef)), usage);
        }

        ExternalSignature {
            param_tys,
            ret_ty,
            layouts,
            result_layout,
            symbol,
        }
    }

    /// A native callback can cross an ABI that expects a pointer for its
    /// context. Preserve the source function's normal integer ABI internally.
    pub(super) fn callback_address(&mut self, module: &str, name: &str) -> String {
        let key = (module.to_owned(), name.to_owned());
        if let Some(ef) = self.mod_extern_decls.get(&key).cloned() {
            let signature = self.external_signature(module, &ef, DeclarationUse::Required);
            return format!("@{}", signature.symbol.expect("checked direct symbol"));
        }
        let function = mangle_fn_name(module, name);
        let decl = &self.mod_fn_decls[&key];
        let (params, ret, span) = (decl.params.clone(), decl.ret_ty.clone(), decl.span);
        let empty = HashMap::new();
        let params = params
            .iter()
            .map(|p| self.resolve_type_in_mod(module, &p.ty, &empty))
            .collect::<Vec<_>>();
        let ret = ret
            .as_ref()
            .map(|ty| self.resolve_type_in_mod(module, ty, &empty))
            .unwrap_or(IrType::Unit);
        self.check_external_layout(&params, &ret, span);
        let pointer = IrType::Int(IntKind::Usize);
        if ret != pointer && params.iter().all(|ty| ty != &pointer && ty.is_copy()) {
            return format!("@{function}");
        }
        let adapter = format!("__minst_callback.{function}");
        if self.emitted_helpers.insert(adapter.clone()) {
            let mut fb = FnBuilder::new(ret.clone());
            let mut signature = Vec::new();
            let mut actual = Vec::new();
            for (i, ty) in params.iter().enumerate() {
                let arg = format!("%a{i}");
                if ty == &pointer {
                    signature.push(format!("ptr {arg}"));
                    let int = self.convert_external(&mut fb, &arg, ty, ExternalAbi::Pointer, false);
                    actual.push(format!("i64 {int}"));
                } else if !ty.is_copy() {
                    // A native record crosses the boundary by value. A
                    // read-only Minst parameter borrows it for this call.
                    let layout = ty.llvm_val_ty();
                    signature.push(format!("{layout} {arg}"));
                    let slot = fb.alloca("callback", &layout);
                    fb.store_value(ty, &arg, &slot);
                    actual.push(format!("ptr {slot}"));
                } else {
                    let param = format!("{} {arg}", ty.llvm_val_ty());
                    signature.push(param.clone());
                    actual.push(param);
                }
            }
            let call = format!(
                "call {} @{function}({})",
                ret.llvm_ret_ty(),
                actual.join(", ")
            );
            let layout = if ret == IrType::Unit {
                fb.emit(call);
                fb.emit("ret void".into());
                "void".to_string()
            } else {
                let v = fb.tmp();
                fb.emit(format!("{v} = {call}"));
                if ret == pointer {
                    let ptr = self.convert_external(&mut fb, &v, &ret, ExternalAbi::Pointer, true);
                    fb.emit(format!("ret ptr {ptr}"));
                    "ptr".to_string()
                } else {
                    fb.emit(format!("ret {} {v}", ret.llvm_ret_ty()));
                    ret.llvm_ret_ty()
                }
            };
            self.finish_function(
                format!(
                    "define internal {layout} @{adapter}({}) nounwind",
                    signature.join(", ")
                ),
                &fb,
            );
        }
        format!("@{adapter}")
    }

    pub(super) fn emit_extern_call(
        &mut self,
        fb: &mut FnBuilder,
        module: &str,
        ef: &ExternFnDecl,
        inputs: ExternalInputs<'_>,
    ) -> (String, IrType) {
        if module == "std.native"
            && let ExternalInputs::Expressions(args) = &inputs
            && let Some(arg) = args.first()
            && let Some(address) = self
                .plan
                .get(&self.current_mod)
                .and_then(|m| m.native_addresses.get(&arg.expr.id()))
                .cloned()
        {
            return self.native_address(fb, arg.expr.id(), arg.span, address);
        }
        let ExternalSignature {
            param_tys,
            ret_ty,
            layouts,
            result_layout,
            symbol,
        } = self.external_signature(module, ef, DeclarationUse::Required);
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

        if module == "std.native" {
            let v = self.native_operation(fb, ef, &values, &layouts, &ret_ty);
            self.release_read_args(fb, cleanup);
            return (v, ret_ty);
        }

        for (i, value) in values.iter_mut().enumerate() {
            if ef.param_abi[i] != ExternalAbi::Value {
                *value = self.convert_external(fb, value, &param_tys[i], ef.param_abi[i], true);
            }
        }
        let (callee, offset) = match symbol {
            Some(name) => (format!("@{name}"), 0),
            None => (values[0].clone(), 1),
        };
        let args = layouts
            .iter()
            .zip(values)
            .skip(offset)
            .map(|(layout, value)| format!("{layout} {value}"))
            .collect::<Vec<_>>()
            .join(", ");
        let call = format!("call {result_layout} {callee}({args})");
        let result = if ret_ty == IrType::Unit {
            fb.emit(call);
            "0".to_string()
        } else {
            let result = fb.tmp();
            fb.emit(format!("{result} = {call}"));
            if ef.result_abi == ExternalAbi::Value {
                result
            } else {
                self.convert_external(fb, &result, &ret_ty, ef.result_abi, false)
            }
        };
        self.release_read_args(fb, cleanup);
        (result, ret_ty)
    }
}
