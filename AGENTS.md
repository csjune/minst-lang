# AGENTS.md — minst-lang

Project guidelines for AI agents working on `csjune/minst-lang`.

## Project Purpose

`minst` is a minimal, immutable-by-default Rust-inspired programming language designed primarily for AI coding agents. It compiles `.ms` source files directly to **LLVM 23 IR (`.ll`)** and builds **Zero-CRT / Zero-libc** native executables via **`lml`** and **`lml-std`**.

Core invariants — do NOT break these without explicit user approval:
- **Direct LLVM 23 IR backend + `lml` Zero-CRT**: emit clean LLVM 23 SSA IR (`src/llvm/*.rs`, opaque `ptr`, `lml lint`-clean entry-block `alloca`s and exact `0x...` IEEE-754 hex float literals) linking against `lml-std` (`lml/core`, `lml/fs`, `lml/math`, `lml/json`, `lml/thread`, `lml/compress`, `lml/net`) with zero `libc` dependency (`lml/http` linked on-demand only when `std.http` is imported).
- **Zig-style `str` (`[:0]const u8`) + deterministic RAII & custom `Drop`**: every `%MinstStr = { ptr, i64, i64 }` (`ptr`, `len`, `cap`) MUST maintain `ptr[len] == 0` (sentinel NUL excluded from `len`) and `cap == 0` for static literals / `cap > 0` for heap-owned buffers. All owned heap containers (`str`, `[T]`, O(1) hash `Map<K, V>`, `T?`, `Result<T, E>`, `type`, recursive `enum`) and custom `Drop` types (`TcpStream`, `File`, `AtomicI64`) MUST be deterministically freed/dropped on scope exit, `return`, `break`, `continue`, `?`, overwrite, and removal with zero leaks and zero double-drops.
- **No macros** in `minst` syntax. Replace macro use cases with first-class syntax/builtins (`test "..." { ... }`, `assert`, `print`, interpolation, universal `==`/`!=`, `clone(x)`, `len(x)`, `is_empty(x)`, `contains(x, value)`).
- **No lifetime annotations (`'a`)** in `minst` syntax. Preserve value semantics and explicit parameter modes (`default`, `mut`, `take`).
- **One canonical way**: no redundant syntax (`if let`, `while let`, `where`, `::`, semicolons, `mod`, `*` wildcard imports). All `std.*` modules require explicit `use std.<name>`.
- **Compact embedded specs**: keep `docs/ai-spec.md` strictly `< 4000` bytes (`minst spec`) and `docs/std-spec.md` concise (`minst spec std`).
- **Zero external crate dependencies** in the core Rust compiler (`Cargo.toml`), keeping builds instant and self-contained.

## Syntax evolution during active development

Backward compatibility with existing `minst` syntax is not a requirement. Choose the better design even when it breaks existing source. Do not keep redundant spellings or aliases solely for compatibility. When replacing syntax, migrate affected code, examples, specs, tests and tooling together and briefly explain the change.

## minst API naming

- Follow `docs/spec.md` §9: `snake_case` functions and methods, `UPPER_SNAKE_CASE` module constants, explicit `pub` fields and `pub fn` methods for external access. Preserve external ABI spellings.
- Name actions with base verbs, even when they report success. Use `is_` for states, `has_` for possession, and third-person verbs for relations (`contains`, `exists`, `matches_size`). Keep quantifiers (`any`, `all`) and established math/industry names.
- Name properties and quantities with nouns (`len`, `_count`, `_size`); use `to_`/`from_` for conversions, `as_` for type interpretation, `next_` for sequential draws and `new` or a mode (`seeded`, `open`, `connect`) for constructors. Do not infer semantics from `bool` alone.

## Keep the lml toolchain current

Before working on minst, check the actual `lml`, `lml-std`, and `lml-ext` checkouts selected by the environment or default discovery. Fetch their upstream default branches (including submodules), fast-forward clean tracking checkouts only, and verify the selected revisions again before final validation. Preserve local changes, unrelated branches and diverging history; report any blocked update. Bootstrap the selected `lml` against current `lml-std` when inputs change or the binary's provenance is uncertain. Run `lml lint` and use the refreshed tools and a fresh build workspace for native tests. This is a development workflow: never fetch or rewrite user dependencies implicitly during a compiler invocation.

## Build & Test Rules

- Build with `cargo build` / `cargo test` (never set `CARGO_INCREMENTAL=0`).
- If `sccache` is on `PATH` and working, prefix with `RUSTC_WRAPPER=sccache`; otherwise build normally.
- Requires LLVM 23 toolchain (`clang-23`, `opt-23`, `ld.lld-23`, `llvm-readobj-23`), `lml`, and `lml-std` (`LML_BIN` / `LML_STD_DIR` or default paths) for Zero-CRT native compilation tests.
- Any syntax, stdlib, or lowering change MUST update:
  1. `docs/spec.md`, `docs/ai-spec.md` (keeping `< 4000` bytes), and `docs/std-spec.md`
  2. Unit & end-to-end integration tests in `tests/integration/` (including `opt-23 -passes=verify`, `lml lint`, Zero-CRT `lml build`, binary execution, and RAII zero-leak checks)
  3. Examples in `examples/` if affected.

## Intentional Design Invariants (Do Not Revert Without Approval)

- **Float map keys vs IEEE `==`**: `Map` key hashing and probing canonicalize `-0.0` to `+0.0` and treat all `NaN` payloads as equal (including inside compound keys) to preserve map invariants, while ordinary `f32`/`f64` `==` / `!=` strictly follow IEEE 754 (`NaN != NaN`).
- **Private OS handles**: `std.fs.File.fd` and `std.net.TcpStream.fd` stay private (matching `TcpListener`, `AtomicI64`, `Window`, `Playback`) so safe code cannot forge or double-close OS file descriptors.
- **Tagged-union `enum` + short-circuit pattern checks**: `enum` values use aligned tagged-union layouts (`{ i32, [N x i64/i32/i16/i8] }`); every nested pattern check (`SomePat`, `OkPat`, `ErrPat`, `Variant`) MUST branch on the tag before reading or testing inner payloads.
- **Reserved external symbols**: user `extern fn` declarations reject runtime-reserved prefixes (`minst_main`, `__minst_`, `minst_fn_`, `minst_mod_`, `minst_m_`, `minst.`, `minst_g.`, `mc.`, `test.`), while `lml_*` remains allowed as the documented `lml-std`/`lml-ext` FFI namespace.

## Compiler Pipeline

`source (.ms)` → `module loader (1 file = 1 module + embedded std/*.ms)` → `lexer` → `parser` → `ast` → `checker` → `typed` (module-local `ExprId` for values, queries, callbacks and operands; `Span` for diagnostics; check every contextual width and unresolved constructor before LLVM) → `llvm (.ll, @minst_main)` → `lml lint + lml build (+ lml-std, Full LTO, Zero-CRT check)` → native binary

- Embedded standard library modules live in `std/*.ms` (Tier 1: `str`, `list`, `fs`, `path`, `env`, `math`; Tier 2: `io`, `time`, `rand`, `json`; Tier 3: `compress`, `cli`, `net`; Tier 4: `thread`, `http`) and are registered in `src/module.rs`.
- `src/builtins.rs` defines collection queries and receiver-specific methods shared by the checker and LLVM. Keep their signatures in sync there; never infer mutability from a method name alone.
- `src/llvm/` splits LLVM 23 IR codegen into cohesive submodules (`mod`, `types`, `layout`, `runtime`, `hash`, `clone`, `eq`, `drop`, `stmt`, `expr`, `calls`, `intrinsics`, `collections`, `toolchain`).
- `src/lml.rs` handles `lml` / `lml-std` / LLVM discovery, cross-process workspace locking (`CrossProcessLock`), 5-target Zero-CRT + on-demand HTTP shims, `lml lint`, `lml build`, true project-mode `lml.json` builds, cross-target builds, and `minst init`.
- `src/test_runner.rs` powers `minst test` (isolated subprocess execution, `--filter`, `--format text|json`).
- `src/fmt.rs` powers `minst fmt` (canonical comment- and pipeline-preserving 4-space formatter with `--check`).
- `src/lsp.rs` implements the zero-dependency JSON-RPC 2.0 LSP server (`minst lsp`: diagnostics, hover, completion, definition, symbols, formatting, quick-fix code actions, references, rename, signature help).
- Diagnostics live in `src/diagnostic.rs` and must always support both rich source-snippet `--format text` (with `"did you mean?"` suggestions) and structured `--format json`.
- Error codes follow prefixes:
  - `E1xx`: Lexer / syntax errors (`E109` prefix `&`, `E116` wildcard import, `E124` Rust closures, etc.)
  - `E2xx`: Semantic / type / borrow / module errors (`E207` type & match arm mismatch, `E214` aliasing, `E215` move, `E216` private access, `E217` missing `use std.*`, `E218` cycle, `E219` missing module, `E220` non-exhaustive `match`)
  - `E3xx`: LLVM codegen / `lml` backend errors
