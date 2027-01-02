# minst Language Specification (v0.2)

`minst` is a minimal, safe, Rust-inspired programming language designed primarily for **AI coding agents** and humans who value low cognitive load. It compiles `.ms` source files directly to **LLVM 23 IR (`.ll`)** and links native executables via **`lml`** and **`lml-std`** with Zero-CRT entry points by default.

## 1. Design Principles

1. **First-Try Compile Rate Over Golfing**: Eliminating Rust's borrow-checker ping-pong, lifetime annotations (`'a`), and scattered syntax cuts retry loops far more than cryptic symbols.
2. **One Canonical Way**: One binding pair (`let` / `var`), one path separator (`.`), one pattern-matching construct (`match`), one generic bound form (`<T: Trait>`), explicit `return`, explicit `use` for all modules.
3. **Local Reasoning**:
   - **No macros** (`macro_rules!`, proc-macros, `#[derive(...)]` are removed).
   - Methods and trait implementations live inside the `type` declaration.
   - Function signatures always declare parameter and return types.
   - 1 file = 1 module with explicit namespace imports (`str.trim`, `fs.read_text`) and private-by-default visibility.
4. **Immutable by Default**: Bindings (`let`), parameters (`x: T`), and receivers (`self`) are immutable unless explicitly marked (`var`, `mut`).
5. **Zero-CRT Native Architecture**: `minst` owns the high-level language frontend and `.ms` standard wrappers, while **`lml`** + **`lml-std`** provide the cross-platform pure-LLVM-IR runtime (`lml/core`, `lml/fs`, `lml/math`), Full LTO linking, `lml lint` verification, and 5-target Zero-CRT binaries.
6. **Machine-Friendly Tooling**: Structured JSON diagnostics (`--format json`) with stable error codes and repair hints, plus `minst spec` and `minst spec std` on demand.

## 2. Lexical Structure

- **File extension**: `.ms`
- **Comments**: `// line comment`, `/* block comment */`
- **Statement termination**: Newline-terminated (no semicolons). Newlines are ignored inside `(...)`, `[...]`, and immediately after binary operators, `,`, `=`, `->`, `.`, `=>`. Nested `{...}` blocks retain statement boundaries. A leading `.`, `?.`, `|>` or `??` continues the preceding expression. A leading `-` instead starts a new unary expression. `else` may follow a newline. In type arguments, closing `>` tokens split from adjacent `>` and `=`; `fmt` separates the assignment.
- **Keywords**:
  `fn`, `type`, `enum`, `trait`, `pub`, `use`, `as`, `extern`, `let`, `var`, `mut`, `take`, `self`,
  `if`, `else`, `match`, `for`, `in`, `while`, `loop`, `break`, `continue`, `return`,
  `true`, `false`, `none`, `some`, `ok`, `err`, `assert`.
- **Operators & Literals**:
  - Arithmetic: `+`, `-`, `*`, `/`, `%`
  - Bitwise & Shift (integers): `&`, `|`, `^`, `<<`, `>>`, unary `!` (binds tighter than comparison)
  - Comparison: `==`, `!=`, `<`, `<=`, `>`, `>=`
  - Logical: `&&`, `||`, `!`
  - Assignment: `=`, `+=`, `-=`, `*=`, `/=`, `&=`, `|=`, `^=`, `<<=`, `>>=`
  - Explicit cast: `expr as Scalar`. `n as i64 < limit` compares the converted value; `<` cannot begin type arguments here. Convert between numeric types, or among integers, `bool` and `char`. Floats cannot be cast directly to `bool`/`char`. Containers and text need dedicated functions (`E207`).
  - Unit value literal: `()` (e.g., `return ok(())`)
  - Range: `..`, `..=` are confined to `for` loops. In `for`, endpoints share an integer type; a literal adopts the other bound’s type (two literals default to `i32`). Inclusive ranges stop at the upper bound even at the type maximum. In `first?..=last`, `?` propagates before the range begins.
  - Pipeline: `|>`
  - Propagation: `?`

### Numeric literals and constants

- Numbers already bound to a type never change width, signedness or floating-point precision implicitly. Only literals can acquire a numeric type from their context. Use `as` for an intentional conversion **after** evaluating its operand: `(300 / d) as u8` with `d: i32` divides in `i32`. Generic parameters are distinct, rigid types; bounds do not imply conversions. Check every literal leaf of an arithmetic expression against its final operand width, including both subtrees after generic substitution (`E225`). Grouping does not change the check; explicit casts end propagation. Floating `!=` is the negation of ordered `==`, hence true for NaN and false for opposite signed zeros. Containers, optional payloads, function inputs and return values must agree in representation (`E207`).
- Equality and inequality resolve both operands to one checked representation, including nested lists and optional payloads. Range errors apply on either side; an explicit cast is required to narrow. `!` is logical NOT on `bool` and bitwise complement on integers, including parameters bounded by `Integer`. `Numeric` alone does not exclude floats.
- An integer token directly under `as` is evaluated exactly in the `u64` domain (a directly negated token uses `i64`), not truncated to `i32`. This also applies when casting to float or `char`. Integer narrowing is explicit and preserves the low bits. Compound expressions retain their own width.
- Generic parameter names must be unique within the binding scope (`E200`); bounds must name a builtin or declared trait (`E207`), even on unused declarations. Forward references are allowed. Repeated type parameters collect all argument evidence before specialization: fixed types constrain literal defaults, including wrapped literals, without changing argument evaluation order. Conflicting fixed types remain errors. `pick(1, n)` and `pick(n, 1)` both infer `T = u8` when `n: u8`. So does `pick(1, (if flag { n } else { 0 }) + 1)`. Arithmetic keeps the fixed widths of values in nested branches and fallbacks.
- Expression and block callbacks have their own return targets. `(x) => e` returns `e` just as `(x) => { return e }` does. Parameter annotations must match the callback input. All paths in a non-unit block return or diverge (`E221`). A `?` in either form exits that callback, not its caller.
- String interpolation captures each fragment left to right. In `"{text}{change(mut text)}"`, the first fragment retains the value before `change`, even if the next fragment replaces, moves or clears its source.
- Before evaluating a sibling that might exit early, completed aggregate fields, elements, owned map keys, accumulated string fragments, temporary receivers, indexed lists and fold inputs have a pending cleanup obligation. Successful construction transfers that obligation. The typed lowering plan records joined expression types, operand widths, callback returns and binding ownership before LLVM specialization. A proven last use may reuse an owned slot even when annotated. Read-only observations may borrow; any later potential write requires an independent snapshot.

- Decimal, `0x` hex and `0b` binary integers admit `_` **between digits**. Decimal floats have a fractional part or `e`/`E` exponent with optional sign: `1.5e-3`, `1_000E+2`. Malformed and out-of-domain literals are `E126`. Defaults are `i32` and `f64`; annotate wider integers, e.g. `let mask: u32 = 0xFFFF_FFFF`. Signed minima such as `-128` for `i8` are valid.
- `math.checked_add<T: Integer>(a: T, b: T) -> T?` and `math.checked_mul` return `some` of the exact result or `none` on overflow, including signed underflow. Both operands use the same integer type. A literal may adopt the other operand’s width. Use `math.checked_mul<usize>(w, h)?` when computing a size.
- Runtime integer arithmetic wraps at the operand width. In particular, signed `MIN / -1` yields `MIN` and `MIN % -1` yields zero. Shift counts are reduced modulo the bit width, including negative counts. Signed right shift extends the sign bit. The corresponding compound assignments use the same rules.
- Unary `-` requires a numeric operand. Compound assignment requires the corresponding binary operation, even when its right operand takes its type from the destination. Integer division and remainder by zero are errors. A divisor known to be zero from in-range literal arithmetic is diagnosed as `E225`. A zero at runtime prints `minst integer division by zero` to stderr and exits with status 1 before dividing. Floating `%` calls the matching `lml` remainder operation. Float-to-integer casts truncate toward zero, clamp out-of-range inputs (including infinities) and convert NaN to zero.
- At module scope, `[pub] const NAME: Type = initializer` requires an explicit primitive or `str` type. Examples: `pub const SIZE: usize = 4 * 1024`, `const APP: str = "minst"`. Initializers are matching literals, or numeric literal arithmetic (`-`, `+`, `*`, `/`, `%`, parentheses). No names, calls, interpolation, containers or runtime initialization. Integer overflow, division by zero and non-finite floats are errors. Imported constants (`cfg.SIZE`) retain their declared type and width at every use.

### Expression precedence (tightest first)

| Operators | Associativity |
| --- | --- |
| `.` / calls / indexing / type arguments / postfix `?` | left |
| prefix `-` `!` | right |
| `as` | left |
| `*` `/` `%` | left |
| `+` `-` | left |
| `<<` `>>` | left |
| `&` | left |
| `^` | left |
| `\|` | left |
| `\|>` | left |
| `??` (optional fallback) | right |
| `==` `!=` `<` `<=` `>` `>=` | non-associative |
| `&&` | left |
| `\|\|` | left |
| `..` `..=` | non-associative |

Assignments are statements. A lambda consumes its entire expression body: use `xs |> map((x) => x + 1) |> filter(...)` or group a direct lambda stage with parentheses. `s |> parse<i32>?` propagates the result of the call. Use `a < b && b < c`, never `a < b < c` (`E125`). Explicit type arguments follow the declared spelling, including `id<row>(x)` and `first<a, b>(x, y)` inside a generic function. A pair of comparisons such as `print(x < cfg.LOW, cfg.HIGH > (y))` keeps two arguments. The compiler uses declarations in the current module and its direct imports to distinguish calls from comparisons, regardless of capitalization or spacing. Standalone formatting preserves spaced comparisons between qualified names without loading imports.

When both readings fit the syntax and every type argument also names an in-scope value, a local binding takes precedence over a same-named free function. A generic method declared on the receiver takes precedence over a field. The checker resolves the actual receiver through calls, field access and indexing. A method of the same name on another record has no effect. For example, with both a type and a local named `limit`, a field comparison `print(p.n < limit, limit > (p.n))` still passes two booleans. To force the grouping, write `print((p.n < limit), limit > (p.n))` for comparisons or `(pick<limit, limit>)(x)` for a call.

### Values and control flow

- List indexing (`xs[i]` or `xs[i] = v`) requires an integer. Missing fields are `E208`. A partial value (`none`, `[]`, `ok(2)`) needs enough context even if discarded, interpolated or used as a scrutinee. Use a type annotation if needed, e.g. `let value: i32? = none`. Unresolved values fail checking (`E207`).
- Conditions require `bool`. `let x = if ready { 1 } else if waiting { 2 } else { 3 }` evaluates only the selected branch. Each branch is one expression; `else` and compatible result types are mandatory. Statement `if` still accepts blocks and optional `else`.
- List elements, `if`, value `match`, and callback returns combine type information from all outcomes without evaluating unselected paths. `let r = if ready { ok(1) } else { err("waiting") }` infers `Result<i32, str>` in either arm order. A `?` inside a callback contributes its error type. Missing or incompatible payload types require an annotation or correction (`E207`); `ok(1)` alone cannot determine the error type. Explicit integer widths still constrain every literal (`E225`), and named numbers never narrow implicitly.
- Every reachable exit from a non-unit function requires an explicit value-returning `return`; a trailing expression is not a return. An exhaustive returning `match` or a non-breaking `loop` cannot fall through. A `break` or `continue` inside a value expression targets the innermost active loop body, including when evaluating a nested loop’s header. Callbacks have independent control flow.
- Before lowering, all sibling values constrain one another, including constructor payloads. `[none, some(4)]` and `[some(4), none]` have type `[i32?]`, and `[err("missing"), ok(1)]` has type `[Result<i32, str>]`. A named `u8` fixes the width of sibling integer literals, even for an inline list, a comparison operand or separate callback `return` paths. `E225` applies regardless of which operand is written first. This also applies to wrapped generic arguments formed by `if`, `match` or `none ?? default`. This analysis does not reorder or repeat execution. Lowering honors each finalized expression type (including the magnitude of a negative literal); a different emitted type is an internal error (`E304`), not an implicit conversion. A typed callback parameter can fix the input layout in `map([], (n: i32) => n + 1)`.
- `opt ?? default` extracts a `T` from `T?`. Evaluate the left once and the right only for `none`. It is not a `Result` handler. For a bare `none`, the fallback or the surrounding type supplies `T`: `none ?? 5` infers `i32`, and `let xs: [u8] = none ?? []` is valid. Without an expected type, `none ?? none` is ambiguous (`E207`). It associates right, below pipes but above comparisons. For repeated propagation use `(x?)?`. In a type, `T??` is a nested optional.
- `x?.field`, `x?.method(args)` and `x?.method<T>(args)` inspect an optional once. A missing receiver skips the access (including argument evaluation), yielding `none` rather than returning. A value becomes `some(value)` unless the member already returns an optional. Use a read-only, value-returning member, not a `Result` receiver. Write `(x?).field` for early return.
- `let some(x) = opt else { return }`, `let ok(n) = parse<i32>(s) else { continue }` and qualified enum patterns bind only on success. The mandatory failure block must diverge. A named owned input is copied independently; use `match` to borrow move-only inputs. Loop flow joins `break` exits separately from `continue` and ignores returned paths.
- `?` on `T?` requires a `U?` return; `Result<T, E>` requires `Result<U, E>` with the same `E`. No implicit conversions; use `match` to convert errors.
- Every arm reaching a non-unit value `match` must supply a value (`E207`). A block that falls through, including `{}` or `{ print(x) }`, supplies unit. A genuine `return`, `break` or `continue` leaves no result obligation. If every arm exits, evaluation stops there, including inside an operand or an argument. Later arguments do not run. Statement matches may discard arm results.
- Pattern coverage compares integers by value, so `0`, `-0`, `0b0` and `-0x0` all match the same integer. An arm already covered by previous patterns is unreachable (`E222`).
- Separate `match` arms with a newline or a comma, with an optional trailing separator. Arms on one line require commas, including after `return`, `break`, `continue`, `assert`, or a block (`E114`). Example: `match x { some(n) => return n, none => return 0 }`. This does not allow comma-separated statements outside arms.
- Match coverage accounts for nested constructors and combinations of payload fields. Use qualified variants (`Flag.On`), not bare `On`. Check literals against the scrutinee and put catch-alls last. `some(true)`, `some(false)`, `none` cover `bool?` completely.
- Within a string interpolation, matching braces ignore delimiters inside character literals, nested strings, line comments and nested block comments. Interpolated expressions may span lines. For example, `"{'}'} {1 /* } */ + 2}"` prints `} 3`. Unknown escape sequences are errors (`E105`). Diagnostic positions use one-based scalar columns and byte offsets.
- `"{count=}"` prints `count=` followed by its value. A final standalone `=` labels the trimmed expression source, evaluated once. Comparisons and escaped braces retain their existing meaning.
- Record literals must name a visible record, including when a binding or parameter already supplies its expected type. Their spelling follows the declaration, so `type row<T> { value: T }` accepts both `row { value: 1 }` and `row<i32> { value: 1 }`. In control-flow headers the opening brace normally starts the body. Parenthesize a record literal to make the grouping explicit. They evaluate their fields once in written order, even when generic arguments are inferred. If a field exits early, completed fields are released in reverse evaluation order. Fully constructed records drop their fields in reverse declaration order.
- `User { ..base, age: 30 }` updates a copyable record. Evaluate `base` once, then replacements in written order. The update source must come first and have the same concrete type. Specify at least one field, at most once. Unchanged fields stay independent of the source. Move-only records are rejected.
- `Pair<i32> { first, second: 2 }` mixes shorthand and explicit fields. `minst fmt` shortens redundant `first: first` unless that would discard a comment.
- Migration: replace the old built-in `x.clone()` with `clone(x)` or `x |> clone`; use `xs |> map(clone)` to copy each element. A declared method named `clone` remains a normal method. `minst lint [file.ms] [--format text|json]` adds non-fatal `W201` warnings for redundant clones (Copy primitives, temporaries, or bindings already copying a place). `check` never emits these warnings.

## 3. Type System & LLVM 23 IR Lowering

| minst | LLVM 23 IR Representation | Semantics |
| --- | --- | --- |
| `()` | `void` (return) / `i8 0` (value) | Unit type |
| `bool` | `i1` | Copy primitive |
| `i8`..`i64`, `isize`, `u8`..`u64`, `usize` | `i8`..`i64` | Copy primitives |
| `f32`, `f64` | `float`, `double` | Copy primitives (both widths emitted in exact 64-bit `0x...` hex for LLVM/lml lint) |
| `char` | `i32` | Unicode scalar value (encoded as 1–4 byte UTF-8 on formatting) |
| `str` | `%MinstStr = { ptr, i64, i64 }` | Zig-style `[:0]const u8` UTF-8 string (`ptr`, `len`, `cap`; `ptr[len] == 0` NUL sentinel; `cap == 0` static literal, `cap > 0` RAII heap-owned) |
| `[T]` | `%MinstList = { ptr, i64, i64 }` | Bounds-checked dynamic list (`@__minst_alloc` / `@__minst_realloc`), deterministically dropped at scope exit |
| `Map<K, V>` | `%MinstMap` (IndexMap hash table) | O(1) MurmurHash64A/splitmix64 open-addressing hash table preserving insertion order, order-independent structural `==`/`!=`, deterministic RAII Drop; `f32`/`f64` keys canonicalize `-0.0` to `+0.0` and treat all `NaN` values as one key (regular `==` keeps IEEE `NaN != NaN`) |
| `T?` | `{ i8, T }` | Tagged optional (`0 = none`, `1 = some`, structural `==` / `!=`) |
| `Result<T, E>` | `{ i8, T, E }` | Tagged result (`0 = ok`, `1 = err`, structural `==` / `!=`) |
| `type Foo<T> { ... }` | `%type.Foo = { fields... }` | Value struct (monomorphized generics, universal `==`/`!=`, RAII Drop, formatting) |
| `enum Bar<T> { ... }` | `%enum.Bar = { i32, payload... }` | Tagged union (monomorphized/recursive generics, universal `==`/`!=`, RAII Drop) |

### Zig-Inspired `str` Representation (`[:0]const u8`) & Deterministic RAII Drop

Public `str` values contain valid UTF-8. Decode raw `[u8]` with `str.from_bytes` (a `Result`) and validate bytes via `str.is_valid_utf8`. `str.slice` returns `str?`: both offsets must be scalar boundaries with `0 <= start <= end <= len(s)`. Splitting with an empty separator gives one string per scalar. An out-of-range integer or surrogate cast to `char` becomes U+FFFD. Embedded NUL is valid UTF-8 but invalid for C-string interfaces. JSON validity follows decoding: an unpaired surrogate escape cannot produce a `str`, even when the raw text matches the JSON grammar. User `extern` declarations are trusted and must uphold the same string contract.

Every `str` value obeys Zig's sentinel-terminated UTF-8 slice invariant:
- `ptr` points to `len` UTF-8 bytes followed immediately by a NUL byte (`ptr[len] == 0`), where the NUL terminator is **excluded** from `len`.
- `cap == 0` identifies static rodata string literals (O(1) copy, no-op drop), while `cap > 0` identifies heap-owned buffers freed automatically at scope exit.
- `len(s)` counts UTF-8 bytes in O(1), and `ptr` passes **zero-copy** directly into Zero-CRT `lml/fs`, `lml/net`, and OS syscalls without re-allocating a C-string buffer.
- `str.to_bytes` copies the UTF-8 payload into an independent list. It includes embedded NUL bytes and excludes the final sentinel.
- Following Zig's `std.mem` + `std.unicode` philosophy, **byte operations** (`len`, `str.byte_at`, `str.slice`, `str.to_bytes`, `str.from_bytes`) are explicitly separated from **Unicode scalar operations** (`str.utf8_byte_sequence_length`, `str.is_valid_utf8`, `str.char_count`, `str.chars`, `str.from_chars`).

## 4. Value Semantics, Parameter Modes & Deterministic RAII Drop

`minst` removes lifetime annotations (`'a`) and GC pauses by combining **value semantics** with **scope-based deterministic RAII Drop**:
- Fields of a `type` or `enum` always hold owned values (no stored references).
- Owned locals (`str`, `[T]`, `Map<K, V>`, `T?`, `Result<T, E>`, `type`, recursive `enum`) and rvalue temporaries are deterministically freed in reverse order on block exit, `return`, `break`, `continue`, `?` early exit, reassignment, and `Map` overwrite/removal. Moved slots (`take` / returned locals) are zero-tombstoned (or guarded by dynamic `i1` drop flags for custom `Drop` types) to prevent double-free / double-drop.
- **Custom `Drop` trait**: `type Res : Drop { fn drop(mut self) { ... } }` runs user cleanup deterministically before fields are dropped. Types implementing `Drop` (such as `std.net.TcpStream`, `std.fs.File`, `std.thread.AtomicI64`) are move-only (`E215` prevents implicit duplication and double-close). The same check rejects `clone` when the completed type could own a resource, including `none`, an empty list or a `Result` with an unused resource payload. Only the compiler invokes the destructor. Calling it directly is `E215`. A resource may expose a separate `close` or `stop` operation. Methods named `drop` on types without `Drop` remain ordinary methods.
- Selecting a field of a temporary record or indexing a temporary list transfers the selected value and drops the remaining fields or elements. If the record itself implements `Drop`, its destructor must see the entire record. Read-only calls, collection queries, comparisons and formatting can borrow fields through their final use. Iteration, pattern matching, optional receiver access and list callbacks borrow such a projected input through the loop, selected arm, access or final callback. Parallel reads finish before the parent drops. Pattern bindings from this input stay borrowed. A binary comparison evaluates left to right and releases its temporary operands right to left. Other uses copy a copyable field or reject a move-only field with `E215`.
- Function and method parameters use one of three explicit modes:
  1. **Read-only (default)** `x: T`:
     - Lowers to pass-by-value for Copy primitives, `ptr` (read-only zero-copy borrow) for aggregate types.
  2. **Mutable borrow** `mut x: T`:
     - Lowers to `ptr` for in-place mutation.
     - Callers explicitly annotate `mut` at the call site (`inc(mut counter)`). Assignments and explicit `mut` arguments require a mutable local or parameter, or a field or element rooted in one. A method with `mut self` may also act on an owned temporary.
  3. **Ownership transfer** `take x: T`:
     - Lowers to pass-by-value transfer (`T`). Named non-Copy arguments require `take val` (`E203`), including `xs |> consume(take _)`. Copy primitives and fresh values such as `consume(make_list())` and `consume(Packet.Empty)` need no marker. Each nullary variant constructs a fresh value even if other variants contain move-only resources. Read-only and `mut` parameters reject `take`.
- **Method receivers** use the same modes. `self` borrows, `mut self` borrows mutably, and `fn finish(take self)` consumes the whole receiver in `job.finish()`. The receiver mode belongs to the declaration, including in traits. A consuming method can return `self`, forward it with `f(take self)`, or let it drop on exit. The owned binding is immutable. Calling it on a borrowed binding, a field of a local, an indexed element or a `?.` payload is an error (`E215`). Use `clone(job).finish()` to preserve a copyable owner.
- The receiver evaluates once before the arguments, which evaluate left to right. The receiver remains reserved through argument evaluation. If an argument exits via `?`, normal cleanup still covers the receiver. Once the call starts, its `take self` parameter owns the value. The former binding requires reassignment before reuse.
- **Value semantics & automatic deep copy**:
  - Storing or assigning a place (`var b = a`, `[a]`, `Box { items: a }`, `xs.push(a)`, `m.insert(k, v)`) automatically deep-copies owned values (`str` with `cap > 0`, `[T]`, `Map<K, V>`, and any `type`/`enum`/`T?`/`Result` containing them) so mutations to `b` never alias `a`. Static string literals (`cap == 0`) copy in O(1).
  - Values without custom `Drop` resources support `clone(x)` (including generic `T` without a trait bound), e.g. `consume(clone(xs))` to move a copy while keeping `xs` alive. Cloning a move-only `Drop` resource (even through a container or generic) is `E215`: move or borrow the handle instead.
  - Generic functions and methods follow the storage rules of their type arguments. For example, `[self, self]` in a consuming method can copy a record holding a string. The same method on a record holding an `AtomicI64` fails with `E215` at the second use.
- **Static type, borrow & ownership safety (zero `'a` required)**:
  - **Strict static typing (`E207`) & Exhaustive `match` (`E220`)**: mismatches on `let`, `=`, `return`, `match` arms, call arguments, struct fields, and enum constructors are rejected (`E207`), and non-exhaustive `match` expressions/statements on enums, `T?`, `Result<T, E>`, `bool`, or open domains are rejected (`E220`) before codegen.
  - **Law of Exclusivity (`E214`)**: a single call cannot overlap a `mut` or `take` access with any other borrow of the same variable (e.g. `swap(mut x, mut x)`, `add_to(mut x, x)`, `xs.push(xs[0])`). Disjoint struct fields (`swap(mut p.x, mut p.y)`) are allowed.
  - **Use-after-move (`E215`)**: moving a non-Copy binding via `take` invalidates it across subsequent statements, branches, loops, and repeating collection callbacks until re-assigned (`x = new_val`). Copy primitives are always copied.

### Exchanging owned values

`replace` and `swap` are reserved unqualified builtins. Both infer `T` from the first mutable place; do not supply type arguments. A place can be a mutable binding, a field or a list element. Operands evaluate once, left to right. The exchange commits only after both operands succeed: `replace(mut xs[i], read()?)` preserves the old element on early exit. Other operand side effects are not rolled back.

```minst
var front = [1, 2]
var back = [3, 4]
swap(mut front, mut back)
let incoming = [5]
let old = replace(mut front, take incoming)
assert old == [3, 4] && front == [5] && back == [1, 2]
```

- `replace(mut target, value) -> T` transfers the previous value to the caller. The replacement follows the `take` parameter rules above. A discarded result drops normally. This is not `str.replace(text, from, to)`.
- `swap(mut a, mut b) -> ()` exchanges disjoint, identically typed slots. Neither operation deep-copies or drops the exchanged payloads. Both support move-only resources. `E214` conservatively rejects two indices of the same list, even different literal indices. Neither operation is an atomic synchronization primitive.

## 5. No Macros — Built-in Replacements

| Rust Macro | minst Built-in |
| --- | --- |
| `println!("{}", x)` / `format!(...)` | `print("{x}")` + string interpolation `"{expr}"` |
| `eprintln!(...)` | `eprint("{x}")` |
| `vec![1, 2, 3]` | `[1, 2, 3]` |
| `#[derive(Debug, Clone, PartialEq)]` | Automatic universal structural `==`/`!=`, `clone(x)`, formatting, RAII Drop |
| `assert_eq!(a, b)` / `assert!(c)` | `assert a == b` / `assert c` |
| `#[test] fn foo()` | `test "foo" { ... }` / `test "foo" -> Result<(), str> { ... }` |

## 6. Generics, Generic Types/Enums & Traits

- Every explicit type reference, including in unused declarations, must resolve to a visible declaration with matching arity. Missing names, aliases and private items use `E206`, `E217` and `E216` respectively. A bare generic `T` does not imply a list, optional or result shape; `none`, `[]`, `ok` and `err` need the corresponding context. Equality must establish a concrete operand type (`x == none` and `none == x` for `x: T?`, not `none == none`).
- A bare enum member constructs a **nullary** variant only. For `enum Packet<T> { Empty, Data(T) }`, use `Packet<u8>.Empty` or `Packet<u8>.Data(15)`. Required arguments may not be omitted (`E204`). Use ordinary payload expressions without `mut` or `take`. Constructor type arguments belong on the owner before the dot (`E212`). An explicit `Packet<u8>` names the type even if a local variable is also called `Packet`. Bare record members and type applications on ordinary values are invalid. `Map.new()` requires a `Map<K, V>` context. Local, imported and generic constructors use the same substituted payload checks as functions (`E207`, `E225`).

- Single inline generic bound form on `fn`, `type`, `enum`, and `trait`: `fn max_val<T: Ord>(a: T, b: T) -> T`, `type Pair<A, B> { ... }`, `enum Tree<T> { Leaf(T), Node([Tree<T>]) }`. No `where`, `impl Trait`, `dyn`, or HRTB (`for<'a>`).
- **Explicit type arguments without turbofish (`::<T>`)**: write `<T>` directly whenever inference needs help:
  - `id<i64>(42)`, `empty_list<i32>()`, `Pair<i32, str> { first: 1, second: "a" }`, `Holder<i32>.new(42)`, `Tree<i32>.Leaf(1)`
  - `"42" |> parse<i32>? |> (v) => v * 2`
  - `size_of<u64>()`, `Map<str, i32>.new()`
- **Static trait bound checking**: bounds on `<T: Trait>` are verified at both definition sites (method calls & `<`/`>` ordering on `T`) and every instantiation (`E211`), including inferred constructors, annotations, nested or imported types, static receivers and `size_of<T>()`. The built-in traits are `Eq`, `Ord`, `Copy`, `Numeric`, `Integer`, `Share` and `Drop`.
- Every type argument must be supplied or inferred from the call arguments. Static calls on generic records require the owner arguments, as in `Holder<i32>.new(42)`. In a value expression, a local named `Map` or a module imported `as Map` selects its own `new()` implementation. `Map<K, V>.new()` explicitly selects the built-in constructor. Primitive names, `Map` and `Result` are reserved. Generic parameters cannot reuse a record or enum name from the same module. Nominal types in returned values retain their defining module across transitively imported aliases. Each module sees only its own imports and their dependencies during type checking and code generation. A caller and a method may each declare `U`. For `Box<T>.pick<U>`, calling `pick(3)` on a `Box<U>` preserves the caller’s `U` as `T` and infers `i32` for the method’s `U`.
- Generics are **monomorphized at compile time**. Recursive calls and fields must have finitely many specializations (`E212`). A recursive field path needs a list or map to break the inline size cycle (`E207`). Options, results, records and enum payloads store their contents inline.
- Destructor specialization follows stored fields and enum payloads, including empty containers and generic calls. A layout query such as `size_of<Owner<[T]>>()` validates the type and its bounds without instantiating a destructor for it.
- `Ord` supports numbers, `bool`, `char` and `str`. Records have structural equality. `Integer` accepts only the ten signed and unsigned integer types, including `isize` and `usize`. It establishes `Copy`, `Numeric`, `Ord` and `Share`. Generic integer values support indexing, ranges, patterns, integral casts and integer operators. Contextual integer literals in a `T: Integer` position must fit every specialization (`0..=127`). For a deliberate width-dependent conversion, write `128 as T`. Declaring `Ord`, `Numeric`, `Integer`, `Copy` or `Share` on a record is an error (`E207`).
- Traits declare method signatures (`trait Describe { fn describe(self) -> str }`), and types declare implemented traits in their header (`type User : Describe { ... }`). Each required signature must match the receiver, parameter modes and types, generic bounds and result type. Generic method parameter names may differ. Implementation headers and bounds take bare trait names. Referencing a trait with unbound type parameters is an arity error (`E212`), even when a surrounding parameter has the same name. For per-call generics, declare the parameter on the required method, e.g. `trait Pass { fn pass<T>(self, take item: T) -> T }`. A method providing automatic `Drop` cleanup cannot satisfy a callable trait method.
- Parameter names within a signature and bindings within a single pattern must be distinct (`E200`). Repeated `_` discards and shadowing by a later binding are allowed.

## 7. Pipeline Operator (`|>`)

`minst` provides a left-associative pipeline operator `|>` for flat, readable data-flow chains:

- `x |> f` lowers to `f(x)`
- `x |> f(a, b)` lowers to `f(x, a, b)` (data-first insertion)
- `x |> f(a, _)` lowers to `f(a, x)` (explicit `_` placeholder; at most one per step)
- Works with module functions (`raw |> str.trim |> str.split(",") |> list.sort`), `some` / `ok` / `err`, static methods (`Type.f`), enum constructors (`Enum.V`), `take _`, `mut _`, and `?` propagation. For a writable input, `n |> bump(mut _)` calls `bump(mut n)`.
- Precedence sits between comparison (`<`, `==`) and additive (`+`, `-`), so `1 + 2 |> double == 6` parses as `((1 + 2) |> double) == 6`.
- Multi-line chains support both leading `|>` on the next line and trailing `|>`.

Storing a named move-only value into an assignment, struct, enum, optional, result, list or map transfers ownership and invalidates the source. This also applies to callback returns and the initial accumulator of `fold`, even on empty input. Copying a move-only map payload via `get` or `values` is forbidden: iterate by borrowing. Matching a named aggregate keeps it borrowed during the arm, so its storage cannot be invalidated through another name.

### Allocation optimizations

Value semantics describe observable values, not a required number of allocations. A straight-line final binding of an owned local without a custom `Drop` graph can reuse the original slot. The analysis conservatively considers later branches, loops and captures. A function can transfer a whole owned local or `take` parameter directly into `return some(x)`, `return ok(x)` or `return err(x)`, including nested constructors. Borrowed parameters, field and index reads still need independent storage. Returning from a callback does not consume a captured owner. Same-type primitive `map` may overwrite a temporary input, never a named source. Otherwise `map` allocates exactly one slot per input in a single output buffer. An empty input needs no output allocation. Each callback fills one slot, even when it returns early. Two pure capture-free arithmetic maps on numeric list literals may share one loop; effectful callbacks keep their stage order. Internal numeric byte views are bounded, never passed as NUL-terminated `str` and cannot escape a parse call. The input owner stays live through both bounds and is released on early exit as in an ordinary slice call.

### Parallel captures and structural worker safety

`thread.parallel_generate`, `thread.parallel_map`, `thread.parallel_for` and `thread.parallel_for_2d` borrow only referenced outer bindings and join all workers before returning. Workers may read a shared capture and mutate their own locals. `E214` rejects mutation or transfer of captures (including `swap`, `replace` and indexed writes), or a capture that is not `Share`. Nested loops recheck their captures. The check applies to the entire captured binding, not just the selected field.

`thread.parallel_map(xs, f)` borrows `xs: [T]` and calls `f` once per element, with one read-only argument. It produces an owned `[U]` in input order.

`thread.parallel_generate(count, f)` evaluates `count: usize` once and builds an owned `[U]` by calling `f(i)` once per `usize` index in `0..count`. It preserves index order without building an input list. For example, `thread.parallel_generate(3, _ * 2)` yields `[0, 2, 4]`. Both the signed 64-bit worker range and the allocation size are checked before dispatch (status 71 on overflow).

Both operations write disjoint output slots and may execute callbacks in any order. A zero length skips both allocation of the output buffer and callback execution. A callback returning `U?` or `Result<U, E>` produces one such value per element. A `?` exits that invocation only. Use `thread.init_pool(n)` to configure participants including the caller. The default is one, and nested work runs inline.

The compiler infers these properties structurally. `Copyable` permits deep copying, `Send` permits ownership transfer between threads, `Share` permits concurrent reads, and `Freeze` excludes interior mutation. Captures and parallel map inputs require `Share`. Each mapped or generated value must be `Send` so it can move to the caller. A worker may return a fresh `thread.AtomicI64` but cannot transfer a borrowed atomic.

| Value | Copyable | Send | Share | Freeze | Thread-local |
|---|---|---|---|---|---|
| Plain data | yes | yes | yes | yes | no |
| `std.thread.AtomicI64` | no | yes | yes | no | no |
| `std.window.Window`, `std.audio.Playback` | no | no | no | no | yes |
| Other custom `Drop` handles | no | no | no | no | inherited |

Restrictions propagate through record fields, enum payloads, generic specializations, lists, map keys and values, optionals and both `Result` arms. One thread-local field makes the entire value thread-local. `E214` identifies the offending path. An unconstrained generic capture cannot prove `Share`. Declare `T: Share` to require concurrent reads. `Copy`, `Integer`, `Numeric` and `Ord` also establish sharing because all of their member types are shareable. The compiler infers `Share` structurally at each instantiation (`E211`). It alone permits neither transferring `T` back from a worker nor copying a move-only resource. Only the actual standard atomic type, including through import aliases, has the atomic exception. Its address is private. Foreign code and manually constructed external handles are trusted boundaries, not a static race-freedom guarantee.

A moved binding is readable again only after reassignment on every path reaching the read. A short-circuited `&&`, `||`, `??` or `?.` operand may be skipped. Unreachable exits after a jump or in a statically skipped operand do not transfer ownership to a loop or callback exit. A collection callback may run zero times. Direct lambda calls and `tap` run once.

### Collection iteration and live borrows

`for x in xs` and `for i, x in xs` visit list elements in order (`i: usize`). `for k, v in m` visits live map entries in insertion order, skipping removed entries. Overwriting keeps the position. Reinserting a removed key appends it. Rebuilding the index compacts entries in order and reuses the buckets at unchanged capacity. Repeated removal and insertion with a fixed number of live keys keeps the table storage bounded. The input is evaluated once. Loop values are borrowed; storing a copyable value follows ordinary value semantics. Do not move a non-Copy borrowed parameter, element or lambda argument (`E215`).

Writes, moves and reallocation of a collection while it is being traversed by a loop or callback are rejected (`E214`), including overlapping fields and dynamic indices. A nested call cannot invalidate a live receiver, earlier borrowed argument or pending index operation. Independent copies, shadowing and disjoint fields are permitted.

## 8. Lambdas & Collection Pipelines

`minst` uses arrow lambdas `(x) => expr` and `(x, y) => { ... }` (avoiding Rust's `|x|` clash with `||` and `|>`):

- Parameters infer types from context (optional explicit annotations: `(x: i32) => x * 2`).
- Captures variables from enclosing scopes cleanly and compiles directly to inlined LLVM 23 loops with zero closure allocation overhead.
- In unary callback positions (`map`, `thread.parallel_map`, `thread.parallel_generate`, `try_map`, `filter_map`, `filter`, `any`, `all`, `tap`), `map(_ * 2)`, `map(_.name)` and `filter(!is_empty(_))` take one read-only `_` each. `filter(str.starts_with(_, prefix))` is shorthand for `filter((s) => str.starts_with(s, prefix))`. Exactly one direct read-only hole is allowed per callback; other arguments evaluate per invocation. The outer pipeline keeps its own insertion rules, e.g. `xs |> map(_, _ * 2)`. `filter_map(some(_?))` propagates within the callback. Use `(v) => v` for identity, and explicit lambdas for repeated inputs, interpolation or branching (`E210`).
- Built-in higher-order list operations (work directly or with `|>`, accepting lambdas, local functions, or module-qualified functions like `map(str.to_ascii_upper)`):
  - `map(xs, f)` — transform `[T]` → `[U]`
  - `try_map(xs, f)` — `(T) => Result<U, E>` produces `Result<[U], E>`. On the first error, drop the partial output and skip all remaining calls. Append `?` to propagate.
  - `filter_map(xs, f)` — `(T) => U?` collects `some` values in order, omitting only `none` (not `err`).
  - `tap(x, f)` — observe any input once with a read-only unit callback, then yield the input under ordinary value semantics. A temporary passes through; a borrowed owned value is independently copied.
  - `filter(xs, pred)` — copy matching elements into a new list. Move-only elements are rejected (`E215`), even on a temporary list. Use `for` to borrow or `filter_map` to produce new values.
  - `fold(xs, init, f)` — left-reduce `[T]` into accumulator `A`. The seed, first callback parameter and callback result must agree, even with an empty list. If the seed is incomplete, annotate the accumulator before reading it, e.g. `fold(xs, none, (a: i32?, n) => some((a ?? 0) + n))`. An unused accumulator can infer its type from the result.
  - `any(xs, pred)` / `all(xs, pred)` — short-circuiting boolean quantifiers

## 9. Modules, Visibility & Zero-CRT FFI

- **1 file = 1 module**: no `mod` keyword. Every local import is relative to the entry file’s directory. Even inside `geo/line.ms`, use `use geo.point` for `geo/point.ms`. A missing path produces `E219` without searching other directories.
- **Namespace-only imports**:
  - `use std.str` binds namespace `str` (`str.trim(s)`).
  - `use geo.point as pt` binds alias `pt` (`pt.Point { x: 1, y: 2 }`, `pt.Dir.Step(5)`, `pt.move_x(...)`).
  - Wildcard imports (`use std.str.*`) are forbidden (`E116`).
- **Explicit `use` required for `std`**: no hidden prelude imports for `std` modules. Referring to `str.trim` without `use std.str` produces `E217` with the hint `add \`use std.str\``.
- **Visibility**: top-level items, fields and methods are **private by default** (`E216`). A `pub type` requires `pub fn` for each exported method and `pub` for each exported field. Only public fields are accessible from other modules, including through assignments and `?.`. If any field is private, only the defining module may construct or copy-update (`..base`) the record. Expose a constructor or method instead.
- **Type identity**: the defining module, declaration and type arguments identify a record or enum. Two aliases of `a.Id` agree, while `a.Id` and `b.Id` are distinct even with identical layouts. This applies inside lists, optionals and generic signatures, including types returned through another module. Wrong generic arity is `E212`.
- Functions and lambdas are not storable values. Call them or supply supported callbacks (`E207`). `parse<T>(text)` borrows a `str`; `let n: Result<i32, str> = parse("42")` can infer the target from an expected result. Callback references use `parse<T>` explicitly. The supported targets are integers, floats and `bool`. Checking follows generic arguments through calls and methods. Context from sibling values also applies inside loops, indexing, pattern bindings and collection queries within the same generic scope. Unsupported explicit targets report `E213` and incompatible inferred results report `E207` before LLVM generation.
- `parse<f32>` and `parse<f64>` read a complete decimal string with an optional sign and exponent. They round once to the target width, including subnormals and signed zero. Surrounding whitespace, trailing bytes, NaN, infinities and overflow to infinity yield `err("invalid float")`. JSON number decoding uses the same finite range for floating values.
- **Reserved functions**: user top-level `fn` and `extern fn` declarations cannot reuse `print`, `eprint`, `parse`, `size_of`, `clone`, `len`, `is_empty`, `contains`, `get`, `map`, `try_map`, `filter_map`, `filter`, `tap`, `fold`, `any` or `all` (`E200`). Methods and qualified std exports such as `env.get` have separate namespaces. The same rule applies to callback targets. Source names like `main_impl` and `echo__i32` are legal: generated wrappers and specializations use separate LLVM symbol names.
- **Module loader diagnostics**: circular imports produce `E218`; missing modules produce `E219`.
- External calls follow ordinary argument evaluation and ownership rules, including `take` and early returns. Read-only arguments are valid for the call. Mutable arguments use pointers. The external implementation owns each transferred value after entry.
- External declarations of a shared LLVM symbol must agree on ABI and argument modes, even for unused declarations. Conflicts fail with `E304` during IR generation. An unused declaration alone adds no link dependency. The runtime reserves the external names `minst_main` and `__minst_*` (`E200`), except for the diagnostic hook `extern fn __minst_live_alloc_count() -> i64`.
- Embedded NUL is valid in strings and file contents. Paths, environment keys, endpoint names and HTTP request strings that cross a C-string boundary must satisfy `str.is_c_string`. Invalid names yield `err`, `none`, `false` or an empty path according to the API. A component returned by `path.basename` or `path.stem` retains all its bytes, including long UTF-8 names. `path.stem` preserves dotfiles without a further extension (such as `.bashrc`), `.`, and `..`.
- **Buffer safety**: [Native buffer and handle contracts](ffi-safety.md) specify ownership and callback lifetimes. Required allocation failure or size overflow stops execution with status 71.
- **Zero-CRT LLVM FFI**: `extern fn lml_sin(x: f64) -> f64` declares an external LLVM IR symbol linked directly against `lml-std` or custom `.ll` units with zero C header or libc dependency.
- **Entrypoint & Tests**: `fn main()` (exits 0) or `fn main() -> Result<(), str>` (returns `ok(())` to exit 0, or `err(msg)` to write `error: <msg>\n` to stderr via `@lml_stderr_write` and exit 1); `test "name" [(parameters)] [-> Result<(), str>] { ... }` defines built-in unit tests ignored by normal builds and executed in isolated subprocesses by `minst test`. The root `main` is parameterless and nongeneric. A test may declare named read-only integer and boolean parameters to generate inputs. Direct calls to `main()` return its declared value, including from tests. Only the program entry point converts the result to an exit status.

### Trusted native interfaces

```minst
type Pair { x: f32, y: f32 }
extern fn length(text: ptr, cap: usize) -> usize = "lml_strnlen"
extern fn absolute(v: vector<Pair>) -> vector<Pair> = "llvm.fabs.v2f32"
extern fn invoke(address: ptr, context: ptr, value: i32) -> i32 = indirect
```

- An external declaration can select a symbol with a plain string. Names start with an ASCII letter or `_` and may continue with letters, digits, `_`, `.` or `$`. Runtime and compiler symbols are reserved. Without an alias the function name is the symbol.
- At the top level of an external parameter or result, `ptr` passes a Minst `usize` as an LLVM pointer. Plain `usize` passes an integer. A `vector<R>` takes or returns the Minst record `R` and packs lanes in field order. Use a nongeneric record with 2, 4, 8, 16, 32 or 64 identical integer or float fields and no custom destructor. A plain record uses its ordinary aggregate layout. Both ABI annotations require read-only parameters.
- `= indirect` calls the first parameter as a function pointer and sends only the remaining arguments. The caller must match the exact ABI and keep the context alive. `std.native.function` takes a named Minst function or direct external declaration. Parameters must be read-only. Inputs and results can be scalars or plain nongeneric records whose fields recursively meet this rule. The callback ABI passes records by value and forbids custom destructors and owned storage. Normal Minst callbacks pass each `usize` as `ptr` at this boundary. Direct extern addresses keep their declared ABI. These integer addresses carry no lifetime or ownership information.
- LLVM intrinsic aliases are checked against the operation, scalar or vector suffix, parameter list and result. For example, `llvm.fma.f64` takes three `f64` operands and `llvm.vector.reduce.fmax.v4f32` returns one `f32`. `llvm.ctlz` and `llvm.cttz` require a literal boolean flag. Pass `false` when zero is a valid input. Target features and Zero-CRT runtime support determine which operations can link.
- `use std.native as mem` enables explicit raw storage and byte-level operations. The caller must provide valid initialized ranges, respect alignment and lifetimes, and synchronize shared access. `--memory-check` cannot verify data behind integer addresses. See [native contracts](ffi-safety.md), `minst spec std` and [the example](../examples/native.ms).

### API naming

Use `snake_case` for functions and methods and `UPPER_SNAKE_CASE` for module constants. `minst lint` reports spelling violations as non-fatal `W202` and `W203` warnings; it allows digits and one leading underscore, and skips external ABI declarations. These conventions do not change `check` or compilation. Choose names by purpose, not just by return type:

| Purpose | Convention | Examples |
| --- | --- | --- |
| Action, including actions reporting success | Base verb | `clone`, `remove`, `draw_glyph`, `compare_exchange` |
| State or possession | `is_`, `has_` | `is_empty`, `is_valid_utf8`, `has_flag` |
| Relation or existence | Third-person singular verb | `contains`, `exists`, `starts_with`, `matches_size` |
| Quantity or property | Noun, `_count`, `_size` | `len`, `cpu_count`, `pool_size`, `keys` |
| Conversion or type interpretation | `to_`, `from_`, `as_` | `to_pcm16`, `from_bytes`, `as_i64` |
| Sequential generation | `next_` | `next_u32`, `next_below`, `next_range` |
| Construction | `new` or construction mode | `seeded`, `open`, `connect` |
| Quantifiers, math and industry terms | Established names | `any`, `all`, `sqrt`, `crc32` |

## 10. Standard Library (`std.*`) & `lml-std` Runtime

All 23 module sources are embedded in the compiler (`std/*.ms`). An explicit `use` selects the necessary runtime adapters. `lml/cli`, `lml/process`, `lml/http1`, `lml/http` and `lml-ext` packages are linked on demand. The default link produces a static ELF without libc on Linux, uses Windows SDK import libraries without a C runtime on Windows, and links `libSystem` from the Apple SDK on macOS ARM64. Importing `std.http` selects the Linux dynamic CRT and OpenSSL 3 or Windows WinHTTP. It excludes macOS. Plaintext `std.http1` keeps the default link on all five targets.

| Module | Tier / Layer | Key Functions & Types (data-first for `\|>`) |
| --- | --- | --- |
| `std.str` | Tier 1 · Pure `.ms` + `lml/core` | `byte_at`, `slice`, `to_bytes`, `from_bytes`, `trim`, `trim_start`, `trim_end`, `starts_with`, `ends_with`, `index_of`, `split`, `lines`, `join`, `replace`, `repeat`, `to_ascii_upper`, `to_ascii_lower`, `utf8_byte_sequence_length`, `is_c_string`, `is_valid_utf8`, `char_count`, `chars`, `push_utf8`, `from_chars` |
| `std.list` | Tier 1 · Pure `.ms` generics | `first`, `last`, `slice`, `reverse`, `concat`, `zip`, `Pair`, `index_of`, `sort`, `min`, `max` |
| `std.fs` | Tier 1 · `lml/fs` Zero-CRT | `exists`, `is_file`, `is_dir`, `read_text`, `write_text`, `append_text`, `list_dir`, `config_dir`, `create_dir_all`, `remove`, `rename` |
| `std.path` | Tier 1 · `lml/fs` Zero-CRT | `join`, `dirname`, `basename`, `stem`, `is_absolute` |
| `std.env` | Tier 1 · `lml/core` + `lml/fs` + `lml/cli` | `args`, `get`, `cwd`, `exe_path`, `exit` |
| `std.native` | Trusted compiler operations | `stack`, `static_zero`, `embed`, `literal`, `function`, scalar loads and stores, `copy`, `move`, `fill`, float bits and atomics |
| `std.math` | Tier 1 · `lml/math` (`extern fn`) | `checked_add`, `checked_mul`, `PI`, `E`, `sqrt`, `abs`, `abs_i64`, `floor`, `ceil`, `trunc`, `round`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `exp`, `log`, `log2`, `pow`, `hypot`, `fmod`, `min`, `max`, `clamp` |
| `std.io` | Tier 2 · buffered `lml/cli` | `write`, `writeln`, `ewrite`, `ewriteln`, `read_all`, `read_line` |
| `std.time` | Tier 2 · `lml/thread` (`extern fn`) | `monotonic_ns`, `monotonic_ms`, `monotonic_sec`, `elapsed_ms`, `sleep_ns`, `sleep_ms` |
| `std.rand` | Tier 2 · `lml/core` PCG32 + Hash | `Rng` (`new`, `seeded`, `seeded_stream`, `next_u32`, `next_below`, `next_range`, `next_f32`, `next_f64`, `next_bool`, `advance`), `hash_u64`, `hash_f64`, `mix_bits`, `hash_str`, `hash_str_seeded` |
| `std.json` | Tier 2 · RFC 8259 + `lml/json` | `Value` (`Null`, `Bool`, `Int`, `Float`, `Str`, `Array`, `Object`), `parse`, `is_valid`, `get_raw`, `escape`, `stringify`, `stringify_pretty`, `get`, `at`, `is_null`, `as_bool`, `as_i64`, `as_f64`, `as_str`, `as_array`, `as_object` |
| `std.compress` | Tier 3 · `lml/compress` Zero-CRT | `crc32`, `crc32_str`, `adler32`, `adler32_str`, `deflate`, `inflate`, `zlib_compress`, `zlib_decompress`, `gzip_compress`, `gzip_decompress`, `zlib_compress_text`, `zlib_decompress_text`, `gzip_compress_text`, `gzip_decompress_text` |
| `std.cli` | Tier 3 · Pure `.ms` | `ParsedArgs` (`has_flag`, `option`, `positional`), `parse`, `parse_with`, `parse_env`, `parse_env_with`. Short flags cluster by Unicode scalar. |
| `std.net` | Tier 3 · `lml/net` Zero-CRT | `Endpoint`, `parse_endpoint`, `TcpStream : Drop` (`connect`, `connect_ipv4`, `send_bytes`, `send_text`, `recv_bytes`, `recv_text`, `recv_bytes_timeout`, `send_bytes_timeout`, `close`), `TcpListener : Drop` (`bind_loopback`, `try_accept`, `close`) |
| `std.thread` | Tier 4 · `lml/thread` Zero-CRT | `cpu_count`, `yield_now`, `init_pool`, `shutdown_pool`, `pool_size`, `parallel_generate`, `parallel_map`, `parallel_for`, `parallel_for_2d`, `AtomicI64 : Drop` |
| `std.http` | Tier 4 · `lml/http` On-Demand | `ParsedUrl`, `parse_url`, `HttpResponse` (`body_text`), `get`, `post`, `request` (linked only when imported) |
| `std.http1` | `lml/http1` | `post_json` (plaintext, 2xx only, no redirects or TLS) |
| `std.process` | `lml/process` | `run_filter` (synchronous, absolute path, no shell) |
| `std.gfx` | `lml-ext/gfx` | `matches_size`, `fill_rect` on row-major XRGB pixels |
| `std.bitmap` | `lml-ext/bitmap` | `align`, `draw_glyph` (8×8) |
| `std.hex` | `lml-ext/hex` | `distance`, `neighbor`, `Cell` |
| `std.audio` | `lml-ext/audio` | `sample_linear`, `to_pcm16`, `Playback : Drop` |
| `std.window` | `lml-ext/window` | `Window : Drop`, `Event`, `poll`, `present` |

`env.get` reads the entire UTF-8 value, including an empty value as `some("")`. Invalid or missing names yield `none`. Projects with a hand-edited manifest using `std.env` (also through `std.cli`) must include `lml/cli`.

`fs.File.read(0)` returns an empty list without moving the cursor. An unrepresentable buffer size or failed buffer allocation returns `err` before reading.

`str.index_of` reports the first matching UTF-8 byte offset, including `some(0)` for an empty needle. `str.split` and `str.replace` use non-overlapping matches from left to right. An empty pattern splits into Unicode scalars and leaves replacement input unchanged. Search, split, replacement and `str.join` preserve embedded NULs. Joining borrows each part.

`str.repeat(s, count)` returns an empty string for empty input or zero repetitions. Otherwise it checks the entire byte length and trailing NUL before allocating one buffer. It preserves embedded NULs and reports an unrepresentable size with exit status 71.

`str.to_bytes` and `str.from_bytes` make independent copies. Private UTF-8 builders in `std.str` and `std.json` transfer their buffers into the result, growing them if the trailing NUL needs more room. JSON decoding copies unescaped spans between ASCII delimiters and validates Unicode escapes before appending scalars.

`list.sort` returns a sorted copy in deterministic O(n log n) worst-case time, leaving the input unchanged. `list.min` and `list.max` copy only the selected value and return `none` on empty input.

An open writable `fs.File` accepts an empty byte list or string and returns `ok(0)` without advancing the cursor. A closed file still reports an error.

`Rng.next_range(lo, hi)` is half-open across all `i64` bounds (`hi <= lo` returns `lo`).

`http.parse_url` requires a nonempty host without ASCII spaces, control bytes, `@` userinfo, or disallowed host characters. Brackets must enclose a nonempty literal. An explicit port uses decimal digits only and must be in `1..=65535`. The parser keeps the query in the request target even without a path, defaults the path to `/`, excludes URL fragments, and rejects targets containing ASCII spaces or control bytes (`<= 32` or `127`). `http.post` rejects `content_type` values containing control bytes (`< 32` or `127`). An HTTP request converts all required text before dispatch. A failed native allocation exits with status 71. Only empty headers may be omitted.

The LLVM 23 backend preserves the ordinary optional ABI for `[i16?]` and `[u16?]` but stores the tag and payload separately via typed field addresses for literals, pushes and assignments. This avoids a vectorizer failure with adjacent padded aggregates without changing the target's optimization settings.

`json.get_raw` checks the entire object and returns the original spelling of the last matching member, including quotes. A value deeper than 32 anywhere in the object makes the lookup return `none`. The root is at depth 0 and its members are at depth 1. `json.parse` and `json.is_valid` allow depth 64 and check that escapes and values can be decoded. Object decoding also uses the last duplicate key.

`json.escape` and both serializers quote complete strings and keys across native buffer limits. They process UTF-8 spans independently and emit one pair of quotes. Failed escape or sentinel allocation terminates with status 71.

`json.parse` transfers completed children into their parent. Both serializers build the result in one byte buffer, preserving object insertion order. `json.stringify_pretty(v, 0)` keeps line breaks and a space after each key separator. Empty arrays and objects stay on one line.

`hex.distance` accepts all signed `i32` coordinates. It returns the fewest steps between two cells on an unobstructed grid, capped at 2,147,483,647. For `hex.neighbor`, choose a move whose destination fits in `i32`.

Text checksums and encoders in `std.compress` borrow the exact UTF-8 bytes, including embedded NULs and excluding the sentinel. Their results match the corresponding byte operations on `str.to_bytes(s)`. Gzip output uses a zero timestamp and OS byte 255.

`std.compress` limits each raw DEFLATE, zlib or gzip decompression result to 256 MiB. The limit includes all members of a gzip stream. Larger outputs return `err`.

`print`, `eprint` and `std.io` text writers use the full byte length, including embedded NULs. Outputs larger than the signed 32-bit native write limit are split at UTF-8 scalar boundaries.

`io.read_line` and `io.read_all` share buffered stdin. `io.read_line` and `str.lines` strip LF or CRLF and preserve a final unterminated line, including a lone trailing CR. A final LF adds no extra line. TCP send/receive timeouts are positive milliseconds, not the seconds used for connect. EOF is an empty byte list. A successful pattern on a temporary enum, optional or result transfers each bound payload independently. The scope drops all remaining fields, including `_` discards, in reverse order. A failed `let ... else` still drops the entire input.

### Migrating older standard library names

These are replacements, not additional aliases. Use the new names in callbacks and pipeline stages too.

| Previous spelling | Current spelling | Meaning |
| --- | --- | --- |
| `rng.below`, `rng.range` | `rng.next_below`, `rng.next_range` | Advance the generator and draw a number |
| `thread.num_threads`, `thread.cleanup_pool` | `thread.pool_size`, `thread.shutdown_pool` | Inspect or stop the runtime pool |
| `time.cpu_count`, `time.yield_now` | `thread.cpu_count`, `thread.yield_now` | Add `use std.thread` |
| `math.pi()`, `math.e()` | `math.PI`, `math.E` | Public `f64` constants, no parentheses |
| `audio.pcm16` | `audio.to_pcm16` | Convert float samples to signed PCM |
| `fs.mkdir_p` | `fs.create_dir_all` | Create a directory and missing parents |
| `str.to_upper`, `str.to_lower` | `str.to_ascii_upper`, `str.to_ascii_lower` | Change ASCII letters only; `trim` variants also only strip space, tab, CR and LF |
| `gfx.fits` | `gfx.matches_size` | Require valid dimensions and an exact pixel count |
| `stream.recv_timeout`, `stream.send_timeout` | `stream.recv_bytes_timeout`, `stream.send_bytes_timeout` | Transfer bytes with a positive millisecond timeout |
| `response.body_str()` | `response.body_text()?` | Decode response bytes as UTF-8 |

### Collection queries and mutation

- `len(x) -> usize` and `is_empty(x) -> bool` are O(1) read-only built-ins for strings, lists and maps. Count UTF-8 bytes (`len("한") == 3`), elements or live entries, respectively. For Unicode scalar counts use `str.char_count`. No import is required for the built-ins.
- `contains(x, value) -> bool` borrows both arguments without an import. For `str`, search for a case-sensitive UTF-8 substring (the empty string always matches). For `[T]`, search linearly using structural `==`. For `Map<K, V>`, look up a **key** of type `K` by hash, not a value. The map value is never cloned or moved.
- Replace `str.contains(s, sub)`, `list.contains(xs, item)` and `m.contains(key)` with `contains(s, sub)`, `contains(xs, item)` and `contains(m, key)`. Pipeline form: `s |> contains(sub)`. The position-returning `str.index_of` and `list.index_of` remain available.
- Use direct calls, `x |> len`, `x |> is_empty`, or callbacks such as `lines |> map(len)` and `lists |> filter(is_empty)`. Predicates for `filter`, `any` and `all` must return `bool`.
- Migration: replace built-in `x.len()` and `str.byte_len(x)` with `len(x)`. Replace `x.is_empty()`, `str.is_empty(x)` and `list.is_empty(x)` with `is_empty(x)`. User-defined methods keep their declared names and receiver modes.
- Lists support `.push(value)`, `.pop() -> T?` and `.clear()`. Pop transfers ownership of the last item to `some(item)` in O(1), or returns `none` when empty. It does not clone the element or shrink capacity.
- `get(xs, index)` and `get(map, key)` borrow the collection, returning an independent optional value or `none`. List indices use `usize`; the map key type must match. Use iteration for move-only elements. `xs[i]` remains a trapping index.
- `Map<K, V>` supports `.insert(k, v)`, `.remove(k)`, `.keys()`, `.values()` and `.clear()`. For `Map<f32, V>` and `Map<f64, V>`, keys canonicalize `-0.0` to `+0.0` and treat all `NaN` values as a single canonical key so lookup, overwrite and removal are consistent, while regular floating-point `==` preserves IEEE `NaN != NaN`.
- Mutating methods require a mutable receiver. Clearing either collection drops its remaining live contents once, frees backing storage and leaves the collection empty and reusable. Clearing an empty collection is safe.

Run `minst spec std` for the full compact signature list (`docs/std-spec.md`).

## 11. Diagnostics, Testing, Formatting, Project Mode & LSP

- `minst init <name> [dir]` — scaffold a `minst` + `lml` Zero-CRT project (`lml.json`, `src/main.ms` with starter `test`, and 5-target `runtime/entry_*.ll` shims). Names must be portable filenames up to 127 UTF-8 bytes. Windows device names (even with extensions) and the build entries `obj`, `minst-ext` and `.minst.lock` are reserved regardless of case. Identical files remain untouched. A conflicting scaffold file stops initialization before any others are created.
- `minst check [file.ms] [--format text|json]` — load modules, lex, parse, and statically check (auto-detects `src/main.ms` in a project; renders source-line snippets, caret underlines, and `"did you mean?"` hints).
- `minst emit [file.ms] [-o out.ll] [--format text|json]` — emit LLVM 23 IR (`.ll`) with `@minst_main`.
- `minst build [file.ms] [-o out] [-O0|-O1|-O2|-O3|-Oz] [--target <t>] [--format text|json]` — run `lml lint` and build a native binary via `lml build` + `lml-std` (auto-detects `lml.json` + `src/main.ms` -> writes `build/<name>` or `build/<name>.exe` on Windows and `src/app.ll`, supports cross-targets such as `--target linux-aarch64`). Project builds use the decoded root name. Optimization precedence from highest to lowest is the explicit CLI flag, OS-architecture override, OS override, root `optLevel` and `O2` default.
  - Native builds require LLVM 23. Set `LLVM_BIN` to select a tool directory explicitly. Relative paths in `LML_BIN`, `LML_STD_DIR`, `LML_EXT_DIR`, `LLVM_BIN` and `PATH` resolve from the directory where you start `minst`. A project created by `minst init` records the absolute path to a discovered local standard library. Automatic discovery checks the user-local LLVM 23 installation and compatible drivers on `PATH` before falling back to older system tools.
- `minst run [file.ms] [-O0|-O1|-O2|-O3|-Oz] [--target <t>] [--format text|json] [-- args...]` — build a native binary via `lml` and execute immediately (auto-detects project mode when file is omitted). The host must be able to execute the target. Arguments after `--` are passed to the program as native OS arguments. The compiler requires UTF-8 for its own arguments.
- `minst test [path] [--filter <substr>] [--seed N] [--cases N] [--replay TOKEN] [--stats] [-O0|-O1|-O2|-O3|-Oz] [--format text|json]` — discover `.ms` files, compile test harnesses, and execute each matching `test "..."` block in an isolated subprocess with per-test pass/fail and duration reporting. File and directory discovery use the same token stream: BOMs, whitespace and comments in valid headers cannot hide tests. Filtering is applied to parsed names. Each harness links with the nearest enclosing project’s native build sources and dependencies. Tests under that project’s `src/` resolve imports from `src/`, like the application. Other tests resolve imports from their own directory. JSON compile diagnostics include severity, span length and any hint, as in `check`. After linking, the runner restores the application IR and any temporary changes to a generated manifest. Standalone files use the shared build cache.
- `minst fmt [path...] [--check] [--format text|json]` — canonical, idempotent 4-space formatter preserving comments and `|>` pipelines. Overlapping roots are checked once. Read, parse and staging errors are reported before any source changes. Each successful write replaces the file by rename, following symlinks and preserving permission bits. A failure during the final renames can leave earlier files formatted. `--format json` returns aggregate `checked` and `changed` counts even on check failure.
- `minst --version` / `-V` prints the compiler package version. Use `-h` or `--help` for command usage. Unsupported options and malformed compiler arguments exit with status 2. An early pipe closure preserves the command status. Other stdout write failures exit with status 1.
- `emit` and `build` reject explicit and inferred output paths that resolve to a loaded source file or an embedded asset, including through directories the build would create (`E300`). Project `build` and `run` apply the same check to the generated `src/app.ll` before staging it. For projects enclosing the working directory, entry file or destination, they also protect the manifest, lock files, entry shims, declared source and test modules, resource scripts and profiles. Only `emit` may target the generated `src/app.ll`. With `--format json`, writing an artifact reports one diagnostic object on stdout. Successful `emit` without `-o` and `run` reserve stdout for the IR and program output respectively. Compilation failures still return JSON.
- `test` and `fmt` visit each resolved directory and file once per invocation, keeping the first path spelling even across overlapping roots and symbolic links.
- Concurrent builds sharing a project or temporary workspace hold an operating-system file lock from staging through publication. The final executable replaces the previous file by rename after linking succeeds. A build on a different filesystem first copies to a private file next to the requested output. Unmodified `minst init` manifests track optional modules at build time; hand-edited manifests remain user-managed. Local `lml-ext` sources are staged in `build/minst-ext` so transitive dependencies use the same `lml-std` paths. CI verifies all static modules with `lml lint --abi` on five targets and `std.http` on Linux/Windows x64 and ARM64.
- `minst lsp` — start the built-in zero-dependency JSON-RPC 2.0 LSP server over stdio with UTF-16 positions (`publishDiagnostics`, `hover`, `completion`, `definition`, `documentSymbol`, `formatting`, `codeAction` quick-fixes, `references`, `prepareRename`/`rename`, `signatureHelp`).
- Send `initialize` before opening documents. After `shutdown`, the server ignores document notifications and rejects further requests. Finish with `exit` (status 0 after shutdown, 1 otherwise). The server returns JSON-RPC errors for malformed messages and unsupported requests.
- Editor requests use one document snapshot: normalized open buffers override disk imports, including never-saved modules. An open nested module resolves imports from the nearest open entry that imports it directly or transitively. An entry in the same directory takes precedence regardless of the file names or opening order. Once detached it resolves as an independent entry. A change, save, close or watched-file update refreshes affected consumers (including transitive ones). Unchanged documents reuse their checked program, diagnostics and local symbol index. Definitions use the same source version and UTF-16 coordinates as diagnostics. CLI loading is disk-only.
  - Hover on a local declaration or use shows the checked binding and type, including generated test parameters and shadowed names.
  - Signature help follows the innermost parsed call, including multiline arguments and interpolation. A pipeline with an implicit input starts on the second parameter. A direct `_` keeps the written argument positions. Completion, hover, definition and signature help include local and publicly imported `extern fn` declarations. Method signatures, hover and definition use the checked receiver when available. For field access, completion, hover and definition prefer the value over a same-named module and show fields with the actual type arguments applied. This includes calls, indexed elements, grouped expressions and optional chains, even while typing a member name. Static method and enum variant lookups preserve type arguments and import aliases when locating the declaration. Static completion lists only accessible constructors and methods. Trait bounds supply the available methods on generic parameters. Explicit field keys and imported enum patterns point to the corresponding declarations. Types in signatures and field details use the current document’s import aliases or the full module path for transitive dependencies. Reopening an equivalent path updates the URI used by dependent documents. Hover, completion and definition follow member access across line breaks and comments. Document symbols select declaration names and include the declaration body in their range.
  - Import repairs preserve aliases and a leading BOM. Missing-arm edits target the closing brace of a match statement. Value-producing matches require the author to supply the result.
  - References, definitions and rename use the declaration selected in the current document, including pattern bindings, captures, loop variables and string interpolation. `includeDeclaration: false` omits the declaration from references. Comments and literal text are never renamed.
  - A rename must preserve the resolved bindings after reparsing. The server declines ambiguous, incomplete, colliding, externally visible or unsupported targets rather than guessing across documents. For `Box { n }`, start from a distinct declaration or use: renaming the local to `x` yields `Box { n: x }`, while renaming the field to `x` yields `Box { x: n }`.
- `minst spec [std]` — print the 1-page core spec (`docs/ai-spec.md`) or standard library spec (`docs/std-spec.md`).

### Generated tests and replay

```minst
test "page capacity"(rows: u32) {
    let pages = rows / 25 + (if rows % 25 == 0 { 0 } else { 1 })
    assert (pages as u64) * 25 >= (rows as u64)
}
```

`minst test pages.ms --seed 17 --cases 100 --format json` runs this test with 100 inputs. Each parameter must be a named, read-only integer or `bool`. A generated test may also return `Result<(), str>`. Omit the parameter list for a single ordinary run. Empty `()` is an error. The runner compiles a file once and starts a fresh native process for each trial.

- Defaults are 64 cases and seed 0. `--cases` takes a positive u32 and `--seed` an unsigned 64-bit integer. The stream restarts for each test, independently of filtering and discovery order. It mixes seeded values, boundary cases and small magnitudes. Bound resource use inside tests that allocate or loop based on the inputs.
- The runner stops a generated test at its first failure. It checks that failure again, then tries up to 256 smaller inputs, preferring zeros and smaller magnitudes. It preserves the failing assertion site, exceeded metric, or other exit status and diagnostic. A final check confirms the reduced input. An inconsistent failure retains the original input. This is a bounded search with no global minimum guarantee. Repeated trials can repeat external effects.
- The report includes a one-based iteration, original and reduced input values, and a replay token. Direct integer and boolean comparisons in a failed `assert` include both operands evaluated once, their type, the operator and source position. Other conditions still report the assertion location. If several workers assert concurrently, one reports its site and operands. Scheduling determines which failure wins. User stderr is kept separate from internal records. JSON adds `generated` for generated tests and `assertion` for failed assertions. Passing trials concatenate captured output. A failure shows the reported trial's output.
- Rerun with `minst test pages.ms --replay TOKEN` using the same file or directory root. The token records actual inputs, the relative file, test name, occurrence among same-name tests and parameter names and types. It does not rely on the generator or control scheduling or external state. A malformed or stale token fails the run. Replay runs the selected trial once and cannot be combined with `--seed` or `--cases`. Reapply any relevant cost limits.
- With `--stats` each generated trial has its own budget. A passing test reports the peak of each metric across trials. A failing test reports the cost of its reported input.

### Allocation and copy budgets

`minst test --stats` reports totals per isolated test, including work on other threads. Limits are inclusive unsigned integers and enable measurement automatically. Combine `--max-allocations`, `--max-allocated-bytes`, `--max-copies` and `--max-copied-bytes` with `--filter` to enforce a budget for a particular test. An exceeded limit, a missing measurement on a successful exit or a budget with no matching tests fails the run. JSON adds `stats` and an `exceeded` list with each metric, actual value and limit. Without measurement the output and generated code omit the counters.

```sh
minst test examples/v02_demo.ms --filter "row buffer" --max-allocations 1 --max-copies 0
```

- `allocations` and `allocated_bytes` count successful managed requests, including the full new size on reallocation and external buffers adopted by the runtime. Freeing a buffer never reduces these totals. For example, the 4096-byte buffer for `fs.config_dir` counts even if the lookup fails. Adopted buffers count their reported capacity or, if unavailable, the space guaranteed by the external API, including any trailing NUL.
- `copies` and `copied_bytes` count explicit bulk buffer copies issued by Minst, including its standard adapters. For example, `str.repeat("ab", 5)` allocates 11 bytes once and copies 10 bytes in four operations. Byte fills, individual element stores, implicit optimizer or allocator moves, foreign library internals and the memory checker's bookkeeping are outside these counters. Use the same build settings when comparing measurements. Checked custom `Drop` records contain an extra identity field.
- Counters use atomic increments and measure requested operations. They do not estimate elapsed time or physical memory traffic. Abrupt termination can prevent a final report.

### Opt-in native memory checks

Add `--memory-check` to `minst emit`, `build`, `run` or `test`. For example, `minst run examples/v02_demo.ms --memory-check` or `minst test examples/ --memory-check -O2`. The embedding API is `CompileOptions { memory_check: true }`. Ordinary builds omit the instrumentation, resource tokens and tracking tables.

The Zero-CRT checker assigns IDs to managed buffers (including adopted `lml` buffers) and custom `Drop` instances. It tracks source sites per thread. A logical free or reallocation quarantines the old storage until normal exit so address reuse cannot disguise a stale pointer. The owner index grows with the number of recorded allocations, including quarantined ones. Index growth preserves open native borrows and the IDs, creation sites and release sites used in diagnostics. The first detected fault writes to stderr and exits the instrumented process with status 72. The test runner records this as a failed test, also in JSON reports.

| Code | Fault |
|---|---|
| `M001` | A tracked allocation remains live at normal exit |
| `M002` | Unknown or duplicate release, including invalid reallocation |
| `M003` | Invalid or released buffer at an instrumented access |
| `M004` | Invalid owner transfer, such as taking a cleared slot twice |
| `M005` | Missing or repeated custom `Drop` for a tracked instance |
| `M006` | Invalid, changed or unbalanced native list borrow |

A native caller can lend a fixed-size array by passing the address of a `%MinstList` descriptor to `i64 @__minst_begin_list_borrow(ptr)`. Return the same slot and token to `void @__minst_end_list_borrow(ptr, i64)` on every exit, including empty arrays. Keep the data pointer and equal, nonnegative length and capacity unchanged. The caller retains ownership. Ordinary builds provide the same ABI with no tracking. See [native buffer contracts](ffi-safety.md#native-arrays-lent-to-minst) for a complete example and limits.

This is a debugging mode: tracking and quarantine cost time and memory proportional to cumulative allocations. `size_of<T>()` still describes the ordinary layout; `E304` rejects checked calls exposing a custom `Drop` graph through `extern fn`. Checks cover generated ownership transitions, container base pointers and atomic accesses, not arbitrary loads, external code, general borrow conflicts or data races. Exit-time checks require normal return from main or the test dispatcher; aborts and explicit process exits bypass them.

### Clarity lints

Only `minst lint` reports these warnings (no change to `check`, precedence or exit status):

- `W204`: `opt ?? value |> f` runs `f` only on absence. Prefer `opt ?? (value |> f)` or `(opt ?? value) |> f` to make intent explicit. `xs |> get(0) ?? fallback` is unambiguous.
- `W205`: an unused pure scalar expression, including a detached `- 2` on the next line. Put the binary operator at the end of the previous line or use `let _ = expr` for an intentional discard. Calls and `?` are not assumed pure.
- `W206` warns when a call returning `Result` is discarded as a statement or as an expression arm of a statement `match`. This includes methods and pipelines. Handle failures with `match`, propagate matching errors with `?` or explicitly discard with `let _ = ...`.

### Diagnostic Code Ranges
- `E1xx`: Lexer / syntax errors (`E101` `;`, `E102` `::`, `E103` `'a`, `E104` macros/attributes, `E105` turbofish, `E109` prefix `&`, `E111` `let mut`, `E116` wildcard import, `E119` `if let`, `E124` Rust closures)
- `E2xx`: Semantic / borrow / module errors (`E200` duplicate/reserved name, `E201` immutable mutation, `E203` incorrect `mut`/`take`, `E204` wrong argument count, `E206`/`E208` unknown symbols/fields with `"did you mean?"` hints, `E207` strict static type & match arm mismatch, `E211` trait bound failure, `E214` mutable aliasing, `E215` use-after-move, `E216` private item, method or field, `E217` missing `use std.*`, `E218` circular import, `E219` module not found, `E220` non-exhaustive `match`, `E221` missing return, `E222` unreachable arm, `E223` invalid constant, `E224` removed built-in or std alias, `E225` literal outside target range)
- `E3xx`: LLVM IR codegen / `lml` backend errors
