use std.gfx

extern fn lml_bitmap_align(span: i32, width: i32, scale: i32, mode: i32) -> i32

extern fn __minst_draw_glyph(mut pixels: [u32], width: i32, height: i32, x: i32, y: i32, bits: [u8], scale: i32, color: u32)

pub fn align(span: i32, width: i32, scale: i32, mode: i32) -> i32 {
    return lml_bitmap_align(span, width, scale, mode)
}

// Eight rows, least significant bit on the left. No external font or file I/O.
pub fn draw_glyph(mut pixels: [u32], width: i32, height: i32, x: i32, y: i32, bits: [u8], scale: i32, color: u32) -> bool {
    if !gfx.matches_size(pixels, width, height) || len(bits) != 8 || scale < 1 || scale > 32767 {
        return false
    }
    __minst_draw_glyph(mut pixels, width, height, x, y, bits, scale, color)
    return true
}
