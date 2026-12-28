# Language influences

Rust was the starting point for ownership, traits and error handling in minst. For features shared by several languages, the tables give a familiar point of comparison. The [design notes](#design-notes) trace which ideas shaped specific additions.

## One example, several influences

Read integers from text, double the positive ones and skip any result that would overflow.

```minst
use std.math

fn double_positive(text: str) -> i32? {
    let ok(n) = parse<i32>(text) else { return none }
    if n <= 0 { return none }
    return math.checked_mul(n, 2)
}

fn main() {
    let values = ["3", "x", "-1", "5", "2147483647"] |> filter_map(double_positive)
    let first = get(values, 0) ?? 0
    assert values == [6, 10]
    print("{first=}")
}
```

As in **Elixir**, the pipe passes the list as the first argument to `filter_map`. A **Rust**-style `let … else` handles the parse error for `"x"`. The sign check rejects `"-1"`, and checked multiplication catches overflow on the largest `i32`. All three return `none`, so `filter_map` keeps just `[6, 10]`.

As in **C#**, `??` supplies a default if the lookup finds nothing. **Python**-style debug interpolation prints `first=6`.

## Values and control flow

| Familiar feature | How it works in minst |
| --- | --- |
| **Rust** · [enums and exhaustive matching](https://doc.rust-lang.org/book/ch06-02-match.html) | Use `match` on enums, optionals and `Result`. The compiler reports missing cases. [`let … else`](https://doc.rust-lang.org/book/ch06-03-if-let.html) binds one pattern and requires the other path to exit. |
| **Rust** · [error handling](https://doc.rust-lang.org/std/result/) | `?` propagates an error of the same type or an absent optional. `minst lint` warns about discarded `Result` calls with `W206`. Write `let _ = save()` to discard one deliberately. |
| **Rust** · [checked integers](https://doc.rust-lang.org/std/primitive.i32.html#method.checked_mul) | Ordinary integer addition and multiplication wrap. `math.checked_add` and `math.checked_mul` keep the same integer type and return `none` on overflow. |
| **Rust** · [generic bounds](https://doc.rust-lang.org/book/ch10-02-traits.html) | `fn max_val<T: Ord>(a: T, b: T) -> T` states what the function needs. The compiler generates code for each concrete type. |
| **Swift** · [bindings and optionals](https://github.com/swiftlang/swift-book/blob/main/TSPL.docc/LanguageGuide/TheBasics.md) | `let` binds an immutable value, `var` permits mutation and `T?` holds `some(value)` or `none`. |
| **C#** · [optional access](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/operators/member-access-operators) and [fallback](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/operators/null-coalescing-operator) | In `user?.name ?? default_name()`, an absent user skips the field access. The fallback runs only when the result is absent. |
| **Python** · [debug f-strings](https://docs.python.org/3.14/reference/lexical_analysis.html#f-strings) | `"{count=}"` includes the expression and its value. minst evaluates it once. |
| **C#** · [`with` expressions](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/operators/with-expression) | `User { ..user, age: 42 }` updates a copyable record and leaves the original intact. The base comes first, as in [Gleam record updates](https://tour.gleam.run/data-types/record-updates/). |

## Collections and callbacks

| Familiar feature | How it works in minst |
| --- | --- |
| **Python** · [`enumerate` and `dict.items`](https://docs.python.org/3/tutorial/datastructures.html#looping-techniques) | `for i, x in xs` yields the index first. `for k, v in m` visits key and value pairs in insertion order. Both loops borrow the collection. |
| **Python** · [strict zip](https://peps.python.org/pep-0618/) | `list.zip(xs, ys)` always checks lengths before copying. A mismatch returns `err("zip length mismatch")`. |
| **Rust** · [iterator adapters](https://doc.rust-lang.org/std/iter/trait.Iterator.html#method.filter_map) | `filter_map` skips `none`. Use `try_map` to stop on the first `err`, or `map` to keep every result. Each successful operation produces a list. |
| **C#** · [arrow lambdas](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/operators/lambda-expressions) | `map(xs, (n) => n * 2)` passes a callback directly. A `?` in the callback exits just that invocation. |
| **Elixir** · [pipelines and `tap`](https://hexdocs.pm/elixir/Kernel.html#tap/2) | `x \|> f(a)` means `f(x, a)`. Choose another position with `x \|> f(a, _)`. A `tap` step observes the value and passes it on. |
| **Gleam** · [function captures](https://tour.gleam.run/functions/function-captures/) | In `filter(xs, str.starts_with(_, prefix))`, the placeholder stands for the current element. |

## Ownership, workers and testing

| Familiar feature | How it works in minst |
| --- | --- |
| **C++** · [RAII](https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines#rr-raii) | Owned locals release their resources in reverse order when a scope ends, including an early return through `?`. |
| **Rust** · [receivers](https://doc.rust-lang.org/book/ch05-03-method-syntax.html) and [`Drop`](https://doc.rust-lang.org/std/ops/trait.Drop.html) | `self` reads, `mut self` borrows exclusively and `take self` consumes the owner. A custom `Drop` makes the type move-only. Cleanup runs before field destruction. |
| **Rust** · [`Sync` and `Send`](https://doc.rust-lang.org/book/ch16-04-extensible-concurrency-sync-and-send.html) | minst checks nested fields automatically. `T: Share` permits concurrent reads. Worker results must be `Send` so ownership can pass to the caller. |
| **Python** · [ordered parallel map](https://docs.python.org/3/library/concurrent.futures.html#concurrent.futures.Executor.map) | `thread.parallel_map(xs, f)` preserves input order. `thread.parallel_generate(n, f)` calls `f` on indices directly, saving an input list. Both wait for all workers. |
| **Zig** · [sentinel-terminated slices](https://ziglang.org/documentation/0.15.2/#Sentinel-Terminated-Slices) | A `str` stores UTF-8 with a trailing zero. `len(s)` counts bytes and excludes that terminator. An embedded zero still counts. |
| **Python** · [Hypothesis](https://hypothesis.readthedocs.io/en/latest/tutorial/replaying-failures.html) | `test "size"(n: u32)` generates inputs. The runner tries to shrink a failure. `--replay` runs the recorded input once. |
| **Go** · [allocation tests](https://pkg.go.dev/testing#AllocsPerRun) | `minst test --stats` counts allocations and bulk copies across workers. The runner can enforce limits such as `--max-allocations 1 --max-copies 0`. |

## Design notes

The [ownership and syntax review](https://github.com/csjune/minst-lang/issues/43) drew on [Hylo](https://docs.hylo-lang.org/language-tour/bindings.md) and [Mojo](https://mojolang.org/docs/manual/values/lifetimes/) for tracking live access, and [OxCaml](https://oxcaml.org/documentation/modes/intro/) for distinguishing sharing from transfer. In minst the compiler checks for overlapping access without lifetime annotations.

The [Rattle and Blood review](https://github.com/csjune/minst-lang/issues/238) led to [six additions](https://github.com/csjune/minst-lang/issues/242).

- [Rattle's checked arithmetic](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/library/core/src/num/unsigned/arithmetic.rt#L88-L108) informed the integer helpers.
- [Rattle's row example](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/examples/chunks/src/lib.rt#L54-L64) and [Blood's chunked workers](https://github.com/anomalyco/blood/blob/8d65bb0cf0ff7b0ac3b74d5e38373fc0c6fff2a9/std/tasks.blood#L2960-L2979) motivated indexed generation and the `Share` bound.
- Blood's [test runner](https://github.com/anomalyco/blood/blob/8d65bb0cf0ff7b0ac3b74d5e38373fc0c6fff2a9/docs/guide/testing.md#L3-L46) and [performance counters](https://github.com/anomalyco/blood/blob/8d65bb0cf0ff7b0ac3b74d5e38373fc0c6fff2a9/docs/guide/perf.md#L40-L45) informed replay, shrinking and cost limits.
- The failure-handling review exposed calls that silently ignored errors. minst added the [discarded-result lint](spec.md#clarity-lints) for this case.

See the [language specification](spec.md), [standard library](std-spec.md) and [runnable example](../examples/v02_demo.ms) for details.
