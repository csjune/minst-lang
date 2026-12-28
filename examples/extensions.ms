use std.gfx
use std.bitmap
// Playback retains an owned PCM snapshot, never the caller’s sample buffer.
use std.audio
use std.hex

fn main() {
    var pixels: [u32] = [0, 0, 0, 0]
    assert gfx.fill_rect(mut pixels, 2, 2, 1, 1, 2, 2, 255)
    let glyph: [u8] = [1, 0, 0, 0, 0, 0, 0, 0]
    assert bitmap.draw_glyph(mut pixels, 2, 2, 0, 0, glyph, 1, 42)
    assert pixels[0] == 42 && pixels[3] == 255
    let samples: [f32] = [0.0, 1.0]
    assert audio.sample_linear(samples, 0.5, false) == 0.5
    let pcm = audio.to_pcm16(samples)
    assert pcm[1] == 32767
    assert hex.distance(1, 1, 2, 1) == 1
    let east = hex.neighbor(1, 1, 0, 1)
    assert east.x == 2 && east.y == 1
    print("extensions ok")
}
