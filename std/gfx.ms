// Contiguous row-major 0x00RRGGBB pixels. The native frame only borrows them.
extern fn __minst_fill_rect(mut pixels: [u32], width: i32, height: i32, x: i32, y: i32, w: i32, h: i32, color: u32)

pub fn matches_size(pixels: [u32], width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return false
    }
    let n = (width as usize) * (height as usize)
    return n <= 2147483647 && n == len(pixels)
}

pub fn fill_rect(mut pixels: [u32], width: i32, height: i32, x: i32, y: i32, w: i32, h: i32, color: u32) -> bool {
    if !matches_size(pixels, width, height) {
        return false
    }
    __minst_fill_rect(mut pixels, width, height, x, y, w, h, color)
    return true
}
