//! Full-sync editor snapshots. Module loading visits transitive and missing
//! paths, so a newly opened, never-saved file can resolve an earlier E219.
use super::{
    JsonVal, Positions, compute_line_starts, diagnostic_to_lsp, path_to_uri, uri_to_path,
    write_rpc_notification,
};
use crate::{
    checker::bindings::Index,
    diagnostic::Diagnostic,
    module::{LoadedProgram, load_with_reader, read_disk},
    parser::EditorSites,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    time::SystemTime,
};

type Stamp = Option<(SystemTime, u64)>;
fn stamp(path: &Path) -> Stamp {
    let m = path.metadata().ok()?;
    Some((m.modified().ok()?, m.len()))
}

fn key(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    // Canonicalize the nearest existing parent for files not yet saved.
    for base in absolute.ancestors() {
        if let Ok(real) = base.canonicalize() {
            let mut result = real;
            for part in absolute.strip_prefix(base).unwrap().components() {
                if part == std::path::Component::ParentDir {
                    result.pop();
                } else {
                    result.push(part);
                }
            }
            return result;
        }
    }
    absolute
}

pub(super) struct Snapshot {
    pub loaded: LoadedProgram,
    pub sites: EditorSites,
    pub diagnostics: Vec<Diagnostic>,
    pub index: Option<Rc<Index>>,
    pub targets: HashMap<String, (String, String)>,
    pub line_starts: Rc<[usize]>,
    target_line_starts: HashMap<String, Rc<[usize]>>,
    dependencies: HashSet<PathBuf>,
    disk: HashMap<PathBuf, Stamp>,
}

impl Snapshot {
    pub(super) fn positions<'a>(&self, source: &'a str) -> Positions<'a> {
        Positions::from_cached(source, &self.line_starts)
    }

    pub(super) fn target_positions<'a>(&self, file: &str, source: &'a str) -> Positions<'a> {
        if let Some(starts) = self.target_line_starts.get(file) {
            Positions::from_cached(source, starts)
        } else {
            Positions::new(source)
        }
    }
}

#[derive(Default)]
pub(super) struct LspState {
    pub docs: HashMap<String, String>,
    open_paths: HashMap<PathBuf, String>,
    // Open nested documents inherit the directory of an importing entry.
    entry_dirs: HashMap<String, PathBuf>,
    versions: HashMap<String, i64>,
    cache: RefCell<HashMap<String, Rc<Snapshot>>>,
}

impl LspState {
    // Keep the editor-provided URI for outgoing locations even when a client
    // spells a later request differently (percent escapes, localhost, ./).
    pub(super) fn owner<'a>(&'a self, uri: &'a str) -> &'a str {
        if self.docs.contains_key(uri) {
            return uri;
        }
        self.open_paths
            .get(&key(Path::new(&uri_to_path(uri))))
            .map_or(uri, String::as_str)
    }

    pub fn source(&self, uri: &str) -> Option<&String> {
        self.docs.get(self.owner(uri))
    }

    pub fn build(&self, uri: &str, source: &str) -> Snapshot {
        let mut targets = HashMap::new();
        let mut target_line_starts = HashMap::new();
        let mut dependencies = HashSet::new();
        let mut disk = HashMap::new();
        let mut sites = EditorSites::default();
        let entry_dir = self.entry_dirs.get(self.owner(uri)).map(PathBuf::as_path);
        let (loaded, mut diagnostics) = load_with_reader(
            &uri_to_path(uri),
            source,
            entry_dir,
            Some(&mut sites),
            |path| {
                let id = key(path);
                dependencies.insert(id.clone());
                let (target, text) = if let Some(open) = self.open_paths.get(&id) {
                    (open.clone(), self.docs[open].clone())
                } else {
                    disk.insert(path.to_owned(), stamp(path));
                    let Some(src) = read_disk(path)? else {
                        return Ok(None);
                    };
                    (path_to_uri(&path.to_string_lossy()), src)
                };
                let file_key = path.to_string_lossy().into_owned();
                target_line_starts.insert(file_key.clone(), compute_line_starts(&text));
                targets.insert(file_key, (target, text.clone()));
                Ok(Some(text))
            },
        );
        let index = if diagnostics.is_empty() {
            let (index, checks) = Index::analyze(&loaded);
            diagnostics.extend(checks);
            index.map(Rc::new)
        } else {
            None
        };
        Snapshot {
            loaded,
            sites,
            diagnostics,
            index,
            targets,
            line_starts: compute_line_starts(source),
            target_line_starts,
            dependencies,
            disk,
        }
    }

    pub fn analysis(&self, uri: &str, source: &str) -> Rc<Snapshot> {
        let uri = self.owner(uri);
        if let Some(snapshot) = self.cache.borrow().get(uri)
            && snapshot.disk.iter().all(|(file, old)| stamp(file) == *old)
        {
            return Rc::clone(snapshot);
        }
        let snapshot = Rc::new(self.build(uri, source));
        self.cache
            .borrow_mut()
            .insert(uri.to_string(), Rc::clone(&snapshot));
        snapshot
    }

    fn refresh(&mut self, writer: &mut impl Write, uri: &str, path: &Path) -> io::Result<()> {
        // Outer entries first, regardless of the order files were opened.
        // Each snapshot already lists transitive dependencies, so nested
        // views never need to infer a new root for their own imports.
        let mut open: Vec<_> = self
            .open_paths
            .iter()
            .map(|(file, owner)| (file.components().count(), owner, file))
            .collect();
        open.sort_unstable();
        let previous = std::mem::take(&mut self.entry_dirs);
        // At a given depth an independent sibling can import a document
        // that was already reached from an outer entry. Resolve those roots
        // first, regardless of filenames or the order documents were opened.
        for level in open.chunk_by_mut(|left, right| left.0 == right.0) {
            level.sort_by_key(|(_, root, _)| self.entry_dirs.contains_key(*root));
            for &(_, root, file) in level.iter() {
                let source = &self.docs[root];
                let cache = self.cache.get_mut();
                let changed = root == uri
                    || previous.get(root) != self.entry_dirs.get(root)
                    || cache
                        .get(root)
                        .is_none_or(|s| s.dependencies.contains(path));
                let snapshot = if changed {
                    cache.remove(root);
                    self.analysis(root, source)
                } else {
                    Rc::clone(&cache[root])
                };
                if !self.entry_dirs.contains_key(root)
                    && let Some(dir) = file.parent()
                {
                    for dep in &snapshot.dependencies {
                        if dep.starts_with(dir)
                            && let Some(child) = self.open_paths.get(dep)
                        {
                            if dep.parent() == Some(dir) {
                                self.entry_dirs.remove(child);
                            } else {
                                self.entry_dirs.insert(child.clone(), dir.to_owned());
                            }
                        }
                    }
                }
                if !changed {
                    continue;
                }
                let lines = snapshot.positions(source);
                let file = uri_to_path(root);
                let diagnostics = snapshot
                    .diagnostics
                    .iter()
                    .filter(|d| d.file == file)
                    .map(|d| diagnostic_to_lsp(&lines, d))
                    .collect();
                let mut params = vec![
                    ("uri", JsonVal::Str(root.clone())),
                    ("diagnostics", JsonVal::Arr(diagnostics)),
                ];
                if let Some(v) = self.versions.get(root) {
                    params.push(("version", JsonVal::Num(*v)));
                }
                write_rpc_notification(
                    writer,
                    "textDocument/publishDiagnostics",
                    JsonVal::obj(params),
                )?;
            }
        }
        Ok(())
    }

    pub fn open(
        &mut self,
        writer: &mut impl Write,
        uri: &str,
        text: &str,
        version: Option<i64>,
    ) -> io::Result<()> {
        let old = self.owner(uri).to_owned();
        if old != uri {
            self.forget(writer, &old)?;
        }
        self.versions.remove(uri);
        self.change(writer, uri, text, version)
    }

    pub fn change(
        &mut self,
        writer: &mut impl Write,
        uri: &str,
        text: &str,
        version: Option<i64>,
    ) -> io::Result<()> {
        let owner = self.owner(uri).to_owned();
        let uri = owner.as_str();
        if let Some(v) = version {
            if self.versions.get(uri).is_some_and(|old| v <= *old) {
                return Ok(());
            }
            self.versions.insert(uri.to_string(), v);
        }
        let id = key(Path::new(&uri_to_path(uri)));
        self.open_paths.insert(id.clone(), uri.to_string());
        self.docs.insert(uri.to_string(), text.to_string());
        self.refresh(writer, uri, &id)
    }

    pub fn save(
        &mut self,
        writer: &mut impl Write,
        uri: &str,
        text: Option<&str>,
    ) -> io::Result<()> {
        let owner = self.owner(uri).to_owned();
        let uri = owner.as_str();
        if let Some(text) = text
            && self.docs.contains_key(uri)
        {
            return self.change(writer, uri, text, None);
        }
        self.disk_change(writer, uri)
    }

    pub fn disk_change(&mut self, writer: &mut impl Write, uri: &str) -> io::Result<()> {
        self.refresh(writer, uri, &key(Path::new(&uri_to_path(uri))))
    }

    pub fn close(&mut self, writer: &mut impl Write, uri: &str) -> io::Result<()> {
        let owner = self.owner(uri).to_owned();
        let path = key(Path::new(&uri_to_path(&owner)));
        self.forget(writer, &owner)?;
        self.refresh(writer, &owner, &path)
    }

    fn forget(&mut self, writer: &mut impl Write, uri: &str) -> io::Result<()> {
        self.cache.get_mut().remove(uri);
        self.docs.remove(uri);
        self.open_paths.retain(|_, owner| owner != uri);
        self.versions.remove(uri);
        write_rpc_notification(
            writer,
            "textDocument/publishDiagnostics",
            JsonVal::obj(vec![
                ("uri", JsonVal::Str(uri.to_string())),
                ("diagnostics", JsonVal::Arr(vec![])),
            ]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_documents_follow_their_open_entry_in_either_order() {
        let dir = std::env::temp_dir().join(format!("minst nested {}", std::process::id()));
        let uri = |name: &str| path_to_uri(dir.join(name).to_str().unwrap());
        let (app, model, data, other) = (
            uri("main.ms"),
            uri("one/model.ms"),
            uri("one/data.ms"),
            uri("other.ms"),
        );
        let main = "use one.model\nfn main() { print(model.value()) }";
        let layer = "use one.data\npub fn value()->i32 { return data.number() }";
        let leaf = "pub fn number()->i32 { return 1 }";
        let docs = [(&app, main), (&model, layer), (&data, leaf)];
        for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
            let mut state = LspState::default();
            let mut wire = Vec::new();
            state
                .open(&mut wire, &other, "fn main() {}", Some(1))
                .unwrap();
            let stable = state.analysis(&other, "fn main() {}");
            for i in order {
                let (uri, source) = docs[i];
                state.open(&mut wire, uri, source, Some(1)).unwrap();
            }
            let check = |state: &LspState| {
                let snapshot = state.analysis(&model, layer);
                assert!(
                    snapshot.diagnostics.is_empty(),
                    "{:?}",
                    snapshot.diagnostics
                );
                assert!(
                    snapshot
                        .targets
                        .values()
                        .any(|(file, text)| file == &data && text == leaf)
                );
                assert!(state.build(&model, layer).index.is_some());
            };
            let detached = |state: &LspState| {
                assert!(
                    state
                        .analysis(&model, layer)
                        .diagnostics
                        .iter()
                        .any(|d| d.code == "E219")
                );
            };
            check(&state);
            state
                .change(&mut wire, &app, "fn main() {}", Some(2))
                .unwrap();
            detached(&state);
            state.change(&mut wire, &app, main, Some(3)).unwrap();
            check(&state);
            state.close(&mut wire, &app).unwrap();
            detached(&state);
            assert!(Rc::ptr_eq(&stable, &state.analysis(&other, "fn main() {}")));
        }
    }

    #[test]
    fn a_nearer_open_entry_overrides_an_outer_import_root_until_closed() {
        let dir = std::env::temp_dir().join(format!("minst roots {}", std::process::id()));
        let uri = |name: &str| path_to_uri(dir.join(name).to_str().unwrap());
        let app = uri("main.ms");
        let model = uri("one/model.ms");
        let data = uri("data.ms");
        let local = uri("one/data.ms");
        let layer = "use data\npub fn read()->i32{return data.value()}";
        for name in ["one/a.ms", "one/z.ms"] {
            let nearest = uri(name);
            let docs = [
                (&app, "use one.model\nfn main(){print(model.read())}"),
                (&nearest, "use model\nfn main(){print(model.read())}"),
                (&model, layer),
                (&data, "pub fn value()->i32{return 10}"),
                (&local, "pub fn value()->i32{return 20}"),
            ];
            for order in [[0, 1, 2, 3, 4], [4, 3, 2, 1, 0]] {
                let mut state = LspState::default();
                let mut wire = Vec::new();
                for i in order {
                    let (uri, source) = docs[i];
                    state.open(&mut wire, uri, source, Some(1)).unwrap();
                }
                let check = |state: &LspState, expected: &str| {
                    let snap = state.analysis(&model, layer);
                    assert!(snap.diagnostics.is_empty(), "{:?}", snap.diagnostics);
                    assert!(
                        snap.targets.values().any(|(uri, _)| uri == expected),
                        "{name}: {expected}"
                    );
                };
                check(&state, &local);
                state
                    .change(&mut wire, &nearest, "fn main(){}", Some(2))
                    .unwrap();
                check(&state, &data);
                state
                    .change(&mut wire, &nearest, docs[1].1, Some(3))
                    .unwrap();
                check(&state, &local);
                state.close(&mut wire, &nearest).unwrap();
                check(&state, &data);
                state.close(&mut wire, &app).unwrap();
                check(&state, &local);
            }
        }
    }

    #[test]
    fn snapshots_handle_missing_and_transitive_files_without_rebuilding_unrelated_roots() {
        let mut state = LspState::default();
        let mut wire = Vec::new();
        let dir = std::env::temp_dir().join(format!("minst overlay {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let uri = |name: &str| path_to_uri(dir.join(name).to_str().unwrap());
        let (a, b, c, d) = (
            uri("app.ms"),
            uri("helper.ms"),
            uri("leaf.ms"),
            uri("independent.ms"),
        );
        let text = "use helper\nfn main() { print(helper.call()) }\n";
        let util = "use leaf\npub fn call() -> i32 { return leaf.number() }\n";
        let unrelated = "fn main() {}";
        state.open(&mut wire, &a, text, Some(1)).unwrap();
        state.open(&mut wire, &d, unrelated, Some(1)).unwrap();
        let stable = state.analysis(&d, unrelated);
        assert!(
            state
                .analysis(&a, text)
                .diagnostics
                .iter()
                .any(|d| d.code == "E219")
        );
        state.open(&mut wire, &b, util, Some(1)).unwrap();
        state
            .open(&mut wire, &c, "pub fn number()->i32{return 42}", Some(2))
            .unwrap();
        let valid = state.analysis(&a, text);
        assert!(valid.diagnostics.is_empty(), "{:?}", valid.diagnostics);
        assert!(Rc::ptr_eq(&valid, &state.analysis(&a, text)));
        assert!(valid.index.is_some());
        state.change(&mut wire, &c, "", Some(1)).unwrap();
        assert!(
            Rc::ptr_eq(&valid, &state.analysis(&a, text)),
            "stale change"
        );
        state
            .change(&mut wire, &c, "pub fn missing() -> i32 {return 0}", Some(3))
            .unwrap();
        assert!(!state.analysis(&a, text).diagnostics.is_empty());
        state.close(&mut wire, &c).unwrap();
        assert!(
            state
                .analysis(&a, text)
                .diagnostics
                .iter()
                .any(|d| d.code == "E219")
        );
        let path = dir.join("leaf.ms");
        std::fs::write(&path, "pub fn number() -> i32 {return 2}").unwrap();
        assert!(state.analysis(&a, text).diagnostics.is_empty());
        std::fs::remove_file(&path).unwrap();
        state.disk_change(&mut wire, &c).unwrap();
        assert!(
            state
                .analysis(&a, text)
                .diagnostics
                .iter()
                .any(|d| d.code == "E219")
        );
        assert!(Rc::ptr_eq(&stable, &state.analysis(&d, unrelated)));
        std::fs::remove_dir(dir).unwrap();
    }
}
