// Portable sampling and clipping. No device is opened by these operations.
extern fn __minst_sample(samples: [f32], position: f64, wrap: bool) -> f32
extern fn __minst_pcm16(samples: [f32]) -> [i16]

pub fn sample_linear(samples: [f32], position: f64, wrap: bool) -> f32 {
    if len(samples) > 2147483647 {
        return 0.0
    }
    return __minst_sample(samples, position, wrap)
}

pub fn to_pcm16(samples: [f32]) -> [i16] {
    if len(samples) == 0 || len(samples) > 2147483647 {
        return []
    }
    return __minst_pcm16(samples)
}

extern fn __minst_audio_play(pcm: [i16], rate: i32, channels: i32) -> i64

extern fn __minst_audio_stop(handle: i64)

// Worker and PCM snapshot are owned together; stop joins before freeing either.
pub type Playback : Drop {
    handle: i64

    pub fn loop_pcm(pcm: [i16], rate: i32, channels: i32) -> Result<Playback, str> {
        if channels < 1 || channels > 8 || rate <= 0 || len(pcm) == 0 || len(pcm) > 2147483647 {
            return err("invalid PCM stream")
        }
        if len(pcm) % (channels as usize) != 0 {
            return err("incomplete PCM frame")
        }
        let handle = __minst_audio_play(pcm, rate, channels)
        if handle == 0 {
            return err("audio backend unavailable")
        }
        return ok(Playback { handle })
    }

    pub fn stop(mut self) {
        if self.handle != 0 {
            __minst_audio_stop(self.handle)
            self.handle = 0
        }
    }

    pub fn drop(mut self) {
        self.stop()
    }
}
