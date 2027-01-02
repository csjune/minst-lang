# minst — Standard Library & Module Reference (v0.2)

`parse<i64>`/`parse<f64>` may read a `str.slice(s, start, end) ?? ""` range directly. Both bounds evaluate before the input owner drops, including cleanup if a bound exits early. Stored and returned slices remain independent NUL-terminated values. Each interpolation fragment retains its text before the next expression runs.

`parse<T>(s)` accepts integers, floats and `bool`. The same restriction applies to generic wrappers and callbacks at each instantiation.

`parse<f32>` and `parse<f64>` round a complete decimal string directly to the target width. Whitespace, NaN, infinity and overflow to infinity yield `err("invalid float")`.

`print("{'{'}")` prints a literal brace. `minst fmt` preserves quoted characters and comments inside interpolation.

Tests can call the parameterless `main()`. Both return `()` or `Result<(), str>`. A test can also declare read-only integer or boolean inputs.

Handle fallible calls like `fs.write_text(path, body)?`. `minst lint` warns about discarded `Result` calls (`W206`). Use `let _ = ...` for intentional discards.

Only functions, methods, constructors and lambdas are callable. Direct lambda inputs are read-only. Direct calls and `tap` invoke the callback once. An empty collection skips its callback, so assignments inside it cannot restore moved bindings after the call. Value-returning callbacks must return on every path. A value `match` arm must supply its result or exit. Generic functions and callbacks need explicit arguments for types the inputs cannot determine. Bounds also apply to nested types. `size_of<T>()` checks the layout without instantiating cleanup. Generic storage checks the destructors of nested payloads. `Ord` accepts numbers, `bool`, `char` and `str`. In `filter_map(some(_?))`, `(x) => some(x?)` and `(x) => { return some(x?) }`, `?` exits only the callback; `filter_map` skips the missing item. Typed numeric inputs require matching types or explicit `as` conversions. Float-to-integer casts truncate and saturate (NaN becomes zero). Floating `%` agrees with `math.fmod` or `math.fmod_f32`. This includes `json.Value` payloads: every literal must fit after substitution.

For `type row<T> { value: T }`, `map(xs, (n) => row { value: n })` infers the record argument from each element. Pass the same type explicitly with `list.zip<row<i32>, row<i32>>(left, right)`. Parenthesize a generic callee to disambiguate shadowed names, as in `(pick<row, row>)(x)` or `(p.pick<row, row>)(x)`.

`get([none, some(4)], 1)` returns `some(some(4))`: `get` adds its own optional layer. `map([], (n: i32) => n + 1)` produces an empty `[i32]` without calling the callback. `fold([1], none, (a, n) => some(n))` infers an `i32?` accumulator. Annotate `a: i32?` to read it when starting with `none`. Direct lambda calls and `tap` also use parameter types for literals and partial constructors.

`for i, x in xs` gives a `usize` index (as in `0..len(xs)`). `for k, v in m` visits live entries in insertion order without a key list. Both borrow the collection read-only.

`minst` pairs a pure `.ms` standard library with the **`lml` + `lml-std`** LLVM 23 runtime and deterministic scope-based RAII memory reclamation. Default Zero-CRT links use static ELF without libc on Linux, Windows SDK import libraries on Windows, and the Apple SDK with `libSystem` on macOS ARM64.

A function can return an owned local inside `some`, `ok` or `err` without copying it. Returning a borrowed argument preserves the caller’s value.

`xs.push(resource)` and `m.insert(k, resource)` move a named `Drop` resource. Iterate to read such map values; `get` would require copying them.

`swap(mut a, mut b)` exchanges disjoint writable places of the same type. `let old = replace(mut slot, take next)` transfers the old value without copying. Omit `take` for a fresh value or Copy primitive, as in `replace(mut slot, json.Value.Null)`. Neither builtin is atomic. `str.replace` is unrelated.

`thread.parallel_generate`, `parallel_map`, `parallel_for` and `parallel_for_2d` join before returning. Captures must be read-only and structurally `Share` (`E214`), including nested fields. Use `<T: Share>` for generic read-only worker inputs. `Window` and `Playback` stay on their creating thread. `thread.AtomicI64` can be shared even inside a record through its methods.

`env.get("HOST") ?? "localhost"` selects a lazy default. `opt?.read<T>(arg)` skips the method and its argument when `opt` is `none`. `let some(n) = json.as_i64(v) else { return }` exits on a failed pattern.

`xs |> try_map((v) => if v > 0 { ok(v) } else { err("not positive") })` infers the same result as an explicit callback with two `return`s. The first `err` still stops the traversal. `none ?? 5` gets its type from the default; `none ?? none` needs an annotation.

`map(xs, f)` preserves length and input order. It can size the output buffer before calling `f`. Use `words |> try_map(parse<i32>)?` for fail-fast parsing, `values |> filter_map(json.as_i64)` to collect only integers, or `xs |> tap((v) => eprint(len(v)))` to inspect a stage without changing its value.

`filter(xs, pred)` copies matches and requires copyable elements. Use `for` or `filter_map` with move-only inputs. Reading a temporary Drop owner's field in a loop, match, optional chain or list callback keeps the parent alive through the read.

External calls borrow buffers only for the call unless a snapshot is explicitly made. Required allocation failure exits with status 71. See `docs/ffi-safety.md`.

## 1. Modules, Visibility & FFI
- `pub const SIZE: usize = 4 * 1024` exports `module.SIZE` as `usize`. Plain `const` stays private.
- For `list.first(xs)?` return an optional; for `fs.read_text(path)?` return a `Result` with the same error type. Use `match` to convert failures. Integer patterns, including those inside `some` and `ok`, compare by value (`-0` and `0` overlap).
- Borrow arguments by default. For consuming parameters write `take xs` to move, or `clone(xs)` to retain the original. A method declared with `take self` consumes its receiver in `job.finish()`. `minst lint` flags redundant copies.
- **1 file = 1 module**: `use geo.point` loads `geo/point.ms` relative to the entry file, including in nested modules. Returned types keep their identity through indirect imports. Only explicit aliases enter the source namespace.
- **Explicit `use` required for all `std` modules** (`use std.str`, `use std.json`, `use std.compress`, ...). Missing import -> `E217` with hint.
- **Namespace-only imports**: no `*` wildcards (`E116`). Optional alias: `use geo.point as pt`.
- **Private by default**: prefix declarations with `pub` (`pub fn`, `pub type`, `pub enum`, `pub trait`, `pub const`); export each field with `pub` and method with `pub fn`. Field initializers run once in written order, including on generic records. For records with private fields, use public constructors instead of external literals or updates (`E216`). User functions cannot redeclare builtins at top level (`E200`); `get(xs, i)`, `env.get(name)` and `obj.get()` remain distinct.
- **Cycles & missing modules**: circular imports -> `E218`; unknown module -> `E219` (with typo suggestions).
- **Zero-CRT LLVM FFI**: `extern fn lml_sin(x: f64) -> f64` (`mut` params lower to `ptr`, linking directly to `lml-std`).
- **Entrypoint & tests**: `fn main()` or `fn main() -> Result<(), str>` (`ok(())` -> exit 0; `err(msg)` -> stderr + exit 1); `test "name" [(parameters)] [-> Result<(), str>] { ... }` for `minst test`.
- **Explicit casts & unit**: `x as T` between numeric types and `u32`/`char`; unit value literal `()`.
- **Built-ins** (no import): `len(x) -> usize`, `is_empty(x) -> bool` for `str` (UTF-8 bytes), `[T]` and `Map<K, V>`. Also `map(len)`, `filter(is_empty)`, `any(is_empty)`, `all(is_empty)`.
- `contains(x, value) -> bool` (no import): substring of `str`, equal element of `[T]`, or key of `Map<K, V>`. `x |> contains(value)` is equivalent. Use `str.index_of` or `list.index_of` when you need the position.
- **List methods**: `.push(value)`, `.pop() -> T?` (moves the last element or returns `none`), `.clear()`. List/map `clear` drops contents and releases storage; the mutable collection remains usable.
- `get(xs, i: usize) -> T?` and `get(map, key) -> V?` return independent values or `none`.
- **Map methods**: `Map<K, V>.new()`, `.insert(k, v)`, `.remove(k) -> bool`, `.keys() -> [K]`, `.values() -> [V]`, `.clear()`. Overwriting a key keeps its position. Removing and reinserting it puts it last, even across compaction. Floating-point keys (`f32`/`f64`) canonicalize `-0.0` to `+0.0` and match all `NaN` values as one key (regular `==` keeps IEEE `NaN != NaN`).

### `use std.native as mem`

Trusted raw operations use `usize` byte addresses. The caller owns bounds, alignment, lifetime and synchronization. `--memory-check` does not track these addresses.

- Direct calls `mem.stack(bytes, align)` and `mem.static_zero(bytes, align)` reserve uninitialized frame storage and zero-initialized process storage respectively, one slot per call site. Use a positive constant byte count fitting `isize` and a power-of-two alignment up to 2^29. Both accept constant integer expressions or a `usize` module constant.
- `mem.literal("text")` returns a read-only UTF-8 address with a trailing NUL. `mem.embed("file.bin", align)` embeds the exact bytes of a file relative to the declaring module at code generation. Both require plain literals and direct calls. Keep embedded files separate from outputs, including the project’s generated `src/app.ll`.
- `mem.load_T(addr) -> T` and `mem.store_T(addr, value)` allow unaligned native-endian access for each integer or float type. `mem.copy(dst, src, bytes)` requires disjoint ranges. `mem.move(dst, src, bytes)` allows overlap. `mem.fill(dst, value: u8, bytes)` repeats a byte.
- `mem.f32_bits(f32) -> u32` and `mem.f32_from_bits(u32) -> f32` preserve bits. The `f64` pair uses `u64`.
- Naturally aligned `i32` and `i64` support `atomic_load_T(addr)` (acquire), `atomic_store_T(addr, value)` (release), `atomic_fetch_add_T(addr, value)` and strong `atomic_compare_exchange_T(addr, expected, desired)`. Both updates return the old value with acquire-release ordering and acquire on failed exchange. Also `atomic_fetch_add_f64`.
- `extern fn length(text: ptr, cap: usize) -> usize = "lml_strnlen"` passes the first `usize` as a pointer. `vector<R>` passes a homogeneous integer or float record as SIMD lanes. `extern fn invoke(f: ptr, ctx: ptr) = indirect` calls `f` with `ctx`. Match the exact ABI.
- `mem.function(worker)` takes a visible nongeneric function or direct extern with read-only parameters. Inputs and results must be scalars or plain nongeneric records of such fields, with no owned storage or destructor. On a Minst callback `usize` maps to `ptr` for parameters and results. External symbols keep their declared ABI. All declarations of a symbol must agree on ABI and argument modes. No lambdas, intrinsics or indirect targets.

## 2. Zig-Style `str` Invariant (`[:0]const u8`) & RAII Drop
- Layout: `%MinstStr = { ptr, i64, i64 }` (`ptr`, `len`, `cap`) where `ptr` holds `len` UTF-8 bytes and **`ptr[len] == 0`** (sentinel NUL excluded from `len`). `cap == 0` marks static rodata literals (O(1) copy, no-op drop); `cap > 0` marks heap-owned buffers reclaimed automatically at scope exit.
- Guarantees O(1) `len(s)`, zero-copy interop with Zero-CRT `lml/fs` / `lml/net` / OS APIs, and deterministic leak-free reclamation of `str`, `[T]`, `Map<K, V>`, `T?`, `Result<T, E>`, `type`, and recursive `enum` values without `'a` lifetimes or GC.
- `str.split(s, "")` yields Unicode scalars, not individual bytes or grapheme clusters. Byte-oriented I/O preserves arbitrary data. Text readers, gzip/zlib text decoding, process filters and HTTP text decoding reject malformed or incomplete UTF-8. Buffer byte chunks before decoding if a read can end inside a scalar. `io.read_line` and `env.get` yield `none` on invalid text. `env.args` preserves argument positions, replacing each malformed argument with U+FFFD.
- Byte ops (`len`, `byte_at`, `slice`, `to_bytes`, `from_bytes`) are explicitly separated from UTF-8 scalar ops (`utf8_byte_sequence_length`, `is_valid_utf8`, `char_count`, `chars`, `from_chars`).

## 3. Tier 1 Standard Modules (Data-First for `|>`)

### `use std.str`
- `str.byte_at(s, idx) -> u8?` | `str.slice(s, start, end) -> str?` (ordered in-range byte offsets on Unicode scalar boundaries; no clamping)
- `str.to_bytes(s) -> [u8]` (owned copy without the sentinel) | `str.from_bytes(bs: [u8]) -> Result<str, str>` (copies valid UTF-8 including embedded NUL, returns `err` for invalid input)
- `trim` and its variants strip only space, tab, CR and LF. `to_ascii_upper` and `to_ascii_lower` convert ASCII letters only.
- `str.trim(s)` | `str.trim_start(s)` | `str.trim_end(s)` | `str.starts_with(s, pfx)` | `str.ends_with(s, sfx)`
- `str.index_of(s, needle) -> usize?` returns the first byte offset, `some(0)` for an empty needle or `none` on a miss. Both this and `contains` search in linear time.
- `str.split(s, sep) -> [str]` | `str.lines(s) -> [str]` (strips LF and CRLF only, no extra line after a final LF) | `str.join(parts, sep) -> str` joins borrowed parts without copying intermediate strings.
- `str.replace(s, from, to)` | `str.repeat(s, count)` (one buffer for nonempty output, size overflow exits 71) | `str.to_ascii_upper(s)` | `str.to_ascii_lower(s)`
- Split and replace use non-overlapping matches from left to right. An empty `from` leaves `s` unchanged. Replacement writes directly to a byte buffer.
- `str.utf8_byte_sequence_length(b: u8) -> usize?` | `str.is_valid_utf8(bs: [u8]) -> bool`
- `str.is_c_string(s) -> bool` (no embedded NUL, length fits i32) | `str.char_count(s) -> usize` | `str.chars(s) -> [char]` | `str.push_utf8(mut bytes: [u8], cp: u32)` | `str.from_chars(cs: [char]) -> str`

### `use std.list`
- `list.zip<A, B>(left: [A], right: [B]) -> Result<[list.Pair<A, B>], str>` pairs independent copies in order (`.first`, `.second`). Returns `err("zip length mismatch")` before copying unequal lengths. Two empty inputs succeed. Use `for i, x in xs` when an index suffices.
- `list.first<T>(xs) -> T?` | `list.last<T>(xs) -> T?`
- `list.slice<T>(xs, start, end)` | `list.reverse<T>(xs)` | `list.concat<T>(a, b)`
- `list.index_of<T: Eq>(xs, target) -> usize?`
- `list.sort<T: Ord>(xs)` | `list.min<T: Ord>(xs) -> T?` | `list.max<T: Ord>(xs) -> T?`. Sorting uses deterministic O(n log n) worst-case heapsort and preserves the input. Min and max copy only the selected value.

### `use std.fs` (Zero-CRT `lml/fs`)
- Paths, environment keys, endpoints, HTTP URLs, methods and headers require `str.is_c_string`. Invalid inputs yield `err` for fallible calls, `none` for `env.get`, `false` for predicates or an empty path. File and HTTP bodies may contain NUL.
- `fs.exists(p) -> bool` | `fs.is_file(p) -> bool` | `fs.is_dir(p) -> bool`
- `fs.read_text(p) -> Result<str, str>` | `fs.write_text(p, s) -> Result<(), str>` | `fs.append_text(p, s) -> Result<(), str>`
- `fs.read_bytes(p) -> Result<[u8], str>` | `fs.write_bytes(p, data: [u8]) -> Result<(), str>`
- `fs.list_dir(p) -> Result<[str], str>` | `fs.config_dir() -> Result<str, str>`
- `fs.create_dir_all(p)` | `fs.remove(p)` | `fs.rename(src, dst)` (`-> Result<(), str>`)
- Streaming `pub type File : Drop` (private descriptor, auto-closes on drop):
  - `File.open_read(p)` | `File.open_write(p)` | `File.open_append(p)` (`-> Result<File, str>`)
  - `.read(max_bytes: usize) -> Result<[u8], str>` | `.read_text(max_bytes) -> Result<str, str>`. A zero limit or EOF gives empty data. If the buffer cannot be allocated, both return `err` without advancing the cursor.
  - `.write(data: [u8]) -> Result<usize, str>` | `.write_text(s: str) -> Result<usize, str>`. Empty writes to an open writable file return `ok(0)` and preserve its position.
  - `.seek(offset: i64, whence: i32) -> Result<i64, str>` (`0`=SET, `1`=CUR, `2`=END) | `.close(mut self)`

### `use std.path` (Zero-CRT `lml/fs`)
- `path.join(base, rel)` | `path.dirname(p)` | `path.basename(p)` | `path.stem(p)` | `path.is_absolute(p) -> bool`. Basename and stem take the full last component after trimming trailing separators; `path.stem` preserves dotfiles without a further extension (e.g. `.bashrc` -> `.bashrc`, `.a.b` -> `.a`), `.`, and `..`.

### `use std.env` (Zero-CRT `lml/core` + `lml/fs` + `lml/cli`)
- `env.args() -> [str]` | `env.get(name) -> str?` | `env.cwd() -> Result<str, str>` | `env.exe_path() -> Result<str, str>` | `env.exit(code: i32)`
- `env.get` returns the complete UTF-8 value, including `some("")` for an empty value. Missing variables, invalid UTF-8 and empty names or names containing NUL or `=` yield `none`.

### `use std.math` (Zero-CRT `lml/math`)
- In a `T: Integer` function, `math.checked_add(x, 1)` accepts the literal since it fits every integer type. In `math.checked_add(1, (none ?? n) + 1)` a typed `n` fixes the width throughout. Use explicit casts for width-dependent constants.
- `math.checked_add<T: Integer>(a: T, b: T) -> T?` | `math.checked_mul<T: Integer>(a: T, b: T) -> T?` return `none` on overflow. For example `math.checked_add<u8>(255, 1) == none`.
- Constants: `math.PI: f64` | `math.E: f64`
- Rounding/basic (`f64`): `math.sqrt`, `math.abs`, `math.floor`, `math.ceil`, `math.trunc`, `math.round`, `math.abs_i64(i64) -> i64` (wraps at `i64::MIN`)
- Trig/exp (`f64`): `math.sin`, `math.cos`, `math.tan`, `math.asin`, `math.acos`, `math.atan`, `math.exp`, `math.log`, `math.log2`
- Two-arg (`f64`): `math.atan2(y, x)`, `math.pow(base, exp)`, `math.hypot(x, y)`, `math.fmod(x, y)`
- Native `f32` (`<=1 ULP` kernels): `sqrt_f32`, `abs_f32`, `floor_f32`, `ceil_f32`, `sin_f32`, `cos_f32`, `tan_f32`, `asin_f32`, `acos_f32`, `atan_f32`, `atan2_f32`, `exp_f32`, `exp2_f32`, `log_f32`, `log2_f32`, `pow_f32`, `cbrt_f32`, `hypot_f32`, `tanh_f32`, `fmod_f32`
- Generic: `math.min<T: Ord>(a, b)`, `math.max<T: Ord>(a, b)`, `math.clamp<T: Ord>(v, lo, hi)`

## 4. Tier 2 Standard Modules

### `use std.io` (Zero-CRT stdin/stdout/stderr)
- `io.write(s)` | `io.writeln(s)` | `io.ewrite(s)` | `io.ewriteln(s)` preserve embedded NULs and split large writes at UTF-8 scalar boundaries.
- `io.read_all() -> Result<str, str>` | `io.read_line() -> str?` (strips `\r\n` / `\n`; keeps an unpaired CR at EOF, shares buffered input, `none` on EOF/error)

### `use std.time` (Zero-CRT `lml/thread`)
- `time.monotonic_ns() -> i64` | `time.monotonic_ms() -> i64` | `time.monotonic_sec() -> f64`
- `time.elapsed_ms(start_ns: i64) -> f64` | `time.sleep_ns(ns: i64)` | `time.sleep_ms(ms: i64)` (clamps overflow to `i64::MAX` ns)

### `use std.rand` (Zero-CRT `lml/core` PCG32 + MurmurHash64A)
- Value-semantics `rand.Rng`: `Rng.new()`, `Rng.seeded(seed: u64)`, `Rng.seeded_stream(seed, stream)`
- Methods (`mut self`): `.next_u32() -> u32`, `.next_below(bound: u32) -> u32`, `.next_range(lo: i64, hi: i64) -> i64`, `.next_f32() -> f32`, `.next_f64() -> f64`, `.next_bool() -> bool`, `.advance(delta: i64)`
- `next_range(lo, hi)` draws from `[lo, hi)` across the signed 64-bit domain, returning `lo` without advancing for `hi <= lo`. Wide intervals use rejection sampling over paired PCG32 words; a width of exactly 2^32 consumes one word.
- Hashing: `rand.hash_u64(v, seed)`, `rand.hash_f64(v, seed)`, `rand.mix_bits(v)`, `rand.hash_str(s)`, `rand.hash_str_seeded(s, seed)` (`-> u64`)

### `use std.json` (RFC 8259 + `lml/json`)
- `pub enum Value { Null, Bool(bool), Int(i64), Float(f64), Str(str), Array([Value]), Object(Map<str, Value>) }`
- `stringify` and `stringify_pretty` preserve finite binary64 values on reparse (up to 17 significant digits; floats keep a decimal point or exponent, including `-0.0`). Non-finite floats serialize as `null`. Display interpolation is unchanged.
- Codec: `json.parse(s) -> Result<Value, str>` | `json.is_valid(s) -> bool` | `json.escape(s) -> str`
- `json.escape` returns a quoted string, including when keys or values span multiple native buffers.
- `json.is_valid(s)` is true exactly when `json.parse(s)` succeeds, including paired surrogate escapes, finite numeric conversion and a maximum depth of 64 (root 0). It parses and drops the result. Call `parse` just once if you need the value.
- `json.get_raw(text, key) -> str?` checks the whole object up to depth 32 (root 0, members 1) and copies the last matching raw value, including quotes and escapes. Excess depth anywhere, invalid syntax, NUL in the key or a missing key yields `none`. Raw lookup builds no `Value` tree and can preserve escapes such as lone surrogates that `json.parse` rejects.
- Output: `json.stringify(v) -> str` | `json.stringify_pretty(v, indent: usize) -> str`
- Both serializers transfer their shared UTF-8 output buffer to the result. Pretty output with zero indent still includes newlines and a space after each colon. Empty containers remain `[]` and `{}`.
- Queries: `json.get(v, key) -> Value?` | `json.at(v, idx) -> Value?` | `json.is_null(v)` | `json.as_bool(v)` | `json.as_i64(v)` | `json.as_f64(v)` | `json.as_str(v)` | `json.as_array(v)` | `json.as_object(v)`

## 5. Tier 3 Standard Modules

### `use std.compress` (Zero-CRT `lml/compress`)
- Text checksum and compression functions read the same UTF-8 bytes as `str.to_bytes(s)` without allocating an input list.
- Decompression (`inflate`, `zlib_decompress`, `gzip_decompress`) accepts up to 256 MiB of output per call, including concatenated gzip members. Larger outputs yield `err`.
- Checksums: `compress.crc32(data: [u8]) -> u32` | `compress.crc32_str(s) -> u32` | `compress.adler32(data: [u8]) -> u32` | `compress.adler32_str(s) -> u32`
- Raw RFC 1951 DEFLATE: `compress.deflate(data: [u8]) -> Result<[u8], str>` | `compress.inflate(data: [u8]) -> Result<[u8], str>`
- RFC 1950 zlib: `compress.zlib_compress(data)` | `compress.zlib_decompress(data)` | `compress.zlib_compress_text(s)` | `compress.zlib_decompress_text(data) -> Result<str, str>`
- RFC 1952 gzip: `compress.gzip_compress(data)` | `compress.gzip_decompress(data)` | `compress.gzip_compress_text(s)` | `compress.gzip_decompress_text(data) -> Result<str, str>`

### `use std.cli` (Pure `.ms` CLI parser)
- `pub type ParsedArgs { pub program: str, pub flags: Map<str, bool>, pub options: Map<str, str>, pub positionals: [str] }`
- Methods: `.has_flag(name) -> bool`, `.option(name) -> str?`, `.positional(idx) -> str?`
- Functions: `cli.parse(argv: [str]) -> ParsedArgs` | `cli.parse_with(argv, value_options: [str]) -> ParsedArgs` | `cli.parse_env()` | `cli.parse_env_with(value_options)`
- Split `-vf` into Unicode flags. Both prefix lengths support `name=value` (first `=` only). Listed value options consume the next argument if present, including `--`. A standalone `--` ends option parsing. Repeated options keep the last value.

### `use std.net` (Zero-CRT `lml/net` IPv4 + TCP streams/listeners)
- `pub type Endpoint { pub ip_be: u32, pub port: u16 }` | `net.parse_endpoint(host_port: str) -> Result<Endpoint, str>`
- `pub type TcpStream : Drop` (private descriptor, auto-closes on scope exit):
  - `TcpStream.connect(endpoint: str, timeout_secs: i32) -> Result<TcpStream, str>`
  - `TcpStream.connect_ipv4(ip_be: u32, port: u16, timeout_secs: i32) -> Result<TcpStream, str>`
  - `.send_bytes(data: [u8]) -> Result<(), str>` | `.send_text(data: str) -> Result<(), str>`
  - `.recv_bytes(max_bytes: usize) -> Result<[u8], str>` | `.recv_text(max_bytes: usize) -> Result<str, str>`
  - `.close(mut self)`

- `.recv_bytes_timeout(max_bytes: usize, timeout_ms: i32) -> Result<[u8], str>` | `.send_bytes_timeout(data: [u8], timeout_ms: i32) -> Result<(), str>` (positive milliseconds, EOF = empty list, reads may be short).
- `net.TcpListener.bind_loopback(port: u16) -> Result<TcpListener, str>` (0 selects a port; read `.port`), `.try_accept() -> Result<TcpStream?, str>` (`none` if not ready), `.close(mut self)` or automatic `Drop`.

## 6. Tier 4 Standard Modules

### `use std.thread` (Zero-CRT `lml/thread` pool + lock-free atomics)
- Pool & OS: `thread.cpu_count() -> i32` | `thread.yield_now()` | `thread.init_pool(n: i32)` | `thread.shutdown_pool()` | `thread.pool_size() -> i32` (pool thread count)
- `thread.parallel_generate(count: usize, f: (usize) => U) -> [U]` calls `f` once per index in `0..count`, storing `Send` results in index order. No input list is built. Zero skips allocation and callbacks. Try `thread.parallel_generate(3, _ * 2)`.
- `thread.parallel_map(xs: [T], f: (T) => U) -> [U]` borrows each `Share` element once and returns `Send` results in input order. Callback execution order is unspecified. Use `xs |> thread.parallel_map(_ * 2)` or `words |> thread.parallel_map(str.trim)`. Empty input skips the callback.
- `init_pool(n)` sets the number of participants including the caller. The default is one. Nested calls run inline.
- Parallel loops use the same workers.
  - `thread.parallel_for(start: i64, end: i64, chunk: i64, (i) => { ... })` (optional `(i, tid)`)
  - `thread.parallel_for_2d(x0: i32, y0: i32, x1: i32, y1: i32, (x, y) => { ... })` (optional `(x, y, tid)`)
- `pub type AtomicI64 : Drop`: `AtomicI64.new(initial: i64)`, `.load() -> i64`, `.store(v: i64)`, `.fetch_add(d: i64) -> i64`, `.fetch_sub(d: i64) -> i64`, `.compare_exchange(exp, des) -> bool`

### `use std.http` (On-demand `lml/http` HTTP/HTTPS client)
- Importing `std.http` selects the dynamic CRT and OpenSSL 3 on Linux or WinHTTP on Windows. This module is unavailable on macOS. `std.http1` keeps the default link mode on all five targets.
- `pub type ParsedUrl { pub secure: bool, pub host: str, pub port: u16, pub target: str }` | `http.parse_url(url: str) -> Result<ParsedUrl, str>`
- Supply a nonempty host without ASCII spaces, control bytes, `@` userinfo, or disallowed host characters. Bracketed hosts retain their brackets. Explicit ports use decimal digits only (`1..=65535`).
- `target` contains the path and query and rejects ASCII spaces or control bytes (`<= 32` or `127`). A missing path becomes `/` (including `/?q=1`). Literal `#` starts a fragment excluded from the host and request. Percent escapes remain unchanged.
- `pub type HttpResponse { pub status: i32, pub body: [u8] }` + `.body_text() -> Result<str, str>`
- `http.get(url: str) -> Result<HttpResponse, str>` | `http.post(url, body: str, content_type: str) -> Result<HttpResponse, str>` (`content_type` rejects control bytes `< 32` or `127`, including `\r`, `\n`, and NUL)
- `http.request(method, url, headers: str, body: [u8], timeout_ms: i32) -> Result<HttpResponse, str>` omits headers only for `""` and stops before dispatch on conversion failure.

### `use std.process` / `use std.http1`
- `process.run_filter(argv: [str], input: str) -> Result<str, str>` — absolute executable, no shell/PATH search; pass only trusted programs. Uses POSIX duplex pipe I/O on Linux/macOS (safe for >64 KiB full-duplex filters); nonzero exit or unsupported backend (Windows) → `err`.
- `http1.post_json(url, body: str) -> Result<str, str>` — plaintext `http://` IPv4/localhost POST; returns the body for 2xx responses. No TLS, redirects or authentication. Use `std.http` for HTTPS.

Native calls borrow read-only inputs until they return. A `take` input belongs to the callee once the call begins. The compiler checks shared declarations against the linked runtime signatures.

Handles with `Drop` (including TCP, files, atomic integers, playback and windows) are move-only. Only the compiler invokes their destructor. A temporary list can yield a handle by index. A temporary owner with its own destructor can lend a handle to a read-only call. `clone(handle)` and direct `handle.drop()` calls fail with `E215`. For early cleanup use the handle’s `close` or `stop` method when provided.

## 7. Optional `lml-ext` modules (see `examples/extensions.ms`)
- `std.gfx`: `matches_size(pixels: [u32], width, height) -> bool`, `fill_rect(mut pixels, width, height, x, y, w, h, color: u32) -> bool`. Contiguous XRGB, positive i32 dimensions, exact size, clipped drawing.
- `std.bitmap`: `align(span, width, scale, mode) -> i32` (0 left, 1 center, 2 right), `draw_glyph(mut pixels, width, height, x, y, bits: [u8], scale, color) -> bool` (eight rows, low bit left).
- `std.hex`: `distance(ax, ay, bx, by) -> i32` accepts all `i32` coordinates and caps the distance at 2,147,483,647. For `neighbor(x, y, direction, steps) -> Cell { x, y }`, the destination must fit in `i32`. Odd rows shift right. Directions 0–5 run clockwise from east.
- `std.audio`: `sample_linear(samples: [f32], position: f64, wrap: bool) -> f32`, `to_pcm16(samples: [f32]) -> [i16]`; `Playback.loop_pcm(pcm: [i16], rate: i32, channels: i32) -> Result<Playback, str>` snapshots complete interleaved frames (1–8 channels); `stop(mut self)` or `Drop` joins the worker. Starting a worker does not guarantee an output device.
- `std.window`: `Window.open(title, width, height) -> Result<Window, str>`, `.poll(timeout_ms) -> Event?` (kind 1 close, 2 resize, 3 key, 4 pointer), `.present(pixels, width, height) -> bool`, `.close(mut self)` or `Drop`. Windows/Linux only for native windows and audio output. Linux needs a supported display/audio backend.

## 8. Zero-CRT Tooling, Project Mode & LSP
- `minst init <name> [dir]` — scaffold an `lml.json` + 5-target Zero-CRT project (`linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `windows-aarch64`, `macos-aarch64`) with starter `test`. Use a portable name of at most 127 UTF-8 bytes. Existing files with different contents block initialization.
- `minst check|build|run [file.ms]` — auto-detects `lml.json` + `src/main.ms` and builds directly via the project's own `lml.json` (preserving custom dependencies and `.ll` units).
- `minst test [path] [--filter <substr>] [--format text|json]` — compiles and runs `test "..."` blocks in isolated subprocesses. Folder and file modes filter the same parsed names. Tests in a project’s `src/` resolve imports from that directory.
- `test "property"(x: u32, flag: bool) { ... }` generates integer and boolean inputs. Use `minst test --seed 17 --cases 64` (defaults 0 and 64). Failures include reduced inputs and a token for `minst test --replay TOKEN` with the same path. Budgets apply to each trial. Passing tests report per-metric peaks. Simultaneous worker assertions report one failing site.
- `minst test --stats` reports managed allocations (including reserved capacity, reallocations and adopted buffers) and explicit byte copies across workers. Inclusive per-test limits `--max-allocations N`, `--max-allocated-bytes N`, `--max-copies N` and `--max-copied-bytes N` enable measurement and fail on excess. JSON adds `stats` and `exceeded`.
- `--memory-check` on `emit`, `build`, `run` or `test` enables native allocation, access, transfer and `Drop` checks (`M001`–`M005`). The owner index grows as needed and retains freed buffers until exit. Data races are outside its scope.
- Native hosts can wrap a fixed-size list descriptor in `__minst_begin_list_borrow` / `__minst_end_list_borrow` without transferring ownership. `M006` diagnoses malformed and unbalanced scopes.
- `minst fmt [path...] [--check]` — canonical, comment- and pipeline-preserving 4-space formatter.
- `minst lsp` — built-in zero-dependency JSON-RPC 2.0 LSP server (diagnostics, hover, completion, definition, document symbols, formatting, quick-fix code actions, references, rename, signature help). Quick fixes preserve pipeline inputs and distinguish shorthand fields from their source variables. Unsaved open dependencies take precedence over disk; changes invalidate dependent snapshots.
