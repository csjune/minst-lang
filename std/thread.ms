// std.thread — Zero-CRT thread pool and lock-free AtomicI64 backed by lml/thread
// The compiler lowers parallel_generate, parallel_map, parallel_for and parallel_for_2d to joined workers.

extern fn lml_parallel_init(nthreads: i32)
extern fn lml_parallel_cleanup()
extern fn lml_parallel_num_threads() -> i32
extern fn lml_thread_affinity_cpu_count() -> i32
extern fn lml_thread_yield()

pub fn cpu_count() -> i32 {
    return lml_thread_affinity_cpu_count()
}

pub fn yield_now() {
    lml_thread_yield()
}

pub fn init_pool(nthreads: i32) {
    lml_parallel_init(nthreads)
}

pub fn shutdown_pool() {
    lml_parallel_cleanup()
}

pub fn pool_size() -> i32 {
    return lml_parallel_num_threads()
}

pub type AtomicI64 : Drop {
    addr: i64

    pub fn new(initial: i64) -> AtomicI64 {
        let a = __minst_atomic_i64_new(initial)
        return AtomicI64 { addr: a }
    }

    pub fn load(self) -> i64 {
        return __minst_atomic_i64_load(self.addr)
    }

    pub fn store(self, val: i64) {
        __minst_atomic_i64_store(self.addr, val)
    }

    pub fn fetch_add(self, delta: i64) -> i64 {
        return __minst_atomic_i64_fetch_add(self.addr, delta)
    }

    pub fn fetch_sub(self, delta: i64) -> i64 {
        return __minst_atomic_i64_fetch_sub(self.addr, delta)
    }

    pub fn compare_exchange(self, expected: i64, desired: i64) -> bool {
        return __minst_atomic_i64_cas(self.addr, expected, desired)
    }

    pub fn drop(mut self) {
        if self.addr != 0 {
            __minst_atomic_i64_free(self.addr)
            self.addr = 0
        }
    }
}
