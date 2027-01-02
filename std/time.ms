// std.time — Cross-platform Zero-CRT monotonic clock and sleep backed by lml/thread

extern fn lml_time_monotonic_ns() -> i64
extern fn lml_time_monotonic_sec() -> f64
extern fn lml_time_sleep_ns(ns: i64)

pub fn monotonic_ns() -> i64 {
    return lml_time_monotonic_ns()
}

pub fn monotonic_ms() -> i64 {
    return lml_time_monotonic_ns() / 1000000
}

pub fn monotonic_sec() -> f64 {
    return lml_time_monotonic_sec()
}

pub fn elapsed_ms(start_ns: i64) -> f64 {
    let diff = lml_time_monotonic_ns() - start_ns
    return (diff as f64) / 1000000.0
}

pub fn sleep_ns(ns: i64) {
    if ns > 0 {
        lml_time_sleep_ns(ns)
    }
}

pub fn sleep_ms(ms: i64) {
    if ms <= 0 {
        return
    }
    if ms > 9223372036854 {
        lml_time_sleep_ns(9223372036854775807)
        return
    }
    lml_time_sleep_ns(ms * 1000000)
}
