// std.fs — Cross-platform Zero-CRT filesystem API backed by lml/fs

use std.str

extern fn __minst_fs_fd_read(fd: i64, max_bytes: usize) -> Result<[u8], str>

fn check_path(path: str) -> Result<(), str> {
    if !str.is_c_string(path) {
        return err("invalid file path")
    }
    return ok(())
}

pub fn exists(path: str) -> bool {
    return str.is_c_string(path) && __minst_fs_exists(path)
}

pub fn is_file(path: str) -> bool {
    return str.is_c_string(path) && __minst_fs_is_file(path)
}

pub fn is_dir(path: str) -> bool {
    return str.is_c_string(path) && __minst_fs_is_dir(path)
}

pub fn read_text(path: str) -> Result<str, str> {
    check_path(path)?
    let value = __minst_fs_read_text(path)?
    if !__minst_text_valid(value) {
        return err("invalid UTF-8")
    }
    return ok(value)
}

pub fn write_text(path: str, content: str) -> Result<(), str> {
    check_path(path)?
    return __minst_fs_write_text(path, content)
}

pub fn append_text(path: str, content: str) -> Result<(), str> {
    check_path(path)?
    return __minst_fs_append_text(path, content)
}

pub fn read_bytes(path: str) -> Result<[u8], str> {
    check_path(path)?
    return __minst_fs_read_bytes(path)
}

pub fn write_bytes(path: str, data: [u8]) -> Result<(), str> {
    check_path(path)?
    return __minst_fs_write_bytes(path, data)
}

pub fn list_dir(path: str) -> Result<[str], str> {
    check_path(path)?
    let names = __minst_fs_list_dir(path)?
    for name in names {
        if !__minst_text_valid(name) {
            return err("invalid UTF-8 file name")
        }
    }
    return ok(names)
}

pub fn config_dir() -> Result<str, str> {
    let value = __minst_fs_config_dir()?
    if !__minst_text_valid(value) {
        return err("invalid UTF-8")
    }
    return ok(value)
}

pub fn create_dir_all(path: str) -> Result<(), str> {
    check_path(path)?
    return __minst_fs_mkdir_p(path)
}

pub fn remove(path: str) -> Result<(), str> {
    check_path(path)?
    return __minst_fs_remove(path)
}

pub fn rename(src: str, dst: str) -> Result<(), str> {
    check_path(src)?
    check_path(dst)?
    return __minst_fs_rename(src, dst)
}

pub type File : Drop {
    pub fd: i64

    pub fn open_read(path: str) -> Result<File, str> {
        check_path(path)?
        let fd = __minst_fs_open(path, 0)?
        return ok(File { fd })
    }

    pub fn open_write(path: str) -> Result<File, str> {
        check_path(path)?
        let fd = __minst_fs_open(path, 1)?
        return ok(File { fd })
    }

    pub fn open_append(path: str) -> Result<File, str> {
        check_path(path)?
        let fd = __minst_fs_open(path, 3)?
        return ok(File { fd })
    }

    pub fn read(self, max_bytes: usize) -> Result<[u8], str> {
        if self.fd < 0 {
            return err("file is closed")
        }
        return __minst_fs_fd_read(self.fd, max_bytes)
    }

    pub fn read_text(self, max_bytes: usize) -> Result<str, str> {
        let bs = self.read(max_bytes)?
        return str.from_bytes(bs)
    }

    pub fn write(self, data: [u8]) -> Result<usize, str> {
        if self.fd < 0 {
            return err("file is closed")
        }
        return __minst_fs_fd_write(self.fd, data)
    }

    pub fn write_text(self, data: str) -> Result<usize, str> {
        if self.fd < 0 {
            return err("file is closed")
        }
        return __minst_fs_fd_write_str(self.fd, data)
    }

    pub fn seek(self, offset: i64, whence: i32) -> Result<i64, str> {
        if self.fd < 0 {
            return err("file is closed")
        }
        return __minst_fs_fd_seek(self.fd, offset, whence)
    }

    pub fn close(mut self) {
        if self.fd >= 0 {
            __minst_fs_fd_close(self.fd)
            self.fd = -1
        }
    }

    pub fn drop(mut self) {
        self.close()
    }
}
