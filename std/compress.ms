// std.compress — Zero-CRT CRC32, Adler-32, DEFLATE, zlib, and gzip backed by lml/compress

use std.str

const RAW: u8 = 0
const ZLIB: u8 = 1
const GZIP: u8 = 2

extern fn __minst_crc32(data: [u8]) -> u32

extern fn __minst_crc32_text(s: str) -> u32

extern fn __minst_adler32(data: [u8]) -> u32

extern fn __minst_adler32_text(s: str) -> u32

extern fn __minst_encode(data: [u8], format: u8) -> Result<[u8], str>

extern fn __minst_encode_text(s: str, format: u8) -> Result<[u8], str>

extern fn __minst_gunzip(data: [u8]) -> Result<[u8], str>

extern fn __minst_inflate(data: [u8], zlib: bool) -> Result<[u8], str>

pub fn crc32(data: [u8]) -> u32 {
    return __minst_crc32(data)
}

pub fn crc32_str(s: str) -> u32 {
    return __minst_crc32_text(s)
}

pub fn adler32(data: [u8]) -> u32 {
    return __minst_adler32(data)
}

pub fn adler32_str(s: str) -> u32 {
    return __minst_adler32_text(s)
}

pub fn deflate(data: [u8]) -> Result<[u8], str> {
    return __minst_encode(data, RAW)
}

pub fn inflate(data: [u8]) -> Result<[u8], str> {
    return __minst_inflate(data, false)
}

pub fn zlib_compress(data: [u8]) -> Result<[u8], str> {
    return __minst_encode(data, ZLIB)
}

pub fn zlib_decompress(data: [u8]) -> Result<[u8], str> {
    return __minst_inflate(data, true)
}

pub fn gzip_compress(data: [u8]) -> Result<[u8], str> {
    return __minst_encode(data, GZIP)
}

pub fn gzip_decompress(data: [u8]) -> Result<[u8], str> {
    return __minst_gunzip(data)
}

pub fn gzip_compress_text(s: str) -> Result<[u8], str> {
    return __minst_encode_text(s, GZIP)
}

pub fn gzip_decompress_text(data: [u8]) -> Result<str, str> {
    let raw = gzip_decompress(data)?
    return str.from_bytes(raw)
}

pub fn zlib_compress_text(s: str) -> Result<[u8], str> {
    return __minst_encode_text(s, ZLIB)
}

pub fn zlib_decompress_text(data: [u8]) -> Result<str, str> {
    let raw = zlib_decompress(data)?
    return str.from_bytes(raw)
}
