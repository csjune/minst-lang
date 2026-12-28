// minst v0.2 showcase: bitwise ops, custom Drop, O(1) hash Map, native f32 math, and joined workers

use std.math
use std.thread

enum Mode {
    Fast
    Exact
}

type Stats {
    total: thread.AtomicI64

    fn finish(take self) -> i64 {
        return self.total.load()
    }
}

type ScopeLog : Drop {
    tag: str

    fn drop(mut self) {
        print("dropped:{self.tag}")
    }
}

fn mode_weight(m: Mode) -> i64 {
    return match m {
        Mode.Fast => 1
        Mode.Exact => 2
    }
}

fn pack_u16_pair(hi: u16, lo: u16) -> u32 {
    return ((hi as u32) << 16) | (lo as u32)
}

fn matches<T: Share>(values: [T], target: T) -> [bool] {
    return thread.parallel_map(values, (v) => v == target)
}

fn row_numbers(width: usize, height: usize) -> [usize]? {
    if width == 0 {
        return none
    }
    let count = math.checked_mul(width, height)?
    return some(thread.parallel_generate(count, (i) => i / width))
}

fn main() {
    let packed = pack_u16_pair(0x1234, 0xABCD)
    let hi = (packed >> 16) as u16
    let lo = (packed & 0xFFFF) as u16
    assert hi == 4660 && lo == 43981

    // O(1) insertion-ordered hash Map
    var scores = Map<str, i64>.new()
    scores.insert("fast", mode_weight(Mode.Fast))
    scores.insert("exact", mode_weight(Mode.Exact))
    assert scores.keys() == ["fast", "exact"]

    // Native f32 math kernel
    let hyp = math.hypot_f32(3.0, 4.0)
    assert math.abs_f32(hyp - 5.0) < 0.0001

    // Workers read w and update total only through atomic methods.
    thread.init_pool(4)
    let stats = Stats { total: thread.AtomicI64.new(0) }
    let w = mode_weight(Mode.Exact)
    thread.parallel_for(1, 101, 16, (i) => {
            stats.total.fetch_add(i * w)
        })
    let weights = [Mode.Exact, Mode.Fast] |> thread.parallel_map(mode_weight)
    assert matches(scores.keys(), "exact") == [false, true]
    assert row_numbers(3, 2) == some([0, 0, 0, 1, 1, 1])
    assert row_numbers(1 << 63, 2) == none
    thread.shutdown_pool()
    assert weights == [2, 1]
    let sum = stats.finish()

    if true {
        let _guard = ScopeLog { tag: "v02" }
        print("v02_demo: hi={hi} lo={lo} sum={sum}")
    }
}

test "bitwise pack and unpack"(hi: u16, lo: u16) {
    let p = pack_u16_pair(hi, lo)
    assert (p >> 16) as u16 == hi
    assert (p & 65535) as u16 == lo
}

test "row buffer" {
    let some(rows) = row_numbers(12, 5) else {
        assert false
        return
    }
    assert len(rows) == 60 && rows[11] == 0 && rows[12] == 1 && rows[59] == 4
}

test "parallel sum matches formula" {
    let stats = Stats { total: thread.AtomicI64.new(0) }
    thread.parallel_for(1, 51, 8, (i) => {
            stats.total.fetch_add(i)
        })
    assert stats.finish() == 1275
}

test "exchange move-only counters" {
    var front = thread.AtomicI64.new(1)
    var back = thread.AtomicI64.new(2)
    swap(mut front, mut back)
    let next = thread.AtomicI64.new(3)
    let old = replace(mut front, take next)
    assert old.load() == 2 && front.load() == 3 && back.load() == 1
}
