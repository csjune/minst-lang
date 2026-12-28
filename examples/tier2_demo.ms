use std.json
use std.rand
use std.time
use std.thread
use std.io
use std.str

fn main() -> Result<(), str> {
    let start_ns = time.monotonic_ns()

    // 1. Parse and query nested RFC 8259 JSON (with UTF-16 surrogate pair)
    let raw = "\{\"lang\":\"minst\",\"llvm\":23,\"zero_crt\":true,\"tags\":[\"fast\",\"\\uD83D\\uDE80\"]\}"
    // A lone surrogate cannot be decoded as UTF-8, even in a JSON string.
    assert !json.is_valid("\"\\uD83D\"")
    let doc = json.parse(raw)?
    let lang = match doc |> json.get("lang") {
        some(v) => match json.as_str(v) {
            some(s) => s
            none => "?"
        }
        none => "?"
    }
    let rocket = match doc |> json.get("tags") {
        some(arr) => match json.at(arr, 1) {
            some(v) => match json.as_str(v) {
                some(s) => s
                none => "?"
            }
            none => "?"
        }
        none => "?"
    }
    io.writeln("json: lang={lang}, rocket={rocket} ({len(rocket)}B/{str.char_count(rocket)}c)")
    io.writeln("compact: {json.stringify(doc)}")

    // 2. Value-semantics PCG32 RNG & MurmurHash64A (copying snapshots RNG state)
    var rng = rand.Rng.seeded(2026)
    var copy_rng = rng
    let r1 = rng.next_below(1000)
    let r2 = copy_rng.next_below(1000)
    assert r1 == r2
    let wide = rng.next_range(-5000000000, 5000000000)
    assert wide >= -5000000000 && wide < 5000000000
    let h = rand.hash_str(lang)
    io.writeln("rand: r1={r1}, hash_nonzero={h != 0}")

    // 3. Monotonic clock & CPU count via lml/thread
    let elapsed = time.elapsed_ms(start_ns)
    assert elapsed >= 0.0
    assert thread.cpu_count() >= 1
    io.writeln("time: ok")
    return ok(())
}
