// Synchronous, bounded filters. No shell or PATH search.
use std.str

extern fn __minst_run_filter(argv: [str], input: str) -> str?

pub fn run_filter(argv: [str], input: str) -> Result<str, str> {
    if len(argv) == 0 || len(argv) > 65535 || len(input) > 2147483647 {
        return err("invalid filter arguments")
    }
    if !str.starts_with(argv[0], "/") {
        return err("expected absolute executable path")
    }
    for arg in argv {
        if !str.is_c_string(arg) {
            return err("invalid filter argument")
        }
    }
    match __minst_run_filter(argv, input) {
        some(out) => {
            if !__minst_text_valid(out) {
                return err("invalid UTF-8")
            }
            return ok(out)
        }
        none => return err("filter failed or unsupported")
    }
}
