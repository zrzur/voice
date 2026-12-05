//! Microphone and speakers.
//!
//! The microphone is read with cpal, turned into 10 ms mono frames at
//! 48 kHz, cleaned by WebRTC's audio processing (echo cancellation, noise
//! suppression, automatic gain) and, if chosen, RNNoise or DeepFilterNet 3
//! (the "AI" level), then handed to the call. Each person in the call has a small buffer; the speaker side mixes
//! them with their own volume, so per-person volume and deafen are exact.
//! The mix is also given to the echo canceller as the far-end signal.
//!
//! Streams only exist while in a call: nothing runs when idle.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use livekit::webrtc::native::apm::AudioProcessingModule;
use deep_filter_rt::tract::DfTract;
use ndarray::Array2;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::Instant;
use tokio::sync::mpsc;

pub const RATE: u32 = 48_000;
pub const FRAME: usize = (RATE / 100) as usize; // 10 ms
/// Most audio kept for one person before the oldest is dropped (latency cap).
const MAX_PEER_BUFFER: usize = FRAME * 12;
/// Your own voice in the settings test (never a real person's id)
const LOOPBACK: &str = "\u{0}loopback";

struct Apm(AudioProcessingModule);
// The module is only used behind a mutex; WebRTC's APM is thread-safe for
// one caller at a time.
unsafe impl Send for Apm {}

pub struct Peer {
    buf: VecDeque<i16>,
    pub gain: f32,
}

/// State shared between the call, the UI and the audio callbacks.
pub struct Shared {
    /// May the microphone be heard (not muted, and push-to-talk held if used)?
    pub transmit: AtomicBool,
    /// Push to talk: the microphone also needs the key held
    pub ptt_mode: AtomicBool,
    pub ptt_open: AtomicBool,
    pub deafened: AtomicBool,
    pub rnnoise: AtomicBool,
    /// The AI level: DeepFilterNet 3 cleans the voice (RNNoise still tells
    /// the gate where the voice is). Until its model is loaded, RNNoise cleans.
    pub deep: AtomicBool,
    /// The loaded model, waiting for the microphone to take it
    deep_model: Mutex<Option<Box<DfTract>>>,
    deep_loading: AtomicBool,
    /// Voice gate: silence between words, using RNNoise's voice detection
    pub gate: AtomicBool,
    /// Settings test: play your own cleaned voice back to you
    loopback: AtomicBool,
    /// Last microphone level, 0..1 (f32 bits)
    level: AtomicU32,
    /// Is the local person speaking right now (own level, for quick feedback)
    pub speaking: AtomicBool,
    /// Your microphone's and everyone's loudness, 0..2 (f32 bits; 1 = as is)
    mic_gain: AtomicU32,
    out_gain: AtomicU32,
    peers: Mutex<HashMap<String, Peer>>,
    apm: Mutex<Option<Apm>>,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            transmit: AtomicBool::new(true),
            ptt_mode: AtomicBool::new(false),
            ptt_open: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            rnnoise: AtomicBool::new(false),
            deep: AtomicBool::new(false),
            deep_model: Mutex::new(None),
            deep_loading: AtomicBool::new(false),
            gate: AtomicBool::new(false),
            loopback: AtomicBool::new(false),
            level: AtomicU32::new(0),
            speaking: AtomicBool::new(false),
            mic_gain: AtomicU32::new(1f32.to_bits()),
            out_gain: AtomicU32::new(1f32.to_bits()),
            peers: Mutex::new(HashMap::new()),
            apm: Mutex::new(None),
        })
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn set_volumes(&self, mic: f32, out: f32) {
        self.mic_gain.store(mic.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
        self.out_gain.store(out.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_processing(&self, echo: bool, noise: bool, gain: bool) {
        *self.apm.lock() = Some(Apm(AudioProcessingModule::new(echo, gain, true, noise)));
    }

    /// Load DeepFilterNet's model in the background for the microphone, if
    /// the AI level is on (the model is loaded only then, and freed with the
    /// microphone).
    pub fn load_deep(self: &Arc<Self>) {
        if !self.deep.load(Ordering::Relaxed)
            || self.deep_model.lock().is_some()
            || self.deep_loading.swap(true, Ordering::Relaxed)
        {
            return;
        }
        let shared = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            match std::panic::catch_unwind(DfTract::default) {
                Ok(model) => {
                    log::info!("DeepFilterNet loaded in {} ms", started.elapsed().as_millis());
                    if shared.deep.load(Ordering::Relaxed) {
                        *shared.deep_model.lock() = Some(Box::new(model));
                    }
                }
                Err(_) => log::warn!("DeepFilterNet could not load; RNNoise cleans instead"),
            }
            shared.deep_loading.store(false, Ordering::Relaxed);
        });
    }

    /// Hear yourself as friends do (after every filter), or stop.
    pub fn set_loopback(&self, on: bool) {
        if on {
            self.add_peer(LOOPBACK, 1.0);
        } else {
            self.remove_peer(LOOPBACK);
        }
        self.loopback.store(on, Ordering::Relaxed);
    }

    /// A short two-note chime on the speakers (settings: test sound).
    pub fn play_test_sound(self: &Arc<Self>) {
        let shared = self.clone();
        std::thread::spawn(move || {
            let id = "\u{0}test-sound";
            shared.add_peer(id, 1.0);
            let notes = [(659.25f32, 0.0f32), (987.77, 0.16)];
            let length = (RATE as f32 * 0.75) as usize;
            let mut samples = vec![0f32; length];
            for (freq, start) in notes {
                let begin = (start * RATE as f32) as usize;
                for (i, out) in samples[begin..].iter_mut().enumerate() {
                    let t = i as f32 / RATE as f32;
                    // soft attack, bell-like fade
                    let env = (t / 0.008).min(1.0) * (-t * 7.0).exp();
                    let w = 2.0 * std::f32::consts::PI * freq * t;
                    *out += env * (w.sin() + 0.25 * (2.0 * w).sin()) * 0.22;
                }
            }
            for chunk in samples.chunks(FRAME) {
                let frame: Vec<i16> = chunk.iter().map(|s| (s * 32767.0) as i16).collect();
                shared.push_peer(id, &frame);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            shared.remove_peer(id);
        });
    }

    pub fn add_peer(&self, id: &str, gain: f32) {
        self.peers.lock().insert(id.to_string(), Peer { buf: VecDeque::with_capacity(MAX_PEER_BUFFER), gain });
    }

    pub fn remove_peer(&self, id: &str) {
        self.peers.lock().remove(id);
    }

    pub fn clear_peers(&self) {
        self.peers.lock().clear();
    }

    pub fn set_gain(&self, id: &str, gain: f32) {
        if let Some(p) = self.peers.lock().get_mut(id) {
            p.gain = gain;
        }
    }

    /// Audio received from one person (mono, 48 kHz).
    pub fn push_peer(&self, id: &str, samples: &[i16]) {
        let mut peers = self.peers.lock();
        if let Some(p) = peers.get_mut(id) {
            p.buf.extend(samples.iter().copied());
            let over = p.buf.len().saturating_sub(MAX_PEER_BUFFER);
            if over > 0 {
                p.buf.drain(..over);
            }
        }
    }

    /// One 10 ms block of everyone, mixed with their own volume.
    fn mix(&self, out: &mut [i16; FRAME]) {
        let mut acc = [0f32; FRAME];
        {
            let mut peers = self.peers.lock();
            for p in peers.values_mut() {
                // wait for a little audio before starting a person (fewer gaps)
                if p.buf.len() < FRAME {
                    continue;
                }
                for (a, s) in acc.iter_mut().zip(p.buf.drain(..FRAME)) {
                    *a += s as f32 * p.gain;
                }
            }
        }
        let master = f32::from_bits(self.out_gain.load(Ordering::Relaxed));
        for (o, a) in out.iter_mut().zip(acc) {
            *o = (a * master).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
    }
}

/// Linear resampler, one channel. Good enough for speech, and nearly free.
struct Resampler {
    step: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, last: 0.0 }
    }

    /// Feed `input`; push the resampled samples into `out`.
    fn run(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        // positions are relative to `last` (index -1) and `input`
        while self.pos < input.len() as f64 {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let i = i as isize;
            let a = if i == 0 { self.last } else { input[(i - 1) as usize] };
            let b = input[i as usize];
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        if let Some(l) = input.last() {
            self.last = *l;
        }
    }
}

pub fn input_names() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| it.filter_map(|d| d.description().ok().map(|d| d.name().to_string())).collect())
        .unwrap_or_default()
}

pub fn output_names() -> Vec<String> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|it| it.filter_map(|d| d.description().ok().map(|d| d.name().to_string())).collect())
        .unwrap_or_default()
}

fn find_device(input: bool, name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if !name.is_empty() {
        let mut devices = if input { host.input_devices().ok()?.collect::<Vec<_>>() } else { host.output_devices().ok()?.collect() };
        if let Some(i) = devices.iter().position(|d| d.description().is_ok_and(|x| x.name() == name)) {
            return Some(devices.swap_remove(i));
        }
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

/// The device's own config at 48 kHz when it can do it (no resampling at
/// all: the cleanest sound), preferring float samples and few channels;
/// otherwise its default config, and we resample.
fn best_config(device: &cpal::Device, input: bool) -> anyhow::Result<cpal::SupportedStreamConfig> {
    let ranges: Vec<_> = if input {
        device.supported_input_configs()?.collect()
    } else {
        device.supported_output_configs()?.collect()
    };
    let score = |r: &cpal::SupportedStreamConfigRange| {
        let format = match r.sample_format() {
            cpal::SampleFormat::F32 => 0,
            cpal::SampleFormat::I16 => 1,
            _ => 9,
        };
        (format, r.channels())
    };
    let best = ranges
        .into_iter()
        .filter(|r| matches!(r.sample_format(), cpal::SampleFormat::F32 | cpal::SampleFormat::I16))
        .filter(|r| r.min_sample_rate() <= RATE && RATE <= r.max_sample_rate())
        .min_by_key(score);
    if let Some(range) = best {
        if let Some(config) = range.try_with_sample_rate(RATE) {
            return Ok(config);
        }
    }
    Ok(if input { device.default_input_config()? } else { device.default_output_config()? })
}

/// The running microphone and speaker streams of one call.
pub struct Engine {
    stop: std_mpsc::Sender<()>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

/// Start both streams on their own thread (cpal streams stay on the thread
/// that made them). `frames` receives 10 ms microphone frames for the call.
pub fn start(
    shared: Arc<Shared>,
    input: String,
    output: String,
    frames: mpsc::Sender<Vec<i16>>,
) -> Engine {
    let (stop, stopped) = std_mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let mic = open_input(&shared, &input, frames)
                .map_err(|e| log::error!("microphone: {e:#}"))
                .ok();
            let spk = open_output(&shared, &output).map_err(|e| log::error!("speakers: {e:#}")).ok();
            let _ = stopped.recv();
            drop(mic);
            drop(spk);
            shared.level.store(0, Ordering::Relaxed);
            shared.speaking.store(false, Ordering::Relaxed);
        })
        .expect("audio thread");
    Engine { stop }
}

/// 20 ms device buffers (Opus' own frame length) instead of the system's
/// ~10 ms default: a busy moment on the computer (a game loading) then
/// does not cut the sound. Falls back to the default when not offered.
fn steady_config(supported: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut config = supported.config();
    let want = config.sample_rate / 50;
    if let cpal::SupportedBufferSize::Range { min, max } = supported.buffer_size() {
        if *min <= want && want <= *max {
            config.buffer_size = cpal::BufferSize::Fixed(want);
        }
    }
    config
}

/// Keeps the microphone silent between words. RNNoise tells, for every
/// 10 ms, how likely it is a voice; the gate opens once a voice has lasted
/// 30 ms (a key or click is shorter, even when it sounds like one),
/// stays open 350 ms after the last one so word ends and soft sounds are
/// kept, then closes over 25 ms. Key presses, mouse clicks, fans and the
/// game in the background are not voices, so friends do not hear them.
struct Gate {
    gain: f32,
    hold: u32,
    /// the last frame's voice score: a click lasts one frame, a voice more
    last: f32,
    before_last: f32,
}

impl Gate {
    const OPEN_AT: f32 = 0.6;
    const HOLD_FRAMES: u32 = 35;
    const ATTACK: f32 = 1.0 / (RATE as f32 * 0.005);
    const RELEASE: f32 = 1.0 / (RATE as f32 * 0.025);

    fn new() -> Self {
        Self { gain: 0.0, hold: 0, last: 0.0, before_last: 0.0 }
    }

    fn run(&mut self, voice: f32, frame: &mut [i16]) {
        // open on three voice frames in a row (30 ms), or at once while it is
        // already open (the end of a word) or on a sure voice
        let sure = voice >= 0.97;
        let held = self.hold > 0 && voice >= Self::OPEN_AT;
        let started = voice >= Self::OPEN_AT && self.last >= Self::OPEN_AT && self.before_last >= Self::OPEN_AT;
        self.before_last = self.last;
        self.last = voice;
        if sure || held || started {
            self.hold = Self::HOLD_FRAMES;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }
        let target = if self.hold > 0 { 1.0 } else { 0.0 };
        if target == 1.0 && self.gain == 1.0 {
            return;
        }
        for s in frame.iter_mut() {
            if self.gain < target {
                self.gain = (self.gain + Self::ATTACK).min(1.0);
            } else if self.gain > target {
                self.gain = (self.gain - Self::RELEASE).max(0.0);
            }
            *s = (*s as f32 * self.gain) as i16;
        }
    }
}

fn open_input(shared: &Arc<Shared>, name: &str, frames: mpsc::Sender<Vec<i16>>) -> anyhow::Result<cpal::Stream> {
    let device = find_device(true, name).ok_or_else(|| anyhow::anyhow!("no microphone"))?;
    let supported = best_config(&device, true)?;
    log::info!("microphone: {:?} {:?}", device.description().map(|d| d.name().to_string()), supported);
    let format = supported.sample_format();
    let config = steady_config(&supported);
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(config.sample_rate, RATE);
    let mut mono: Vec<f32> = Vec::with_capacity(4096);
    let mut pending: Vec<f32> = Vec::with_capacity(4096);
    let mut denoise = nnnoiseless::DenoiseState::new();
    let mut denoised = [0f32; FRAME];
    let mut last_voice = Instant::now() - std::time::Duration::from_secs(10);
    let mut gate = Gate::new();
    // DeepFilterNet, once loaded (in and out of one 10 ms frame, -1..1)
    let mut deep: Option<Box<DfTract>> = None;
    let mut noisy = Array2::<f32>::zeros((1, FRAME));
    let mut enhanced = Array2::<f32>::zeros((1, FRAME));
    shared.load_deep();
    let shared = shared.clone();

    let mut handle = move |data: &[f32]| {
        mono.clear();
        for chunk in data.chunks(channels) {
            mono.push(chunk.iter().sum::<f32>() / channels as f32);
        }
        resampler.run(&mono, &mut pending);
        while pending.len() >= FRAME {
            let mut frame: Vec<i16> = pending.drain(..FRAME).map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
            if let Some(apm) = shared.apm.lock().as_mut() {
                let _ = apm.0.process_stream(&mut frame, RATE as i32, 1);
            }
            // the AI level: take the model once loaded, let it go when off
            let ai = shared.deep.load(Ordering::Relaxed);
            if ai && deep.is_none() {
                if let Some(mut slot) = shared.deep_model.try_lock() {
                    deep = slot.take();
                }
            } else if !ai && deep.is_some() {
                deep = None;
            }
            if shared.rnnoise.load(Ordering::Relaxed) {
                let mut cleaned = false;
                if let Some(df) = deep.as_mut() {
                    for (d, s) in noisy.iter_mut().zip(frame.iter()) {
                        *d = *s as f32 / 32768.0;
                    }
                    if df.process(noisy.view(), enhanced.view_mut()).is_ok() {
                        for (o, s) in frame.iter_mut().zip(enhanced.iter()) {
                            *o = (s * 32768.0).clamp(-32768.0, 32767.0) as i16;
                        }
                        cleaned = true;
                    }
                }
                let mut input = [0f32; FRAME];
                for (i, s) in input.iter_mut().zip(frame.iter()) {
                    *i = *s as f32;
                }
                // RNNoise's voice score drives the gate; its sound is used
                // only when DeepFilterNet did not clean the frame
                let voice = denoise.process_frame(&mut denoised, &input);
                if !cleaned {
                    for (o, s) in frame.iter_mut().zip(denoised.iter()) {
                        *o = s.clamp(-32768.0, 32767.0) as i16;
                    }
                }
                if shared.gate.load(Ordering::Relaxed) {
                    gate.run(voice, &mut frame);
                }
            }
            // your own microphone volume (Settings), after the cleaning
            let gain = f32::from_bits(shared.mic_gain.load(Ordering::Relaxed));
            if gain != 1.0 {
                for s in frame.iter_mut() {
                    *s = (*s as f32 * gain).clamp(-32768.0, 32767.0) as i16;
                }
            }
            // level for the meter and the "you are speaking" ring
            let rms = (frame.iter().map(|s| (*s as f32 / 32768.0).powi(2)).sum::<f32>() / FRAME as f32).sqrt();
            shared.level.store(rms.to_bits(), Ordering::Relaxed);
            let open = shared.transmit.load(Ordering::Relaxed)
                && !shared.deafened.load(Ordering::Relaxed)
                && (!shared.ptt_mode.load(Ordering::Relaxed) || shared.ptt_open.load(Ordering::Relaxed));
            if open && rms > 0.012 {
                last_voice = Instant::now();
            }
            shared.speaking.store(open && last_voice.elapsed().as_millis() < 300, Ordering::Relaxed);
            if !open {
                frame.iter_mut().for_each(|s| *s = 0);
            }
            if shared.loopback.load(Ordering::Relaxed) {
                shared.push_peer(LOOPBACK, &frame);
            }
            // never wait in the audio callback: a full queue drops a frame
            let _ = frames.try_send(frame);
        }
    };

    let err = |e| log::warn!("microphone stream: {e}");
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(config, move |d, _| handle(d), err, None)?,
        cpal::SampleFormat::I16 => {
            let mut buf = Vec::new();
            device.build_input_stream::<i16, _, _>(
                config,
                move |d, _| {
                    buf.clear();
                    buf.extend(d.iter().map(|s| *s as f32 / 32768.0));
                    handle(&buf)
                },
                err,
                None,
            )?
        }
        other => anyhow::bail!("microphone format {other:?} is not supported"),
    };
    stream.play()?;
    Ok(stream)
}

fn open_output(shared: &Arc<Shared>, name: &str) -> anyhow::Result<cpal::Stream> {
    let device = find_device(false, name).ok_or_else(|| anyhow::anyhow!("no speakers"))?;
    let supported = best_config(&device, false)?;
    log::info!("speakers: {:?} {:?}", device.description().map(|d| d.name().to_string()), supported);
    let format = supported.sample_format();
    let config = steady_config(&supported);
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(RATE, config.sample_rate);
    let mut ready: VecDeque<f32> = VecDeque::with_capacity(8192);
    let mut resampled: Vec<f32> = Vec::with_capacity(4096);
    let mut block = [0i16; FRAME];
    let mut block_f = [0f32; FRAME];
    let shared = shared.clone();

    let mut fill = move |out: &mut [f32]| {
        let need = out.len() / channels;
        while ready.len() < need {
            shared.mix(&mut block);
            if shared.deafened.load(Ordering::Relaxed) {
                block.fill(0);
            }
            if let Some(apm) = shared.apm.lock().as_mut() {
                let mut far = block;
                let _ = apm.0.process_reverse_stream(&mut far, RATE as i32, 1);
            }
            for (f, s) in block_f.iter_mut().zip(block.iter()) {
                *f = *s as f32 / 32768.0;
            }
            resampled.clear();
            resampler.run(&block_f, &mut resampled);
            ready.extend(resampled.iter().copied());
        }
        for frame in out.chunks_mut(channels) {
            let s = ready.pop_front().unwrap_or(0.0);
            frame.fill(s);
        }
    };

    let err = |e| log::warn!("speaker stream: {e}");
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(config, move |d, _| fill(d), err, None)?,
        cpal::SampleFormat::I16 => {
            let mut buf = Vec::new();
            device.build_output_stream::<i16, _, _>(
                config,
                move |d: &mut [i16], _| {
                    buf.resize(d.len(), 0.0);
                    fill(&mut buf);
                    for (o, s) in d.iter_mut().zip(buf.iter()) {
                        *o = (s * 32767.0) as i16;
                    }
                },
                err,
                None,
            )?
        }
        other => anyhow::bail!("speaker format {other:?} is not supported"),
    };
    stream.play()?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_length_ratio() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for _ in 0..100 {
            r.run(&[0.5f32; 441], &mut out);
        }
        // 1 s in, about 1 s out
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
        // the first two samples fade in from the silence before the start
        assert!(out.iter().skip(2).all(|s| (*s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn mix_uses_each_volume_and_waits_for_audio() {
        let shared = Shared::new();
        shared.add_peer("a", 2.0);
        shared.add_peer("b", 0.0);
        shared.push_peer("a", &[100i16; FRAME]);
        shared.push_peer("b", &[100i16; FRAME]);
        let mut out = [0i16; FRAME];
        shared.mix(&mut out);
        assert!(out.iter().all(|s| *s == 200));
        shared.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0));
    }

    #[test]
    fn peer_buffer_is_capped() {
        let shared = Shared::new();
        shared.add_peer("a", 1.0);
        for _ in 0..50 {
            shared.push_peer("a", &[1i16; FRAME]);
        }
        assert_eq!(shared.peers.lock()["a"].buf.len(), MAX_PEER_BUFFER);
    }

    #[test]
    fn gate_cuts_noise_and_keeps_voice() {
        let mut gate = Gate::new();
        // a key press, no voice: silent
        let mut f = [8000i16; FRAME];
        gate.run(0.05, &mut f);
        assert!(f.iter().all(|s| *s == 0));
        // one click that looks like a voice for 10 ms: still silent
        let mut f = [8000i16; FRAME];
        gate.run(0.9, &mut f);
        assert!(f.iter().all(|s| *s == 0));
        let mut f = [8000i16; FRAME];
        gate.run(0.1, &mut f);
        assert!(f.iter().all(|s| *s == 0));
        // a voice (30 ms of it): opens within 5 ms of the third frame
        for _ in 0..3 {
            let mut f = [8000i16; FRAME];
            gate.run(0.95, &mut f);
            if gate.hold > 0 {
                assert_eq!(f[FRAME - 1], 8000);
            }
        }
        assert!(gate.hold > 0);
        // the end of a word (low voice score) is kept for 350 ms
        for _ in 0..30 {
            let mut f = [8000i16; FRAME];
            gate.run(0.1, &mut f);
            assert!(f.iter().all(|s| *s == 8000));
        }
        // then it closes
        for _ in 0..10 {
            let mut f = [8000i16; FRAME];
            gate.run(0.1, &mut f);
        }
        let mut f = [8000i16; FRAME];
        gate.run(0.1, &mut f);
        assert!(f.iter().all(|s| *s == 0));
    }

    /// Real sounds through RNNoise and the gate:
    /// ZRZUR_GATE_DIR=<folder with voice.wav, tink.wav, pop.wav (48 kHz mono 16-bit)>
    /// cargo test --release gate_on_real_sounds -- --ignored --nocapture
    /// RNNoise against DeepFilterNet on real sounds: how much of each is
    /// left, the time per 10 ms frame and the memory the model takes.
    /// ZRZUR_GATE_DIR=<dir with voice/keys/mouse/fan.wav>
    /// cargo test --release deep_on_real_sounds -- --ignored --nocapture
    #[test]
    #[ignore]
    fn deep_on_real_sounds() {
        let Ok(dir) = std::env::var("ZRZUR_GATE_DIR") else { return };
        let rss = || {
            let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().unwrap_or(0) / 1024
        };
        let before = rss();
        let t = Instant::now();
        let mut df = DfTract::default();
        println!("model: loaded in {} ms, +{} MB memory, delay {} samples", t.elapsed().as_millis(), rss().saturating_sub(before), df.delay());
        let energy = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>();
        for name in ["voice", "keys", "mouse", "fan", "tink", "pop"] {
            let bytes = std::fs::read(format!("{dir}/{name}.wav")).unwrap();
            let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
            let samples: Vec<f32> = bytes[at..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
            let mut denoise = nnnoiseless::DenoiseState::new();
            let (mut e_in, mut e_rn, mut e_df) = (0f32, 0f32, 0f32);
            let (mut t_rn, mut t_df, mut worst) = (0u128, 0u128, 0u128);
            let mut noisy = Array2::<f32>::zeros((1, FRAME));
            let mut enh = Array2::<f32>::zeros((1, FRAME));
            let mut out = [0f32; FRAME];
            let frames = samples.len() / FRAME;
            for chunk in samples.chunks_exact(FRAME) {
                e_in += energy(chunk);
                let input: Vec<f32> = chunk.iter().map(|s| s * 32768.0).collect();
                let t = Instant::now();
                denoise.process_frame(&mut out, &input);
                t_rn += t.elapsed().as_micros();
                e_rn += energy(&out.iter().map(|s| s / 32768.0).collect::<Vec<_>>());
                noisy.iter_mut().zip(chunk).for_each(|(d, s)| *d = *s);
                let t = Instant::now();
                df.process(noisy.view(), enh.view_mut()).unwrap();
                let took = t.elapsed().as_micros();
                t_df += took;
                worst = worst.max(took);
                e_df += energy(enh.as_slice().unwrap());
            }
            let db = |e: f32| 10.0 * (e.max(1e-12) / e_in.max(1e-12)).log10();
            println!(
                "{name:6}: left after RNNoise {:6.1} dB, after DeepFilterNet {:6.1} dB | per frame RNNoise {} us, DeepFilterNet {} us (worst {} us)",
                db(e_rn), db(e_df), t_rn / frames as u128, t_df / frames as u128, worst
            );
        }
        println!("memory now: {} MB", rss());
    }

    #[test]
    #[ignore]
    fn gate_on_real_sounds() {
        let Ok(dir) = std::env::var("ZRZUR_GATE_DIR") else { return };
        for name in ["voice", "keys", "mouse", "fan", "tink", "pop"] {
            let bytes = std::fs::read(format!("{dir}/{name}.wav")).unwrap();
            let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
            let samples: Vec<i16> = bytes[at..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            for loudness in [1.0f32, 0.2, 0.05] {
                let mut denoise = nnnoiseless::DenoiseState::new();
                let mut gate = Gate::new();
                let mut out = [0f32; FRAME];
                let (mut frames, mut open, mut loud, mut vad_max) = (0, 0, 0, 0f32);
                for chunk in samples.chunks_exact(FRAME) {
                    let input: Vec<f32> = chunk.iter().map(|s| *s as f32 * loudness).collect();
                    let voice = denoise.process_frame(&mut out, &input);
                    vad_max = vad_max.max(voice);
                    let mut frame: Vec<i16> = out.iter().map(|s| s.clamp(-32768.0, 32767.0) as i16).collect();
                    let before: f32 = frame.iter().map(|s| (*s as f32).abs()).sum();
                    gate.run(voice, &mut frame);
                    let after: f32 = frame.iter().map(|s| (*s as f32).abs()).sum();
                    frames += 1;
                    if before > 1000.0 * FRAME as f32 / 100.0 {
                        loud += 1;
                        if after > before * 0.5 {
                            open += 1;
                        }
                    }
                }
                println!("{name:6} x{loudness:<4}: {frames} frames, {loud} with sound, {open} let through, best voice score {vad_max:.2}");
            }
        }
    }
}

