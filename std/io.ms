// std.io — Cross-platform Zero-CRT stdin/stdout/stderr I/O backed by lml/core + lml/cli

extern fn __minst_io_read_all() -> Result<str, str>
extern fn __minst_io_read_line() -> str?

pub fn write(s: str) {
    __minst_io_write(s)
}

pub fn writeln(s: str) {
    __minst_io_write(s)
    __minst_io_write("\n")
}

pub fn ewrite(s: str) {
    __minst_io_ewrite(s)
}

pub fn ewriteln(s: str) {
    __minst_io_ewrite(s)
    __minst_io_ewrite("\n")
}

pub fn read_all() -> Result<str, str> {
    let value = __minst_io_read_all()?
    if !__minst_text_valid(value) {
        return err("invalid UTF-8")
    }
    return ok(value)
}

pub fn read_line() -> str? {
    let value = __minst_io_read_line()?
    if !__minst_text_valid(value) {
        return none
    }
    return some(value)
}
