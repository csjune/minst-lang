// std.str — Zig-inspired UTF-8 [:0]const u8 string library for minst
//
// Invariant: every `str` is `{ ptr, len, cap }` where `ptr` holds `len` UTF-8 bytes
// and `ptr[len] == 0` (trailing NUL sentinel, excluded from `len`), enabling
// O(1) length and zero-copy interop with Zero-CRT `lml/fs` and OS APIs.
// Byte operations (`len`, `byte_at`, `slice`) are cleanly separated from
// UTF-8 codepoint operations (`utf8_byte_sequence_length`, `is_valid_utf8`,
// `char_count`, `chars`, `from_chars`), following Zig's `std.mem` + `std.unicode`.

fn is_ascii_ws(b: u8) -> bool {
    return b == 32 || b == 9 || b == 10 || b == 13
}

pub fn byte_at(s: str, idx: usize) -> u8? {
    if idx >= len(s) {
        return none
    }
    return some(__minst_str_byte_at(s, idx))
}

pub fn slice(s: str, start: usize, end: usize) -> str? {
    if !__minst_valid_range(s, start, end) {
        return none
    }
    return some(__minst_str_slice(s, start, end))
}

pub fn trim_start(s: str) -> str {
    let n = len(s)
    var i: usize = 0
    while i < n {
        if !is_ascii_ws(__minst_str_byte_at(s, i)) {
            break
        }
        i += 1
    }
    return __minst_str_slice(s, i, n)
}

pub fn trim_end(s: str) -> str {
    var end = len(s)
    while end > 0 {
        if !is_ascii_ws(__minst_str_byte_at(s, end - 1)) {
            break
        }
        end -= 1
    }
    return __minst_str_slice(s, 0, end)
}

pub fn trim(s: str) -> str {
    let n = len(s)
    var start: usize = 0
    while start < n {
        if !is_ascii_ws(__minst_str_byte_at(s, start)) {
            break
        }
        start += 1
    }
    var end = n
    while end > start {
        if !is_ascii_ws(__minst_str_byte_at(s, end - 1)) {
            break
        }
        end -= 1
    }
    return __minst_str_slice(s, start, end)
}

pub fn starts_with(s: str, prefix: str) -> bool {
    let pn = len(prefix)
    if pn > len(s) {
        return false
    }
    var i: usize = 0
    while i < pn {
        if __minst_str_byte_at(s, i) != __minst_str_byte_at(prefix, i) {
            return false
        }
        i += 1
    }
    return true
}

pub fn ends_with(s: str, suffix: str) -> bool {
    let sn = len(s)
    let xn = len(suffix)
    if xn > sn {
        return false
    }
    let offset = sn - xn
    var i: usize = 0
    while i < xn {
        if __minst_str_byte_at(s, offset + i) != __minst_str_byte_at(suffix, i) {
            return false
        }
        i += 1
    }
    return true
}

fn find_from(s: str, needle: str, from: usize) -> usize? {
    let sn = len(s)
    let nn = len(needle)
    if nn == 0 {
        if from <= sn {
            return some(from)
        }
        return none
    }
    if nn > sn || from > sn - nn {
        return none
    }
    // Short mismatches and direct hits need no prefix table.
    let limit = sn - nn
    var pos = from
    while pos <= limit {
        var j: usize = 0
        while j < nn && __minst_str_byte_at(s, pos + j) == __minst_str_byte_at(needle, j) {
            j += 1
        }
        if j == nn {
            return some(pos)
        }
        pos += 1
        if j >= 16 {
            break
        }
    }
    if pos > limit {
        return none
    }

    // A long partial match can repeat at every position. KMP keeps the
    // longest matching prefix after each mismatch without rereading s.
    var prefix: [usize] = [0]
    var matched: usize = 0
    for i in 1..nn {
        let b = __minst_str_byte_at(needle, i)
        while matched > 0 && __minst_str_byte_at(needle, matched) != b {
            matched = prefix[matched - 1]
        }
        if __minst_str_byte_at(needle, matched) == b {
            matched += 1
        }
        prefix.push(matched)
    }
    matched = 0
    for i in pos..sn {
        let b = __minst_str_byte_at(s, i)
        while matched > 0 && __minst_str_byte_at(needle, matched) != b {
            matched = prefix[matched - 1]
        }
        if __minst_str_byte_at(needle, matched) == b {
            matched += 1
            if matched == nn {
                return some(i + 1 - nn)
            }
        }
    }
    return none
}

pub fn index_of(s: str, needle: str) -> usize? {
    return find_from(s, needle, 0)
}

pub fn split(s: str, sep: str) -> [str] {
    var out: [str] = []
    let sn = len(s)
    let sep_len = len(sep)
    if sep_len == 0 {
        var i: usize = 0
        while i < sn {
            let start = i
            __minst_utf8_next(s, mut i)
            out.push(__minst_str_slice(s, start, i))
        }
        return out
    }
    var pos: usize = 0
    while pos <= sn {
        match find_from(s, sep, pos) {
            some(idx) => {
                out.push(__minst_str_slice(s, pos, idx))
                pos = idx + sep_len
            }
            none => {
                out.push(__minst_str_slice(s, pos, sn))
                break
            }
        }
    }
    return out
}

pub fn lines(s: str) -> [str] {
    var out: [str] = []
    let n = len(s)
    if n == 0 {
        return out
    }
    var start: usize = 0
    var i: usize = 0
    while i < n {
        if __minst_str_byte_at(s, i) == 10 {
            var end = i
            if end > start && __minst_str_byte_at(s, end - 1) == 13 {
                end -= 1
            }
            out.push(__minst_str_slice(s, start, end))
            start = i + 1
        }
        i += 1
    }
    if start < n {
        out.push(__minst_str_slice(s, start, n))
    }
    return out
}

extern fn __minst_append_bytes(mut out: [u8], s: str, start: usize, end: usize)

extern fn __minst_finish_utf8(take bytes: [u8]) -> str

pub fn join(parts: [str], sep: str) -> str {
    if is_empty(parts) {
        return ""
    }
    var bytes: [u8] = []
    for i, part in parts {
        if i > 0 {
            __minst_append_bytes(mut bytes, sep, 0, len(sep))
        }
        __minst_append_bytes(mut bytes, part, 0, len(part))
    }
    return __minst_finish_utf8(take bytes)
}

pub fn replace(s: str, from: str, to: str) -> str {
    if is_empty(from) || from == to {
        return clone(s)
    }
    var bytes: [u8] = []
    var pos: usize = 0
    loop {
        let some(idx) = find_from(s, from, pos) else { break }
        __minst_append_bytes(mut bytes, s, pos, idx)
        __minst_append_bytes(mut bytes, to, 0, len(to))
        pos = idx + len(from)
    }
    if pos == 0 {
        return clone(s)
    }
    __minst_append_bytes(mut bytes, s, pos, len(s))
    return __minst_finish_utf8(take bytes)
}

extern fn __minst_repeat_nonempty(s: str, count: usize) -> str

pub fn repeat(s: str, count: usize) -> str {
    if count == 0 || is_empty(s) {
        return ""
    }
    return __minst_repeat_nonempty(s, count)
}

pub fn to_ascii_upper(s: str) -> str {
    let n = len(s)
    var bytes: [u8] = []
    var i: usize = 0
    while i < n {
        let b = __minst_str_byte_at(s, i)
        if b >= 97 && b <= 122 {
            bytes.push(b - 32)
        } else {
            bytes.push(b)
        }
        i += 1
    }
    return __minst_finish_utf8(take bytes)
}

pub fn to_ascii_lower(s: str) -> str {
    let n = len(s)
    var bytes: [u8] = []
    var i: usize = 0
    while i < n {
        let b = __minst_str_byte_at(s, i)
        if b >= 65 && b <= 90 {
            bytes.push(b + 32)
        } else {
            bytes.push(b)
        }
        i += 1
    }
    return __minst_finish_utf8(take bytes)
}

// --- Zig std.unicode-inspired explicit UTF-8 helpers ---

pub fn utf8_byte_sequence_length(first_byte: u8) -> usize? {
    if first_byte < 0x80 {
        return some(1)
    }
    if first_byte >= 0xC2 && first_byte <= 0xDF {
        return some(2)
    }
    if first_byte >= 0xE0 && first_byte <= 0xEF {
        return some(3)
    }
    if first_byte >= 0xF0 && first_byte <= 0xF4 {
        return some(4)
    }
    return none
}

extern fn __minst_utf8_next(s: str, mut pos: usize) -> u32

pub fn is_c_string(s: str) -> bool {
    if len(s) > 2147483647 {
        return false
    }
    var i: usize = 0
    while i < len(s) {
        if __minst_str_byte_at(s, i) == 0 {
            return false
        }
        i += 1
    }
    return true
}

pub fn is_valid_utf8(bytes: [u8]) -> bool {
    return __minst_bytes_valid(bytes)
}

pub fn char_count(s: str) -> usize {
    var count: usize = 0
    var pos: usize = 0
    while pos < len(s) {
        __minst_utf8_next(s, mut pos)
        count += 1
    }
    return count
}

pub fn chars(s: str) -> [char] {
    var out: [char] = []
    var pos: usize = 0
    while pos < len(s) {
        let cp = __minst_utf8_next(s, mut pos)
        out.push(cp as char)
    }
    return out
}

pub fn push_utf8(mut bytes: [u8], cp_in: u32) {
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

pub fn from_chars(cs: [char]) -> str {
    var bytes: [u8] = []
    let n = len(cs)
    var i: usize = 0
    while i < n {
        push_utf8(mut bytes, cs[i] as u32)
        i += 1
    }
    return __minst_finish_utf8(take bytes)
}

pub fn to_bytes(s: str) -> [u8] {
    var out: [u8] = []
    __minst_append_bytes(mut out, s, 0, len(s))
    return out
}

pub fn from_bytes(bs: [u8]) -> Result<str, str> {
    if !is_valid_utf8(bs) {
        return err("invalid UTF-8")
    }
    return ok(__minst_str_from_bytes(bs))
}
