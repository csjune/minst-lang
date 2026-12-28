// std.env — Cross-platform Zero-CRT process & environment API backed by lml/core + lml/fs + lml/cli

use std.str

extern fn __minst_env_get(name: str) -> str?

pub fn args() -> [str] {
    var argv = __minst_env_args()
    for i in 0..len(argv) {
        if !__minst_text_valid(argv[i]) {
            argv[i] = "�"
        }
    }
    return argv
}

pub fn get(name: str) -> str? {
    if !str.is_c_string(name) {
        return none
    }
    let value = __minst_env_get(name)?
    if !__minst_text_valid(value) {
        return none
    }
    return some(value)
}

pub fn cwd() -> Result<str, str> {
    let value = __minst_env_cwd()?
    if !__minst_text_valid(value) {
        return err("invalid UTF-8")
    }
    return ok(value)
}

pub fn exe_path() -> Result<str, str> {
    let value = __minst_env_exe_path()?
    if !__minst_text_valid(value) {
        return err("invalid UTF-8")
    }
    return ok(value)
}

pub fn exit(code: i32) {
    __minst_env_exit(code)
}
