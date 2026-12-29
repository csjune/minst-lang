pub mod ast;
mod builtins;
pub mod checker;
mod constant;
pub mod diagnostic;
pub mod fmt;
mod json;
pub mod lexer;
pub mod llvm;
pub mod lml;
pub mod lsp;
pub mod module;
mod numeric;
mod output;
pub mod parser;
pub mod test_runner;
mod typed;

use checker::check_loaded_program;
use diagnostic::Diagnostic;
use llvm::LlvmCodegen;
use module::load_program;
use std::path::{Component, Path, PathBuf};

pub const AI_SPEC: &str = include_str!("../docs/ai-spec.md");
pub const STD_SPEC: &str = include_str!("../docs/std-spec.md");

#[derive(Debug)]
pub struct CompileOutput {
    pub llvm_ir: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
}

impl CompileOutput {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == diagnostic::Severity::Error)
    }
}

pub fn lint_source(file: &str, source: &str) -> Vec<Diagnostic> {
    let (loaded, diags) = load_program(file, source);
    if !diags.is_empty() {
        return diags;
    }
    checker::check_with_lints(&loaded, true).1
}

pub fn check_source(file: &str, source: &str) -> Vec<Diagnostic> {
    let (loaded, mut diags) = load_program(file, source);
    if diags.is_empty() {
        let (_, check_diags) = check_loaded_program(&loaded);
        diags.extend(check_diags);
    }
    diags
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CompileOptions {
    pub memory_check: bool,
}

pub fn compile_to_llvm_ir(file: &str, source: &str) -> CompileOutput {
    CompileOptions::default().compile(file, source)
}

pub fn compile_tests_to_llvm_ir(file: &str, source: &str) -> (CompileOutput, Vec<String>) {
    CompileOptions::default().compile_tests(file, source)
}

enum Entry<'a> {
    Program,
    Tests {
        stats: bool,
        sites: Option<&'a mut Vec<llvm::AssertionSite>>,
    },
}

impl CompileOptions {
    pub fn compile(self, file: &str, source: &str) -> CompileOutput {
        self.compile_for_output(file, source, None)
    }

    /// Check the output against every disk input in the same module snapshot.
    pub fn compile_for_output(
        self,
        file: &str,
        source: &str,
        output: Option<&Path>,
    ) -> CompileOutput {
        self.compile_for_outputs(file, source, output)
    }

    /// Native projects publish both the generated application module and a
    /// binary. Check both destinations against the same loaded input snapshot.
    pub fn compile_for_outputs<'a>(
        self,
        file: &str,
        source: &str,
        outputs: impl IntoIterator<Item = &'a Path>,
    ) -> CompileOutput {
        self.lower(file, load_program(file, source), Entry::Program, outputs)
            .0
    }

    pub fn compile_tests(self, file: &str, source: &str) -> (CompileOutput, Vec<String>) {
        // Embedders can supply a virtual file with no on-disk project.
        let context = lml::TestContext::discover(Path::new(file)).unwrap_or_default();
        self.compile_tests_in(file, source, &context, false, None)
    }

    fn compile_tests_in(
        self,
        file: &str,
        source: &str,
        context: &lml::TestContext,
        stats: bool,
        sites: Option<&mut Vec<llvm::AssertionSite>>,
    ) -> (CompileOutput, Vec<String>) {
        let input = module::load_with_reader(
            file,
            source,
            context.entry_dir.as_deref(),
            None,
            module::read_disk,
        );
        self.lower(file, input, Entry::Tests { stats, sites }, [])
    }

    fn lower<'a>(
        self,
        file: &str,
        (loaded, diagnostics): (module::LoadedProgram, Vec<Diagnostic>),
        entry: Entry<'_>,
        outputs: impl IntoIterator<Item = &'a Path>,
    ) -> (CompileOutput, Vec<String>) {
        let failed = |diagnostics| {
            (
                CompileOutput {
                    llvm_ir: None,
                    diagnostics,
                },
                Vec::new(),
            )
        };
        if !diagnostics.is_empty() {
            return failed(diagnostics);
        }
        let destinations = outputs
            .into_iter()
            .map(|path| (path, output_matches(path)))
            .collect::<Vec<_>>();
        if let Some((output, input)) = destinations.iter().find_map(|(path, matches)| {
            conflicting_input(&loaded, matches).map(|input| (path, input))
        }) {
            return failed(vec![Diagnostic::error(
                "E300",
                input,
                diagnostic::Span::new(1, 1, 0, 0),
                format!(
                    "output `{}` would overwrite source file `{}`",
                    output.display(),
                    input
                ),
            )]);
        }
        let (_, diagnostics, plan) = checker::analyze(&loaded, false);
        if !diagnostics.is_empty() {
            return failed(diagnostics);
        }
        if let Some((output, (module, path))) = destinations.iter().find_map(|(path, matches)| {
            conflicting_asset(&loaded, &plan, matches).map(|input| (path, input))
        }) {
            return failed(vec![Diagnostic::error(
                "E300",
                module,
                diagnostic::Span::new(1, 1, 0, 0),
                format!(
                    "output `{}` would overwrite embedded file `{}`",
                    output.display(),
                    path.display()
                ),
            )]);
        }
        let codegen = LlvmCodegen::new_loaded(file, &loaded)
            .with_plan(plan)
            .with_memory_check(self.memory_check);
        let result = match entry {
            Entry::Tests { stats, sites } => codegen
                .with_test_options(stats, sites)
                .emit_test_harness(&loaded),
            Entry::Program => codegen
                .emit_loaded_program(&loaded)
                .map(|ir| (ir, Vec::new())),
        };
        match result {
            Ok((ir, names)) => (
                CompileOutput {
                    llvm_ir: Some(ir),
                    diagnostics,
                },
                names,
            ),
            Err(errors) => failed(errors),
        }
    }
}

fn conflicting_asset<'a>(
    loaded: &'a module::LoadedProgram,
    plan: &'a typed::ProgramPlan,
    matches: impl Fn(&Path) -> bool,
) -> Option<(&'a str, &'a Path)> {
    loaded.modules.iter().find_map(|module| {
        let scope = plan.get(&module.id)?;
        scope
            .native_addresses
            .values()
            .find_map(|address| match address {
                typed::NativeAddress::Embed { path, .. } if matches(path) => {
                    Some((module.file.as_str(), path.as_path()))
                }
                _ => None,
            })
    })
}

fn conflicting_input(
    loaded: &module::LoadedProgram,
    matches: impl Fn(&Path) -> bool,
) -> Option<&str> {
    loaded
        .modules
        .iter()
        .filter(|m| !m.id.starts_with("std."))
        .map(|m| m.file.as_str())
        .find(|file| matches(Path::new(file)))
}

/// Compare the destination once per invocation, including aliases of existing
/// inputs and output slots that will only be created during the build.
fn output_matches(output: &Path) -> impl Fn(&Path) -> bool {
    #[cfg(unix)]
    fn identity(path: &Path) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata().ok()?;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    fn identity(path: &Path) -> Option<std::path::PathBuf> {
        path.canonicalize().ok()
    }
    let output = publication_path(output);
    let dest = identity(&output);
    let parent = if dest.is_none() {
        output.parent().and_then(identity)
    } else {
        None
    };
    move |path| {
        if output == path {
            return true;
        }
        if let Some(dest) = &dest {
            return identity(path).as_ref() == Some(dest);
        }
        parent.is_some()
            && output.file_name() == path.file_name()
            && path.parent().and_then(identity) == parent
    }
}

// A missing directory in pending/../main.ms is created when publishing a
// binary. Predict its destination without changing the filesystem. A symlink
// in the existing prefix must be followed before walking up a directory.
fn publication_path(output: &Path) -> PathBuf {
    if !output.components().any(|c| c == Component::ParentDir) {
        return output.to_owned();
    }
    let Ok(absolute) = std::path::absolute(output) else {
        return output.to_owned();
    };
    let mut path = PathBuf::new();
    for part in absolute.components() {
        if part == Component::ParentDir {
            if let Ok(real) = path.canonicalize() {
                path = real;
            }
            path.pop();
        } else {
            path.push(part);
        }
    }
    path
}
