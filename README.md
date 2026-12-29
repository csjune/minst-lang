# minst

**Minimal, safe, AI-agent-friendly native language targeting LLVM 23 IR & Zero-CRT `lml` binaries.**

`minst` combines the strengths of [several programming languages](docs/language-influences.md) to make ownership, error handling and data flow easy to follow. It compiles `.ms` source files directly to **LLVM 23 IR (`.ll`)** and builds native executables via **`lml`** and **`lml-std`**. The default runtime uses Zero-CRT entry points.

## Highlights

- **Direct LLVM 23 IR + `lml` Zero-CRT**: zero-dependency Rust compiler emitting `lml lint`-verified LLVM 23 SSA IR, linked with `lml-std` (`lml/core`, `lml/fs`, `lml/math`, `lml/json`, `lml/thread`, `lml/compress`, `lml/net` and optional packages) via Full LTO for 5 targets (`linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `windows-aarch64`, `macos-aarch64`).
- **Deterministic RAII + Custom `Drop` (Zero `'a`, Zero GC)**: value semantics + automatic recursive droppers + move-only custom `Drop` (`type Res : Drop { fn drop(mut self) { ... } }`, backed by dynamic drop flags) reclaim containers, OS sockets (`TcpStream`), file handles (`File`), and atomics (`AtomicI64`) with zero leaks and zero double-drops.
- **Ownership and worker safety**: consume an owner with `fn finish(take self)` or exchange move-only values with `replace(mut slot, take next)` or `swap(mut a, mut b)`. [`thread.parallel_map(xs, f)` and `thread.parallel_generate(count, f)`](examples/v02_demo.ms) preserve order. The latter passes each index directly to the callback. Workers check shared captures recursively and allow `thread.AtomicI64` counters. Use [native memory checks](docs/spec.md#opt-in-native-memory-checks) to diagnose leaks, invalid releases, stale accesses, bad transfers and missed or repeated `Drop`.
- **Zig-inspired UTF-8 strings (`[:0]const u8`) + O(1) Hash `Map<K, V>`**: `%MinstStr = { ptr, i64, i64 }` preserves NUL sentinel zero-copy OS interop, while `%MinstMap` pairs `@lml_murmur_hash64a` open addressing with insertion-order preservation and automatic compaction.
- **Exhaustive `match`, Bitwise Ops & Generic Monomorphization**: compile-time `E220` exhaustiveness + `E207` arm type checks, full integer bitwise/shift operators (`&`, `|`, `^`, `<<`, `>>`, `!`), generic `type`/`enum` monomorphization, and universal structural `==`/`!=`.
- **23 built-in standard modules (`std.*`)** include the trusted [`std.native` interface](docs/spec.md#trusted-native-interfaces), Tier 1 (`str`, `list`, `fs` incl. binary & streaming `File : Drop`, `path`, `env`, `math` incl. native `f32`), Tier 2 (`io`, `time`, `rand`, `json`), Tier 3 (`compress`, `cli`, `net`), Tier 4 (`thread`, `http`, `http1`, `process`), and optional `lml-ext` modules (`gfx`, `bitmap`, `hex`, `audio`, `window`).
- **Complete Built-in Toolchain**: first-class `minst test`, canonical `minst fmt`, true `lml.json` project-mode CLI, compact embedded specs (`minst spec`, `minst spec std`), `"did you mean?"` diagnostics, and a zero-dependency LSP (`minst lsp`: diagnostics, hover, completion, definition, symbols, formatting, quick-fix code actions, references, rename, signature help).

## Quick Example

```minst
use std.compress
use std.str

type Envelope<T> {
    tag: str
    payload: T
}

fn main() -> Result<(), str> {
    let text = "  rust, zig, llvm, minst  "
        |> str.trim
        |> str.to_ascii_upper
    let gz = compress.gzip_compress_text(text)?
    let restored = compress.gzip_decompress_text(gz)?
    let env = Envelope<str> { tag: "v1", payload: restored }
    print("{env.tag}: {env.payload} ({len(gz)}B gz)")
    return ok(())
}

test "gzip round-trip" -> Result<(), str> {
    let gz = compress.gzip_compress_text("minst")?
    assert compress.gzip_decompress_text(gz)? == "minst"
    return ok(())
}
```

## Usage

Native builds need LLVM 23, `lml` and `lml-std`. Set `LLVM_BIN`, `LML_BIN` and `LML_STD_DIR` if not discovered. For the extension modules or the full test suite, check out `lml-ext` next to `lml-std` or set `LML_EXT_DIR`. The [standard library reference](docs/std-spec.md) lists module-specific requirements.

| Target | Default native link | With `use std.http` |
| --- | --- | --- |
| Linux x86-64 and ARM64 | Static ELF without libc | Dynamic CRT and OpenSSL 3 |
| Windows x64 and ARM64 | Windows SDK import libraries with no C runtime | Adds WinHTTP |
| macOS ARM64 | Apple SDK and `libSystem` | Unsupported |

`std.http1` supports plaintext JSON POST on all five targets and keeps the default link mode. Cross-linking requires the target linker and any platform SDK listed above.

```bash
cargo build --release
cargo run -- run examples/extensions.ms  # headless; no audio device or display needed

# Print the 1-page core spec or standard library reference
cargo run -- spec
cargo run -- spec std

# Scaffold a new minst + lml Zero-CRT project and use project-mode CLI
cargo run -- init my_app
cd my_app
minst check
minst fmt --check
minst test --format json
minst build -Oz
minst run

# Cross-compile the example to a static Linux ARM64 binary
cargo run -- build examples/tier3_demo.ms -o tier3_demo_arm64 --target linux-aarch64 -Oz

# Run embedded unit tests on a file or directory
cargo run -- test examples/tier3_demo.ms
cargo run -- test examples/ --memory-check -O2
cargo run -- test examples/v02_demo.ms --filter "bitwise" --seed 17 --cases 100
cargo run -- test examples/v02_demo.ms --filter "row buffer" --max-allocations 1 --max-copies 0

# Format source files canonically
cargo run -- fmt examples/ std/ --check

# Start the built-in zero-dependency LSP server over stdio
cargo run -- lsp
```

## Documentation

- [1-Page AI Agent Reference](docs/ai-spec.md) (`minst spec`)
- [Standard Library & Module Reference](docs/std-spec.md) (`minst spec std`)
- [Full v0.2 Language Specification](docs/spec.md)
