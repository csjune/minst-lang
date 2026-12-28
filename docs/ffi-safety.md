# Native buffer and handle contracts

`extern fn` and `std.native` are trusted boundaries. The caller must check the actual ABI and lifetime of each resource. The compiler lowers these operations through `src/llvm/{externs,native,calls,intrinsics,runtime}.rs` and `src/llvm/std/*.ll`. This inventory groups standard declarations and compiler-supplied helpers by contract.

## Calling conventions

- Validate untrusted byte buffers before returning text. Private input adapters may temporarily hold unvalidated bytes; do not expose them to user code. Foreign functions returning `str` are trusted to provide valid UTF-8 and the correct ownership and sentinel.
- A read-only external parameter borrows its input until the call returns. This includes temporary strings, lists, and fields of a temporary owner. A `take` parameter transfers ownership when all arguments have evaluated. The callee must release it exactly once or return it as an owned value. If argument evaluation exits before the call, the caller retains cleanup responsibility.
- A borrowed `str` is a UTF-8 byte range, with a trailing NUL excluded from its byte length. A length-taking interface must respect the supplied length even for embedded NULs. A C-string interface needs validation for embedded NULs. Never retain a pointer to a local descriptor, temporary, or middle of a string as a C string.
- `[T]` supplies initialized, naturally aligned elements up to `len`, **not** `cap`. Check narrowing to signed 32-bit lengths and product/stride before issuing a call. Do not dereference an empty range. `mut` output slots require exclusive access and are valid only during the call. Never assume a returned integer is a valid handle from an arbitrary source.
- Never free a borrow. An owned result must be copied or transferred from a compatible allocator and released exactly once. A failure must either retain caller ownership or dispose of partial outputs. A retained callback needs an owned context or a synchronous join on all exits. These rules apply to custom externs too, including cancellation and worker threads.

| Surface | Borrow / output | Release and failure contract |
| --- | --- | --- |
| math, time, rand, bitmap alignment, hex distance | Scalar calls; RNG state/output and neighbor coordinates are call-local where passed by address | No retained pointers; caller owns mutable state |
| str, json | UTF-8 cursor, text and key are borrowed; cursor advances in bounds; JSON raw lookup can return a subrange of input | Copy the selected range into a terminated owned string before escape; invalid lookup gives no value |
| io, http1, process | Input bodies, URL and argv strings are synchronous borrows. Process adapter owns the temporary pointer array | Free argv on completion. Convert the `LmlByteBuf` output or release it on failure; never return a pointer into caller storage |
| fs, env, path, compress, http | Paths, keys and byte inputs are borrowed. Output buffers are owned by the adapter until successful transfer | Release scratch storage on failure/retry. Free compatible owned buffers through the runtime; `File` closes its owned descriptor |
| net | Timeout send borrows bytes. Receive owns a bounded allocation. Accept/listen uses a scalar descriptor and caller-provided port slot | Release failed receive buffers; move successful buffers to the caller. Stream/listener owners close their descriptors |
| gfx, bitmap, window | Exclusive pixel writes and borrowed glyph data; title and present pixels must not be retained after return. Poll writes a caller-owned event | Validate dimensions before drawing. `Window` closes the returned backend handle; backend must copy anything it retains |
| audio | Sample and conversion are synchronous. Playback **copies** PCM into its callback context before starting | Failed start frees the context. Stop must quiesce callbacks before freeing it. A mock test reads the original samples after the input is cleared. This does not verify physical devices |
| thread | Worker context borrows live parent slots. Parallel map shares the input and gives each index one output slot | The `lml` call joins before the caller owns the output. Never retain the context. Each atomic is freed once by its owner |

## Raw storage and function addresses

- `std.native` returns untracked integer addresses. The caller must check byte counts and offsets before computing a range. Only read initialized bytes and use native byte order. Unaligned scalar access is permitted. Atomics require natural alignment, including eight bytes for `f64`. Synchronize conflicting accesses across workers.
- A `stack` slot belongs to one function activation. A loop revisits the same slot. Do not let its address escape the frame or exceed the available stack. A `static_zero` site has one mutable region for the program lifetime, including across generic instantiations. Neither requires a free.
- Literal and embedded data are read-only and live for the program lifetime. Only string literals have a trailing NUL. Embedded data is loaded during code generation with the compiler's file access, so review paths and package only intended content. `minst check` and editor queries do not read the file.
- An indirect call must use the exact target signature, including vector lane widths and pointer positions. Callbacks cannot capture an environment. Keep every context and buffer alive until the final call returns. A worker that outlives its caller needs independent storage and synchronization.
- `--memory-check` tracks ordinary Minst owners and instrumented borrows. Raw native addresses have no range, alias, thread-safety or ownership checks.

## Native arrays lent to Minst

An LLVM host calling a Minst function with a list parameter can lend its storage synchronously. Store the descriptor in a stable, aligned slot, which can be a field of a larger record. Wrap the call on every path, including an empty list. The same code links in ordinary and `--memory-check` builds.

```llvm
%MinstList = type { ptr, i64, i64 }
declare i64 @__minst_begin_list_borrow(ptr) nounwind
declare void @__minst_end_list_borrow(ptr, i64) nounwind
declare i32 @minst_fn_sum(ptr) nounwind

define i32 @sum_two(ptr %data) nounwind {
entry:
  %slot = alloca %MinstList, align 8
  %view = insertvalue %MinstList { ptr null, i64 2, i64 2 }, ptr %data, 0
  store %MinstList %view, ptr %slot, align 8
  %token = call i64 @__minst_begin_list_borrow(ptr %slot)
  %sum = call i32 @minst_fn_sum(ptr %slot)
  call void @__minst_end_list_borrow(ptr %slot, i64 %token)
  ret i32 %sum
}
```

- Supply a nonnegative element count with `len == cap`. Only a zero count permits null data. Keep the descriptor and storage alive and unchanged through the matching end. A `mut` call may write existing elements under exclusive access. Never resize, move, adopt, free or retain a borrowed array.
- Each checked begin creates a distinct token. End with exactly that token and slot. Read-only scopes for the same storage may overlap and end in any order. A managed buffer can be lent while its owner stays live. The scope adds no ownership and leaves the live allocation count unchanged.
- Starting a scope checks the owner index for retired buffers and custom resources. The index grows under the same lock as registration and release. Moving bucket links preserves the records, including tokens and source locations. Native scopes have a separate index and add no entries to the quarantine.
- The checker looks for a live view with the same base and count before searching managed records. This keeps each borrowed element access independent of the number of quarantined buffers. It rejects an unregistered access (`M003`), release or reallocation during a loan (`M002`), and ownership transfer (`M004`). Malformed views, mismatched tokens or descriptors, and open scopes at normal exit report `M006`.
- The host must guarantee correct alignment, element layout, initialized range, storage lifetime and synchronization. An access cannot distinguish two copies with the same base and count while an equivalent scope is live. The checker cannot infer allocation sizes or observe arbitrary native loads. Ordinary builds return a dummy token and omit all bookkeeping.

## Allocation and code generation

Core container size sums/products use checked LLVM arithmetic and reject sizes above signed pointer range. Failure of required storage terminates with status 71, without stack unwinding. Adapters with an explicit nullable contract can instead return failure. Allocation accounting is atomic; it is not a proof of absence of invalid access.

Only index initialized storage, after bounds checks. Skip dead map entries before payload loads. Do not mark external pointers `noalias` or assume a stronger alignment than provided. An LLVM verifier catches malformed IR, not arbitrary invalid memory use. The native regression suite injects null/overflow cases, compares O0/O1/O2/O3/Oz outputs and destructor traces, and emulates asynchronous playback. Backends and physical devices still require independent verification.
