// std.math — Cross-platform Zero-CRT IEEE-754 f64 & native f32 math backed by lml/math

extern fn lml_floor(x: f64) -> f64
extern fn lml_ceil(x: f64) -> f64
extern fn lml_trunc(x: f64) -> f64
extern fn lml_rint(x: f64) -> f64
extern fn lml_sin(x: f64) -> f64
extern fn lml_cos(x: f64) -> f64
extern fn lml_tan(x: f64) -> f64
extern fn lml_asin(x: f64) -> f64
extern fn lml_acos(x: f64) -> f64
extern fn lml_atan(x: f64) -> f64
extern fn lml_atan2(y: f64, x: f64) -> f64
extern fn lml_exp(x: f64) -> f64
extern fn lml_log(x: f64) -> f64
extern fn lml_log2(x: f64) -> f64
extern fn lml_pow(base: f64, exp: f64) -> f64
extern fn lml_hypot(x: f64, y: f64) -> f64
extern fn lml_fmod(x: f64, y: f64) -> f64

extern fn lml_floorf(x: f32) -> f32
extern fn lml_ceilf(x: f32) -> f32
extern fn lml_sinf(x: f32) -> f32
extern fn lml_cosf(x: f32) -> f32
extern fn lml_tanf(x: f32) -> f32
extern fn lml_asinf(x: f32) -> f32
extern fn lml_acosf(x: f32) -> f32
extern fn lml_atanf(x: f32) -> f32
extern fn lml_atan2f(y: f32, x: f32) -> f32
extern fn lml_expf(x: f32) -> f32
extern fn lml_exp2f(x: f32) -> f32
extern fn lml_logf(x: f32) -> f32
extern fn lml_log2f(x: f32) -> f32
extern fn lml_powf(base: f32, exp: f32) -> f32
extern fn lml_cbrtf(x: f32) -> f32
extern fn lml_hypotf(x: f32, y: f32) -> f32
extern fn lml_tanhf(x: f32) -> f32
extern fn lml_fmodf(x: f32, y: f32) -> f32

pub const PI: f64 = 3.141592653589793
pub const E: f64 = 2.718281828459045

pub fn checked_add<T: Integer>(a: T, b: T) -> T? {
    return __minst_checked_add(a, b)
}

pub fn checked_mul<T: Integer>(a: T, b: T) -> T? {
    return __minst_checked_mul(a, b)
}

pub fn sqrt(x: f64) -> f64 {
    return __minst_math_sqrt(x)
}

pub fn abs(x: f64) -> f64 {
    return __minst_math_abs(x)
}

// Wraps at i64::MIN (-9223372036854775808), matching two's-complement negation.
pub fn abs_i64(x: i64) -> i64 {
    if x < 0 {
        return -x
    }
    return x
}

pub fn floor(x: f64) -> f64 {
    return lml_floor(x)
}

pub fn ceil(x: f64) -> f64 {
    return lml_ceil(x)
}

pub fn trunc(x: f64) -> f64 {
    return lml_trunc(x)
}

pub fn round(x: f64) -> f64 {
    return lml_rint(x)
}

pub fn sin(x: f64) -> f64 {
    return lml_sin(x)
}

pub fn cos(x: f64) -> f64 {
    return lml_cos(x)
}

pub fn tan(x: f64) -> f64 {
    return lml_tan(x)
}

pub fn asin(x: f64) -> f64 {
    return lml_asin(x)
}

pub fn acos(x: f64) -> f64 {
    return lml_acos(x)
}

pub fn atan(x: f64) -> f64 {
    return lml_atan(x)
}

pub fn atan2(y: f64, x: f64) -> f64 {
    return lml_atan2(y, x)
}

pub fn exp(x: f64) -> f64 {
    return lml_exp(x)
}

pub fn log(x: f64) -> f64 {
    return lml_log(x)
}

pub fn log2(x: f64) -> f64 {
    return lml_log2(x)
}

pub fn pow(base: f64, exp_val: f64) -> f64 {
    return lml_pow(base, exp_val)
}

pub fn hypot(x: f64, y: f64) -> f64 {
    return lml_hypot(x, y)
}

pub fn fmod(x: f64, y: f64) -> f64 {
    return lml_fmod(x, y)
}

pub fn sqrt_f32(x: f32) -> f32 {
    return __minst_math_sqrt_f32(x)
}

pub fn abs_f32(x: f32) -> f32 {
    return __minst_math_abs_f32(x)
}

pub fn floor_f32(x: f32) -> f32 {
    return lml_floorf(x)
}

pub fn ceil_f32(x: f32) -> f32 {
    return lml_ceilf(x)
}

pub fn sin_f32(x: f32) -> f32 {
    return lml_sinf(x)
}

pub fn cos_f32(x: f32) -> f32 {
    return lml_cosf(x)
}

pub fn tan_f32(x: f32) -> f32 {
    return lml_tanf(x)
}

pub fn asin_f32(x: f32) -> f32 {
    return lml_asinf(x)
}

pub fn acos_f32(x: f32) -> f32 {
    return lml_acosf(x)
}

pub fn atan_f32(x: f32) -> f32 {
    return lml_atanf(x)
}

pub fn atan2_f32(y: f32, x: f32) -> f32 {
    return lml_atan2f(y, x)
}

pub fn exp_f32(x: f32) -> f32 {
    return lml_expf(x)
}

pub fn exp2_f32(x: f32) -> f32 {
    return lml_exp2f(x)
}

pub fn log_f32(x: f32) -> f32 {
    return lml_logf(x)
}

pub fn log2_f32(x: f32) -> f32 {
    return lml_log2f(x)
}

pub fn pow_f32(base: f32, exp_val: f32) -> f32 {
    return lml_powf(base, exp_val)
}

pub fn cbrt_f32(x: f32) -> f32 {
    return lml_cbrtf(x)
}

pub fn hypot_f32(x: f32, y: f32) -> f32 {
    return lml_hypotf(x, y)
}

pub fn tanh_f32(x: f32) -> f32 {
    return lml_tanhf(x)
}

pub fn fmod_f32(x: f32, y: f32) -> f32 {
    return lml_fmodf(x, y)
}

pub fn min<T: Ord>(a: T, b: T) -> T {
    if a < b {
        return a
    }
    return b
}

pub fn max<T: Ord>(a: T, b: T) -> T {
    if a > b {
        return a
    }
    return b
}

pub fn clamp<T: Ord>(v: T, lo: T, hi: T) -> T {
    if v < lo {
        return lo
    }
    if v > hi {
        return hi
    }
    return v
}
