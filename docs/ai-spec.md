# minst v0.2
LLVM 23 IR, `lml` + `lml-std`, default Zero-CRT. RAII Drop.
No lifetimes, no macros, `::`, `;` or `use *`.

## Modules
- `.ms`, `//`, `/* */`. Newline ends a statement unless `. ?. |> ??` follow.
- `use std.cli`, `use geo.point as pt` (entry-relative, scoped). `cli.parse_with(argv,["o"])`.
- `pub` exports. `pub const N:u32=0xFF*1_000` (`pt.N`), `0b10`, `1.5e-3`. Trusted `extern fn`.
- `test "x"{assert true}` (or `-> Result<(),str>`). `test "p"(x:u8,b:bool)` stops at failure. `--seed --cases --replay`. `--stats` allocations/copies.

## Types
- `let` immutable, `var` mutable. Unit `()`. Only literals adapt width. Cast `as`.
- Copy `bool i8..i64 isize u8..u64 usize f32 f64 char`.
- Ints wrap. `math.checked_add`/`math.checked_mul` give `none` on overflow. `& | ^ << >>`, compound forms, unary `!`. Shifts mod width. No int /0 or %0. Float to int saturates (NaN 0).
- `str` (UTF-8 + NUL, NUL-free paths/env keys), `[T]`, insertion-ordered `Map<K,V>`, `T?`, `Result<T,E>`.
- Left to right `"{name} {n+1} {n=} {'}'}"` (`\{`, `\}`). `[none,some(4)]` infers `[i32?]`. `let xs:[i32]=[]`.
- `str.to_bytes`, `str.from_bytes(bs)->Result<str,str>` copy. Byte offsets for `str.slice(s,i,j)->str?`, `str.index_of`. `len` bytes/items.
- JSON depth 64 (`get_raw` 32), last key wins. gzip/zlib `*_text`. Inflate ≤256 MiB. Fatal size/OOM exits 71.
- `file.write([])` → `ok(0)`. HTTP ports `1..=65535`. `io.write` keeps NULs. `io.read_line`/`str.lines` strip LF/CRLF. `next_range(lo,hi)` in `[lo,hi)`.
- `xs.pop()` moves last (`T?`). `.clear()` drops all. Structural `==`/`!=`. No `a<b<c`.

## Ownership
- `snake_case` fns, `UPPER_SNAKE_CASE` constants. Typed params. `fn main()` or `->Result<(),str>`.
- `let b=a` copies plain data. `return ok(x)` can move owned x. Exclusive `E214`, moved `E215` until reset on all paths.
- `x:T` reads, `mut x:T` borrows (`bump(mut n)`), `take x:T` needs `f(take x)` for non-Copy locals. `E.Empty` is fresh.
- Lend fixed arrays per call with `__minst_begin_list_borrow` and `__minst_end_list_borrow` (M006).
- `swap(mut a,mut b)`, `replace(mut a,take b)` returns old a.
- `thread.parallel_map(xs,f)`, `thread.parallel_generate(n,f)` (usize) keep order. Share reads, Send outputs. `thread.AtomicI64` OK.
- `type Res:Drop { fn drop(mut self) { ... } }` move-only, no `clone`. Automatic before fields. No `.drop()`.
- `<T: Ord>` (numbers, bool, char, str). Bounds `Ord Eq Copy Numeric Integer Drop Share`. `T: Integer` literals `0..=127`.

## Records and enums
- `type pair<A,B> { first:A, second:B }`, `enum Tree<T> { Leaf(T), Node([Tree<T>]) }`.
- Recurse via lists/maps. `E<T>.V(x)`, `E<T>.Empty`. Borrow temporary Drop fields. `filter` copies matches.
- `self`, `mut self`, `take self` (consumes) or static. `User.new("a")`, `User { name, age }`, copy `User { ..u, age:20 }`.

## Control
- `let a=if flag {1} else {2}` (bool, same type), `while n>0 {...}`, `loop {...}`, `for x in xs`, `for i,x in xs`, `for k,v in m`, `for i in 0..len(xs)` (`usize`).
- Exhaustive `match res { ok(v)=>print(v), err(e)=>eprint(e) }`. Yield or exit. E220 missing, E222 covered.
- `opt ?? (x |> f)` lazy, `none ?? 5` infers `i32`. `let some(x)=opt else { return }` must exit.
- `some(v)`/`none`, `ok(v)`/`err(e)`. `?` needs optional return or matching Result error. W206 on discarded Result calls, `let _=...` to ignore.
- `x |> f`=`f(x)`, `x |> f(a)`=`f(x,a)`, `x |> f(a,_)`=`f(a,x)`. `mut _`, `take _`, `?`.
- Callbacks `(x)=>expr` or `(a:T,x)=>{ ... }`. Call only. `?` exits callback. `map try_map filter_map tap filter fold any all`.
- `filter_map(some(_?))`, `map(_.name)`, `x?.n`, `x?.f<T>()`. `list.zip(xs,ys)?` pairs equal lengths.
- `f<t>(x)`, `(p.f<a,b>)(x)`, `Map<str,u8>.new()`, `parse<i32>(s)` int/finite float/bool.
- `get(xs,i)`, `get(m,k)`, `is_empty(x)`, `contains(x,v)`, `size_of<T>()`, `clone(x)`.
- CLI `minst init|check|lint|emit|build|run|test|fmt|lsp|spec [std]` (`lml.json`, `--filter`, `fmt --check`, `--target`, `--format json`, `--memory-check`).
