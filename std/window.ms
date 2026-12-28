use std.str
use std.gfx

extern fn __minst_window_open(title: str, width: i32, height: i32) -> i64

extern fn __minst_window_close(handle: i64)

extern fn __minst_window_poll(handle: i64, timeout_ms: i32, mut event: Event) -> bool

extern fn __minst_window_present(handle: i64, pixels: [u32], width: i32, height: i32) -> bool

pub type Event {
    pub kind: i32
    pub width: i32
    pub height: i32
    pub key: i32
    pub parameter: i32
    pub pressed: i32
    pub repeat: i32
    pub key_mods: i32
    pub pointer: i32
    pub button: i32
    pub x: i32
    pub y: i32
    pub wheel: f32
    pub pointer_mods: i32
}

pub type Window : Drop {
    handle: i64

    pub fn open(title: str, width: i32, height: i32) -> Result<Window, str> {
        if !str.is_c_string(title) || width < 1 || height < 1 || width > 32767 || height > 32767 {
            return err("invalid window parameters")
        }
        let handle = __minst_window_open(title, width, height)
        if handle == 0 {
            return err("window backend unavailable")
        }
        return ok(Window { handle })
    }

    pub fn poll(self, timeout_ms: i32) -> Event? {
        var event = Event { kind: 0, width: 0, height: 0, key: 0, parameter: 0, pressed: 0, repeat: 0, key_mods: 0, pointer: 0, button: 0, x: 0, y: 0, wheel: 0.0, pointer_mods: 0 }
        if self.handle != 0 && __minst_window_poll(self.handle, timeout_ms, mut event) {
            return some(event)
        }
        return none
    }

    pub fn present(self, pixels: [u32], width: i32, height: i32) -> bool {
        if self.handle == 0 || !gfx.matches_size(pixels, width, height) {
            return false
        }
        return __minst_window_present(self.handle, pixels, width, height)
    }

    pub fn close(mut self) {
        if self.handle != 0 {
            __minst_window_close(self.handle)
            self.handle = 0
        }
    }

    pub fn drop(mut self) {
        self.close()
    }
}
