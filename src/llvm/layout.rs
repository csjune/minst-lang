use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::module::LoadedProgram;

use super::LlvmCodegen;
use super::types::*;

fn align_up(n: usize, align: usize) -> usize {
    let a = align.max(1);
    (n + a - 1) & !(a - 1)
}

fn struct_size_and_align(fields: &[(usize, usize)]) -> (usize, usize) {
    let mut offset = 0usize;
    let mut max_align = 1usize;
    for &(sz, al) in fields {
        let al = al.max(1);
        offset = align_up(offset, al);
        offset += sz;
        max_align = max_align.max(al);
    }
    (align_up(offset, max_align), max_align)
}

impl<'a> LlvmCodegen<'a> {
    pub(super) fn ensure_mono_struct(&mut self, base_key: &str, arg_tys: &[IrType]) -> String {
        let mono_key = specialize(base_key.to_owned(), arg_tys);
        if self.struct_layouts.contains_key(&mono_key) {
            return mono_key;
        }
        let Some(tdecl) = self.type_decls.get(base_key).cloned() else {
            return base_key.to_string();
        };
        let owner_mod = self
            .type_owner_mod
            .get(base_key)
            .cloned()
            .unwrap_or_default();
        let mut subst = HashMap::new();
        for (gp, ty) in tdecl.generic_params.iter().zip(arg_tys.iter()) {
            subst.insert(gp.name.clone(), ty.clone());
        }
        // Insert placeholder first so recursive generic structs (e.g. via [Node<T>]) terminate
        self.struct_layouts.insert(
            mono_key.clone(),
            StructLayout {
                field_indices: HashMap::new(),
                field_types: Vec::new(),
            },
        );
        self.mono_type_subst.insert(mono_key.clone(), subst.clone());
        self.mono_type_base
            .insert(mono_key.clone(), base_key.to_string());

        let prev_mod = std::mem::replace(&mut self.current_mod, owner_mod);
        let mut field_indices = HashMap::new();
        let mut field_types = Vec::new();
        for (idx, f) in tdecl.fields.iter().enumerate() {
            let ty = self.resolve_type(&f.ty, &subst);
            field_indices.insert(f.name.clone(), idx);
            field_types.push((f.name.clone(), ty));
        }
        self.current_mod = prev_mod;

        let mut fields_llvm: Vec<String> = if field_types.is_empty() {
            vec!["i8".to_string()]
        } else {
            field_types.iter().map(|(_, ty)| ty.llvm_val_ty()).collect()
        };
        if self.memory_check && self.has_custom_drop_struct(&mono_key) {
            fields_llvm.push("ptr".into());
        }
        self.mono_type_defs.push(format!(
            "%type.{} = type {{ {} }}",
            mono_key,
            fields_llvm.join(", ")
        ));
        self.struct_layouts.insert(
            mono_key.clone(),
            StructLayout {
                field_indices,
                field_types,
            },
        );
        mono_key
    }

    pub(super) fn ensure_mono_enum(&mut self, base_key: &str, arg_tys: &[IrType]) -> String {
        let mono_key = specialize(base_key.to_owned(), arg_tys);
        if self.enum_layouts.contains_key(&mono_key) {
            return mono_key;
        }
        let Some(edecl) = self.enum_decls.get(base_key).cloned() else {
            return base_key.to_string();
        };
        let owner_mod = self
            .enum_owner_mod
            .get(base_key)
            .cloned()
            .unwrap_or_default();
        let mut subst = HashMap::new();
        for (gp, ty) in edecl.generic_params.iter().zip(arg_tys.iter()) {
            subst.insert(gp.name.clone(), ty.clone());
        }
        // Insert placeholder first so recursive generic enums (e.g. Tree<T>) terminate
        self.enum_layouts.insert(
            mono_key.clone(),
            EnumLayout {
                variants: HashMap::new(),
                variant_order: Vec::new(),
            },
        );
        self.mono_type_subst.insert(mono_key.clone(), subst.clone());
        self.mono_type_base
            .insert(mono_key.clone(), base_key.to_string());

        let prev_mod = std::mem::replace(&mut self.current_mod, owner_mod);
        let mut variants = HashMap::new();
        let mut variant_order = Vec::new();
        for (tag, v) in edecl.variants.iter().enumerate() {
            let ftys: Vec<IrType> = v
                .fields
                .iter()
                .map(|f| self.resolve_type(f, &subst))
                .collect();
            variants.insert(
                v.name.clone(),
                EnumVariantLayout {
                    tag: tag as i32,
                    field_types: ftys,
                },
            );
            variant_order.push(v.name.clone());
        }
        self.current_mod = prev_mod;

        // Defer tagged-union type definition emission until all struct and enum
        // layouts are finalized so forward/mutual references get exact sizes.
        self.mono_enums.push(mono_key.clone());
        self.enum_layouts.insert(
            mono_key.clone(),
            EnumLayout {
                variants,
                variant_order,
            },
        );
        mono_key
    }

    pub(super) fn resolve_type(
        &mut self,
        ty: &TypeExpr,
        subst: &HashMap<String, IrType>,
    ) -> IrType {
        match ty {
            TypeExpr::Unit(_) => IrType::Unit,
            TypeExpr::List(inner, _) => IrType::List(Box::new(self.resolve_type(inner, subst))),
            TypeExpr::Optional(inner, _) => {
                IrType::Option(Box::new(self.resolve_type(inner, subst)))
            }
            TypeExpr::Named { name, args, .. } => {
                if args.is_empty()
                    && let Some(mapped) = subst.get(name)
                {
                    return mapped.clone();
                }
                if let Some(kind) = IntKind::from_name(name) {
                    return IrType::Int(kind);
                }
                match name.as_str() {
                    "bool" => IrType::Bool,
                    "char" => IrType::Char,
                    "f32" => IrType::Float(FloatKind::F32),
                    "f64" => IrType::Float(FloatKind::F64),
                    "str" => IrType::Str,
                    "Map" if args.len() == 2 => IrType::Map(
                        Box::new(self.resolve_type(&args[0], subst)),
                        Box::new(self.resolve_type(&args[1], subst)),
                    ),
                    "Result" if args.len() == 2 => IrType::Result(
                        Box::new(self.resolve_type(&args[0], subst)),
                        Box::new(self.resolve_type(&args[1], subst)),
                    ),
                    other => {
                        let key = self.resolve_type_key(other);
                        if self.enum_decls.contains_key(&key) {
                            if !args.is_empty() {
                                let arg_tys: Vec<IrType> =
                                    args.iter().map(|a| self.resolve_type(a, subst)).collect();
                                let mono = self.ensure_mono_enum(&key, &arg_tys);
                                IrType::Enum(mono)
                            } else {
                                IrType::Enum(key)
                            }
                        } else if !args.is_empty()
                            && self
                                .type_decls
                                .get(&key)
                                .is_some_and(|t| !t.generic_params.is_empty())
                        {
                            let arg_tys: Vec<IrType> =
                                args.iter().map(|a| self.resolve_type(a, subst)).collect();
                            let mono = self.ensure_mono_struct(&key, &arg_tys);
                            IrType::Struct(mono)
                        } else if self.type_decls.contains_key(&key) {
                            IrType::Struct(key)
                        } else {
                            self.error(
                                "E304",
                                ty.span(),
                                format!("unresolved type `{name}` in lowering"),
                            );
                            IrType::Unit
                        }
                    }
                }
            }
        }
    }

    pub(super) fn build_loaded_layouts(&mut self, loaded: &LoadedProgram) {
        let empty = HashMap::new();
        for m in &loaded.modules {
            self.current_mod = m.id.clone();
            for item in &m.program.items {
                match item {
                    Item::Type(t) if t.generic_params.is_empty() => {
                        let key = mangle_type_name(&m.id, &t.name);
                        let mut field_indices = HashMap::new();
                        let mut field_types = Vec::new();
                        for (idx, f) in t.fields.iter().enumerate() {
                            let ty = self.resolve_type(&f.ty, &empty);
                            field_indices.insert(f.name.clone(), idx);
                            field_types.push((f.name.clone(), ty));
                        }
                        self.struct_layouts.insert(
                            key,
                            StructLayout {
                                field_indices,
                                field_types,
                            },
                        );
                    }
                    Item::Enum(e) if e.generic_params.is_empty() => {
                        let key = mangle_type_name(&m.id, &e.name);
                        let mut variants = HashMap::new();
                        let mut variant_order = Vec::new();
                        for (tag, v) in e.variants.iter().enumerate() {
                            let ftys: Vec<IrType> = v
                                .fields
                                .iter()
                                .map(|f| self.resolve_type(f, &empty))
                                .collect();
                            variants.insert(
                                v.name.clone(),
                                EnumVariantLayout {
                                    tag: tag as i32,
                                    field_types: ftys,
                                },
                            );
                            variant_order.push(v.name.clone());
                        }
                        self.enum_layouts.insert(
                            key,
                            EnumLayout {
                                variants,
                                variant_order,
                            },
                        );
                    }
                    _ => {}
                }
            }
        }
        self.current_mod.clear();
    }

    pub(super) fn emit_loaded_type_defs(&self, loaded: &LoadedProgram) -> String {
        let mut out = String::new();
        for m in &loaded.modules {
            for item in &m.program.items {
                match item {
                    Item::Type(t) if t.generic_params.is_empty() => {
                        let key = mangle_type_name(&m.id, &t.name);
                        if let Some(layout) = self.struct_layouts.get(&key) {
                            let mut fields: Vec<String> = if layout.field_types.is_empty() {
                                vec!["i8".to_string()]
                            } else {
                                layout
                                    .field_types
                                    .iter()
                                    .map(|(_, ty)| ty.llvm_val_ty())
                                    .collect()
                            };
                            if self.memory_check && self.has_custom_drop_struct(&key) {
                                fields.push("ptr".into());
                            }
                            out.push_str(&format!(
                                "%type.{} = type {{ {} }}\n",
                                key,
                                fields.join(", ")
                            ));
                        }
                    }
                    Item::Enum(e) if e.generic_params.is_empty() => {
                        let key = mangle_type_name(&m.id, &e.name);
                        if self.enum_layouts.contains_key(&key) {
                            out.push_str(&self.emit_enum_type_def(&key));
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub(super) fn emit_enum_type_def(&self, key: &str) -> String {
        let body = self.enum_llvm_body(key, self.memory_check);
        format!("%enum.{} = type {}\n", key, body)
    }

    fn enum_payload_bounds(
        &self,
        key: &str,
        instrumented: bool,
        visited: &mut HashSet<String>,
    ) -> (usize, usize) {
        let Some(layout) = self.enum_layouts.get(key) else {
            return (0, 1);
        };
        let mut max_size = 0usize;
        let mut max_align = 1usize;
        for vname in &layout.variant_order {
            let vl = &layout.variants[vname];
            if vl.field_types.is_empty() {
                continue;
            }
            let fields: Vec<(usize, usize)> = vl
                .field_types
                .iter()
                .map(|fty| self.type_size_and_align_rec(fty, instrumented, visited))
                .collect();
            let (vsz, val) = struct_size_and_align(&fields);
            max_size = max_size.max(vsz);
            max_align = max_align.max(val);
        }
        (max_size, max_align)
    }

    fn enum_llvm_body(&self, key: &str, instrumented: bool) -> String {
        let mut visited = HashSet::new();
        visited.insert(format!("E:{key}"));
        let (max_size, max_align) = self.enum_payload_bounds(key, instrumented, &mut visited);
        if max_size == 0 {
            "{ i32 }".to_string()
        } else {
            let (elem_align, elem_ty) = match max_align {
                8.. => (8usize, "i64"),
                4 => (4usize, "i32"),
                2 => (2usize, "i16"),
                _ => (1usize, "i8"),
            };
            let count = max_size.div_ceil(elem_align);
            format!("{{ i32, [{count} x {elem_ty}] }}")
        }
    }

    fn type_size_and_align_rec(
        &self,
        ty: &IrType,
        instrumented: bool,
        visited: &mut HashSet<String>,
    ) -> (usize, usize) {
        match ty {
            IrType::Unit | IrType::Bool => (1, 1),
            IrType::Char => (4, 4),
            IrType::Int(k) => match k.bits() {
                8 => (1, 1),
                16 => (2, 2),
                32 => (4, 4),
                _ => (8, 8),
            },
            IrType::Float(FloatKind::F32) => (4, 4),
            IrType::Float(FloatKind::F64) => (8, 8),
            IrType::Str | IrType::List(_) => (24, 8),
            IrType::Map(_, _) => (56, 8),
            IrType::Option(inner) => {
                let inner_sa = self.type_size_and_align_rec(inner, instrumented, visited);
                struct_size_and_align(&[(1, 1), inner_sa])
            }
            IrType::Result(ok, err) => {
                let ok_sa = self.type_size_and_align_rec(ok, instrumented, visited);
                let err_sa = self.type_size_and_align_rec(err, instrumented, visited);
                struct_size_and_align(&[(1, 1), ok_sa, err_sa])
            }
            IrType::Struct(name) => {
                let tag = format!("S:{name}");
                if !visited.insert(tag.clone()) {
                    return (1, 1);
                }
                let mut fields: Vec<(usize, usize)> = match self.struct_layouts.get(name) {
                    Some(layout) if !layout.field_types.is_empty() => layout
                        .field_types
                        .iter()
                        .map(|(_, fty)| self.type_size_and_align_rec(fty, instrumented, visited))
                        .collect(),
                    _ => vec![(1, 1)],
                };
                if instrumented && self.has_custom_drop_struct(name) {
                    fields.push((8, 8));
                }
                visited.remove(&tag);
                struct_size_and_align(&fields)
            }
            IrType::Enum(name) => {
                let tag = format!("E:{name}");
                if !visited.insert(tag.clone()) {
                    return (4, 4);
                }
                let (max_size, max_align) = self.enum_payload_bounds(name, instrumented, visited);
                visited.remove(&tag);
                if max_size == 0 {
                    (4, 4)
                } else {
                    let elem_align = match max_align {
                        8.. => 8usize,
                        4 => 4usize,
                        2 => 2usize,
                        _ => 1usize,
                    };
                    let count = max_size.div_ceil(elem_align);
                    struct_size_and_align(&[(4, 4), (count * elem_align, elem_align)])
                }
            }
        }
    }

    /// Compute the uninstrumented LLVM layout for `size_of<T>()` under
    /// `--memory-check`, preserving tagged-union enum sizing identically to
    /// normal builds.
    pub(super) fn uninstrumented_layout(&mut self, ty: &IrType) -> String {
        if !self.memory_check || !self.has_custom_drop(ty) {
            return ty.llvm_val_ty();
        }
        match ty {
            IrType::Struct(name) => {
                let key = format!("%mc.layout.{}", ty.mangle());
                if !self.source_layouts.insert(key.clone()) {
                    return key;
                }
                let layout = self.struct_layouts[name].clone();
                let mut fields: Vec<String> = layout
                    .field_types
                    .iter()
                    .map(|(_, field)| self.uninstrumented_layout(field))
                    .collect();
                if fields.is_empty() {
                    fields.push("i8".to_owned());
                }
                self.mono_type_defs
                    .push(format!("{key} = type {{ {} }}", fields.join(", ")));
                key
            }
            IrType::Enum(name) => {
                let key = format!("%mc.layout.{}", ty.mangle());
                if !self.source_layouts.insert(key.clone()) {
                    return key;
                }
                let body = self.enum_llvm_body(name, false);
                self.mono_type_defs.push(format!("{key} = type {body}"));
                key
            }
            IrType::Option(t) => format!("{{ i8, {} }}", self.uninstrumented_layout(t)),
            IrType::Result(t, e) => format!(
                "{{ i8, {}, {} }}",
                self.uninstrumented_layout(t),
                self.uninstrumented_layout(e)
            ),
            _ => ty.llvm_val_ty(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tagged_union_enum_layouts_use_compact_aligned_payload_storage() {
        let out = crate::compile_to_llvm_ir(
            "enums.ms",
            r#"use std.json
enum UnitOnly { A, B, C }
enum ByteEnum { X(u8), Y(bool) }
enum HalfEnum { X(u8, u16), Y(u8, u8, u8) }
enum WordEnum { Add(i32, i32), Neg(i32) }
fn main() {
    let _ = size_of<json.Value>()
    let _ = size_of<UnitOnly>()
    let _ = size_of<ByteEnum>()
    let _ = size_of<HalfEnum>()
    let _ = size_of<WordEnum>()
}"#,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let ir = out.llvm_ir.unwrap();
        assert!(ir.contains("%enum.std.json.Value = type { i32, [7 x i64] }"));
        assert!(ir.contains("%enum.UnitOnly = type { i32 }"));
        assert!(ir.contains("%enum.ByteEnum = type { i32, [1 x i8] }"));
        assert!(ir.contains("%enum.HalfEnum = type { i32, [2 x i16] }"));
        assert!(ir.contains("%enum.WordEnum = type { i32, [2 x i32] }"));
    }
}
