// std.path — Cross-platform Zero-CRT path utilities backed by lml/fs

use std.str

pub fn join(base: str, rel: str) -> str {
    if !str.is_c_string(base) || !str.is_c_string(rel) {
        return ""
    }
    return __minst_path_join(base, rel)
}

pub fn dirname(p: str) -> str {
    if !str.is_c_string(p) {
        return ""
    }
    return __minst_path_dirname(p)
}

fn is_separator(b: u8) -> bool {
    return b == 47 || b == 92
}

// Both separators and the extension dot are ASCII, so every cut below
// is a UTF-8 boundary. Allocate just the selected range once.
fn component(p: str, strip_extension: bool) -> str {
    if is_empty(p) || !str.is_c_string(p) {
        return ""
    }
    var end = len(p)
    while end > 0 && is_separator(__minst_str_byte_at(p, end - 1)) {
        end -= 1
    }
    if end == 0 {
        return __minst_str_slice(p, 0, 1)
    }
    var start = end
    var cut = end
    while start > 0 {
        let b = __minst_str_byte_at(p, start - 1)
        if is_separator(b) {
            break
        }
        start -= 1
        if strip_extension && cut == end && b == 46 {
            cut = start
        }
    }
    if cut == start ||
    (end - start == 2 && cut == start + 1 && __minst_str_byte_at(p, start) == 46) {
        cut = end
    }
    return __minst_str_slice(p, start, cut)
}

pub fn basename(p: str) -> str {
    return component(p, false)
}

pub fn stem(p: str) -> str {
    return component(p, true)
}

pub fn is_absolute(p: str) -> bool {
    return str.is_c_string(p) && __minst_path_is_absolute(p)
}
