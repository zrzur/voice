//! RNNoise 0.2 with its "little" model: the very noise suppression the
//! Zrzur app runs in calls (its `livekit-rnnoise-processor` worklet is
//! RNNoise at the same commit with the same model, see SOURCES.md). Frames
//! are 10 ms at 48 kHz, samples in the 16-bit range (as RNNoise wants them).

use std::ffi::{c_float, c_int, c_void};
use std::sync::OnceLock;

/// Samples in one frame (10 ms at 48 kHz)
pub const FRAME: usize = 480;

/// The model's weights, as RNNoise's write_weights makes them
static MODEL_BYTES: &[u8] = include_bytes!("../model/rnnoise-little-0b50c45.bin");

#[repr(C)]
struct RnnModel {
    _private: [u8; 0],
}
#[repr(C)]
struct RnnState {
    _private: [u8; 0],
}

extern "C" {
    fn rnnoise_model_from_buffer(ptr: *const c_void, len: c_int) -> *mut RnnModel;
    fn rnnoise_create(model: *mut RnnModel) -> *mut RnnState;
    fn rnnoise_destroy(st: *mut RnnState);
    fn rnnoise_process_frame(st: *mut RnnState, out: *mut c_float, input: *const c_float) -> c_float;
}

/// The model, made once and kept for the whole run (it only points at the
/// bytes above; every denoiser shares it)
struct Model(*mut RnnModel);
// RNNoise only reads the model
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

fn model() -> Option<*mut RnnModel> {
    static MODEL: OnceLock<Option<Model>> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            let m = unsafe { rnnoise_model_from_buffer(MODEL_BYTES.as_ptr().cast(), MODEL_BYTES.len() as c_int) };
            (!m.is_null()).then_some(Model(m))
        })
        .as_ref()
        .map(|m| m.0)
}

/// One denoiser (one microphone): it remembers the last frames
pub struct Denoise(*mut RnnState);

// a denoiser is used by one thread at a time
unsafe impl Send for Denoise {}

impl Denoise {
    /// None when the model does not load (it always should: it is built in)
    pub fn new() -> Option<Self> {
        let st = unsafe { rnnoise_create(model()?) };
        (!st.is_null()).then_some(Self(st))
    }

    /// Clean one frame; returns how likely it is speech (0..1)
    pub fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32 {
        unsafe { rnnoise_process_frame(self.0, out.as_mut_ptr(), input.as_ptr()) }
    }
}

impl Drop for Denoise {
    fn drop(&mut self) {
        unsafe { rnnoise_destroy(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_and_noise(frames: usize, voice: bool) -> Vec<[f32; FRAME]> {
        let mut seed = 1u32;
        (0..frames)
            .map(|f| {
                let mut x = [0f32; FRAME];
                for (i, s) in x.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 2000.0;
                    let t = (f * FRAME + i) as f32 / 48_000.0;
                    // a voiced vowel-like sound: 150 Hz and its harmonics
                    let v: f32 = if voice { (1..12).map(|h| (t * 150.0 * h as f32 * std::f32::consts::TAU).sin() * 3000.0 / h as f32).sum() } else { 0.0 };
                    *s = noise + v;
                }
                x
            })
            .collect()
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32
    }

    #[test]
    fn the_model_loads_and_cleans_noise() {
        let mut d = Denoise::new().expect("model");
        let mut out = [0f32; FRAME];
        let (mut before, mut after) = (0.0, 0.0);
        for (i, frame) in tone_and_noise(200, false).iter().enumerate() {
            d.process(&mut out, frame);
            if i >= 100 {
                before += energy(frame);
                after += energy(&out);
            }
        }
        // hiss alone: taken down by far more than 10 dB
        assert!(after < before / 10.0, "noise {before} -> {after}");
    }

    #[test]
    fn two_denoisers_share_the_model() {
        let a = Denoise::new();
        let b = Denoise::new();
        assert!(a.is_some() && b.is_some());
    }
}
