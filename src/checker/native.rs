//! Only direct calls can carry compile-time storage or code addresses.
//! Reading embedded data is a build operation, never an editor query.
use super::*;
use crate::typed::NativeAddress;
use std::path::{Component, Path, PathBuf};

pub(crate) const MAX_EMBED_BYTES: u64 = 64 * 1024 * 1024;

/// Returns whether an LLVM external symbol name belongs to the compiler/runtime namespace.
pub(crate) fn is_reserved_external_symbol(name: &str) -> bool {
    name == "minst_main"
        || name.starts_with("__minst_")
        || name.starts_with("minst_fn_")
        || name.starts_with("minst_mod_")
        || name.starts_with("minst_m_")
        || name.starts_with("minst.")
        || name.starts_with("minst_g.")
        || name.starts_with("mc.")
        || name.starts_with("test.")
}

pub(crate) fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for ancestor in absolute.ancestors() {
        if let Ok(real) = ancestor.canonicalize() {
            let mut out = real;
            if let Ok(rest) = absolute.strip_prefix(ancestor) {
                for comp in rest.components() {
                    match comp {
                        Component::CurDir => {}
                        Component::ParentDir => {
                            out.pop();
                        }
                        other => out.push(other),
                    }
                }
            }
            return out;
        }
    }
    absolute
}

pub(crate) fn embed_confinement_root(mod_dir: &Path, entry_root: Option<&Path>) -> PathBuf {
    let resolved_mod = resolve_existing_prefix(mod_dir);
    if let Some(project) = resolved_mod
        .ancestors()
        .find(|dir| dir.join("lml.json").is_file() && dir.join("src/main.ms").is_file())
    {
        return project.to_path_buf();
    }
    if let Some(entry_root) = entry_root {
        let resolved_entry = resolve_existing_prefix(entry_root);
        if resolved_mod.starts_with(&resolved_entry) {
            return resolved_entry;
        }
    }
    resolved_mod
}

pub(super) fn requires_source(name: &str) -> bool {
    matches!(
        name,
        "stack" | "static_zero" | "literal" | "embed" | "function"
    )
}

fn plain_string(expr: &Expr) -> Option<String> {
    let Expr::Str(parts, _) = expr else {
        return None;
    };
    let mut value = String::new();
    for part in parts {
        let StrPart::Literal(text) = part else {
            return None;
        };
        value.push_str(text);
    }
    Some(value)
}

impl Checker<'_> {
    fn native_size(&self, e: &Expr) -> Option<u64> {
        match e {
            Expr::Ident(name, _) if self.lookup_local(name).is_none() => {
                self.symbols.const_sizes.get(name).copied()
            }
            Expr::Member { object, field, .. } => {
                let Expr::Ident(alias, _) = object.as_ref() else {
                    return None;
                };
                if self.lookup_local(alias).is_some() {
                    return None;
                }
                self.registry
                    .get(self.imports.get(alias)?)?
                    .const_sizes
                    .get(field)
                    .copied()
            }
            _ => crate::constant::size(e),
        }
    }

    // The declaration pass rejected cyclic inline layouts. Memoize plain
    // records so repeated fields do not expand a shared type graph.
    fn callback_type(&self, ty: &TypeExpr, seen: &mut HashSet<String>) -> bool {
        if ty.is_copy_primitive() {
            return true;
        }
        let TypeExpr::Named { name, args, .. } = ty else {
            return false;
        };
        let Some(record) = self.declared_type(name) else {
            return false;
        };
        args.is_empty()
            && record.generic_params.is_empty()
            && !is_destructor(&record.traits, "drop")
            && (!seen.insert(name.clone())
                || record
                    .fields
                    .values()
                    .all(|field| self.callback_type(field, seen)))
    }

    fn native_function(&mut self, e: &Expr) -> Option<NativeAddress> {
        let (module, name) = match e {
            Expr::Ident(name, _) if self.lookup_local(name).is_none() => {
                if let Some(index) = &mut self.index {
                    index.value(name, e.span());
                }
                (&self.module_id, name)
            }
            Expr::Member { object, field, .. } => {
                let Expr::Ident(alias, _) = object.as_ref() else {
                    return None;
                };
                if self.lookup_local(alias).is_some() {
                    return None;
                }
                (self.imports.get(alias)?, field)
            }
            _ => return None,
        };
        let symbols = if module == &self.module_id {
            &self.symbols
        } else {
            self.registry.get(module)?
        };
        let sig = symbols.functions.get(name)?;
        let mut seen = HashSet::new();
        if (!sig.is_pub && module != &self.module_id)
            || !sig.generic_params.is_empty()
            || symbols.non_addressable.contains(name)
            || sig.params.iter().any(|(mode, ty)| {
                *mode != ParamMode::ReadOnly || !self.callback_type(ty, &mut seen)
            })
            || sig
                .ret_ty
                .as_ref()
                .is_some_and(|ty| !self.callback_type(ty, &mut seen))
        {
            return None;
        }
        Some(NativeAddress::Function {
            module: module.clone(),
            name: name.clone(),
        })
    }

    pub(super) fn check_native_address(&mut self, field: &str, args: &[CallArg], span: Span) {
        let expected = if matches!(field, "literal" | "function") {
            1
        } else {
            2
        };
        if args.len() != expected {
            // The ordinary external signature checks all other arities.
            if field == "function" {
                self.error("E204", span, "native.function expects one function name");
            }
            return;
        }
        let expr = &args[0].expr;
        let address = match field {
            "function" => {
                if args[0].mode != ArgMode::Normal {
                    self.error(
                        "E203",
                        args[0].span,
                        "native.function requires a bare function name",
                    );
                    return;
                }
                let Some(f) = self.native_function(expr) else {
                    self.error(
                        "E207",
                        expr.span(),
                        "expected a visible function with read-only parameters and a plain scalar or record ABI",
                    );
                    return;
                };
                f
            }
            "literal" => {
                let Some(s) = plain_string(expr) else {
                    self.error(
                        "E207",
                        expr.span(),
                        "native.literal requires a string literal without interpolation",
                    );
                    return;
                };
                NativeAddress::Literal(s)
            }
            _ => {
                let Some(align) = self
                    .native_size(&args[1].expr)
                    .filter(|a| a.is_power_of_two() && *a <= (1 << 29))
                else {
                    self.error(
                        "E207",
                        args[1].span,
                        "alignment must be a constant power of two from 1 to 536870912",
                    );
                    return;
                };
                if field == "embed" {
                    let Some(raw_path) = plain_string(expr).filter(|s| {
                        !s.is_empty() && !s.contains('\0') && Path::new(s).is_relative()
                    }) else {
                        self.error(
                            "E207",
                            expr.span(),
                            "expected a nonempty relative path literal without interpolation or NUL",
                        );
                        return;
                    };
                    let path = match self.validate_embed_path(&raw_path) {
                        Ok(path) => path,
                        Err(message) => {
                            self.error("E207", expr.span(), message);
                            return;
                        }
                    };
                    NativeAddress::Embed { path, align }
                } else {
                    let Some(size) = self
                        .native_size(expr)
                        .filter(|n| *n != 0 && *n <= i64::MAX as u64)
                    else {
                        self.error(
                            "E207",
                            expr.span(),
                            "native storage requires a positive constant byte count that fits isize",
                        );
                        return;
                    };
                    if field == "stack" {
                        NativeAddress::Stack { size, align }
                    } else {
                        NativeAddress::Zero { size, align }
                    }
                }
            }
        };
        self.plan.native_addresses.insert(expr.id(), address);
    }

    fn validate_embed_path(&self, raw_path: &str) -> Result<PathBuf, &'static str> {
        let mod_parent = Path::new(self.file).parent().unwrap_or(Path::new(""));
        let mod_dir = if mod_parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            mod_parent
        };
        let root = embed_confinement_root(mod_dir, self.entry_root.as_deref());
        let mut cur = resolve_existing_prefix(mod_dir);

        for comp in Path::new(raw_path).components() {
            match comp {
                Component::Prefix(_) | Component::RootDir => {
                    return Err("embedded path must be relative to the declaring module");
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    if !cur.pop() || !cur.starts_with(&root) {
                        return Err(
                            "embedded path escapes the module or project root directory (`..` not allowed outside root)",
                        );
                    }
                }
                Component::Normal(seg) => {
                    cur.push(seg);
                    if let Ok(real) = cur.canonicalize() {
                        cur = real;
                        if !cur.starts_with(&root) {
                            return Err(
                                "embedded path resolves outside the module or project root directory",
                            );
                        }
                    }
                }
            }
        }
        if !cur.starts_with(&root) {
            return Err("embedded path resolves outside the module or project root directory");
        }
        if let Ok(meta) = std::fs::metadata(&cur) {
            if !meta.is_file() {
                return Err("embedded path must point to a regular file");
            }
            if meta.len() > MAX_EMBED_BYTES {
                return Err("embedded file exceeds maximum size of 64 MiB");
            }
        }
        Ok(mod_parent.join(raw_path))
    }
}

fn scalar_suffix(ty: &TypeExpr) -> Option<&'static str> {
    let TypeExpr::Named { name, args, .. } = ty else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    match name.as_str() {
        "i8" | "u8" => Some("i8"),
        "i16" | "u16" => Some("i16"),
        "i32" | "u32" => Some("i32"),
        "i64" | "u64" | "isize" | "usize" => Some("i64"),
        "f32" => Some("f32"),
        "f64" => Some("f64"),
        _ => None,
    }
}

impl Checker<'_> {
    fn vector_layout(&self, ty: &TypeExpr) -> Option<(usize, &'static str)> {
        let TypeExpr::Named { name, args, .. } = ty else {
            return None;
        };
        let record = self.declared_type(name)?;
        let lanes = record.fields.len();
        if !args.is_empty()
            || !record.generic_params.is_empty()
            || is_destructor(&record.traits, "drop")
            || !matches!(lanes, 2 | 4 | 8 | 16 | 32 | 64)
        {
            return None;
        }
        let first = record.fields.values().next()?;
        let TypeExpr::Named { name, .. } = first else {
            return None;
        };
        if !record.fields.values().all(|ty| named(ty, name)) {
            return None;
        }
        Some((lanes, scalar_suffix(first)?))
    }

    fn valid_intrinsic(&self, f: &ExternFnDecl, symbol: &str) -> bool {
        let Some((op, suffix)) = symbol
            .strip_prefix("llvm.")
            .and_then(|s| s.rsplit_once('.'))
        else {
            return false;
        };
        let Some(first) = f.params.first() else {
            return false;
        };
        let (width, abi) = match f.param_abi[0] {
            ExternalAbi::Vector => {
                let Some((n, lane)) = self.vector_layout(&first.ty) else {
                    return false;
                };
                if suffix != format!("v{n}{lane}") {
                    return false;
                }
                (lane, ExternalAbi::Vector)
            }
            ExternalAbi::Value if scalar_suffix(&first.ty) == Some(suffix) => {
                (suffix, ExternalAbi::Value)
            }
            _ => return false,
        };
        let float = matches!(width, "f32" | "f64");
        let reduction = op.starts_with("vector.reduce.");
        let arity = match op {
            "fma" | "fmuladd" if float => 3,
            "minnum" | "maxnum" | "minimum" | "maximum" | "minimumnum" | "maximumnum"
            | "copysign"
                if float =>
            {
                2
            }
            "fabs" | "sqrt" | "floor" | "ceil" | "trunc" | "roundeven" if float => 1,
            "vector.reduce.fmax"
            | "vector.reduce.fmin"
            | "vector.reduce.fminimum"
            | "vector.reduce.fmaximum"
                if float && abi == ExternalAbi::Vector =>
            {
                1
            }
            "ctpop" | "bitreverse" if !float => 1,
            "bswap" if !float && width != "i8" => 1,
            "ctlz" | "cttz" | "smin" | "smax" | "umin" | "umax" if !float => 2,
            "fshl" | "fshr" if !float => 3,
            _ => return false,
        };
        let accepts = |ty: &TypeExpr, k: ExternalAbi| match k {
            ExternalAbi::Vector => self
                .vector_layout(ty)
                .is_some_and(|(n, lane)| suffix == format!("v{n}{lane}")),
            ExternalAbi::Value => scalar_suffix(ty) == Some(width),
            ExternalAbi::Pointer => false,
        };
        f.result_abi == if reduction { ExternalAbi::Value } else { abi }
            && f.ret_ty
                .as_ref()
                .is_some_and(|ty| accepts(ty, f.result_abi))
            && f.params.len() == arity
            && f.params.iter().enumerate().all(|(i, p)| {
                p.mode == ParamMode::ReadOnly
                    && if i == 1 && matches!(op, "cttz" | "ctlz") {
                        f.param_abi[i] == ExternalAbi::Value && named(&p.ty, "bool")
                    } else {
                        f.param_abi[i] == abi && accepts(&p.ty, abi)
                    }
            })
    }

    pub(super) fn check_external_abi(&mut self, f: &ExternFnDecl) {
        let is_std = self.module_id.starts_with("std.");
        match &f.target {
            ExternalTarget::Direct => {
                if !is_std {
                    if f.name == "__minst_live_alloc_count" {
                        if !f.params.is_empty()
                            || !f.ret_ty.as_ref().is_some_and(|ty| named(ty, "i64"))
                        {
                            self.error(
                                "E207",
                                f.span,
                                "`__minst_live_alloc_count` must have signature `() -> i64`",
                            );
                        }
                    } else if is_reserved_external_symbol(&f.name) {
                        self.error(
                            "E200",
                            f.span,
                            format!("external symbol `{}` is reserved by the runtime", f.name),
                        );
                    }
                }
            }
            ExternalTarget::Indirect => {
                if f.param_abi.first() != Some(&ExternalAbi::Pointer) {
                    self.error(
                        "E207",
                        f.span,
                        "an indirect declaration requires a leading callback address of type ptr",
                    );
                }
            }
            ExternalTarget::Symbol(s) => {
                if s.is_empty()
                    || !s.bytes().enumerate().all(|(i, b)| {
                        b.is_ascii_alphabetic()
                            || b == b'_'
                            || (i != 0 && (b.is_ascii_digit() || matches!(b, b'.' | b'$')))
                    })
                {
                    self.error("E207", f.span, "invalid external symbol name");
                } else if !is_std && is_reserved_external_symbol(s) {
                    self.error(
                        "E200",
                        f.span,
                        format!("external symbol `{s}` is reserved by the runtime"),
                    );
                } else if s.starts_with("llvm.") && !self.valid_intrinsic(f, s) {
                    self.error(
                        "E207",
                        f.span,
                        format!("unsupported LLVM intrinsic or invalid signature for '{s}'"),
                    );
                }
            }
        }
        for (p, abi) in f.params.iter().zip(&f.param_abi) {
            if *abi != ExternalAbi::Value && p.mode != ParamMode::ReadOnly {
                self.error(
                    "E203",
                    p.span,
                    "external pointer and vector parameters are passed by value",
                );
            }
            if *abi == ExternalAbi::Vector {
                self.check_vector(&p.ty);
            }
        }
        if f.result_abi == ExternalAbi::Vector
            && let Some(t) = &f.ret_ty
        {
            self.check_vector(t);
        }
    }

    fn check_vector(&mut self, ty: &TypeExpr) {
        if self.vector_layout(ty).is_none() {
            self.error(
                "E207",
                ty.span(),
                "expected a record of 2, 4, 8, 16, 32 or 64 identical integer or float fields",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    fn reject(source: &str, code: &str) {
        let errors = crate::check_source("native.ms", source);
        assert!(
            errors.iter().any(|error| error.code == code),
            "{source} must produce {code}, got {errors:?}"
        );
    }

    #[test]
    fn native_operands_require_static_sizes_paths_and_direct_functions() {
        let setup = r#"
use std.native as mem
type Owned { payload:str }
type Nested { inner:Owned }
type Guard:Drop { x:i32
fn drop(mut self){} }
fn use_text(s:str){}
fn use_nested(x:Nested){}
fn owned()->Owned{return Owned{payload:"abc"}}
fn use_guard(x:Guard){}
fn identity<T>(x:T)->T{return x}
extern fn indirect_call(p:ptr)=indirect
extern fn leading(x:u32,flag:bool)->u32="llvm.ctlz.i32"
"#;
        for (expression, code) in [
            ("mem.stack(0,1)", "E207"),
            ("mem.stack(n,4)", "E207"),
            ("mem.stack(4,n)", "E207"),
            ("mem.stack(12)", "E204"),
            ("mem.static_zero(8,3)", "E207"),
            ("mem.static_zero(8,1073741824)", "E207"),
            ("mem.literal(text)", "E207"),
            (r#"mem.literal("a{n}")"#, "E207"),
            ("mem.embed(text,8)", "E207"),
            (r#"mem.embed("",8)"#, "E207"),
            ("mem.function(use_text)", "E207"),
            ("mem.function(use_nested)", "E207"),
            ("mem.function(owned)", "E207"),
            ("mem.function(use_guard)", "E207"),
            ("mem.function(identity)", "E207"),
            ("mem.function(indirect_call)", "E207"),
            ("mem.function(mem.load_u8)", "E207"),
            ("mem.function(leading)", "E207"),
            ("mem.function(n)", "E207"),
            ("mem.function()", "E204"),
            ("map([text],mem.literal)", "E207"),
            ("leading(1,b)", "E207"),
        ] {
            reject(
                &format!(
                    "{setup}fn main(){{let n:usize=16\nlet text=\"x\"\nlet b=false\nprint({expression})\n}}"
                ),
                code,
            );
        }
    }

    #[test]
    fn native_abi_rejects_invalid_symbols_incompatible_lanes_and_intrinsics() {
        for (declaration, code) in [
            (r#"fn bad()="__minst_alloc""#, "E200"),
            (r#"fn bad()="minst.copy""#, "E200"),
            (r#"fn bad()="mc.check""#, "E200"),
            (r#"fn bad()="bad name""#, "E207"),
            ("fn bad()=indirect", "E207"),
            ("fn bad(p:usize)=indirect", "E207"),
            ("fn bad(mut p:ptr)", "E203"),
            ("fn bad(take p:vector<Pair>)", "E203"),
            ("fn bad()->vector<Mixed>", "E207"),
            ("fn bad(x:vector<Triple>)", "E207"),
            ("fn bad(x:vector<i32>)", "E207"),
            (r#"fn bad(x:i32)->i32="llvm.unused.i32""#, "E207"),
            (r#"fn bad(x:f32)->f64="llvm.sqrt.f32""#, "E207"),
            (r#"fn bad(x:i32)->i32="llvm.ctlz.i32""#, "E207"),
            (r#"fn bad(x:i32)->i32="llvm.fabs.i32""#, "E207"),
            (
                r#"fn bad(x:vector<Pair>)->f32="llvm.vector.reduce.fmax.v8f32""#,
                "E207",
            ),
            (r#"fn bad(x:vector<Pair>)->f32="llvm.fabs.v2f32""#, "E207"),
            (
                r#"fn bad(x:f32)->f32="llvm.vector.reduce.fmax.f32""#,
                "E207",
            ),
        ] {
            reject(
                &format!(
                    "type Pair{{a:f32,b:f32}}\ntype Mixed{{a:f32,b:i32}}\ntype Triple{{a:f32,b:f32,c:f32}}\nextern {declaration}"
                ),
                code,
            );
        }
    }

    #[test]
    fn reserved_external_symbols_are_enforced_for_direct_and_symbol_targets() {
        for sym in [
            "minst_main",
            "__minst_internal",
            "minst_fn_foo",
            "minst_mod_bar",
            "minst_m_baz",
        ] {
            reject(&format!("extern fn {sym}()"), "E200");
            reject(&format!(r#"extern fn alias() = "{sym}""#), "E200");
        }
        for sym in ["minst.copy", "minst_g.foo", "mc.check", "test.run"] {
            reject(&format!(r#"extern fn alias() = "{sym}""#), "E200");
        }
        // Allowed user FFI symbols and the diagnostic alloc hook continue to check cleanly.
        assert!(crate::check_source("ok.ms", "extern fn lml_exit(status: i32)").is_empty());
        assert!(
            crate::check_source("ok.ms", "extern fn __minst_live_alloc_count() -> i64").is_empty()
        );
    }

    #[test]
    fn native_embed_enforces_confinement_and_size_limit() {
        let dir = crate::output::create_temp_dir(&std::env::temp_dir(), "minst_embed_sec").unwrap();
        let outside = crate::output::write_temp_file(
            &std::env::temp_dir(),
            "minst_outside",
            ".bin",
            b"secret",
        )
        .unwrap();
        let ok_file = dir.join("ok.bin");
        std::fs::write(&ok_file, b"hello").unwrap();
        let huge_file = dir.join("huge.bin");
        {
            let f = std::fs::File::create(&huge_file).unwrap();
            f.set_len(super::MAX_EMBED_BYTES + 1).unwrap();
        }
        let main_path = dir.join("app.ms");
        let main_str = main_path.to_string_lossy().into_owned();

        // Valid relative embed inside base directory
        let ok_src = "use std.native as mem\nfn main() { print(mem.embed(\"ok.bin\", 1)) }\n";
        assert!(crate::check_source(&main_str, ok_src).is_empty());

        // Parent traversal escaping base directory is rejected
        let escape_src = format!(
            "use std.native as mem\nfn main() {{ print(mem.embed(\"../{}\", 1)) }}\n",
            outside.file_name().unwrap().to_string_lossy()
        );
        let escape_diags = crate::check_source(&main_str, &escape_src);
        assert!(
            escape_diags.iter().any(|d| d.code == "E207"),
            "{escape_diags:?}"
        );

        // Oversized (> 64 MiB) embed is rejected
        let huge_src = "use std.native as mem\nfn main() { print(mem.embed(\"huge.bin\", 1)) }\n";
        let huge_diags = crate::check_source(&main_str, huge_src);
        assert!(
            huge_diags.iter().any(|d| d.code == "E207"),
            "{huge_diags:?}"
        );

        // Symlink pointing outside base directory is rejected
        #[cfg(unix)]
        {
            let link = dir.join("escape_link.bin");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let link_src =
                "use std.native as mem\nfn main() { print(mem.embed(\"escape_link.bin\", 1)) }\n";
            let link_diags = crate::check_source(&main_str, link_src);
            assert!(
                link_diags.iter().any(|d| d.code == "E207"),
                "{link_diags:?}"
            );
        }

        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
