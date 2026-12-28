// One byte of framing followed by a native-endian 32-bit value.
use std.native as mem

extern fn read_at(callback: ptr, packet: ptr) -> u32 = indirect

fn payload(packet: usize) -> u32 {
    return mem.load_u32(packet + 1)
}

fn main() {
    let packet = mem.stack(5, 4)
    mem.store_u8(packet, 4)
    mem.store_u32(packet + 1, 42)
    let read = mem.function(payload)
    assert mem.load_u8(packet) == 4
    print(read_at(read, packet))
}
