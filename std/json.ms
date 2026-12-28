// std.json — Cross-platform Zero-CRT RFC 8259 JSON parser, serializer & query helpers
// Uses `lml/json` (`@lml_json_append_escaped_string`) for spec-compliant string escaping.

use std.str

extern fn __minst_append_bytes(mut out: [u8], s: str, start: usize, end: usize)

extern fn __minst_finish_utf8(take bytes: [u8]) -> str

pub enum Value {
    Null
    Bool(bool)
    Int(i64)
    Float(f64)
    Str(str)
    Array([Value])
    Object(Map<str, Value>)
}

type Parser {
    src: str
    pos: usize
    len: usize
}

fn is_ws(b: u8) -> bool {
    return b == 32 || b == 9 || b == 10 || b == 13
}

fn is_digit(b: u8) -> bool {
    return b >= 48 && b <= 57
}

fn hex_digit(b: u8) -> u32? {
    if b >= 48 && b <= 57 {
        return some((b - 48) as u32)
    }
    if b >= 65 && b <= 70 {
        return some((b - 65 + 10) as u32)
    }
    if b >= 97 && b <= 102 {
        return some((b - 97 + 10) as u32)
    }
    return none
}

fn push_utf8_cp(mut bytes: [u8], cp_in: u32) {
    var cp = cp_in
    if (cp >= 0xD800 && cp <= 0xDFFF) || cp > 0x10FFFF {
        cp = 0xFFFD
    }
    if cp <= 0x7F {
        bytes.push(cp as u8)
    } else if cp <= 0x7FF {
        bytes.push((0xC0 + (cp / 64)) as u8)
        bytes.push((0x80 + (cp % 64)) as u8)
    } else if cp <= 0xFFFF {
        bytes.push((0xE0 + (cp / 4096)) as u8)
        bytes.push((0x80 + ((cp / 64) % 64)) as u8)
        bytes.push((0x80 + (cp % 64)) as u8)
    } else {
        bytes.push((0xF0 + (cp / 262144)) as u8)
        bytes.push((0x80 + ((cp / 4096) % 64)) as u8)
        bytes.push((0x80 + ((cp / 64) % 64)) as u8)
        bytes.push((0x80 + (cp % 64)) as u8)
    }
}

fn skip_ws(mut p: Parser) {
    while p.pos < p.len {
        let b = __minst_str_byte_at(p.src, p.pos)
        if !is_ws(b) {
            break
        }
        p.pos += 1
    }
}

fn parse_hex4(mut p: Parser) -> Result<u32, str> {
    if p.pos + 4 > p.len {
        return err("unterminated \\uXXXX escape")
    }
    var val: u32 = 0
    var i: usize = 0
    while i < 4 {
        let b = __minst_str_byte_at(p.src, p.pos + i)
        let some(d) = hex_digit(b) else {
            return err("invalid hex digit in \\uXXXX escape")
        }
        val = val * 16 + d
        i += 1
    }
    p.pos += 4
    return ok(val)
}

fn parse_string_raw(mut p: Parser) -> Result<str, str> {
    if p.pos >= p.len || __minst_str_byte_at(p.src, p.pos) != 34 {
        return err("expected '\"'")
    }
    p.pos += 1
    var start = p.pos
    var out: [u8] = []
    while p.pos < p.len {
        let b = __minst_str_byte_at(p.src, p.pos)
        if b == 34 {
            let end = p.pos
            p.pos += 1
            // Each decoded escape contributes at least one byte.
            if is_empty(out) {
                return ok(__minst_str_slice(p.src, start, end))
            }
            if start < end {
                __minst_append_bytes(mut out, p.src, start, end)
            }
            return ok(__minst_finish_utf8(take out))
        }
        if b < 0x20 {
            return err("unescaped control character in JSON string")
        }
        if b == 92 {
            if start < p.pos {
                __minst_append_bytes(mut out, p.src, start, p.pos)
            }
            p.pos += 1
            if p.pos >= p.len {
                return err("unterminated escape sequence")
            }
            let esc = __minst_str_byte_at(p.src, p.pos)
            p.pos += 1
            if esc == 34 {
                out.push(34)
            } else if esc == 92 {
                out.push(92)
            } else if esc == 47 {
                out.push(47)
            } else if esc == 98 {
                out.push(8)
            } else if esc == 102 {
                out.push(12)
            } else if esc == 110 {
                out.push(10)
            } else if esc == 114 {
                out.push(13)
            } else if esc == 116 {
                out.push(9)
            } else if esc == 117 {
                let u1 = parse_hex4(mut p)?
                if u1 >= 0xD800 && u1 <= 0xDBFF {
                    if p.pos + 2 > p.len ||
                    __minst_str_byte_at(p.src, p.pos) != 92 ||
                    __minst_str_byte_at(p.src, p.pos + 1) != 117 {
                        return err("unpaired high surrogate in JSON string")
                    }
                    p.pos += 2
                    let u2 = parse_hex4(mut p)?
                    if u2 < 0xDC00 || u2 > 0xDFFF {
                        return err("invalid low surrogate in JSON string")
                    }
                    let cp = 0x10000 + ((u1 - 0xD800) * 1024) + (u2 - 0xDC00)
                    push_utf8_cp(mut out, cp)
                } else if u1 >= 0xDC00 && u1 <= 0xDFFF {
                    return err("unexpected lone low surrogate in JSON string")
                } else {
                    push_utf8_cp(mut out, u1)
                }
            } else {
                return err("invalid escape character in JSON string")
            }
            start = p.pos
        } else {
            p.pos += 1
        }
    }
    return err("unterminated JSON string")
}

fn match_kw(mut p: Parser, kw: str) -> bool {
    let klen = len(kw)
    if p.pos + klen > p.len {
        return false
    }
    var i: usize = 0
    while i < klen {
        if __minst_str_byte_at(p.src, p.pos + i) != __minst_str_byte_at(kw, i) {
            return false
        }
        i += 1
    }
    p.pos += klen
    return true
}

fn parse_number(mut p: Parser) -> Result<Value, str> {
    let start = p.pos
    var is_float = false
    if p.pos < p.len && __minst_str_byte_at(p.src, p.pos) == 45 {
        p.pos += 1
    }
    if p.pos >= p.len {
        return err("expected digit in JSON number")
    }
    let first = __minst_str_byte_at(p.src, p.pos)
    if first == 48 {
        p.pos += 1
        if p.pos < p.len && is_digit(__minst_str_byte_at(p.src, p.pos)) {
            return err("leading zeros are not allowed in JSON numbers")
        }
    } else if first >= 49 && first <= 57 {
        p.pos += 1
        while p.pos < p.len && is_digit(__minst_str_byte_at(p.src, p.pos)) {
            p.pos += 1
        }
    } else {
        return err("invalid JSON number")
    }
    if p.pos < p.len && __minst_str_byte_at(p.src, p.pos) == 46 {
        is_float = true
        p.pos += 1
        if p.pos >= p.len || !is_digit(__minst_str_byte_at(p.src, p.pos)) {
            return err("expected digit after decimal point")
        }
        while p.pos < p.len && is_digit(__minst_str_byte_at(p.src, p.pos)) {
            p.pos += 1
        }
    }
    if p.pos < p.len {
        let e = __minst_str_byte_at(p.src, p.pos)
        if e == 101 || e == 69 {
            is_float = true
            p.pos += 1
            if p.pos < p.len {
                let sgn = __minst_str_byte_at(p.src, p.pos)
                if sgn == 43 || sgn == 45 {
                    p.pos += 1
                }
            }
            if p.pos >= p.len || !is_digit(__minst_str_byte_at(p.src, p.pos)) {
                return err("expected digit in JSON exponent")
            }
            while p.pos < p.len && is_digit(__minst_str_byte_at(p.src, p.pos)) {
                p.pos += 1
            }
        }
    }
    if !is_float {
        match parse<i64>(__minst_str_slice(p.src, start, p.pos)) {
            ok(n) => return ok(Value.Int(n))
            err(_) => {}
        }
    }
    let f = parse<f64>(__minst_str_slice(p.src, start, p.pos))?
    return ok(Value.Float(f))
}

fn parse_array(mut p: Parser, depth: u32) -> Result<Value, str> {
    p.pos += 1
    skip_ws(mut p)
    if p.pos < p.len && __minst_str_byte_at(p.src, p.pos) == 93 {
        p.pos += 1
        return ok(Value.Array([]))
    }
    var items: [Value] = []
    loop {
        items.push(parse_value(mut p, depth + 1)?)
        skip_ws(mut p)
        if p.pos >= p.len {
            return err("unterminated JSON array")
        }
        let b = __minst_str_byte_at(p.src, p.pos)
        if b == 44 {
            p.pos += 1
            skip_ws(mut p)
        } else if b == 93 {
            p.pos += 1
            // Transfer the finished array once, including any nested trees.
            return ok(Value.Array(replace(mut items, [])))
        } else {
            return err("expected ',' or ']' in JSON array")
        }
    }
}

fn parse_object(mut p: Parser, depth: u32) -> Result<Value, str> {
    p.pos += 1
    skip_ws(mut p)
    if p.pos < p.len && __minst_str_byte_at(p.src, p.pos) == 125 {
        p.pos += 1
        return ok(Value.Object(Map<str, Value>.new()))
    }
    var obj = Map<str, Value>.new()
    loop {
        skip_ws(mut p)
        var key = parse_string_raw(mut p)?
        skip_ws(mut p)
        if p.pos >= p.len || __minst_str_byte_at(p.src, p.pos) != 58 {
            return err("expected ':' after JSON object key")
        }
        p.pos += 1
        obj.insert(replace(mut key, ""), parse_value(mut p, depth + 1)?)
        skip_ws(mut p)
        if p.pos >= p.len {
            return err("unterminated JSON object")
        }
        let b = __minst_str_byte_at(p.src, p.pos)
        if b == 44 {
            p.pos += 1
            skip_ws(mut p)
        } else if b == 125 {
            p.pos += 1
            return ok(Value.Object(replace(mut obj, Map<str, Value>.new())))
        } else {
            return err("expected ',' or '}' in JSON object")
        }
    }
}

fn parse_value(mut p: Parser, depth: u32) -> Result<Value, str> {
    if depth > 64 {
        return err("JSON nesting depth exceeded")
    }
    skip_ws(mut p)
    if p.pos >= p.len {
        return err("unexpected end of JSON input")
    }
    let b = __minst_str_byte_at(p.src, p.pos)
    if b == 110 {
        if match_kw(mut p, "null") {
            return ok(Value.Null)
        }
        return err("invalid literal; expected 'null'")
    }
    if b == 116 {
        if match_kw(mut p, "true") {
            return ok(Value.Bool(true))
        }
        return err("invalid literal; expected 'true'")
    }
    if b == 102 {
        if match_kw(mut p, "false") {
            return ok(Value.Bool(false))
        }
        return err("invalid literal; expected 'false'")
    }
    if b == 34 {
        return ok(Value.Str(parse_string_raw(mut p)?))
    }
    if b == 91 {
        return parse_array(mut p, depth)
    }
    if b == 123 {
        return parse_object(mut p, depth)
    }
    if b == 45 || is_digit(b) {
        return parse_number(mut p)
    }
    return err("unexpected character in JSON value")
}

pub fn parse(s: str) -> Result<Value, str> {
    var p = Parser { src: s, pos: 0, len: len(s) }
    var v = parse_value(mut p, 0)?
    skip_ws(mut p)
    if p.pos != p.len {
        return err("trailing characters after JSON value")
    }
    return ok(replace(mut v, Value.Null))
}

extern fn __minst_json_get_raw(text: str, key: str) -> str?

pub fn is_valid(s: str) -> bool {
    // Syntax alone permits lone surrogate escapes. Match the decoder's text,
    // number and nesting rules, then release either the tree or the error.
    return match parse(s) {
        ok(_) => true
        err(_) => false
    }
}

pub fn get_raw(text: str, key: str) -> str? {
    if len(text) > 2147483647 || !str.is_c_string(key) {
        return none
    }
    return __minst_json_get_raw(text, key)
}

extern fn __minst_json_escape_part(s: str, start: usize, end: usize) -> str

// Bound native scratch space even if every byte needs a six-byte escape.
const ESCAPE_CHUNK: usize = 1048576

fn append_escaped(mut out: [u8], s: str) {
    if len(s) <= ESCAPE_CHUNK {
        append_text(mut out, __minst_json_escape_part(s, 0, len(s)))
        return
    }
    out.push(34)
    var start: usize = 0
    while start < len(s) {
        var end = len(s)
        if end - start > ESCAPE_CHUNK {
            end = start + ESCAPE_CHUNK
            while !__minst_valid_range(s, start, end) {
                end -= 1
            }
        }
        let part = __minst_json_escape_part(s, start, end)
        __minst_append_bytes(mut out, part, 1, len(part) - 1)
        start = end
    }
    out.push(34)
}

pub fn escape(s: str) -> str {
    if len(s) <= ESCAPE_CHUNK {
        return __minst_json_escape_part(s, 0, len(s))
    }
    var out: [u8] = []
    append_escaped(mut out, s)
    return __minst_finish_utf8(take out)
}

// Keep ordinary interpolation short. JSON must carry enough decimal digits to
// recover a binary64, including values outside the display formatter's precision.
extern fn __minst_json_f64_bits(x: f64) -> u64

// m * 2^e is either an integer or m * 5^(-e) * 10^e. In base 10^9,
// at most 86 limbs cover the entire binary64 range, including subnormals.
fn exact_decimal(m: u64, e: i32) -> str {
    var limbs: [u64] = [m % 1000000000]
    if m >= 1000000000 {
        limbs.push(m / 1000000000)
    }
    var remaining = e
    while remaining != 0 {
        var factor: u64 = 1
        while remaining != 0 && factor < 100000000 {
            if remaining < 0 {
                factor *= 5
                remaining += 1
            } else {
                factor *= 2
                remaining -= 1
            }
        }
        var carry: u64 = 0
        for i in 0..len(limbs) {
            let product = limbs[i] * factor + carry
            limbs[i] = product % 1000000000
            carry = product / 1000000000
        }
        if carry != 0 {
            limbs.push(carry)
        }
    }
    var i = len(limbs) - 1
    var parts = ["{limbs[i]}"]
    while i > 0 {
        i -= 1
        let padded = "{1000000000 + limbs[i]}"
        parts.push(str.slice(padded, 1, 10) ?? "")
    }
    return str.join(parts, "")
}

fn float_text(x: f64) -> str {
    let bits = __minst_json_f64_bits(x)
    let neg = bits >> 63 != 0
    let exp = (bits >> 52) & 2047
    if exp == 2047 {
        return "null"
    }
    var m = bits & 4503599627370495
    if exp == 0 && m == 0 {
        return if neg { "-0.0" } else { "0.0" }
    }
    let short = "{x}"
    if parse<f64>(short) == ok(x) {
        if contains(short, ".") || contains(short, "e") || contains(short, "E") {
            return short
        }
        return "{short}.0"
    }
    var e = -1074
    if exp != 0 {
        m += 4503599627370496
        e = (exp as i32) - 1075
    }
    let sign = if neg { "-" } else { "" }
    let digits = exact_decimal(m, e)
    let scale = if e < 0 { e } else { 0 }
    if len(digits) <= 17 {
        return "{sign}{digits}e{scale}"
    }
    // Round to nearest, ties to even, at 17 significant digits.
    let power = scale + (len(digits) as i32) - 17
    let head = str.slice(digits, 0, 17) ?? ""
    let next = str.byte_at(digits, 17) ?? 48
    var up = next > 53
    if next == 53 {
        up = ((str.byte_at(digits, 16) ?? 48) & 1) == 1
        for i in 18..len(digits) {
            if str.byte_at(digits, i) != some(48) {
                up = true
                break
            }
        }
    }
    if up {
        // The prefix has exactly 17 decimal digits and fits comfortably in i64.
        let ok(n) = parse<i64>(head) else { return "null" }
        return "{sign}{n + 1}e{power}"
    }
    return "{sign}{head}e{power}"
}

fn append_text(mut out: [u8], s: str) {
    __minst_append_bytes(mut out, s, 0, len(s))
}

// None selects compact output. An indent of zero still emits newlines.
fn newline(mut out: [u8], indent: usize?, level: usize) {
    let some(width) = indent else { return }
    out.push(10)
    for _ in 0..(width * level) {
        out.push(32)
    }
}

fn write_value(mut out: [u8], v: Value, indent: usize?, level: usize) {
    match v {
        Value.Null => append_text(mut out, "null")
        Value.Bool(b) => append_text(mut out, if b { "true" } else { "false" })
        Value.Int(n) => append_text(mut out, "{n}")
        Value.Float(x) => append_text(mut out, float_text(x))
        Value.Str(s) => append_escaped(mut out, s)
        Value.Array(items) => {
            out.push('[' as u8)
            for i, item in items {
                if i > 0 {
                    out.push(',' as u8)
                }
                newline(mut out, indent, level + 1)
                write_value(mut out, item, indent, level + 1)
            }
            if !is_empty(items) {
                newline(mut out, indent, level)
            }
            out.push(']' as u8)
        }
        Value.Object(obj) => {
            out.push('{' as u8)
            var first = true
            for key, val in obj {
                if !first {
                    out.push(',' as u8)
                }
                first = false
                newline(mut out, indent, level + 1)
                append_escaped(mut out, key)
                out.push(':' as u8)
                if indent != none {
                    out.push(32)
                }
                write_value(mut out, val, indent, level + 1)
            }
            if !first {
                newline(mut out, indent, level)
            }
            out.push('}' as u8)
        }
    }
}

fn encode(v: Value, indent: usize?) -> str {
    var out: [u8] = []
    write_value(mut out, v, indent, 0)
    return __minst_finish_utf8(take out)
}

pub fn stringify(v: Value) -> str {
    return encode(v, none)
}

pub fn stringify_pretty(v: Value, indent: usize) -> str {
    return encode(v, some(indent))
}

pub fn is_null(v: Value) -> bool {
    match v {
        Value.Null => return true
        _ => return false
    }
}

pub fn as_bool(v: Value) -> bool? {
    match v {
        Value.Bool(b) => return some(b)
        _ => return none
    }
}

pub fn as_i64(v: Value) -> i64? {
    match v {
        Value.Int(n) => return some(n)
        _ => return none
    }
}

pub fn as_f64(v: Value) -> f64? {
    match v {
        Value.Float(x) => return some(x)
        Value.Int(n) => return some(n as f64)
        _ => return none
    }
}

pub fn as_str(v: Value) -> str? {
    match v {
        Value.Str(s) => return some(s)
        _ => return none
    }
}

pub fn as_array(v: Value) -> [Value]? {
    match v {
        Value.Array(xs) => return some(xs)
        _ => return none
    }
}

pub fn as_object(v: Value) -> Map<str, Value>? {
    match v {
        Value.Object(m) => return some(m)
        _ => return none
    }
}

pub fn get(v: Value, key: str) -> Value? {
    match v {
        Value.Object(m) => return get(m, key)
        _ => return none
    }
}

pub fn at(v: Value, idx: usize) -> Value? {
    match v {
        Value.Array(xs) => {
            if idx >= len(xs) {
                return none
            }
            return some(xs[idx])
        }
        _ => return none
    }
}
