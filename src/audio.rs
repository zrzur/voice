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
/// Most audio kept for one person before the oldest is dropped (a hard
/// latency cap, only reached after a long stall)
const MAX_PEER_BUFFER: usize = FRAME * 30;
/// How much of a person's audio waits before it plays (the playout delay).
/// It starts at 40 ms, grows by 10 ms after each gap (a busy computer or a
/// jittery network) up to 120 ms, and shrinks again after 10 s without one.
const START_TARGET: usize = 4;
const MIN_TARGET: usize = 3;
const MAX_TARGET: usize = 12;
const CALM_FRAMES: u32 = 1000;
/// More than this many frames above the target: play slightly faster (one
/// sample in 480 dropped, inaudible) until back near the target. This
/// follows the small clock difference between the sender and the speakers
/// without cutting the sound.
const CATCH_UP_ABOVE: usize = 4;
/// Push to talk stays open this long after the key is let go
const PTT_RELEASE_MS: u128 = 200;
/// Your own voice in the settings test (never a real person's id)
const LOOPBACK: &str = "\u{0}loopback";

struct Apm(AudioProcessingModule);
// The module is only used behind a mutex; WebRTC's APM is thread-safe for
// one caller at a time.
unsafe impl Send for Apm {}

pub struct Peer {
    buf: VecDeque<i16>,
    pub gain: f32,
    /// Playing (enough audio was waiting), or waiting to start again
    playing: bool,
    /// Playout delay in frames (see START_TARGET)
    target: usize,
    /// Frames played since the last gap
    calm: u32,
    /// The last sample played: a gap fades out from it instead of jumping to 0
    last: f32,
}

impl Peer {
    fn new(gain: f32) -> Self {
        Self {
            buf: VecDeque::with_capacity(MAX_PEER_BUFFER),
            gain,
            playing: false,
            target: START_TARGET,
            calm: 0,
            last: 0.0,
        }
    }

    /// Add this person's next 10 ms to `acc`. Starts only once `target`
    /// frames wait (fading in), fades out on a gap and waits again with a
    /// longer delay, and catches up smoothly when too much is waiting.
    fn play_into(&mut self, acc: &mut [f32; FRAME]) {
        if !self.playing {
            if self.buf.len() < self.target * FRAME {
                return;
            }
            self.playing = true;
            self.calm = 0;
            // fade in over the first frame: no click when a voice starts
            for (i, (a, s)) in acc.iter_mut().zip(self.buf.drain(..FRAME)).enumerate() {
                let v = s as f32 * (i as f32 / FRAME as f32);
                *a += v * self.gain;
                self.last = v;
            }
            return;
        }
        if self.buf.len() < FRAME {
            // a gap: fade what is left to silence over this frame, then wait
            // for a longer delay before playing again
            let have = self.buf.len();
            let mut v = self.last;
            for (i, a) in acc.iter_mut().enumerate() {
                let fade = 1.0 - i as f32 / FRAME as f32;
                v = if i < have { self.buf[i] as f32 } else { v * 0.98 };
                *a += v * fade * self.gain;
            }
            self.buf.clear();
            self.last = 0.0;
            self.playing = false;
            self.target = (self.target + 1).min(MAX_TARGET);
            return;
        }
        // waiting too much: take FRAME + 1 samples into FRAME (0.2 % faster)
        let take = if self.buf.len() > (self.target + CATCH_UP_ABOVE) * FRAME { FRAME + 1 } else { FRAME };
        if take == FRAME {
            for (a, s) in acc.iter_mut().zip(self.buf.drain(..FRAME)) {
                *a += s as f32 * self.gain;
                self.last = s as f32;
            }
        } else {
            let step = take as f32 / FRAME as f32;
            for (i, a) in acc.iter_mut().enumerate() {
                let pos = i as f32 * step;
                let j = pos as usize;
                let frac = pos - j as f32;
                let (x0, x1) = (self.buf[j] as f32, self.buf[(j + 1).min(take - 1)] as f32);
                let v = x0 + (x1 - x0) * frac;
                *a += v * self.gain;
                self.last = v;
            }
            self.buf.drain(..take);
        }
        self.calm += 1;
        if self.calm >= CALM_FRAMES && self.target > MIN_TARGET {
            self.target -= 1;
            self.calm = 0;
        }
    }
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
        self.peers.lock().insert(id.to_string(), Peer::new(gain));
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
                p.play_into(&mut acc);
            }
        }
        let master = f32::from_bits(self.out_gain.load(Ordering::Relaxed));
        for (o, a) in out.iter_mut().zip(acc) {
            *o = (a * master).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
    }
}

/// Sample rate conversion for microphones and speakers that do not run at
/// 48 kHz (many headsets: 44.1 kHz, Bluetooth: 16 or 24 kHz). A windowed
/// sinc (32 taps, Blackman) instead of a straight line between samples:
/// no dull or rough sound, and nothing above the new rate folds back down
/// into the voice. The filter is a table (512 steps between two samples,
/// blended), so it costs little.
struct Resampler {
    /// input step per output sample
    step: f64,
    /// where the next output sample is, in `buf`
    pos: f64,
    /// the input not yet used up, after `HALF` samples of history
    buf: Vec<f32>,
    /// the filter for each of the `PHASES` positions between two samples
    table: Vec<[f32; 2 * Self::HALF]>,
}

impl Resampler {
    const HALF: usize = 16;
    const PHASES: usize = 512;

    fn new(from: u32, to: u32) -> Self {
        let step = from as f64 / to as f64;
        // lowering the rate: cut under the new half rate, with a margin
        let cutoff = (1.0 / step).min(1.0) * 0.95;
        let half = Self::HALF as f64;
        // one row more: the last one is the first, a whole sample on
        let table = (0..=Self::PHASES)
            .map(|phase| {
                let frac = phase as f64 / Self::PHASES as f64;
                let mut row = [0f32; 2 * Self::HALF];
                for (n, r) in row.iter_mut().enumerate() {
                    *r = Self::tap(n as f64 - (half - 1.0) - frac, cutoff, half) as f32;
                }
                row
            })
            .collect();
        // HALF samples of silence before the start: the first output needs them
        Self { step, pos: half, buf: vec![0.0; Self::HALF], table }
    }

    /// The filter at `t` samples from the centre
    fn tap(t: f64, cutoff: f64, half: f64) -> f64 {
        if t.abs() >= half {
            return 0.0;
        }
        let x = std::f64::consts::PI * t * cutoff;
        let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
        let w = std::f64::consts::PI * (t / half);
        let blackman = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
        cutoff * sinc * blackman
    }

    /// Feed `input`; push the resampled samples into `out`.
    fn run(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        let half = Self::HALF;
        while self.pos + (half as f64) < self.buf.len() as f64 {
            let i = self.pos.floor() as usize;
            // between two rows of the table, by how far between them
            let at = (self.pos - i as f64) * Self::PHASES as f64;
            let row = (at as usize).min(Self::PHASES - 1);
            let mix = (at - row as f64) as f32;
            let (a, b) = (&self.table[row], &self.table[row + 1]);
            let start = i + 1 - half;
            let x = &self.buf[start..start + 2 * half];
            let sum: f32 = (0..2 * half).map(|n| (a[n] + (b[n] - a[n]) * mix) * x[n]).sum();
            out.push(sum);
            self.pos += self.step;
        }
        // keep the history the next samples need
        let keep_from = (self.pos.floor() as usize).saturating_sub(half);
        self.buf.drain(..keep_from);
        self.pos -= keep_from as f64;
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
        crate::memory::AUDIO_RUNNING.fetch_sub(1, Ordering::Relaxed);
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
    crate::memory::AUDIO_RUNNING.fetch_add(1, Ordering::Relaxed);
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
///
/// The sound goes out 30 ms late: the gate decides on what it has heard
/// ahead, so it is already open when a word starts (without that, the
/// first 30 ms of every word were cut: "ello" for "hello").
struct Gate {
    gain: f32,
    hold: u32,
    /// the last frame's voice score: a click lasts one frame, a voice more
    last: f32,
    before_last: f32,
    /// the frames heard but not yet let out (the look-ahead)
    ahead: VecDeque<[i16; FRAME]>,
}

impl Gate {
    const OPEN_AT: f32 = 0.6;
    /// once open, a softer voice keeps it open (the quiet end of a word)
    const KEEP_AT: f32 = 0.3;
    /// frames of look-ahead: 40 ms, so the soft sound before a vowel ("s",
    /// "f", "h", which the voice score sees late) is already let through
    const AHEAD: usize = 4;
    /// 450 ms after the last voice frame goes out
    const HOLD_FRAMES: u32 = 45 + Self::AHEAD as u32;
    const ATTACK: f32 = 1.0 / (RATE as f32 * 0.005);
    /// closing fades over 80 ms: a word's tail dies away instead of a cut
    const RELEASE: f32 = 1.0 / (RATE as f32 * 0.08);

    fn new() -> Self {
        let ahead = std::iter::repeat_n([0i16; FRAME], Self::AHEAD).collect();
        Self { gain: 0.0, hold: 0, last: 0.0, before_last: 0.0, ahead }
    }

    /// Take this frame in (with its voice score) and give back, in its
    /// place, the one from 30 ms ago, gated.
    fn run(&mut self, voice: f32, frame: &mut [i16]) {
        let mut heard = [0i16; FRAME];
        heard.copy_from_slice(frame);
        self.ahead.push_back(heard);
        if let Some(out) = self.ahead.pop_front() {
            frame.copy_from_slice(&out);
        }
        // open on two voice frames in a row (20 ms: a click is one), or on a
        // sure voice; while open, a softer voice keeps it open
        let sure = voice >= 0.97;
        let held = self.hold > 0 && voice >= Self::KEEP_AT;
        let started = voice >= Self::OPEN_AT && self.last >= Self::OPEN_AT;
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

/// What happens to each 10 ms of your microphone before it is sent:
/// WebRTC's processing (echo, noise, gain), then at "Strong" RNNoise and
/// the gate, at "AI" DeepFilterNet. The same code runs in the app and in
/// the sound tests.
pub(crate) struct MicChain {
    denoise: Box<nnnoiseless::DenoiseState<'static>>,
    denoised: [f32; FRAME],
    gate: Gate,
    // DeepFilterNet, once loaded (in and out of one 10 ms frame, -1..1)
    deep: Option<Box<DfTract>>,
    noisy: Array2<f32>,
    enhanced: Array2<f32>,
}

impl MicChain {
    pub(crate) fn new() -> Self {
        Self {
            denoise: nnnoiseless::DenoiseState::new(),
            denoised: [0f32; FRAME],
            gate: Gate::new(),
            deep: None,
            noisy: Array2::<f32>::zeros((1, FRAME)),
            enhanced: Array2::<f32>::zeros((1, FRAME)),
        }
    }

    pub(crate) fn clean(&mut self, shared: &Shared, frame: &mut [i16]) {
        if let Some(apm) = shared.apm.lock().as_mut() {
            let _ = apm.0.process_stream(frame, RATE as i32, 1);
        }
        // the AI level: take the model once loaded, let it go when off
        let ai = shared.deep.load(Ordering::Relaxed);
        if ai && self.deep.is_none() {
            if let Some(mut slot) = shared.deep_model.try_lock() {
                self.deep = slot.take();
            }
        } else if !ai && self.deep.is_some() {
            self.deep = None;
        }
        if shared.rnnoise.load(Ordering::Relaxed) {
            let mut cleaned = false;
            if let Some(df) = self.deep.as_mut() {
                for (d, s) in self.noisy.iter_mut().zip(frame.iter()) {
                    *d = *s as f32 / 32768.0;
                }
                if df.process(self.noisy.view(), self.enhanced.view_mut()).is_ok() {
                    for (o, s) in frame.iter_mut().zip(self.enhanced.iter()) {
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
            let voice = self.denoise.process_frame(&mut self.denoised, &input);
            if !cleaned {
                for (o, s) in frame.iter_mut().zip(self.denoised.iter()) {
                    *o = s.clamp(-32768.0, 32767.0) as i16;
                }
            }
            if shared.gate.load(Ordering::Relaxed) {
                self.gate.run(voice, frame);
            }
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
    shared.load_deep();

    // The device's callback only mixes to mono and resamples; the cleaning
    // (WebRTC, RNNoise, DeepFilterNet: up to a few ms per 10 ms) runs on its
    // own thread, so a slow moment there never makes the device drop audio.
    // The thread ends when the stream (and with it this sender) is dropped.
    // bounded (~200 ms): if the cleaning ever falls behind, new audio is
    // dropped instead of the delay growing without end
    let (raw_tx, raw_rx) = std_mpsc::sync_channel::<Vec<f32>>(20);
    {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("mic-clean".into())
            .spawn(move || clean_mic(&shared, &raw_rx, &frames))
            .map_err(|e| anyhow::anyhow!("microphone thread: {e}"))?;
    }

    let mut handle = move |data: &[f32]| {
        mono.clear();
        for chunk in data.chunks(channels) {
            mono.push(chunk.iter().sum::<f32>() / channels as f32);
        }
        let mut out = Vec::with_capacity(mono.len() * 2 + 64);
        resampler.run(&mono, &mut out);
        if !out.is_empty() {
            let _ = raw_tx.try_send(out);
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

/// The microphone's cleaning thread: 10 ms frames, cleaned, at your volume,
/// measured for the meter, silenced when muted, then sent to the call.
fn clean_mic(shared: &Arc<Shared>, raw: &std_mpsc::Receiver<Vec<f32>>, frames: &mpsc::Sender<Vec<i16>>) {
    let mut pending: Vec<f32> = Vec::with_capacity(4096);
    let mut last_voice = Instant::now() - std::time::Duration::from_secs(10);
    // push to talk lets go a moment after the key: the cleaning is up to
    // 30 ms behind the key, and the last syllable often comes as you let go
    let mut ptt_seen = Instant::now() - std::time::Duration::from_secs(10);
    let mut chain = MicChain::new();
    while let Ok(samples) = raw.recv() {
        pending.extend_from_slice(&samples);
        while pending.len() >= FRAME {
            let mut frame: Vec<i16> = pending.drain(..FRAME).map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
            chain.clean(shared, &mut frame);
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
            if shared.ptt_open.load(Ordering::Relaxed) {
                ptt_seen = Instant::now();
            }
            let open = shared.transmit.load(Ordering::Relaxed)
                && !shared.deafened.load(Ordering::Relaxed)
                && (!shared.ptt_mode.load(Ordering::Relaxed) || ptt_seen.elapsed().as_millis() < PTT_RELEASE_MS);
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
            // never wait here either: a full queue drops a frame
            let _ = frames.try_send(frame);
        }
    }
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
        // 1 s in, about 1 s out (less the 16 samples it waits for)
        assert!((out.len() as i64 - 48_000).abs() <= 20, "{}", out.len());
        // after the fade in from the silence before the start, the level is kept
        assert!(out.iter().skip(40).all(|s| (*s - 0.5).abs() < 2e-3));
    }

    /// A tone, converted in pieces of odd sizes, against the true tone at
    /// the new rate: how far off the samples are, in dB under the tone
    fn resampled_error(from: u32, to: u32, hz: f64) -> f64 {
        let tone = |i: usize, rate: u32| (0.5 * (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin()) as f32;
        let input: Vec<f32> = (0..from as usize).map(|i| tone(i, from)).collect();
        let mut r = Resampler::new(from, to);
        let mut out = Vec::new();
        for piece in input.chunks(333) {
            r.run(piece, &mut out);
        }
        let range = 200..out.len() - 200;
        let err: f64 = range.clone().map(|n| (out[n] - tone(n, to)) as f64).map(|e| e * e).sum::<f64>() / range.len() as f64;
        10.0 * (err / 0.125).log10()
    }

    #[test]
    fn resampler_is_clean() {
        // a headset at 44.1 kHz and a Bluetooth one at 16 kHz: voice tones
        // come out within -60 dB (a straight line between samples: -36 dB
        // at 3 kHz, -19 dB at 8 kHz or from 16 kHz)
        for (from, hz) in [(44_100, 1000.0), (44_100, 3000.0), (44_100, 8000.0), (16_000, 3000.0)] {
            let db = resampled_error(from, 48_000, hz);
            assert!(db < -60.0, "{from} Hz, {hz} Hz tone: {db:.1} dB");
        }
        // speakers at 44.1 kHz
        assert!(resampled_error(48_000, 44_100, 3000.0) < -60.0);
        // lowering the rate: a 40 kHz tone from a 96 kHz microphone does not
        // fold down into the voice
        let mut r = Resampler::new(96_000, 48_000);
        let input: Vec<f32> = (0..96_000).map(|i| (0.5 * (2.0 * std::f64::consts::PI * 40_000.0 * i as f64 / 96_000.0).sin()) as f32).collect();
        let mut out = Vec::new();
        r.run(&input, &mut out);
        let rms = (out[200..].iter().map(|s| s * s).sum::<f32>() / (out.len() - 200) as f32).sqrt();
        assert!(20.0 * (rms / 0.3536).log10() < -40.0, "{rms}");
    }

    #[test]
    fn mix_uses_each_volume_and_waits_for_audio() {
        let shared = Shared::new();
        shared.add_peer("a", 2.0);
        shared.add_peer("b", 0.0);
        let mut out = [0i16; FRAME];
        // less than the playout delay waits: nothing plays yet
        for _ in 0..START_TARGET - 1 {
            shared.push_peer("a", &[100i16; FRAME]);
            shared.push_peer("b", &[100i16; FRAME]);
        }
        shared.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0));
        shared.push_peer("a", &[100i16; FRAME]);
        shared.push_peer("b", &[100i16; FRAME]);
        // the first frame fades in, the next ones play at each volume
        shared.mix(&mut out);
        assert_eq!(out[0], 0);
        assert!(out[FRAME - 1] > 190);
        shared.mix(&mut out);
        assert!(out.iter().all(|s| *s == 200));
    }

    /// Audio that arrives unevenly (two frames, then none, as a busy
    /// computer delivers it) plays without a single gap once started.
    #[test]
    fn uneven_arrival_plays_without_gaps() {
        let shared = Shared::new();
        shared.add_peer("a", 1.0);
        let mut out = [0i16; FRAME];
        let mut silent_after_start = 0;
        let mut started = false;
        for tick in 0..400 {
            // 20 ms of audio every other 10 ms tick, with a 30 ms burst late
            // every 50 ticks
            if tick % 2 == 0 && tick % 50 != 0 {
                shared.push_peer("a", &[1000i16; FRAME * 2]);
            }
            if tick % 50 == 3 {
                shared.push_peer("a", &[1000i16; FRAME * 2]);
            }
            shared.mix(&mut out);
            if out[FRAME / 2] > 0 {
                started = true;
            } else if started {
                silent_after_start += 1;
            }
        }
        assert!(started);
        assert!(silent_after_start <= 2, "{silent_after_start} silent frames");
    }

    #[test]
    fn gap_fades_out_and_waits_longer() {
        let shared = Shared::new();
        shared.add_peer("a", 1.0);
        let mut out = [0i16; FRAME];
        shared.push_peer("a", &[1000i16; FRAME * START_TARGET]);
        for _ in 0..START_TARGET {
            shared.mix(&mut out);
        }
        // nothing left: this frame fades to silence instead of a hard cut
        shared.mix(&mut out);
        assert!(out[0] > 900 && out[FRAME - 1].abs() < 50, "{} {}", out[0], out[FRAME - 1]);
        assert_eq!(shared.peers.lock()["a"].target, START_TARGET + 1);
        assert!(!shared.peers.lock()["a"].playing);
    }

    #[test]
    fn too_much_waiting_catches_up() {
        let shared = Shared::new();
        shared.add_peer("a", 1.0);
        let mut out = [0i16; FRAME];
        shared.push_peer("a", &[500i16; FRAME * 20]);
        let before = shared.peers.lock()["a"].buf.len();
        shared.mix(&mut out); // starts
        shared.mix(&mut out); // above target + CATCH_UP_ABOVE: takes one sample more
        let after = shared.peers.lock()["a"].buf.len();
        assert_eq!(before - after, FRAME * 2 + 1);
        assert!(out.iter().all(|s| *s == 500));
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
        // (voice score, sample) for each 10 ms in; what comes out 30 ms later
        let mut frames: Vec<(f32, i16)> = Vec::new();
        frames.extend([(0.05, 8000); 5]); // a key press, no voice
        frames.push((0.9, 8000)); // one click that looks like a voice
        frames.extend([(0.1, 100); 9]); // quiet
        let onset = frames.len();
        frames.extend([(0.95, 8000); 10]); // a word
        let last_voice = frames.len() - 1;
        frames.extend([(0.1, 8000); 60]); // its soft end, then noise
        let mut gate = Gate::new();
        let out: Vec<[i16; FRAME]> = frames
            .iter()
            .map(|(voice, v)| {
                let mut f = [*v; FRAME];
                gate.run(*voice, &mut f);
                f
            })
            .collect();
        let at = |input: usize| out[input + Gate::AHEAD];
        // the key press and the click: silent
        for i in 0..onset {
            assert!(at(i).iter().all(|s| *s < 200), "frame {i}");
        }
        // the word comes out whole, from its very first frame
        for i in onset..=last_voice {
            assert!(at(i).iter().all(|s| *s == 8000), "frame {i}");
        }
        // the end of the word is kept for 450 ms
        for i in last_voice + 1..=last_voice + 44 {
            assert!(at(i).iter().all(|s| *s == 8000), "frame {i}");
        }
        // then it fades out and closes
        assert!(at(last_voice + 56).iter().all(|s| *s == 0));
    }

    fn read_wav(path: &str) -> Vec<f32> {
        let bytes = std::fs::read(path).unwrap();
        let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        bytes[at..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect()
    }

    fn write_wav(path: &str, samples: &[f32]) {
        let data: Vec<u8> = samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&RATE.to_le_bytes());
        out.extend_from_slice(&(RATE * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        std::fs::write(path, out).unwrap();
    }

    /// One RBJ biquad, low or high pass at `f` Hz
    fn biquad(x: &[f32], f: f32, high: bool) -> Vec<f32> {
        let w = 2.0 * std::f32::consts::PI * f / RATE as f32;
        let (c, a) = (w.cos(), w.sin() * std::f32::consts::FRAC_1_SQRT_2);
        let (b0, b1, b2) = if high { ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0) } else { ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0) };
        let (a0, a1, a2) = (1.0 + a, -2.0 * c, 1.0 - a);
        let (mut x1, mut x2, mut y1, mut y2) = (0f32, 0f32, 0f32, 0f32);
        x.iter()
            .map(|&v| {
                let y = (b0 * v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
                (x2, x1, y2, y1) = (x1, v, y1, y);
                y
            })
            .collect()
    }

    fn frame_energy(x: &[f32]) -> Vec<f32> {
        x.chunks(FRAME).map(|c| c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).collect()
    }

    /// The whole microphone chain at each isolation level, on speech
    /// (clean and with a fan and keys behind it): how many word starts are
    /// cut, how much duller the voice gets and how much noise is left.
    /// Writes what each level sends, to listen to.
    /// ZRZUR_SPEECH_DIR=<dir with speech *.wav, fan.wav, keys.wav (48 kHz mono 16-bit)>
    /// cargo test --release chain_quality -- --ignored --nocapture
    #[test]
    #[ignore]
    fn chain_quality() {
        let Ok(dir) = std::env::var("ZRZUR_SPEECH_DIR") else { return };
        let fan = read_wav(&format!("{dir}/fan.wav"));
        let keys = read_wav(&format!("{dir}/keys.wav"));
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".wav") && !["fan.wav", "keys.wav"].contains(&n.as_str()) && !n.contains('_'))
            .collect();
        names.sort();
        let model = DfTract::default();
        drop(model);
        for name in names {
            let clean = read_wav(&format!("{dir}/{name}"));
            // a second of silence first, like the start of a call
            let mut speech = vec![0f32; RATE as usize];
            speech.extend_from_slice(&clean);
            speech.extend(std::iter::repeat_n(0f32, RATE as usize / 2));
            // the same speech with a fan 20 dB under the voice and keys
            let level = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
            let (vl, fl) = (level(&clean), level(&fan).max(1e-6));
            let noisy: Vec<f32> = speech
                .iter()
                .enumerate()
                .map(|(i, s)| s + fan[i % fan.len()] * vl / fl * 0.1 + keys[i % keys.len()] * 0.5)
                .collect();
            println!("\n{name}");
            for (label, isolation) in [("off", 0u8), ("standard", 1), ("strong", 2), ("ai", 3)] {
                for (kind, input) in [("clean", &speech), ("noisy", &noisy)] {
                    let shared = Shared::new();
                    shared.set_processing(true, (1..=2).contains(&isolation), true);
                    shared.rnnoise.store(isolation >= 2, Ordering::Relaxed);
                    shared.gate.store(isolation >= 2, Ordering::Relaxed);
                    shared.deep.store(isolation >= 3, Ordering::Relaxed);
                    if isolation >= 3 {
                        *shared.deep_model.lock() = Some(Box::new(DfTract::default()));
                    }
                    let mut chain = MicChain::new();
                    let mut out = Vec::with_capacity(input.len());
                    for chunk in input.chunks_exact(FRAME) {
                        let mut frame: Vec<i16> = chunk.iter().map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
                        chain.clean(&shared, &mut frame);
                        out.extend(frame.iter().map(|s| *s as f32 / 32768.0));
                    }
                    write_wav(&format!("{dir}/{}_{label}_{kind}.wav", name.trim_end_matches(".wav")), &out);
                    // line the output up with the speech (DeepFilterNet and
                    // the gate's look-ahead delay it by whole frames)
                    let (re, oe) = (frame_energy(&speech), frame_energy(&out));
                    let lag = (0..8)
                        .max_by(|a, b| {
                            let c = |l: usize| re.iter().zip(oe.iter().skip(l)).map(|(r, o)| (r * o).sqrt()).sum::<f32>();
                            c(*a).total_cmp(&c(*b))
                        })
                        .unwrap();
                    let oe: Vec<f32> = oe.iter().skip(lag).copied().chain(std::iter::repeat_n(0.0, lag)).collect();
                    let peak = re.iter().cloned().fold(0f32, f32::max);
                    let voiced: Vec<bool> = re.iter().map(|e| *e > peak * 1e-3).collect();
                    let avg = |e: &[f32], want: bool| {
                        let v: Vec<f32> = e.iter().zip(&voiced).filter(|(_, v)| **v == want).map(|(e, _)| *e).collect();
                        v.iter().sum::<f32>() / v.len().max(1) as f32
                    };
                    let (r_speech, o_speech) = (avg(&re, true), avg(&oe, true));
                    // word starts: speech after 150 ms without; the first 50 ms
                    let mut starts = 0;
                    let mut cut = 0;
                    let mut lost_db = 0f32;
                    for i in 15..voiced.len().saturating_sub(5) {
                        if voiced[i] && voiced[i - 15..i].iter().all(|v| !v) {
                            starts += 1;
                            let r = re[i..i + 5].iter().sum::<f32>() / r_speech;
                            let o = oe[i..i + 5].iter().sum::<f32>() / o_speech.max(1e-12);
                            let db = 10.0 * (o.max(1e-9) / r.max(1e-9)).log10();
                            lost_db += db.min(0.0);
                            if db < -6.0 {
                                cut += 1;
                            }
                        }
                    }
                    // brightness: energy over 3 kHz against under 1 kHz,
                    // in speech, compared with the speech itself
                    let ratio = |x: &[f32]| {
                        let (h, l) = (frame_energy(&biquad(x, 3000.0, true)), frame_energy(&biquad(x, 1000.0, false)));
                        let hs: f32 = h.iter().zip(&voiced).filter(|(_, v)| **v).map(|(e, _)| *e).sum();
                        let ls: f32 = l.iter().zip(&voiced).filter(|(_, v)| **v).map(|(e, _)| *e).sum();
                        hs / ls.max(1e-12)
                    };
                    let aligned: Vec<f32> = out.iter().skip(lag * FRAME).copied().collect();
                    let bright = 10.0 * (ratio(&aligned) / ratio(&speech)).log10();
                    let noise = 10.0 * (avg(&oe, false).max(1e-12) / o_speech.max(1e-12)).log10();
                    let gain = 10.0 * (o_speech.max(1e-12) / r_speech).log10();
                    println!(
                        "  {label:8} {kind}: word starts cut {cut}/{starts} (avg {:5.1} dB) | highs {bright:+5.1} dB | between words {noise:6.1} dB | level {gain:+5.1} dB | delay {} ms",
                        lost_db / starts.max(1) as f32,
                        lag * 10
                    );
                }
            }
        }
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

