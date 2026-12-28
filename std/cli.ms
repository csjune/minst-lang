// std.cli — Pure minst data-first command-line argument parser

use std.env
use std.str

pub type ParsedArgs {
    pub program: str
    pub flags: Map<str, bool>
    pub options: Map<str, str>
    pub positionals: [str]

    pub fn has_flag(self, name: str) -> bool {
        return contains(self.flags, name)
    }

    pub fn option(self, name: str) -> str? {
        return get(self.options, name)
    }

    pub fn positional(self, idx: usize) -> str? {
        if idx >= len(self.positionals) {
            return none
        }
        return some(self.positionals[idx])
    }
}

// The leading dash and all UTF-8 character boundaries are known here.
// Insert each flag directly, without constructing an intermediate [str].
fn add_cluster(mut flags: Map<str, bool>, arg: str) {
    var pos: usize = 1
    while pos < len(arg) {
        let width = str.utf8_byte_sequence_length(__minst_str_byte_at(arg, pos)) ?? 1
        flags.insert(__minst_str_slice(arg, pos, pos + width), true)
        pos += width
    }
}

pub fn parse_with(argv: [str], value_options: [str]) -> ParsedArgs {
    let argc = len(argv)
    let program = if argc == 0 { "" } else { argv[0] }
    var flags = Map<str, bool>.new()
    var options = Map<str, str>.new()
    var positionals: [str] = []

    var i: usize = 1
    while i < argc {
        let arg = argv[i]
        i += 1
        if arg == "--" {
            break
        }
        if len(arg) < 2 || !str.starts_with(arg, "-") {
            positionals.push(arg)
            continue
        }

        let long = str.starts_with(arg, "--")
        let start: usize = if long { 2 } else { 1 }
        match str.index_of(arg, "=") {
            some(eq) => {
                options.insert(__minst_str_slice(arg, start, eq), __minst_str_slice(arg, eq + 1, len(arg)))
            }
            none => {
                if !long && (is_empty(value_options) || i == argc) {
                    add_cluster(mut flags, arg)
                    continue
                }
                var name = __minst_str_slice(arg, start, len(arg))
                if i < argc && contains(value_options, name) {
                    options.insert(replace(mut name, ""), argv[i])
                    i += 1
                } else if long {
                    flags.insert(replace(mut name, ""), true)
                } else {
                    add_cluster(mut flags, arg)
                }
            }
        }
    }
    while i < argc {
        positionals.push(argv[i])
        i += 1
    }

    return ParsedArgs {
        program,
        flags,
        options,
        positionals,
    }
}

pub fn parse(argv: [str]) -> ParsedArgs {
    let empty: [str] = []
    return parse_with(argv, empty)
}

pub fn parse_env() -> ParsedArgs {
    return parse(env.args())
}

pub fn parse_env_with(value_options: [str]) -> ParsedArgs {
    return parse_with(env.args(), value_options)
}
