// Tier 3 Demo: generic types/enums, universal ==, std.compress, std.cli, and built-in `test` blocks

use std.compress
use std.cli
use std.str

type Envelope<T> {
    tag: str
    payload: T

    fn with_tag(self, next: str) -> Envelope<T> {
        return Envelope<T> { tag: next, payload: self.payload }
    }
}

enum Packet<T> {
    Raw(T)
    Compressed([u8])
}

fn summarize_args(argv: [str]) -> str {
    let args = cli.parse_with(argv, ["level"])
    let mode = args.option("level") ?? "default"
    let verbose = match args.has_flag("verbose") {
        true => "on"
        false => "off"
    }
    let target = match args.positional(0) {
        some(p) => p
        none => "stdin"
    }
    return "target={target} level={mode} verbose={verbose}"
}

fn main() -> Result<(), str> {
    let text = str.repeat("hello minst zero-crt! ", 10)
    let gz = compress.gzip_compress_text(text)?
    let restored = compress.gzip_decompress_text(gz)?
    assert restored == text

    let env1 = Envelope<str> { tag: "v1", payload: restored }
    let env2 = env1.with_tag("v2")
    assert env2.tag == "v2" && env2.payload == text

    let byte = Packet<u8>.Raw((1 + 2) + 252)
    assert byte == Packet<u8>.Raw(255)
    let pkt = Packet<str>.Compressed(gz)
    let pkt_bytes = match pkt {
        Packet.Raw(s) => len(s)
        Packet.Compressed(bs) => len(bs)
    }

    let cli_line = summarize_args(["demo", "--verbose", "--level", "fast", "input.ms"])
    print("tier3_demo: {cli_line} crc={compress.crc32_str(text)} gz_bytes={pkt_bytes}")
    return ok(())
}

test "gzip and zlib round-trip" -> Result<(), str> {
    let sample = str.repeat("minst-lang-", 16)
    let gz = compress.gzip_compress_text(sample)?
    assert compress.gzip_decompress_text(gz)? == sample
    let zl = compress.zlib_compress_text(sample)?
    assert compress.zlib_decompress_text(zl)? == sample
    return ok(())
}

test "cli parser and generic envelope" {
    assert summarize_args(["app", "--verbose", "--level", "max", "a.ms"]) == "target=a.ms level=max verbose=on"
    let e1 = Envelope<i32> { tag: "a", payload: 7 }
    let e2 = Envelope<i32> { tag: "a", payload: 7 }
    assert e1 == e2
    assert e1.with_tag("b") != e2
}
