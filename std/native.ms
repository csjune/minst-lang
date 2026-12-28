// Trusted native memory operations. Addresses do not carry ownership.
// Each declaration lowers directly to LLVM at the call site.
pub extern fn stack(bytes: usize, align: usize) -> usize
pub extern fn static_zero(bytes: usize, align: usize) -> usize
pub extern fn embed(path: str, align: usize) -> usize
pub extern fn literal(text: str) -> usize
// Pass a named function here. Its lowered address has type usize.
pub extern fn function(callback: usize) -> usize

pub extern fn copy(dst: usize, src: usize, bytes: usize)
pub extern fn move(dst: usize, src: usize, bytes: usize)
pub extern fn fill(dst: usize, value: u8, bytes: usize)

pub extern fn load_u8(addr: usize) -> u8
pub extern fn store_u8(addr: usize, value: u8)
pub extern fn load_i8(addr: usize) -> i8
pub extern fn store_i8(addr: usize, value: i8)
pub extern fn load_u16(addr: usize) -> u16
pub extern fn store_u16(addr: usize, value: u16)
pub extern fn load_i16(addr: usize) -> i16
pub extern fn store_i16(addr: usize, value: i16)
pub extern fn load_u32(addr: usize) -> u32
pub extern fn store_u32(addr: usize, value: u32)
pub extern fn load_i32(addr: usize) -> i32
pub extern fn store_i32(addr: usize, value: i32)
pub extern fn load_u64(addr: usize) -> u64
pub extern fn store_u64(addr: usize, value: u64)
pub extern fn load_i64(addr: usize) -> i64
pub extern fn store_i64(addr: usize, value: i64)
pub extern fn load_usize(addr: usize) -> usize
pub extern fn store_usize(addr: usize, value: usize)
pub extern fn load_isize(addr: usize) -> isize
pub extern fn store_isize(addr: usize, value: isize)
pub extern fn load_f32(addr: usize) -> f32
pub extern fn store_f32(addr: usize, value: f32)
pub extern fn load_f64(addr: usize) -> f64
pub extern fn store_f64(addr: usize, value: f64)

pub extern fn f32_bits(value: f32) -> u32
pub extern fn f32_from_bits(bits: u32) -> f32
pub extern fn f64_bits(value: f64) -> u64
pub extern fn f64_from_bits(bits: u64) -> f64

pub extern fn atomic_load_i32(addr: usize) -> i32
pub extern fn atomic_store_i32(addr: usize, value: i32)
pub extern fn atomic_fetch_add_i32(addr: usize, value: i32) -> i32
pub extern fn atomic_compare_exchange_i32(addr: usize, expected: i32, desired: i32) -> i32
pub extern fn atomic_load_i64(addr: usize) -> i64
pub extern fn atomic_store_i64(addr: usize, value: i64)
pub extern fn atomic_fetch_add_i64(addr: usize, value: i64) -> i64
pub extern fn atomic_compare_exchange_i64(addr: usize, expected: i64, desired: i64) -> i64
pub extern fn atomic_fetch_add_f64(addr: usize, value: f64) -> f64
