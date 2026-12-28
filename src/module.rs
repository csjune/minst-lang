use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::Program;
use crate::diagnostic::Diagnostic;
use crate::lexer::Lexer;
use crate::parser::{EditorSites, Parser};

pub const STD_MODULES: &[(&str, &str)] = &[
    ("std.native", include_str!("../std/native.ms")),
    ("std.str", include_str!("../std/str.ms")),
    ("std.list", include_str!("../std/list.ms")),
    ("std.fs", include_str!("../std/fs.ms")),
    ("std.path", include_str!("../std/path.ms")),
    ("std.env", include_str!("../std/env.ms")),
    ("std.math", include_str!("../std/math.ms")),
    ("std.io", include_str!("../std/io.ms")),
    ("std.time", include_str!("../std/time.ms")),
    ("std.rand", include_str!("../std/rand.ms")),
    ("std.json", include_str!("../std/json.ms")),
    ("std.compress", include_str!("../std/compress.ms")),
    ("std.cli", include_str!("../std/cli.ms")),
    ("std.net", include_str!("../std/net.ms")),
    ("std.thread", include_str!("../std/thread.ms")),
    ("std.http", include_str!("../std/http.ms")),
    ("std.http1", include_str!("../std/http1.ms")),
    ("std.process", include_str!("../std/process.ms")),
    ("std.gfx", include_str!("../std/gfx.ms")),
    ("std.bitmap", include_str!("../std/bitmap.ms")),
    ("std.audio", include_str!("../std/audio.ms")),
    ("std.window", include_str!("../std/window.ms")),
    ("std.hex", include_str!("../std/hex.ms")),
];

pub fn is_known_std_short_name(name: &str) -> bool {
    STD_MODULES
        .iter()
        .any(|(id, _)| id.strip_prefix("std.") == Some(name))
}

pub fn lookup_std_source(mod_id: &str) -> Option<&'static str> {
    STD_MODULES
        .iter()
        .find(|(id, _)| *id == mod_id)
        .map(|(_, src)| *src)
}

#[derive(Debug, Clone)]
pub struct LoadedModule {
    /// `""` for the entry root module; `"std.str"`, `"utils"`, `"net.client"` for imported modules.
    pub id: String,
    /// Display file path for diagnostics.
    pub file: String,
    pub program: Program,
    /// Maps local namespace alias (e.g. `"str"`, `"cli"`, `"utils"`) -> target `module_id`.
    pub imports: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct LoadedProgram {
    /// Entry module is always at index 0, followed by all transitively imported modules.
    pub modules: Vec<LoadedModule>,
}

pub(crate) struct ModuleIndex<'a> {
    by_id: HashMap<&'a str, (usize, &'a LoadedModule)>,
}

const TYPE_DEPENDENCY_PREFIX: &str = "$dep";

impl<'a> ModuleIndex<'a> {
    pub(crate) fn new(modules: &'a [LoadedModule]) -> Self {
        Self {
            by_id: modules
                .iter()
                .enumerate()
                .map(|(i, m)| (m.id.as_str(), (i, m)))
                .collect(),
        }
    }

    pub fn get(&self, id: &str) -> Option<&'a LoadedModule> {
        self.by_id.get(id).map(|&(_, module)| module)
    }

    // Transitive dependencies can occur in returned types even if the caller
    // never imports them directly. Use an unspellable qualifier only for type
    // metadata; do not add names to source-level or editor imports.
    pub fn type_imports(&self, module: &'a LoadedModule) -> HashMap<String, String> {
        let mut names = module.imports.clone();
        if names.is_empty() {
            return names;
        }
        let mut seen = HashSet::from([module.id.as_str()]);
        let mut pending = vec![module];
        while let Some(parent) = pending.pop() {
            for id in parent.imports.values() {
                if seen.insert(id.as_str())
                    && let Some(&(index, dep)) = self.by_id.get(id.as_str())
                {
                    // Direct aliases are all visited on the first iteration.
                    if parent.id != module.id {
                        names.insert(format!("{TYPE_DEPENDENCY_PREFIX}{index}"), id.clone());
                    }
                    pending.push(dep);
                }
            }
        }
        names
    }
}

impl LoadedProgram {
    // Only for checked types. The synthetic qualifier encodes the position
    // in this snapshot, so displaying it needs no second graph traversal.
    pub(crate) fn type_dependency(&self, alias: &str) -> Option<&LoadedModule> {
        let index = alias
            .strip_prefix(TYPE_DEPENDENCY_PREFIX)?
            .parse::<usize>()
            .ok()?;
        self.modules.get(index).filter(|m| !m.id.is_empty())
    }

    pub(crate) fn index(&self) -> ModuleIndex<'_> {
        ModuleIndex::new(&self.modules)
    }

    pub fn single(file: &str, program: Program) -> Self {
        Self {
            modules: vec![LoadedModule {
                id: String::new(),
                file: file.to_string(),
                program,
                imports: HashMap::new(),
            }],
        }
    }
}

pub fn load_program(file: &str, source: &str) -> (LoadedProgram, Vec<Diagnostic>) {
    load_with_reader(file, source, None, None, read_disk)
}

pub(crate) fn read_disk(path: &Path) -> std::io::Result<Option<String>> {
    if path.is_file() {
        fs::read_to_string(path).map(Some)
    } else {
        Ok(None)
    }
}

/// The editor can supply unsaved modules. None denotes a missing file.
pub(crate) fn load_with_reader(
    file: &str,
    source: &str,
    entry_dir: Option<&Path>,
    sites: Option<&mut EditorSites>,
    read: impl FnMut(&Path) -> std::io::Result<Option<String>>,
) -> (LoadedProgram, Vec<Diagnostic>) {
    // Each dotted module id has one meaning throughout the import graph.
    // An empty parent (e.g. "main.ms") denotes the working directory.
    let base_dir = entry_dir
        .or_else(|| Path::new(file).parent())
        .unwrap_or(Path::new(""))
        .to_owned();
    let mut loader = ModuleLoader {
        read,
        base_dir,
        loaded: Vec::new(),
        loaded_ids: HashMap::new(),
        visiting: Vec::new(),
        diagnostics: Vec::new(),
    };

    loader.load_module_source(String::new(), file.to_string(), source, sites);

    // Ensure entry module (`id == ""`) is at index 0
    if let Some(pos) = loader.loaded.iter().position(|m| m.id.is_empty())
        && pos != 0
    {
        let entry = loader.loaded.remove(pos);
        loader.loaded.insert(0, entry);
    }

    (
        LoadedProgram {
            modules: loader.loaded,
        },
        loader.diagnostics,
    )
}

struct ModuleLoader<R> {
    read: R,
    base_dir: PathBuf,
    loaded: Vec<LoadedModule>,
    loaded_ids: HashMap<String, usize>,
    visiting: Vec<String>,
    diagnostics: Vec<Diagnostic>,
}

impl<R: FnMut(&Path) -> std::io::Result<Option<String>>> ModuleLoader<R> {
    fn load_module_source(
        &mut self,
        mod_id: String,
        file: String,
        source: &str,
        sites: Option<&mut EditorSites>,
    ) {
        if self.loaded_ids.contains_key(&mod_id) {
            return;
        }
        self.visiting.push(mod_id.clone());

        let (tokens, lex_diags) = Lexer::new(&file, source).tokenize();
        let mut parser = Parser::new(&file, tokens);
        self.diagnostics.extend(lex_diags);
        let parse_position = self.diagnostics.len();

        let mut imports = HashMap::new();
        let mut deps = Vec::new();

        for u in &parser.imports {
            let target_id = u.module_id();
            let local = u.local_name().to_string();
            if let Some(prev) = imports.get(&local)
                && prev != &target_id
            {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E200",
                        &file,
                        u.span,
                        format!(
                            "duplicate import alias `{}` (already bound to `{}`)",
                            local, prev
                        ),
                    )
                    .with_hint(format!(
                        "disambiguate with an alias: `use {} as <name>`",
                        target_id
                    )),
                );
                continue;
            }
            imports.insert(local, target_id.clone());
            deps.push((target_id, &u.path, u.span));
        }

        for (target_id, path_segs, span) in deps {
            if self.visiting.contains(&target_id) {
                let mut chain: Vec<String> = self
                    .visiting
                    .iter()
                    .map(|s| {
                        if s.is_empty() {
                            file.clone()
                        } else {
                            s.clone()
                        }
                    })
                    .collect();
                chain.push(target_id.clone());
                self.diagnostics.push(
                    Diagnostic::error(
                        "E218",
                        &file,
                        span,
                        format!("circular module import detected: {}", chain.join(" -> ")),
                    )
                    .with_hint("break the cycle by extracting shared items into a separate module"),
                );
                continue;
            }
            if self.loaded_ids.contains_key(&target_id) {
                continue;
            }

            if path_segs.first().map(String::as_str) == Some("std") {
                if let Some(std_src) = lookup_std_source(&target_id) {
                    let std_file = format!("<{}.ms>", path_segs.join("/"));
                    self.load_module_source(target_id, std_file, std_src, None);
                } else {
                    let avail: Vec<&str> = STD_MODULES.iter().map(|(id, _)| *id).collect();
                    let hint = if let Some(sugg) =
                        crate::diagnostic::suggest_closest(&target_id, avail.iter().copied())
                    {
                        format!(
                            "did you mean `{}`? available `std` modules: {}",
                            sugg,
                            avail.join(", ")
                        )
                    } else {
                        format!("available `std` modules: {}", avail.join(", "))
                    };
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E219",
                            &file,
                            span,
                            format!("unknown standard library module `{}`", target_id),
                        )
                        .with_hint(hint),
                    );
                }
            } else {
                let mut resolved_path = self.base_dir.clone();
                resolved_path.extend(path_segs);
                resolved_path.set_extension("ms");
                match (self.read)(&resolved_path) {
                    Ok(None) => self.diagnostics.push(
                        Diagnostic::error(
                            "E219",
                            &file,
                            span,
                            format!("cannot find module `{target_id}` (expected `{}`)", resolved_path.display()),
                        )
                        .with_hint("imports are relative to the entry file, e.g. `use net.client` loads `net/client.ms`"),
                    ),
                    Ok(Some(dep_src)) => {
                        let dep_file = resolved_path.to_string_lossy().into_owned();
                        self.load_module_source(target_id, dep_file, &dep_src, None);
                    }
                    Err(e) => {
                        self.diagnostics.push(Diagnostic::error(
                            "E219",
                            &file,
                            span,
                            format!(
                                "failed to read module `{}` at `{}`: {}",
                                target_id,
                                resolved_path.display(),
                                e
                            ),
                        ));
                    }
                }
            }
        }

        for (alias, id) in &imports {
            if let Some(&idx) = self.loaded_ids.get(id) {
                parser.index_import(alias, &self.loaded[idx].program);
            }
        }
        parser.sites = sites;
        let mut module = LoadedModule {
            id: mod_id,
            file: file.clone(),
            program: parser.program(),
            imports,
        };
        resolve_members(&mut parser, &mut module, |m, p| {
            crate::checker::angle_fields(&self.loaded, m, &p.ambiguous_members)
        });
        self.diagnostics
            .splice(parse_position..parse_position, parser.diagnostics);
        self.visiting.pop();
        self.loaded_ids.insert(module.id.clone(), self.loaded.len());
        self.loaded.push(module);
    }
}

// For a chain of inferred receivers, each call can depend on the previous
// argument grouping. Try all unresolved comparisons together once, keeping
// the parse only if the checker proves every one is a field. Otherwise make
// progress with the confirmed sites alone, using the original token snapshot.
fn resolve_members(
    parser: &mut Parser<'_>,
    module: &mut LoadedModule,
    mut classify: impl FnMut(&LoadedModule, &Parser<'_>) -> crate::checker::AngleFields,
) {
    let mut tried_batch = false;
    while parser.diagnostics.is_empty() && !parser.ambiguous_members.is_empty() {
        let fields = classify(module, parser);
        if fields.confirmed.is_empty() {
            break;
        }
        if !tried_batch && fields.unresolved.len() > 1 {
            tried_batch = true;
            module.program = parser.reparse_fields(fields.confirmed, fields.unresolved.clone());
            if parser.diagnostics.is_empty()
                && classify(module, parser).confirmed == fields.unresolved
            {
                break;
            }
            module.program = parser.reparse_fields(HashSet::new(), HashSet::new());
        } else {
            module.program = parser.reparse_fields(fields.confirmed, HashSet::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependent_comparisons_and_methods_use_two_provisional_checks() {
        let mut source = String::from(
            r#"type limit { n:i32 }
type Row { n:i32 }
type Other { fn n<a,b>(self, x:a)->a { return x } }
fn gate<t>(a:bool,b:bool,x:t)->t { return x }
fn mixed<t>(y:limit,a:bool,b:bool,x:t)->t { return x }
fn copy<t>(x:t)->t { return x }
fn main() {
    let limit=2
    let x=limit{n:1}
    let p0=Row{n:1}
    let m0=Other{}
"#,
        );
        for i in 0..16 {
            let next = i + 1;
            source.push_str(&format!(
                "let p{next}=gate(p{i}.n<limit,limit>(p{i}.n),p{i})\n\
                 let v{i}=copy(m{i}.n<limit,limit>(x))\n\
                 let m{next}=mixed(m{i}.n<limit,limit>(x),v{i}.n<limit,limit>(p{next}.n),m{i})\n"
            ));
        }
        source.push('}');
        let (tokens, ds) = Lexer::new("chain.ms", &source).tokenize();
        assert!(ds.is_empty(), "{ds:?}");
        let mut parser = Parser::new("chain.ms", tokens);
        let mut loaded = LoadedProgram::single("chain.ms", parser.program());
        let mut passes = 0;
        resolve_members(&mut parser, &mut loaded.modules[0], |m, p| {
            passes += 1;
            crate::checker::angle_fields(&[], m, &p.ambiguous_members)
        });
        assert_eq!(passes, 2);
        assert!(parser.diagnostics.is_empty(), "{:?}", parser.diagnostics);
        let (_, ds) = crate::checker::check_loaded_program(&loaded);
        assert!(ds.is_empty(), "{ds:?}");
    }

    #[test]
    fn type_views_cover_reachable_modules_once_without_importing_siblings() {
        let (loaded, ds) = load_with_reader(
            "main.ms",
            "use outer\nuse sibling\nuse leaf as explicit\nuse leaf as alias",
            None,
            None,
            |file| {
                Ok(Some(
                    match file.file_stem().unwrap().to_str().unwrap() {
                        "outer" => "use left\nuse right",
                        "left" | "right" => "use leaf",
                        "leaf" | "sibling" => "",
                        _ => unreachable!(),
                    }
                    .into(),
                ))
            },
        );
        assert!(ds.is_empty(), "{ds:?}");
        let modules = loaded.index();
        let imports = |id| modules.type_imports(modules.get(id).unwrap());
        assert!(imports("sibling").is_empty());
        assert!(imports("leaf").is_empty());
        assert_eq!(imports("left").len(), 1);
        let outer = imports("outer");
        assert_eq!(outer.len(), 3);
        let (alias, _) = outer.iter().find(|(_, m)| *m == "leaf").unwrap();
        assert_eq!(loaded.type_dependency(alias).unwrap().id, "leaf");
        assert!(loaded.type_dependency("leaf").is_none());
        assert!(loaded.type_dependency("$dep0").is_none());
        let root = imports("");
        assert_eq!(root.len(), 6);
        assert_eq!(root["explicit"], "leaf");
        assert_eq!(root["alias"], "leaf");
    }
}
