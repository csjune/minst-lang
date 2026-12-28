// std.rand — Zero-CRT PCG32 PRNG (value semantics) & MurmurHash64A backed by lml/core

extern fn lml_rng_init_default(mut rng: Rng)
extern fn lml_rng_set_sequence(mut rng: Rng, seq: u64, seed: u64)
extern fn lml_rng_uniform_u32(mut rng: Rng) -> u32
extern fn lml_rng_uniform_u32_below(mut rng: Rng, bound: u32) -> u32
extern fn lml_rng_uniform_f32(mut rng: Rng) -> f32
extern fn lml_rng_uniform_f64(mut rng: Rng) -> f64
extern fn lml_rng_advance(mut rng: Rng, delta: i64)
extern fn lml_hash_u64(v: u64, seed: u64) -> u64
extern fn lml_hash_f64(v: f64, seed: u64) -> u64
extern fn lml_mix_bits(v: u64) -> u64

pub type Rng {
    state: u64
    inc: u64

    pub fn new() -> Rng {
        var r = Rng { state: 0, inc: 0 }
        lml_rng_init_default(mut r)
        return r
    }

    pub fn seeded(seed: u64) -> Rng {
        var r = Rng { state: 0, inc: 0 }
        lml_rng_set_sequence(mut r, 1, seed)
        return r
    }

    pub fn seeded_stream(seed: u64, stream: u64) -> Rng {
        var r = Rng { state: 0, inc: 0 }
        lml_rng_set_sequence(mut r, stream, seed)
        return r
    }

    pub fn next_u32(mut self) -> u32 {
        return lml_rng_uniform_u32(mut self)
    }

    pub fn next_below(mut self, bound: u32) -> u32 {
        return lml_rng_uniform_u32_below(mut self, bound)
    }

    pub fn next_range(mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo
        }
        // Unsigned subtraction gives the exact width even across i64::MIN.
        let span = (hi as u64) - (lo as u64)
        if span <= 4294967295 {
            return lo + (self.next_below(span as u32) as i64)
        }
        if span == 4294967296 {
            return lo + (self.next_u32() as i64)
        }

        // Discard the incomplete group (2^64 mod span) before the modulo.
        let threshold = (0 - span) % span
        var bits = self.draw_pair()
        while bits < threshold {
            bits = self.draw_pair()
        }
        return ((lo as u64) + (bits % span)) as i64
    }

    fn draw_pair(mut self) -> u64 {
        let high = self.next_u32() as u64
        let low = self.next_u32() as u64
        return (high << 32) | low
    }

    pub fn next_f32(mut self) -> f32 {
        return lml_rng_uniform_f32(mut self)
    }

    pub fn next_f64(mut self) -> f64 {
        return lml_rng_uniform_f64(mut self)
    }

    pub fn next_bool(mut self) -> bool {
        return lml_rng_uniform_u32_below(mut self, 2) == 1
    }

    pub fn advance(mut self, delta: i64) {
        lml_rng_advance(mut self, delta)
    }
}

pub fn hash_u64(v: u64, seed: u64) -> u64 {
    return lml_hash_u64(v, seed)
}

pub fn hash_f64(v: f64, seed: u64) -> u64 {
    return lml_hash_f64(v, seed)
}

pub fn mix_bits(v: u64) -> u64 {
    return lml_mix_bits(v)
}

pub fn hash_str(s: str) -> u64 {
    return __minst_hash_str(s, 0)
}

pub fn hash_str_seeded(s: str, seed: u64) -> u64 {
    return __minst_hash_str(s, seed)
}
