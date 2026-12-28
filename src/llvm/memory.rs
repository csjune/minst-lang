//! Optional instrumentation of owned values. Never add headers to buffers:
//! adapters and lml still see their original base pointers. Only custom Drop
//! records need a private identity field that follows each move of the value.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::Expr;
use crate::diagnostic::Span;

impl LlvmCodegen<'_> {
    pub(crate) fn with_memory_check(mut self, enabled: bool) -> Self {
        self.memory_check = enabled;
        if enabled {
            self.register_embedded(include_str!("memory.ll"));
        }
        self
    }

    // Both Result-main and the per-test dispatcher use the same outer wrapper.
    // An emitted library without an entry point must remain a valid IR module.
    pub(super) fn entry_symbol(&mut self) -> &'static str {
        if !self.memory_check && !self.test_stats {
            return "minst_main";
        }
        let mut wrapper = String::from(
            "define dso_local i32 @minst_main() nounwind {\nentry:\n  %code = call i32 @mc.program()\n",
        );
        if self.memory_check {
            wrapper.push_str("  call void @mc.finish()\n");
        }
        if self.test_stats {
            wrapper.push_str("  call void @test.report()\n");
        }
        wrapper.push_str("  ret i32 %code\n}\n");
        self.functions_ir.push(wrapper);
        "mc.program"
    }

    pub(super) fn memory_site(&mut self, fb: &mut FnBuilder, span: Span) {
        if !self.memory_check || fb.terminated {
            return;
        }
        let file = self
            .module_files
            .get(&self.current_mod)
            .map_or(self.file, String::as_str);
        let (site, _) = self.intern_string(&format!("{file}:{}:{}", span.line, span.col));
        fb.emit(format!("call void @mc.site(ptr {site})"));
    }

    // Atomic addresses (unlike empty buffers) must always be non-null.
    pub(super) fn check_atomic(&self, fb: &mut FnBuilder, ptr: &str) {
        if self.memory_check {
            fb.emit(format!(
                "call i64 @mc.check(ptr {ptr}, ptr @mc.msg.read, i1 false, i1 false)"
            ));
        }
    }

    pub(super) fn check_buffer(&self, fb: &mut FnBuilder, ptr: &str, len: &str) {
        if self.memory_check {
            fb.emit(format!(
                "call void @mc.access(ptr {ptr}, ptr @mc.msg.read, i64 {len})"
            ));
        }
    }

    pub(super) fn check_value(&self, fb: &mut FnBuilder, val: &str, ty: &IrType, moving: bool) {
        if !self.memory_check {
            return;
        }
        let fields: &[usize] = match ty {
            IrType::Map(..) => &[0, 4],
            IrType::List(_) | IrType::Str => &[0],
            IrType::Struct(name) if moving && self.has_custom_drop_struct(name) => {
                let index = self.token_index(name);
                let token = fb.tmp();
                fb.emit(format!(
                    "{token} = extractvalue %type.{name} {val}, {index}"
                ));
                fb.emit(format!(
                    "call i64 @mc.check(ptr {token}, ptr @mc.msg.move, i1 true, i1 false)"
                ));
                return;
            }
            _ => return,
        };
        let error = if moving { "move" } else { "read" };
        for index in fields {
            let mut key = fb.tmp();
            fb.emit(format!(
                "{key} = extractvalue {} {val}, {index}",
                ty.llvm_val_ty()
            ));
            if *ty == IrType::Str {
                // Literal strings have a non-null data pointer but no allocation.
                let cap = fb.tmp();
                let owned = fb.tmp();
                let heap = fb.tmp();
                fb.emit(format!("{cap} = extractvalue %MinstStr {val}, 2"));
                fb.emit(format!("{owned} = icmp sgt i64 {cap}, 0"));
                fb.emit(format!("{heap} = select i1 {owned}, ptr {key}, ptr null"));
                key = heap;
            }
            let length = if matches!(ty, IrType::List(_)) && !moving {
                let len = fb.tmp();
                fb.emit(format!("{len} = extractvalue %MinstList {val}, 1"));
                len
            } else {
                "-1".to_owned()
            };
            fb.emit(format!(
                "call void @mc.access(ptr {key}, ptr @mc.msg.{error}, i64 {length})"
            ));
        }
    }

    pub(super) fn transfer_flag(&self, fb: &mut FnBuilder, flag: &str, value: &str, ty: &IrType) {
        if self.memory_check {
            self.check_value(fb, value, ty, true);
            fb.emit(format!("call void @mc.move(ptr {flag})"));
        } else {
            fb.emit(format!("store i1 false, ptr {flag}"));
        }
    }

    fn token_index(&self, name: &str) -> usize {
        // Empty structs have an i8 placeholder even in a normal build.
        self.struct_layouts[name].field_types.len().max(1)
    }

    pub(super) fn check_expression(
        &mut self,
        fb: &mut FnBuilder,
        expr: &Expr,
        val: &mut String,
        ty: &IrType,
    ) {
        if !self.memory_check || fb.terminated {
            return;
        }
        if matches!(
            expr,
            Expr::Call { .. } | Expr::List(..) | Expr::StructLit { .. }
        ) || matches!(ty, IrType::Str | IrType::List(_) | IrType::Map(..))
        {
            self.memory_site(fb, expr.span());
        }
        if let Expr::StructLit { base: None, .. } = expr
            && let IrType::Struct(name) = ty
            && self.has_custom_drop_struct(name)
        {
            let index = self.token_index(name);
            let (label, _) = self.intern_string(name);
            let token = fb.tmp();
            let tagged = fb.tmp();
            fb.emit(format!(
                "{token} = call ptr @mc.register(ptr null, i64 0, ptr {label})"
            ));
            fb.emit(format!(
                "{tagged} = insertvalue %type.{name} {val}, ptr {token}, {index}"
            ));
            *val = tagged;
        }
        self.check_value(fb, val, ty, false);
    }

    pub(super) fn check_destructor(&self, fb: &mut FnBuilder, owner: &str) {
        if !self.memory_check || !self.has_custom_drop_struct(owner) {
            return;
        }
        let index = self.token_index(owner);
        let addr = fb.tmp();
        let token = fb.tmp();
        fb.emit(format!(
            "{addr} = getelementptr %type.{owner}, ptr %arg_self, i32 0, i32 {index}"
        ));
        fb.emit(format!("{token} = load ptr, ptr {addr}"));
        fb.emit(format!(
            "call i64 @mc.check(ptr {token}, ptr @mc.msg.drop, i1 true, i1 true)"
        ));
    }

    pub(super) fn check_external_layout(&mut self, params: &[IrType], ret: &IrType, span: Span) {
        if self.memory_check && params.iter().chain([ret]).any(|t| self.has_custom_drop(t)) {
            self.error(
                "E304",
                span,
                "--memory-check cannot expose a Drop token through an external ABI",
            );
        }
    }

    /// Preserve the uninstrumented layout for `size_of<T>()`. Name each
    /// shadow aggregate once: inlining a shared field graph can be exponential.
    pub(super) fn source_layout(&mut self, ty: &IrType) -> String {
        if !self.memory_check || !self.has_custom_drop(ty) {
            return ty.llvm_val_ty();
        }
        match ty {
            IrType::Struct(_) | IrType::Enum(_) => {
                let key = format!("%mc.layout.{}", ty.mangle());
                if !self.source_layouts.insert(key.clone()) {
                    return key;
                }
                let mut fields = Vec::new();
                if let IrType::Struct(name) = ty {
                    let layout = self.struct_layouts[name].clone();
                    for (_, field) in layout.field_types {
                        fields.push(self.source_layout(&field));
                    }
                    if fields.is_empty() {
                        fields.push("i8".to_owned());
                    }
                } else if let IrType::Enum(name) = ty {
                    let layout = self.enum_layouts[name].clone();
                    fields.push("i32".to_owned());
                    for variant in layout.variant_order {
                        let types = &layout.variants[&variant].field_types;
                        if !types.is_empty() {
                            let parts: Vec<_> =
                                types.iter().map(|t| self.source_layout(t)).collect();
                            fields.push(format!("{{ {} }}", parts.join(", ")));
                        }
                    }
                }
                self.mono_type_defs
                    .push(format!("{key} = type {{ {} }}", fields.join(", ")));
                key
            }
            IrType::Option(t) => format!("{{ i8, {} }}", self.source_layout(t)),
            IrType::Result(t, e) => format!(
                "{{ i8, {}, {} }}",
                self.source_layout(t),
                self.source_layout(e)
            ),
            _ => ty.llvm_val_ty(),
        }
    }
}
