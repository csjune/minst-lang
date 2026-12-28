use std::collections::HashMap;

use crate::ast::*;
use crate::module::LoadedProgram;

use super::LlvmCodegen;
use super::types::*;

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
        let mut next_slot = 1usize;
        for (tag, v) in edecl.variants.iter().enumerate() {
            let ftys: Vec<IrType> = v
                .fields
                .iter()
                .map(|f| self.resolve_type(f, &subst))
                .collect();
            let tuple_slot = if ftys.is_empty() {
                None
            } else {
                let s = next_slot;
                next_slot += 1;
                Some(s)
            };
            variants.insert(
                v.name.clone(),
                EnumVariantLayout {
                    tag: tag as i32,
                    tuple_slot,
                    field_types: ftys,
                },
            );
            variant_order.push(v.name.clone());
        }
        self.current_mod = prev_mod;

        let mut parts = vec!["i32".to_string()];
        for vname in &variant_order {
            let vl = &variants[vname];
            if !vl.field_types.is_empty() {
                let inner: Vec<String> = vl.field_types.iter().map(IrType::llvm_val_ty).collect();
                parts.push(format!("{{ {} }}", inner.join(", ")));
            }
        }
        self.mono_type_defs.push(format!(
            "%enum.{} = type {{ {} }}",
            mono_key,
            parts.join(", ")
        ));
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
                        let mut next_slot = 1usize;
                        for (tag, v) in e.variants.iter().enumerate() {
                            let ftys: Vec<IrType> = v
                                .fields
                                .iter()
                                .map(|f| self.resolve_type(f, &empty))
                                .collect();
                            let tuple_slot = if ftys.is_empty() {
                                None
                            } else {
                                let s = next_slot;
                                next_slot += 1;
                                Some(s)
                            };
                            variants.insert(
                                v.name.clone(),
                                EnumVariantLayout {
                                    tag: tag as i32,
                                    tuple_slot,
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
                        if let Some(layout) = self.enum_layouts.get(&key) {
                            let mut parts = vec!["i32".to_string()];
                            for vname in &layout.variant_order {
                                let vl = &layout.variants[vname];
                                if !vl.field_types.is_empty() {
                                    let inner: Vec<String> =
                                        vl.field_types.iter().map(IrType::llvm_val_ty).collect();
                                    parts.push(format!("{{ {} }}", inner.join(", ")));
                                }
                            }
                            out.push_str(&format!(
                                "%enum.{} = type {{ {} }}\n",
                                key,
                                parts.join(", ")
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }
}
