use std.str
use std.list
use std.math
use std.path

fn main() -> Result<(), str> {
    let parsed = ["1", "2"] |> try_map((s) => {
            let n = parse<i32>(s)?
            return ok(n as i64)
        })?
    assert parsed[1] == 2
    let readings = [none, some(4), some(7)]
    assert (readings |> filter_map(some(_?))) == [4, 7]
    // 1. Pipeline with std.str + std.list (data-first)
    let tags = "  rust, zig, llvm, minst  "
        |> str.trim
        |> str.split(",")
        |> map(str.trim)
        |> map(str.to_ascii_upper)
        |> list.sort
        |> str.join(" | ")
    print("tags: {tags}")
    let names = ["Ada", "Ben", "Ann"] |> filter(str.starts_with(_, "A"))
    let pairs = names |> list.zip([1, 2])?
    assert pairs[0].first == "Ada" && pairs[1].second == 2
    assert "{len(names)=}" == "len(names)=2"

    // 2. Zig-style UTF-8 [:0]const u8: bytes vs Unicode codepoints
    let greeting = "안녕 minst"
    let n_bytes = len(greeting)
    let n_chars = str.char_count(greeting)
    let bytes = str.to_bytes(greeting)
    let valid = str.is_valid_utf8(bytes)
    assert str.from_bytes(bytes)? == greeting
    assert str.slice(greeting, 0, 3) == some("안")
    let rebuilt = greeting |> str.chars |> str.from_chars
    assert valid
    assert rebuilt == greeting
    print("utf8: bytes={n_bytes}, chars={n_chars}, valid={valid}")

    // 3. Zero-CRT std.math (lml/math) & std.path (lml/fs)
    let h = math.hypot(3.0, 4.0)
    let full = path.join("src", "main.ms")
    let stem = path.stem(full)
    print("hypot={h}, path={full}, stem={stem}")
    return ok(())
}
