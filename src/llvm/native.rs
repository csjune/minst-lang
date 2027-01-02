//! Raw addresses in the explicitly imported native module are trusted FFI
//! values. They never acquire a Minst allocation token or a drop obligation.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::{ExprId, ExternFnDecl};
use crate::diagnostic::Span;
use crate::typed::NativeAddress;

#[derive(PartialEq, Eq, Hash)]
pub(super) enum NativeKey {
    Static(String, ExprId),
    Asset(std::path::PathBuf, u64),
    Callback(String, String),
}

fn address(fb: &mut FnBuilder, value: &str) -> String {
    let p = fb.tmp();
    fb.emit(format!("{p} = inttoptr i64 {value} to ptr"));
    p
}

impl LlvmCodegen<'_> {
    pub(super) fn native_address(
        &mut self,
        fb: &mut FnBuilder,
        id: ExprId,
        span: Span,
        addr: NativeAddress,
    ) -> (String, IrType) {
        let ty = IrType::Int(IntKind::Usize);
        let ptr = match addr {
            NativeAddress::Stack { size, align } => {
                fb.alloca("native", &format!("[{size} x i8], align {align}"))
            }
            NativeAddress::Literal(s) => self.intern_string(&s).0,
            NativeAddress::Function { module, name } => {
                let key = NativeKey::Callback(module.clone(), name.clone());
                if let Some(address) = self.native_globals.get(&key) {
                    address.clone()
                } else {
                    let address = self.callback_address(&module, &name);
                    self.native_globals.insert(key, address.clone());
                    address
                }
            }
            NativeAddress::Zero { size, align } => {
                let key = NativeKey::Static(self.current_mod.clone(), id);
                if let Some(p) = self.native_globals.get(&key) {
                    p.clone()
                } else {
                    let p = format!("@.native.{}", self.native_globals.len());
                    self.globals.push(format!(
                        "{p} = internal global [{size} x i8] zeroinitializer, align {align}"
                    ));
                    self.native_globals.insert(key, p.clone());
                    p
                }
            }
            NativeAddress::Embed { path, align } => {
                let key = NativeKey::Asset(path.clone(), align);
                if let Some(p) = self.native_globals.get(&key) {
                    p.clone()
                } else {
                    let file = self
                        .module_files
                        .get(&self.current_mod)
                        .map_or(self.file, String::as_str);
                    let mod_dir = std::path::Path::new(file)
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| std::path::Path::new("."));
                    let entry_dir = std::path::Path::new(self.file)
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| std::path::Path::new("."));
                    let root = crate::checker::embed_confinement_root(mod_dir, Some(entry_dir));
                    let escapes = match std::fs::canonicalize(&path) {
                        Ok(target) => !target.starts_with(&root),
                        Err(_) => {
                            !crate::checker::resolve_existing_prefix(&path).starts_with(&root)
                        }
                    };
                    if escapes {
                        self.diagnostics.push(crate::diagnostic::Diagnostic::error(
                            "E304",
                            file,
                            span,
                            format!(
                                "cannot embed '{}': path escapes module or project root directory",
                                path.display()
                            ),
                        ));
                        return ("0".into(), ty);
                    }
                    let bytes = match std::fs::metadata(&path).and_then(|m| {
                        if !m.is_file() {
                            return Err(std::io::Error::other("expected a regular file"));
                        }
                        if m.len() > crate::checker::MAX_EMBED_BYTES {
                            return Err(std::io::Error::other("file exceeds 64 MiB embed limit"));
                        }
                        let data = std::fs::read(&path)?;
                        if data.len() as u64 > crate::checker::MAX_EMBED_BYTES {
                            return Err(std::io::Error::other("file exceeds 64 MiB embed limit"));
                        }
                        Ok(data)
                    }) {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            self.diagnostics.push(crate::diagnostic::Diagnostic::error(
                                "E304",
                                file,
                                span,
                                format!("cannot embed '{}': {error}", path.display()),
                            ));
                            return ("0".into(), ty);
                        }
                    };
                    let p = format!("@.native.{}", self.native_globals.len());
                    let mut out = format!("{p} = private constant [{} x i8] c\"", bytes.len());
                    out.reserve(bytes.len() * 3);
                    const HEX: &[u8; 16] = b"0123456789ABCDEF";
                    for b in bytes {
                        if (b' '..=b'~').contains(&b) && b != b'"' && b != b'\\' {
                            out.push(b as char);
                        } else {
                            out.push('\\');
                            out.push(HEX[(b >> 4) as usize] as char);
                            out.push(HEX[(b & 15) as usize] as char);
                        }
                    }
                    out.push_str(&format!("\", align {align}"));
                    self.globals.push(out);
                    self.native_globals.insert(key, p.clone());
                    p
                }
            }
        };
        let result = fb.tmp();
        fb.emit(format!("{result} = ptrtoint ptr {ptr} to i64"));
        (result, ty)
    }

    pub(super) fn native_operation(
        &mut self,
        fb: &mut FnBuilder,
        ef: &ExternFnDecl,
        values: &[String],
        layouts: &[String],
        ret: &IrType,
    ) -> String {
        let name = ef.name.as_str();
        let ty = ret.llvm_val_ty();
        let temp = fb.tmp();
        if matches!(
            name,
            "f32_bits" | "f32_from_bits" | "f64_bits" | "f64_from_bits"
        ) {
            fb.emit(format!(
                "{temp} = bitcast {} {} to {ty}",
                layouts[0], values[0]
            ));
            return temp;
        }
        let p = address(fb, &values[0]);
        if name.starts_with("load_") {
            fb.emit(format!("{temp} = load {ty}, ptr {p}, align 1"));
        } else if name.starts_with("store_") {
            fb.emit(format!(
                "store {} {}, ptr {p}, align 1",
                layouts[1], values[1]
            ));
            return "0".into();
        } else if matches!(name, "copy" | "move" | "fill") {
            let (intrinsic, src, arg) = if name == "fill" {
                ("llvm.memset.p0.i64", "i8", values[1].clone())
            } else {
                (
                    if name == "move" {
                        "llvm.memmove.p0.p0.i64"
                    } else {
                        "llvm.memcpy.p0.p0.i64"
                    },
                    "ptr",
                    address(fb, &values[1]),
                )
            };
            self.ensure_decl(
                intrinsic,
                &format!("declare void @{intrinsic}(ptr, {src}, i64, i1 immarg)"),
            );
            fb.emit(format!(
                "call void @{intrinsic}(ptr {p}, {src} {arg}, i64 {}, i1 false)",
                values[2]
            ));
            return "0".into();
        } else if name.starts_with("atomic_") {
            let align = if name.ends_with("i32") { 4 } else { 8 };
            if name.starts_with("atomic_load_") {
                fb.emit(format!(
                    "{temp} = load atomic {ty}, ptr {p} acquire, align {align}"
                ));
            } else if name.starts_with("atomic_store_") {
                fb.emit(format!(
                    "store atomic {} {}, ptr {p} release, align {align}",
                    layouts[1], values[1]
                ));
                return "0".into();
            } else if name.starts_with("atomic_compare_exchange_") {
                let pair = fb.tmp();
                fb.emit(format!(
                    "{pair} = cmpxchg ptr {p}, {ty} {}, {ty} {} acq_rel acquire, align {align}",
                    values[1], values[2]
                ));
                fb.emit(format!("{temp} = extractvalue {{ {ty}, i1 }} {pair}, 0"));
            } else {
                let op = if ty == "double" { "fadd" } else { "add" };
                fb.emit(format!(
                    "{temp} = atomicrmw {op} ptr {p}, {ty} {} acq_rel, align {align}",
                    values[1]
                ));
            }
        } else {
            self.error(
                "E304",
                ef.span,
                format!("missing checked native operand for {name}"),
            );
            return "0".into();
        }
        temp
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embed_rejects_paths_escaping_module_directory() {
        let out = crate::compile_to_llvm_ir(
            "sub/app.ms",
            r#"use std.native as mem
fn main() {
    let _ = mem.embed("../../etc/passwd", 1)
}"#,
        );
        assert!(out.llvm_ir.is_none());
        assert!(
            out.diagnostics.iter().any(
                |d| matches!(d.code.as_str(), "E207" | "E304") && d.message.contains("escapes")
            ),
            "{:?}",
            out.diagnostics
        );
    }
}
