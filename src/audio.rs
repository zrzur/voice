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
//!
//! The device callbacks never wait for a lock held by slow work: the
//! microphone callback only mixes to mono, resamples and hands 10 ms frames
//! to the cleaning thread; the speaker callback hands what it played to the
//! same thread for the echo canceller through a queue. A device that breaks
//! (unplugged) is opened again, falling back to the system default.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use deep_filter_rt::tract::DfTract;
use livekit::webrtc::native::apm::AudioProcessingModule;
use ndarray::Array2;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::{Duration, Instant};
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
/// Bits of `Shared::device_trouble`: a device that is not working now
pub const MIC_DOWN: u8 = 1;
pub const SPEAKERS_DOWN: u8 = 2;
/// Microphone frames waiting for the cleaning thread (200 ms): if it ever
/// falls behind, new audio is dropped instead of the delay growing
const RAW_QUEUE: usize = 20;
/// What the speakers played, waiting for the echo canceller (500 ms)
const FAR_QUEUE: usize = 50;
/// How often the audio thread looks after its devices
const WATCH: Duration = Duration::from_millis(500);
/// A device that could not be opened is tried again every 4 × WATCH (2 s)
const RETRY_EVERY: u32 = 4;
/// Peers not tied to a call (your test voice, the test sound)
const NO_CALL: u64 = 0;

struct Apm(AudioProcessingModule);
// The module is only used behind a mutex; WebRTC's APM is thread-safe for
// one caller at a time.
unsafe impl Send for Apm {}

pub struct Peer {
    buf: VecDeque<i16>,
    pub gain: f32,
    /// The call this person was heard in: leaving one call (or a join that
    /// came too late) never removes the people of the next one
    call: u64,
    /// Playing (enough audio was waiting), or waiting to start again
    playing: bool,
    /// Playout delay in frames (see START_TARGET)
    target: usize,
    /// Frames played since the last gap
    calm: u32,
    /// The last sample played: a gap fades out from it instead of jumping to 0
    last: f32,
    /// Frames played since the last one with voice in it (the speaking ring)
    quiet: u32,
    /// Times the sound ran out while playing (each one a short silence)
    gaps: u32,
}

/// A played frame louder than this (RMS, about -42 dBFS) has voice in it
const VOICE_RMS: f32 = 0.008 * 32768.0;
/// The speaking ring stays this many frames after the last voice (300 ms),
/// as for your own voice: no flicker between words
const SPEAKING_HOLD: u32 = 30;

impl Peer {
    fn new(call: u64, gain: f32) -> Self {
        Self {
            buf: VecDeque::with_capacity(MAX_PEER_BUFFER),
            gain,
            call,
            playing: false,
            target: START_TARGET,
            calm: 0,
            last: 0.0,
            quiet: SPEAKING_HOLD,
            gaps: 0,
        }
    }

    /// Is this person heard speaking now? Measured on what the speakers play,
    /// so the ring lights up the moment the voice is heard (the voice
    /// server's speaker list comes a few hundred ms later).
    pub fn speaking(&self) -> bool {
        self.quiet < SPEAKING_HOLD
    }

    /// Add this person's next 10 ms to `acc`. Starts only once `target`
    /// frames wait (fading in), fades out on a gap and waits again with a
    /// longer delay, and catches up smoothly when too much is waiting.
    fn play_into(&mut self, acc: &mut [f32; FRAME]) {
        // the frame about to be played: loud enough to be a voice?
        let plays = self.buf.len() >= FRAME && (self.playing || self.buf.len() >= self.target * FRAME);
        let loud = plays && {
            let sum: f32 = self.buf.range(..FRAME).map(|s| (*s as f32) * (*s as f32)).sum();
            (sum / FRAME as f32).sqrt() > VOICE_RMS
        };
        self.quiet = if loud { 0 } else { self.quiet.saturating_add(1) };
        self.play_frame(acc);
    }

    fn play_frame(&mut self, acc: &mut [f32; FRAME]) {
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
            self.gaps += 1;
            return;
        }
        // waiting too much: take FRAME + 1 samples into FRAME (0.2 % faster);
        // running low: FRAME - 1 into FRAME (0.2 % slower). Speakers whose
        // clock runs a little faster than the sender's (or than your
        // microphone's, in the sound test) used to empty the buffer every
        // minute or so: a gap, then waiting again. Both are inaudible.
        let take = if self.buf.len() > (self.target + CATCH_UP_ABOVE) * FRAME {
            FRAME + 1
        } else if self.buf.len() < FRAME * (self.target / 2).max(2) {
            FRAME - 1
        } else {
            FRAME
        };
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
    /// WebRTC's automatic gain, after the cleaning (see `set_processing`)
    agc: Mutex<Option<Apm>>,
    /// MIC_DOWN / SPEAKERS_DOWN: a device that could not be opened or broke
    device_trouble: AtomicU8,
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
            agc: Mutex::new(None),
            device_trouble: AtomicU8::new(0),
        })
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// MIC_DOWN / SPEAKERS_DOWN while a device is not working
    pub fn device_trouble(&self) -> u8 {
        self.device_trouble.load(Ordering::Relaxed)
    }

    /// The AI level on or off. Off also frees a model that finished loading
    /// after it was turned off (the microphone frees the one it holds).
    pub fn set_ai(&self, on: bool) {
        self.deep.store(on, Ordering::Relaxed);
        if !on {
            self.deep_model.lock().take();
        }
    }

    /// What the speakers played (10 ms), for the echo canceller. Only the
    /// microphone's cleaning thread calls this: the speaker callback never
    /// waits for the processing lock.
    fn far_end(&self, block: &mut [i16; FRAME]) {
        if let Some(apm) = self.apm.lock().as_mut() {
            let _ = apm.0.process_reverse_stream(block, RATE as i32, 1);
        }
    }

    pub fn set_volumes(&self, mic: f32, out: f32) {
        self.mic_gain.store(mic.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
        self.out_gain.store(out.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    /// WebRTC's echo canceller and noise suppression come first; its
    /// automatic gain comes last, on the cleaned voice (`agc`). Gain set
    /// before RNNoise or DeepFilterNet moves the level they listen to while
    /// a word fades: measured with DeepFilterNet, 11 of 19 word ends and 5
    /// of 19 starts more than 6 dB down, against 1 and 2 with the gain after.
    pub fn set_processing(&self, echo: bool, noise: bool, gain: bool) {
        *self.apm.lock() = Some(Apm(AudioProcessingModule::new(echo, false, true, noise)));
        *self.agc.lock() = gain.then(|| Apm(AudioProcessingModule::new(false, true, false, false)));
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
        self.add_call_peer(NO_CALL, id, gain);
    }

    pub fn remove_peer(&self, id: &str) {
        self.peers.lock().remove(id);
    }

    /// A person heard in the call `call` (see `Peer::call`)
    pub fn add_call_peer(&self, call: u64, id: &str, gain: f32) {
        // made outside the lock: the speaker callback takes it every 10 ms
        let peer = Peer::new(call, gain);
        self.peers.lock().insert(id.to_string(), peer);
    }

    /// Stop hearing a person, if still from the call `call`
    pub fn remove_call_peer(&self, call: u64, id: &str) {
        let removed = {
            let mut peers = self.peers.lock();
            if peers.get(id).is_some_and(|p| p.call == call) {
                peers.remove(id)
            } else {
                None
            }
        };
        drop(removed);
    }

    /// Everyone heard in the call `call` (it ended), nobody else
    pub fn clear_call_peers(&self, call: u64) {
        let mut gone = Vec::new();
        {
            let mut peers = self.peers.lock();
            let ids: Vec<String> = peers.iter().filter(|(_, p)| p.call == call).map(|(id, _)| id.clone()).collect();
            for id in ids {
                if let Some(p) = peers.remove(&id) {
                    gone.push(p);
                }
            }
        }
        // their buffers are freed outside the lock
        drop(gone);
    }

    /// Everyone heard in a call, and whether they are speaking now (see
    /// `Peer::speaking`)
    pub fn call_voices(&self) -> Vec<(String, bool)> {
        self.peers
            .lock()
            .iter()
            .filter(|(_, p)| p.call != NO_CALL)
            .map(|(id, p)| (id.clone(), p.speaking()))
            .collect()
    }

    /// People whose sound ran out since the last call (how often, and the
    /// playout delay now, ms): for the log, to tell a network or device
    /// problem from a cleaning one
    pub fn take_gaps(&self) -> Vec<(String, u32, usize)> {
        let mut peers = self.peers.lock();
        peers
            .iter_mut()
            .filter(|(_, p)| p.gaps > 0)
            .map(|(id, p)| (id.clone(), std::mem::take(&mut p.gaps), p.target * 10))
            .collect()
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
    #[cfg(test)]
    fn mix(&self, out: &mut [i16; FRAME]) {
        self.mix_with_far(out, &mut [0i16; FRAME]);
    }

    /// One 10 ms block of everyone, mixed with their own volume (`out`),
    /// and the same without your own voice from the sound test (`far`, for
    /// the echo canceller). Given your own voice as "the far end", the echo
    /// canceller takes it for an echo of itself and cuts the voice you are
    /// testing (measured: a sixth of the speech more than 10 dB down): the
    /// test would sound choppy while calls do not.
    fn mix_with_far(&self, out: &mut [i16; FRAME], far: &mut [i16; FRAME]) {
        let mut acc = [0f32; FRAME];
        let mut own = [0f32; FRAME];
        {
            let mut peers = self.peers.lock();
            for (id, p) in peers.iter_mut() {
                p.play_into(if id == LOOPBACK { &mut own } else { &mut acc });
            }
        }
        let master = f32::from_bits(self.out_gain.load(Ordering::Relaxed));
        let to_i16 = |v: f32| (v * master).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        for ((o, f), (a, b)) in out.iter_mut().zip(far.iter_mut()).zip(acc.iter().zip(own.iter())) {
            *o = to_i16(a + b);
            *f = to_i16(*a);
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

/// The device chosen by name, if it is there now
fn named_device(input: bool, name: &str) -> Option<cpal::Device> {
    if name.is_empty() {
        return None;
    }
    let host = cpal::default_host();
    let mut devices: Vec<_> = if input { host.input_devices().ok()?.collect() } else { host.output_devices().ok()?.collect() };
    let i = devices.iter().position(|d| d.description().is_ok_and(|x| x.name() == name))?;
    Some(devices.swap_remove(i))
}

/// The chosen device, or the system default when none is chosen or the
/// chosen one is not there (unplugged). The `bool`: the default was taken
/// although another device was chosen.
fn find_device(input: bool, name: &str) -> Option<(cpal::Device, bool)> {
    if let Some(d) = named_device(input, name) {
        return Some((d, false));
    }
    let host = cpal::default_host();
    let d = if input { host.default_input_device() } else { host.default_output_device() }?;
    Some((d, !name.is_empty()))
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
    let on_error = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || run_devices(&shared, &input, &output, &frames, &stopped));
    if let Err(e) = spawned {
        log::error!("audio thread: {e}");
        on_error.device_trouble.store(MIC_DOWN | SPEAKERS_DOWN, Ordering::Relaxed);
    }
    Engine { stop }
}

/// One device's stream, as the audio thread looks after it
struct Side {
    stream: Option<cpal::Stream>,
    /// Set by the stream's error callback: the device is gone, open again
    broken: Arc<AtomicBool>,
    /// The system default is open although another device was chosen (it
    /// was not there): switch to the chosen one once it is back
    fallback: bool,
}

impl Side {
    fn closed() -> Self {
        Self { stream: None, broken: Arc::new(AtomicBool::new(false)), fallback: false }
    }

    /// Should the stream be (re)opened now? `retry`: a slow check is due
    /// (every 2 s); `chosen_back`: asks whether the chosen device is there.
    fn needs_opening(&self, retry: bool, chosen_back: impl FnOnce() -> bool) -> bool {
        should_open(self.stream.is_some(), self.broken.load(Ordering::Relaxed), self.fallback, retry, chosen_back)
    }
}

/// A device's stream is opened (again) when: it is not open (on the slow
/// check, every 2 s), it broke (at once), or the system default stands in
/// for the chosen device and that one is back (on the slow check).
fn should_open(open: bool, broken: bool, fallback: bool, retry: bool, chosen_back: impl FnOnce() -> bool) -> bool {
    if !open {
        return retry;
    }
    broken || (fallback && retry && chosen_back())
}

/// Which stream errors mean the stream is dead and has to be made again.
/// A glitch (xrun), a route change cpal followed by itself (the default
/// device changed) or a refused real-time priority keep the stream.
fn stream_is_dead(kind: cpal::ErrorKind) -> bool {
    !matches!(kind, cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied)
}

fn on_stream_error(what: &'static str, broken: Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| {
        if stream_is_dead(e.kind()) {
            log::warn!("{what} stream: {e}; opening it again");
            broken.store(true, Ordering::Relaxed);
        } else {
            log::debug!("{what} stream: {e}");
        }
    }
}

/// Open a side, keeping `device_trouble` (and the log) up to date.
fn open_side(
    shared: &Shared,
    bit: u8,
    what: &str,
    open: impl FnOnce(Arc<AtomicBool>) -> anyhow::Result<(cpal::Stream, bool)>,
) -> Side {
    let broken = Arc::new(AtomicBool::new(false));
    match open(broken.clone()) {
        Ok((stream, fallback)) => {
            if shared.device_trouble.fetch_and(!bit, Ordering::Relaxed) & bit != 0 {
                log::info!("{what}: working again");
            }
            Side { stream: Some(stream), broken, fallback }
        }
        Err(e) => {
            // said once, not on every retry
            if shared.device_trouble.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                log::error!("{what}: {e:#}");
            }
            Side { stream: None, broken, fallback: false }
        }
    }
}

/// The audio thread: open both devices, then every 500 ms open again the
/// one that broke, retry one that could not be opened (every 2 s), and go
/// back to the chosen device once it is plugged in again.
fn run_devices(
    shared: &Arc<Shared>,
    input: &str,
    output: &str,
    frames: &mpsc::Sender<Vec<i16>>,
    stopped: &std_mpsc::Receiver<()>,
) {
    // what the speakers play goes to the echo canceller through this queue
    let (far_tx, far_rx) = std_mpsc::sync_channel::<[i16; FRAME]>(FAR_QUEUE);
    let far_rx = Arc::new(Mutex::new(far_rx));
    let (mut mic, mut spk) = (Side::closed(), Side::closed());
    let mut ticks = 0u32;
    loop {
        let retry = ticks.is_multiple_of(RETRY_EVERY);
        if mic.needs_opening(retry, || named_device(true, input).is_some()) {
            // the old stream (and its cleaning thread) goes first: never
            // two streams on one device
            drop(mic.stream.take());
            mic = open_side(shared, MIC_DOWN, "microphone", |broken| {
                open_input(shared, input, frames.clone(), far_rx.clone(), broken)
            });
        }
        if spk.needs_opening(retry, || named_device(false, output).is_some()) {
            drop(spk.stream.take());
            spk = open_side(shared, SPEAKERS_DOWN, "speakers", |broken| open_output(shared, output, far_tx.clone(), broken));
        }
        match stopped.recv_timeout(WATCH) {
            Err(std_mpsc::RecvTimeoutError::Timeout) => ticks = ticks.wrapping_add(1),
            _ => break,
        }
    }
    drop(mic);
    drop(spk);
    shared.device_trouble.store(0, Ordering::Relaxed);
    shared.level.store(0, Ordering::Relaxed);
    shared.speaking.store(false, Ordering::Relaxed);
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
/// 20 ms (a key or click is shorter, even when it sounds like one), or when
/// a sound rises well over the room and holds for 30 ms (the hiss of "s",
/// "f", "sh" before a vowel, which RNNoise does not score as a voice). It
/// stays open 450 ms after the last voice so word ends and soft sounds are
/// kept, then fades out over 80 ms. Key presses, mouse clicks, fans and
/// the game in the background are not voices, so friends do not hear them.
///
/// The sound goes out 40 ms late: the gate decides on what it has heard
/// ahead, so it is already open when a word starts (without that, the
/// first 30 ms of every word were cut: "ello" for "hello").
struct Gate {
    gain: f32,
    hold: u32,
    /// frames of look-ahead (AHEAD in the app; other values in the tests)
    look: usize,
    open_at: f32,
    /// the last frame's voice score: a click lasts one frame, a voice more
    last: f32,
    before_last: f32,
    /// the frames heard but not yet let out (the look-ahead)
    ahead: VecDeque<[i16; FRAME]>,
    /// also open on a sound that rises well over the room (see ONSET_DB)
    onset: bool,
    /// the room's level between words (mean square, i16 units)
    floor: f32,
    /// frames in a row well over the room, and the first one's level
    loud_run: u32,
    run_first: f32,
    /// ONSET_DB, ONSET_FRAMES, ONSET_KEEP (other values in the tests)
    onset_db: f32,
    onset_frames: u32,
    keep_ratio: f32,
}

impl Gate {
    /// A sound this far over the room's level, for ONSET_FRAMES in a row,
    /// opens the gate for a moment, until the voice score takes over.
    /// RNNoise scores voiced sound: the hiss of "s", "sh", "f", "h" at the
    /// start of a word scores low, and the gate stayed shut until the
    /// vowel ("top" for "stop", "ish" for "fish"). A key or click is
    /// shorter than ONSET_FRAMES.
    const ONSET_DB: f32 = 12.0;
    const ONSET_FRAMES: u32 = 3;
    /// each frame of the run at least this share of the first one's energy
    /// (a key dies away; a hiss holds)
    const ONSET_KEEP: f32 = 0.25;
    /// quieter than this (-50 dBFS) is never a word start
    const ONSET_MIN: f32 = 104.0 * 104.0;
    /// how long such an opening lasts without a voice score behind it
    const ONSET_HOLD: u32 = 6;
    /// only the first 200 ms of a sound: the hiss before a vowel is not
    /// longer; a steady noise (a vacuum cleaner, music) is left to the
    /// voice score after that
    const ONSET_LONGEST: u32 = 20;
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
        Self::with(Self::AHEAD, Self::OPEN_AT, true)
    }

    fn with(look: usize, open_at: f32, onset: bool) -> Self {
        let ahead = std::iter::repeat_n([0i16; FRAME], look).collect();
        Self {
            gain: 0.0,
            hold: 0,
            look,
            open_at,
            last: 0.0,
            before_last: 0.0,
            ahead,
            onset,
            // the first frame heard sets it (a quieter one lowers it at once)
            floor: f32::MAX,
            loud_run: 0,
            run_first: 0.0,
            onset_db: Self::ONSET_DB,
            onset_frames: Self::ONSET_FRAMES,
            keep_ratio: Self::ONSET_KEEP,
        }
    }

    /// Take this frame in (with its voice score) and give back, in its
    /// place, the one from 40 ms ago, gated. (The app calls run_with; the
    /// tests that feed the gate directly call this.)
    #[cfg(test)]
    fn run(&mut self, voice: f32, frame: &mut [i16]) {
        let energy = energy(frame);
        self.run_with(voice, energy, frame);
    }

    /// As run, with the onset rule judging `energy`: the mean square of
    /// this frame before the noise was taken out. After RNNoise the room is
    /// near silence, so every key it lets through stood far over it; before,
    /// the room has its real level and only a sound well over that counts.
    fn run_with(&mut self, voice: f32, energy: f32, frame: &mut [i16]) {
        let mut heard = [0i16; FRAME];
        heard.copy_from_slice(frame);
        // the room's level: follows a quieter frame at once, a louder one
        // slowly (+8.6 dB a second), so speech does not become "the room"
        // ... and holds (a key or click dies away within a few ms: more
        // than 6 dB down from the run's first frame is not a word start)
        let loud = energy > Self::ONSET_MIN
            && energy > self.floor * 10f32.powf(self.onset_db / 10.0)
            && (self.loud_run == 0 || energy > self.run_first * self.keep_ratio);
        if loud && self.loud_run == 0 {
            self.run_first = energy;
        }
        self.loud_run = if loud { self.loud_run + 1 } else { 0 };
        self.floor = if energy < self.floor { energy.max(1.0) } else { self.floor * 1.02 };
        self.ahead.push_back(heard);
        if let Some(out) = self.ahead.pop_front() {
            frame.copy_from_slice(&out);
        }
        // open on two voice frames in a row (20 ms: a click is one), or on a
        // sure voice; while open, a softer voice keeps it open
        let sure = voice >= 0.97;
        let held = self.hold > 0 && voice >= Self::KEEP_AT;
        let started = voice >= self.open_at && self.last >= self.open_at;
        self.before_last = self.last;
        self.last = voice;
        if sure || held || started {
            self.hold = Self::HOLD_FRAMES - Self::AHEAD as u32 + self.look as u32;
        } else if self.onset
            && (self.onset_frames..=Self::ONSET_LONGEST).contains(&self.loud_run)
            && self.hold < Self::ONSET_HOLD + self.look as u32
        {
            // a word start the voice score does not see (yet): let the
            // frames waiting in the look-ahead through
            self.hold = Self::ONSET_HOLD + self.look as u32;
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

/// Mean square of a frame, in i16 units
fn energy(frame: &[i16]) -> f32 {
    frame.iter().map(|s| (*s as f32) * (*s as f32)).sum::<f32>() / frame.len() as f32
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
            let before = energy(frame);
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
            self.gain(shared, frame);
            if shared.gate.load(Ordering::Relaxed) {
                // the onset rule judges the frame as it was before the cleaning
                self.gate.run_with(voice, before, frame);
            }
        } else {
            self.gain(shared, frame);
        }
    }

    /// Automatic gain, on the cleaned voice
    fn gain(&mut self, shared: &Shared, frame: &mut [i16]) {
        if let Some(agc) = shared.agc.lock().as_mut() {
            let _ = agc.0.process_stream(frame, RATE as i32, 1);
        }
    }
}

/// Device audio of any size, channel count and rate in; 10 ms mono frames
/// at 48 kHz out. Runs in the microphone callback: after the first calls
/// (its buffers have grown to the device's size) it allocates nothing.
struct MicFramer {
    channels: usize,
    resampler: Resampler,
    mono: Vec<f32>,
    resampled: Vec<f32>,
}

impl MicFramer {
    fn new(channels: usize, rate: u32) -> Self {
        Self {
            channels: channels.max(1),
            resampler: Resampler::new(rate, RATE),
            mono: Vec::with_capacity(8192),
            resampled: Vec::with_capacity(16384),
        }
    }

    fn push(&mut self, data: &[f32], mut out: impl FnMut([f32; FRAME])) {
        self.mono.clear();
        let channels = self.channels;
        self.mono.extend(data.chunks(channels).map(|c| c.iter().sum::<f32>() / channels as f32));
        self.resampler.run(&self.mono, &mut self.resampled);
        let whole = self.resampled.len() / FRAME * FRAME;
        for frame in self.resampled[..whole].as_chunks::<FRAME>().0 {
            out(*frame);
        }
        self.resampled.drain(..whole);
    }
}

type FarQueue = Arc<Mutex<std_mpsc::Receiver<[i16; FRAME]>>>;

/// Open the microphone; the `bool`: the system default was taken because
/// the chosen one is not there.
fn open_input(
    shared: &Arc<Shared>,
    name: &str,
    frames: mpsc::Sender<Vec<i16>>,
    far: FarQueue,
    broken: Arc<AtomicBool>,
) -> anyhow::Result<(cpal::Stream, bool)> {
    let (device, fallback) = find_device(true, name).ok_or_else(|| anyhow::anyhow!("no microphone"))?;
    let supported = best_config(&device, true)?;
    log::info!("microphone: {:?} {:?}", device.description().map(|d| d.name().to_string()), supported);
    let format = supported.sample_format();
    let config = steady_config(&supported);
    let mut framer = MicFramer::new(config.channels as usize, config.sample_rate);
    shared.load_deep();

    // The device's callback only mixes to mono and resamples; the cleaning
    // (WebRTC, RNNoise, DeepFilterNet: up to a few ms per 10 ms) runs on its
    // own thread, so a slow moment there never makes the device drop audio.
    // The thread ends when the stream (and with it this sender) is dropped.
    let (raw_tx, raw_rx) = std_mpsc::sync_channel::<[f32; FRAME]>(RAW_QUEUE);
    {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("mic-clean".into())
            .spawn(move || clean_mic(&shared, &raw_rx, &frames, &far))
            .map_err(|e| anyhow::anyhow!("microphone thread: {e}"))?;
    }

    // never waits: a full queue drops the frame
    let mut handle = move |data: &[f32]| {
        framer.push(data, |frame| {
            let _ = raw_tx.try_send(frame);
        })
    };

    let err = on_stream_error("microphone", broken);
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(config, move |d, _| handle(d), err, None)?,
        cpal::SampleFormat::I16 => {
            let mut buf = Vec::with_capacity(8192);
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
    Ok((stream, fallback))
}

/// The microphone's cleaning thread: 10 ms frames, cleaned, at your volume,
/// measured for the meter, silenced when muted, then sent to the call.
fn clean_mic(
    shared: &Arc<Shared>,
    raw: &std_mpsc::Receiver<[f32; FRAME]>,
    frames: &mpsc::Sender<Vec<i16>>,
    far: &FarQueue,
) {
    let mut last_voice = Instant::now() - Duration::from_secs(10);
    // push to talk lets go a moment after the key: the cleaning is up to
    // 30 ms behind the key, and the last syllable often comes as you let go
    let mut ptt_seen = Instant::now() - Duration::from_secs(10);
    let mut chain = MicChain::new();
    while let Ok(samples) = raw.recv() {
        // what the speakers played since the last frame, for the echo
        // canceller, before this frame is cleaned
        {
            let far = far.lock();
            while let Ok(mut block) = far.try_recv() {
                shared.far_end(&mut block);
            }
        }
        let mut frame: Vec<i16> = samples.iter().map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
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

/// Open the speakers; the `bool` as for `open_input`.
fn open_output(
    shared: &Arc<Shared>,
    name: &str,
    far: std_mpsc::SyncSender<[i16; FRAME]>,
    broken: Arc<AtomicBool>,
) -> anyhow::Result<(cpal::Stream, bool)> {
    let (device, fallback) = find_device(false, name).ok_or_else(|| anyhow::anyhow!("no speakers"))?;
    let supported = best_config(&device, false)?;
    log::info!("speakers: {:?} {:?}", device.description().map(|d| d.name().to_string()), supported);
    let format = supported.sample_format();
    let config = steady_config(&supported);
    let channels = (config.channels as usize).max(1);
    let mut resampler = Resampler::new(RATE, config.sample_rate);
    let mut ready: VecDeque<f32> = VecDeque::with_capacity(8192);
    let mut resampled: Vec<f32> = Vec::with_capacity(4096);
    let mut block = [0i16; FRAME];
    let mut far_block = [0i16; FRAME];
    let mut block_f = [0f32; FRAME];
    let shared = shared.clone();

    let mut fill = move |out: &mut [f32]| {
        let need = out.len() / channels;
        while ready.len() < need {
            shared.mix_with_far(&mut block, &mut far_block);
            if shared.deafened.load(Ordering::Relaxed) {
                block.fill(0);
                far_block.fill(0);
            }
            // to the echo canceller, without waiting (it runs on the
            // microphone's thread); a full queue drops the block
            let _ = far.try_send(far_block);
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

    let err = on_stream_error("speaker", broken);
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(config, move |d, _| fill(d), err, None)?,
        cpal::SampleFormat::I16 => {
            let mut buf = Vec::with_capacity(8192);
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
    Ok((stream, fallback))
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

    /// The ring lights up with the first frame of voice played (not when
    /// the voice arrives, not seconds later), stays 300 ms after it, and a
    /// quiet hiss never lights it
    #[test]
    fn speaking_follows_what_is_played() {
        let shared = Shared::new();
        shared.add_call_peer(1, "a", 1.0);
        shared.add_call_peer(1, "hiss", 1.0);
        shared.add_peer("test", 1.0);
        let speaking = |id: &str| shared.call_voices().into_iter().find(|(p, _)| p == id).map(|(_, s)| s);
        let mut out = [0i16; FRAME];
        // waiting to start: heard, not yet played
        shared.push_peer("a", &[3000i16; FRAME * (START_TARGET - 1)]);
        shared.push_peer("hiss", &[60i16; FRAME * 200]);
        shared.mix(&mut out);
        assert_eq!(speaking("a"), Some(false));
        shared.push_peer("a", &[3000i16; FRAME * 40]);
        shared.mix(&mut out);
        assert_eq!(speaking("a"), Some(true));
        assert_eq!(speaking("hiss"), Some(false));
        // only people of a call
        assert_eq!(speaking("test"), None);
        // the voice stops: lit for the hold, then off
        shared.peers.lock().get_mut("a").unwrap().buf.clear();
        for _ in 0..SPEAKING_HOLD - 1 {
            shared.mix(&mut out);
        }
        assert_eq!(speaking("a"), Some(true));
        shared.mix(&mut out);
        assert_eq!(speaking("a"), Some(false));
    }

    /// Speakers 0.1 % faster than the sender (two devices, two clocks; a
    /// large difference): three minutes without the sound running out
    #[test]
    fn slower_sender_never_runs_out() {
        let shared = Shared::new();
        shared.add_call_peer(1, "a", 1.0);
        let mut out = [0i16; FRAME];
        for tick in 0..18_000 {
            // the sender's frames come in pairs every 20 ms, one missing
            // every 1000
            if tick % 2 == 0 {
                let n = if tick % 1000 == 0 { 1 } else { 2 };
                shared.push_peer("a", &vec![1000i16; FRAME * n]);
            }
            shared.mix(&mut out);
        }
        assert_eq!(shared.take_gaps(), vec![]);
        assert!(out.iter().all(|s| *s == 1000));
    }

    /// Your own voice in the sound test is played, but not given to the
    /// echo canceller (see `mix_with_far`); everyone else is
    #[test]
    fn own_voice_is_not_the_far_end() {
        let shared = Shared::new();
        shared.add_peer(LOOPBACK, 1.0);
        shared.add_call_peer(1, "friend", 1.0);
        shared.push_peer(LOOPBACK, &[1000i16; FRAME * START_TARGET * 2]);
        shared.push_peer("friend", &[300i16; FRAME * START_TARGET * 2]);
        let (mut out, mut far) = ([0i16; FRAME], [0i16; FRAME]);
        // the first frame fades in; the second plays as is
        shared.mix_with_far(&mut out, &mut far);
        shared.mix_with_far(&mut out, &mut far);
        assert!(out.iter().all(|s| *s == 1300));
        assert!(far.iter().all(|s| *s == 300));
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

    /// Leaving one call (or a join that finished too late) forgets only the
    /// people of that call: the next call, the test voice stay audible.
    #[test]
    fn leaving_a_call_keeps_the_next_ones_people() {
        let shared = Shared::new();
        shared.add_call_peer(1, "old", 1.0);
        shared.add_call_peer(2, "new", 1.0);
        shared.add_peer("\u{0}loopback", 1.0);
        // the old call's watcher removing someone who is now in the new call
        shared.add_call_peer(2, "both", 1.0);
        shared.remove_call_peer(1, "both");
        shared.clear_call_peers(1);
        let peers = shared.peers.lock();
        assert!(!peers.contains_key("old"));
        assert!(peers.contains_key("new") && peers.contains_key("both") && peers.contains_key("\u{0}loopback"));
    }

    /// The microphone callback's framing: any device buffer size, stereo,
    /// 44.1 kHz in; whole 10 ms frames at 48 kHz out, nothing lost.
    #[test]
    fn mic_framer_makes_whole_frames() {
        let mut framer = MicFramer::new(2, 44_100);
        let mut frames = 0usize;
        let mut level_ok = true;
        // 1 s of stereo audio, in odd buffer sizes (a device's "about 10 ms")
        let mut fed = 0usize;
        for size in [441usize, 512, 300, 1024, 77].iter().cycle() {
            if fed >= 44_100 {
                break;
            }
            let n = (*size).min(44_100 - fed);
            let data: Vec<f32> = std::iter::repeat_n([0.25f32, 0.75], n).flatten().collect();
            framer.push(&data, |f| {
                frames += 1;
                // left and right averaged (after the resampler's start)
                if frames > 2 {
                    level_ok &= f.iter().all(|s| (*s - 0.5).abs() < 1e-2);
                }
            });
            fed += n;
        }
        // 48 000 samples out, less the resampler's look-ahead: 99 or 100 frames
        assert!((99..=100).contains(&frames), "{frames} frames");
        assert!(level_ok);
        assert!(framer.resampled.len() < FRAME);
        // 48 kHz mono: straight through, frame by frame
        let mut same = MicFramer::new(1, RATE);
        let mut n = 0;
        same.push(&[0.1f32; FRAME * 3 + 5], |_| n += 1);
        assert_eq!((n, same.resampled.len()), (3, 5));
    }

    #[test]
    fn only_dead_streams_are_opened_again() {
        use cpal::ErrorKind as K;
        for kind in [K::DeviceNotAvailable, K::StreamInvalidated, K::BackendError, K::HostUnavailable] {
            assert!(stream_is_dead(kind), "{kind:?}");
        }
        for kind in [K::Xrun, K::DeviceChanged, K::RealtimeDenied] {
            assert!(!stream_is_dead(kind), "{kind:?}");
        }
        let broken = Arc::new(AtomicBool::new(false));
        let mut on_error = on_stream_error("test", broken.clone());
        on_error(cpal::Error::new(K::Xrun));
        assert!(!broken.load(Ordering::Relaxed));
        on_error(cpal::Error::new(K::DeviceNotAvailable));
        assert!(broken.load(Ordering::Relaxed));
    }

    #[test]
    fn devices_are_retried_and_followed_back() {
        let never = || -> bool { panic!("the device list is not read here") };
        // not open: tried again on the slow check only
        assert!(!should_open(false, false, false, false, never));
        assert!(should_open(false, false, false, true, never));
        // open and fine: left alone, the device list not even read
        assert!(!should_open(true, false, false, true, never));
        assert!(!should_open(true, false, false, false, never));
        // broke: at once, slow check or not
        assert!(should_open(true, true, false, false, never));
        // the default stands in: back to the chosen one when it is there
        assert!(!should_open(true, false, true, false, never));
        assert!(!should_open(true, false, true, true, || false));
        assert!(should_open(true, false, true, true, || true));
    }

    /// Shared set up as the controller does for an isolation level
    fn level(shared: &Arc<Shared>, isolation: u8) {
        shared.set_processing(true, (1..=2).contains(&isolation), true);
        shared.rnnoise.store(isolation >= 2, Ordering::Relaxed);
        shared.gate.store(isolation >= 2, Ordering::Relaxed);
        shared.set_ai(isolation >= 3);
    }

    /// The cost of cleaning one 10 ms frame at each level (WebRTC, RNNoise,
    /// gate, DeepFilterNet), on speech-like noise. No device needed.
    /// cargo test --release chain_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn chain_cost() {
        let frames = 3000; // 30 s
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 16) as i16 as f32 * 0.2) as i16
        };
        for (name, isolation) in [("off", 0u8), ("standard", 1), ("strong", 2), ("ai", 3)] {
            let shared = Shared::new();
            level(&shared, isolation);
            if isolation >= 3 {
                *shared.deep_model.lock() = Some(Box::new(DfTract::default()));
            }
            let mut chain = MicChain::new();
            let (mut total, mut worst) = (Duration::ZERO, Duration::ZERO);
            let mut over_budget = 0;
            for i in 0..frames {
                // a far-end block each frame, as in a call
                let mut far = [0i16; FRAME];
                far.iter_mut().for_each(|s| *s = noise() / 4);
                let mut frame: Vec<i16> = (0..FRAME).map(|n| if (i / 50) % 2 == 0 { noise() } else { (n as i16) % 7 }).collect();
                let t = Instant::now();
                shared.far_end(&mut far);
                chain.clean(&shared, &mut frame);
                let took = t.elapsed();
                total += took;
                worst = worst.max(took);
                if took > Duration::from_millis(10) {
                    over_budget += 1;
                }
            }
            println!(
                "{name:8}: {:6.0} us per 10 ms frame ({:4.1} % of one core), worst {:6} us, {over_budget} frames over 10 ms",
                total.as_micros() as f64 / frames as f64,
                total.as_secs_f64() / (frames as f64 * 0.01) * 100.0,
                worst.as_micros()
            );
        }
    }

    /// The real engine on this computer's own microphone and speakers:
    /// frames per second that reach the call at each level, device errors,
    /// and the process's CPU time. The speakers play silence.
    /// ZRZUR_REAL_DEVICES=1 [ZRZUR_SOAK_SECS=40] cargo test --release engine_on_real_devices -- --ignored --nocapture
    #[test]
    #[ignore]
    fn engine_on_real_devices() {
        if std::env::var("ZRZUR_REAL_DEVICES").is_err() {
            return;
        }
        let secs: u64 = std::env::var("ZRZUR_SOAK_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let shared = Shared::new();
            level(&shared, 0);
            shared.add_call_peer(1, "someone", 1.0);
            let (tx, mut rx) = mpsc::channel::<Vec<i16>>(64);
            let engine = start(shared.clone(), String::new(), String::new(), tx);
            let quarter = Duration::from_secs((secs / 4).max(2));
            for (name, isolation) in [("off", 0u8), ("standard", 1), ("strong", 2), ("ai", 3)] {
                level(&shared, isolation);
                shared.load_deep();
                let cpu0 = cpu_time();
                let t0 = Instant::now();
                let mut got = 0u64;
                while t0.elapsed() < quarter {
                    // someone talking in silence: the mix runs every 10 ms
                    shared.push_peer("someone", &[0i16; FRAME]);
                    if let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(10), rx.recv()).await {
                        got += 1;
                    }
                    while rx.try_recv().is_ok() {
                        got += 1;
                    }
                }
                let wall = t0.elapsed().as_secs_f64();
                let cpu = (cpu_time() - cpu0).as_secs_f64();
                println!(
                    "{name:8}: {:5.1} frames/s to the call (100 expected), device trouble {}, process CPU {:4.1} % of one core",
                    got as f64 / wall,
                    shared.device_trouble(),
                    cpu / wall * 100.0
                );
            }
            drop(engine);
        });
    }

    /// User + kernel CPU time of this process
    fn cpu_time() -> Duration {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::FILETIME;
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
            let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut a, mut b, mut k, mut u) = (zero, zero, zero, zero);
            unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
            let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) * 100;
            Duration::from_nanos(t(k) + t(u))
        }
        #[cfg(not(windows))]
        {
            Duration::ZERO
        }
    }

    #[test]
    fn ai_off_frees_a_model_waiting_for_the_microphone() {
        let shared = Shared::new();
        shared.set_ai(true);
        assert!(shared.deep.load(Ordering::Relaxed));
        shared.set_ai(false);
        assert!(!shared.deep.load(Ordering::Relaxed));
        assert!(shared.deep_model.lock().is_none());
    }

    #[test]
    fn gate_cuts_noise_and_keeps_voice() {
        // (voice score, sample) for each 10 ms in; what comes out 30 ms later
        let mut frames: Vec<(f32, i16)> = Vec::new();
        frames.extend([(0.1, 100); 3]); // quiet
        // a key press, no voice: a hit that dies away (12 dB each 10 ms)
        frames.extend([(0.05, 8000), (0.05, 2000), (0.05, 500), (0.05, 120)]);
        frames.extend([(0.1, 100); 3]);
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

    /// "stop", "fish": the hiss before the vowel scores low as a voice;
    /// it still comes out whole, from its first 10 ms. A steady noise that
    /// is not a voice opens the gate only at its start.
    #[test]
    fn gate_keeps_a_hiss_before_the_vowel() {
        let mut frames: Vec<(f32, i16)> = Vec::new();
        frames.extend([(0.02, 100); 10]);
        let hiss = frames.len();
        frames.extend([(0.1, 3000); 12]); // "s", 120 ms
        let vowel = frames.len();
        frames.extend([(0.95, 8000); 10]); // "top"
        frames.extend([(0.02, 0); 80]);
        let noise = frames.len();
        frames.extend([(0.05, 3000); 120]); // a vacuum cleaner, 1.2 s
        let mut gate = Gate::new();
        let out: Vec<[i16; FRAME]> = frames
            .iter()
            .map(|(voice, v)| {
                let mut f = [*v; FRAME];
                gate.run(*voice, &mut f);
                f
            })
            .collect();
        let at = |input: usize| out.get(input + Gate::AHEAD).copied().unwrap_or([0; FRAME]);
        for i in hiss..vowel {
            assert!(at(i).iter().all(|s| *s == 3000), "hiss frame {}", i - hiss);
        }
        for i in vowel..vowel + 10 {
            assert!(at(i).iter().all(|s| *s == 8000), "vowel frame {}", i - vowel);
        }
        // the noise: shut again within half a second of its start
        for i in noise + 50..frames.len() - Gate::AHEAD {
            assert!(at(i).iter().all(|s| *s == 0), "noise frame {}", i - noise);
        }
    }

    /// In a noisy room RNNoise leaves near silence between words, with a
    /// little of each key press left over. Judged after the cleaning, every
    /// such leftover stood far over that silence and opened the gate (the
    /// keys came through between words, -33 dB instead of -41 in the sound
    /// test); judged against the room as the microphone heard it, they are
    /// nothing.
    #[test]
    fn gate_judges_word_starts_against_the_real_room() {
        let room = 2000f32 * 2000.0;
        let mut gate = Gate::new();
        let mut opened = 0;
        for i in 0..300 {
            let key = i % 25 >= 20; // 50 ms of key press every 250 ms
            let (before, after) = if key { (room * 1.5, 600i16) } else { (room, 0) };
            let mut f = [after; FRAME];
            gate.run_with(0.05, before, &mut f);
            opened += f.iter().any(|s| *s != 0) as usize;
        }
        assert_eq!(opened, 0, "frames let through");
        // the same leftovers judged on themselves (the old way) open it
        let mut gate = Gate::new();
        let mut opened = 0;
        for i in 0..300 {
            let mut f = [if i % 25 >= 20 { 600i16 } else { 0 }; FRAME];
            gate.run(0.05, &mut f);
            opened += f.iter().any(|s| *s != 0) as usize;
        }
        assert!(opened > 0);
    }

    fn read_wav(path: &str) -> Vec<f32> {
        let bytes = std::fs::read(path).unwrap();
        let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        bytes[at..].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32768.0).collect()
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
            // (label, echo, WebRTC noise, auto gain, RNNoise, gate, DeepFilterNet):
            // the four levels as the app sets them; ZRZUR_CHAIN_PARTS=1 adds
            // each part alone, to find which one does what
            let mut setups = vec![
                ("off", true, false, true, false, false, false),
                ("standard", true, true, true, false, false, false),
                ("strong", true, true, true, true, true, false),
                ("ai", true, false, true, true, true, true),
            ];
            if std::env::var("ZRZUR_CHAIN_PARTS").is_ok() {
                setups.extend([
                    ("raw", false, false, false, false, false, false),
                    ("echo", true, false, false, false, false, false),
                    ("agc", false, false, true, false, false, false),
                    ("rnn", false, false, false, true, false, false),
                    ("rnn+gate", false, false, false, true, true, false),
                    ("df", false, false, false, true, false, true),
                    ("df+gate", false, false, false, true, true, true),
                    ("agc+df", false, false, true, true, false, true),
                    ("echo+df", true, false, false, true, false, true),
                    ("ai-noagc", true, false, false, true, true, true),
                ]);
            }
            // the chain before 2026-12-06 (gain before the cleaning, the gate
            // without the hiss rule), to compare
            setups.extend([("old-strong", true, true, true, true, true, false), ("old-ai", true, false, true, true, true, true)]);
            if std::env::var("ZRZUR_CHAIN_PARTS").is_ok() {
                // the new gain order with the old gate, and the reverse
                setups.extend([("nohiss-strong", true, true, true, true, true, false), ("oldgain-strong", true, true, true, true, true, false)]);
            }
            for (label, echo, webrtc_noise, agc, rnn, gate, deep) in setups {
                for (kind, input) in [("clean", &speech), ("noisy", &noisy)] {
                    let old = label.starts_with("old-");
                    let old_gain = old || label.starts_with("oldgain-");
                    let old_gate = old || label.starts_with("nohiss-");
                    let shared = Shared::new();
                    shared.set_processing(echo, webrtc_noise, agc);
                    if old_gain {
                        *shared.apm.lock() = Some(Apm(AudioProcessingModule::new(echo, agc, true, webrtc_noise)));
                        *shared.agc.lock() = None;
                    }
                    shared.rnnoise.store(rnn, Ordering::Relaxed);
                    shared.gate.store(gate, Ordering::Relaxed);
                    shared.deep.store(deep, Ordering::Relaxed);
                    if deep {
                        *shared.deep_model.lock() = Some(Box::new(DfTract::default()));
                    }
                    let mut chain = MicChain::new();
                    if old_gate {
                        chain.gate = Gate::with(Gate::AHEAD, Gate::OPEN_AT, false);
                    }
                    // ZRZUR_ONSET=<dB>,<frames>,<keep>: other hiss rules
                    if let Ok(v) = std::env::var("ZRZUR_ONSET") {
                        let p: Vec<f32> = v.split(',').map(|x| x.parse().unwrap()).collect();
                        (chain.gate.onset_db, chain.gate.onset_frames, chain.gate.keep_ratio) = (p[0], p[1] as u32, p[2]);
                    }
                    let mut out = Vec::with_capacity(input.len());
                    for chunk in input.as_chunks::<FRAME>().0 {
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
                    // against the next 150 ms of the same word (an overall
                    // change of level, as automatic gain makes, is not a cut)
                    let mut starts = 0;
                    let mut cut = 0;
                    let mut lost_db = 0f32;
                    for i in 15..voiced.len().saturating_sub(20) {
                        if voiced[i] && voiced[i - 15..i].iter().all(|v| !v) {
                            starts += 1;
                            let r = re[i..i + 5].iter().sum::<f32>() / re[i + 5..i + 20].iter().sum::<f32>().max(1e-9);
                            let o = oe[i..i + 5].iter().sum::<f32>() / oe[i + 5..i + 20].iter().sum::<f32>().max(1e-9);
                            let db = 10.0 * (o.max(1e-9) / r.max(1e-9)).log10();
                            lost_db += db.min(0.0);
                            if db < -6.0 {
                                cut += 1;
                            }
                        }
                    }
                    // word ends: the last 50 ms of speech before 150 ms
                    // without, against the 150 ms before them
                    let (mut ends, mut end_cut, mut end_lost) = (0, 0, 0f32);
                    for i in 20..voiced.len().saturating_sub(16) {
                        if voiced[i] && voiced[i + 1..i + 16].iter().all(|v| !v) {
                            ends += 1;
                            let r = re[i - 4..=i].iter().sum::<f32>() / re[i - 19..i - 4].iter().sum::<f32>().max(1e-9);
                            let o = oe[i - 4..=i].iter().sum::<f32>() / oe[i - 19..i - 4].iter().sum::<f32>().max(1e-9);
                            let db = 10.0 * (o.max(1e-9) / r.max(1e-9)).log10();
                            end_lost += db.min(0.0);
                            if db < -6.0 {
                                end_cut += 1;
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
                        "  {label:8} {kind}: starts cut {cut}/{starts} (avg {:5.1} dB) | ends cut {end_cut}/{ends} (avg {:5.1} dB) | highs {bright:+5.1} dB | between words {noise:6.1} dB | level {gain:+5.1} dB | delay {} ms",
                        lost_db / starts.max(1) as f32,
                        end_lost / ends.max(1) as f32,
                        lag * 10
                    );
                }
            }
        }
    }

    /// Word starts in `speech`, and how many of them `out` cuts (its first
    /// 50 ms more than 6 dB down), with the average loss; `out` is lined up
    /// first (whole frames late)
    fn word_starts(speech: &[f32], out: &[f32]) -> (usize, usize, f32) {
        let (re, oe) = (frame_energy(speech), frame_energy(out));
        let lag = (0..14)
            .max_by(|a, b| {
                let c = |l: usize| re.iter().zip(oe.iter().skip(l)).map(|(r, o)| (r * o).sqrt()).sum::<f32>();
                c(*a).total_cmp(&c(*b))
            })
            .unwrap();
        let oe: Vec<f32> = oe.iter().skip(lag).copied().chain(std::iter::repeat_n(0.0, lag)).collect();
        let peak = re.iter().cloned().fold(0f32, f32::max);
        let voiced: Vec<bool> = re.iter().map(|e| *e > peak * 1e-3).collect();
        let avg = |e: &[f32]| {
            let v: Vec<f32> = e.iter().zip(&voiced).filter(|(_, v)| **v).map(|(e, _)| *e).collect();
            v.iter().sum::<f32>() / v.len().max(1) as f32
        };
        let (rs, os) = (avg(&re), avg(&oe).max(1e-12));
        let (mut starts, mut cut, mut lost) = (0, 0, 0f32);
        for i in 15..voiced.len().saturating_sub(20) {
            if voiced[i] && voiced[i - 15..i].iter().all(|v| !v) {
                starts += 1;
                // against the rest of the same word (see chain_quality)
                let r = re[i..i + 5].iter().sum::<f32>() / re[i + 5..i + 20].iter().sum::<f32>().max(1e-9);
                let o = oe[i..i + 5].iter().sum::<f32>() / oe[i + 5..i + 20].iter().sum::<f32>().max(1e-9);
                let db = 10.0 * (o.max(1e-9) / r.max(1e-9)).log10();
                lost += db.min(0.0);
                if db < -6.0 {
                    cut += 1;
                    if std::env::var("ZRZUR_SHOW_CUTS").is_ok() {
                        let per: Vec<String> = (0..8)
                            .map(|k| format!("{:+.0}", 10.0 * ((oe[i + k] / os).max(1e-9) / (re[i + k] / rs).max(1e-9)).log10()))
                            .collect();
                        println!("    cut at {:.2} s: {db:.1} dB, per 10 ms: {}", (i - 100) as f32 / 100.0, per.join(" "));
                    }
                }
            }
        }
        (starts, cut, lost / starts.max(1) as f32)
    }

    /// What WebRTC's automatic gain does, 10 ms by 10 ms, to DeepFilterNet's
    /// cleaned voice around the first word starts (gain in dB, "." = silence)
    /// ZRZUR_SPEECH_DIR=<as chain_quality> cargo test --release agc_trace -- --ignored --nocapture
    #[test]
    #[ignore]
    fn agc_trace() {
        let Ok(dir) = std::env::var("ZRZUR_SPEECH_DIR") else { return };
        let mut speech = vec![0f32; RATE as usize];
        speech.extend_from_slice(&read_wav(&format!("{dir}/en.wav")));
        let shared = Shared::new();
        shared.set_processing(false, false, true);
        shared.rnnoise.store(true, Ordering::Relaxed);
        shared.deep.store(true, Ordering::Relaxed);
        let mut df = DfTract::default();
        let (mut noisy, mut enhanced) = (Array2::<f32>::zeros((1, FRAME)), Array2::<f32>::zeros((1, FRAME)));
        let mut line = String::new();
        for (n, chunk) in speech.as_chunks::<FRAME>().0.iter().enumerate().take(900) {
            for (d, s) in noisy.iter_mut().zip(chunk.iter()) {
                *d = *s;
            }
            df.process(noisy.view(), enhanced.view_mut()).unwrap();
            let mut frame: Vec<i16> = enhanced.iter().map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
            let before = frame.iter().map(|s| (*s as f32).powi(2)).sum::<f32>();
            if let Some(agc) = shared.agc.lock().as_mut() {
                let _ = agc.0.process_stream(&mut frame, RATE as i32, 1);
            }
            let after = frame.iter().map(|s| (*s as f32).powi(2)).sum::<f32>();
            let level = 10.0 * (before / FRAME as f32 / 1.07e9).max(1e-12).log10();
            line += &if level < -60.0 { " .".to_string() } else { format!(" {:+.0}", 10.0 * (after.max(1e-9) / before).log10()) };
            if n % 25 == 24 {
                println!("{:5.2}s{line}", (n as f32 - 124.0) / 100.0);
                line.clear();
            }
        }
    }

    /// Why the sound test keeps your own voice from the echo canceller
    /// (`mix_with_far`): with headphones your voice comes back about 120 ms
    /// later; given to the echo canceller as the far end, how much of your
    /// voice does it take away (it hears nothing of it in the microphone)?
    /// Per 10 ms frame against the same chain without the far end: frames
    /// more than 3 / 10 dB down (2026-12-06: en 203 / 128 of 754).
    /// ZRZUR_SPEECH_DIR=<as chain_quality> cargo test --release loopback_far_end -- --ignored --nocapture
    #[test]
    #[ignore]
    fn loopback_far_end() {
        let Ok(dir) = std::env::var("ZRZUR_SPEECH_DIR") else { return };
        for name in ["en.wav", "de.wav"] {
            let mut speech = vec![0f32; RATE as usize];
            speech.extend_from_slice(&read_wav(&format!("{dir}/{name}")));
            let run = |far: bool| {
                let shared = Shared::new();
                shared.set_processing(true, true, true);
                let mut chain = MicChain::new();
                let mut out: Vec<[i16; FRAME]> = Vec::new();
                for chunk in speech.as_chunks::<FRAME>().0 {
                    if far && out.len() >= 12 {
                        let mut block = out[out.len() - 12];
                        shared.far_end(&mut block);
                    }
                    let mut frame: Vec<i16> = chunk.iter().map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
                    chain.clean(&shared, &mut frame);
                    let mut f = [0i16; FRAME];
                    f.copy_from_slice(&frame);
                    out.push(f);
                }
                out
            };
            let (plain, looped) = (run(false), run(true));
            let energy = |f: &[i16; FRAME]| f.iter().map(|s| (*s as f32).powi(2)).sum::<f32>() / FRAME as f32;
            let peak = plain.iter().map(energy).fold(0f32, f32::max);
            let (mut voiced, mut down3, mut down10) = (0, 0, 0);
            for (a, b) in plain.iter().zip(&looped) {
                let (ea, eb) = (energy(a), energy(b));
                if ea > peak * 1e-3 {
                    voiced += 1;
                    let db = 10.0 * (eb.max(1e-9) / ea).log10();
                    down3 += (db < -3.0) as usize;
                    down10 += (db < -10.0) as usize;
                }
            }
            let flat: Vec<f32> = looped.iter().flatten().map(|s| *s as f32 / 32768.0).collect();
            write_wav(&format!("{dir}/{}_loopback_far.wav", name.trim_end_matches(".wav")), &flat);
            println!("{name}: speech frames {voiced}: >3 dB down {down3}, >10 dB down {down10}");
        }
    }

    /// The gate's look-ahead and opening score against word starts cut and
    /// key clicks let through (RNNoise in front, as at "Strong"):
    /// ZRZUR_SPEECH_DIR=<as chain_quality> cargo test --release gate_sweep -- --ignored --nocapture
    #[test]
    #[ignore]
    fn gate_sweep() {
        let Ok(dir) = std::env::var("ZRZUR_SPEECH_DIR") else { return };
        let fan = read_wav(&format!("{dir}/fan.wav"));
        let keys = read_wav(&format!("{dir}/keys.wav"));
        // RNNoise's cleaned frames and voice scores, once per input
        let denoise = |x: &[f32]| {
            let mut state = nnnoiseless::DenoiseState::new();
            let mut out = [0f32; FRAME];
            x.as_chunks::<FRAME>()
                .0
                .iter()
                .map(|c| {
                    let input: Vec<f32> = c.iter().map(|s| s * 32767.0).collect();
                    let v = state.process_frame(&mut out, &input);
                    let mut f = [0i16; FRAME];
                    for (o, s) in f.iter_mut().zip(out.iter()) {
                        *o = s.clamp(-32768.0, 32767.0) as i16;
                    }
                    (v, f)
                })
                .collect::<Vec<_>>()
        };
        let mut inputs = Vec::new();
        for name in ["en.wav", "de.wav"] {
            let clean = read_wav(&format!("{dir}/{name}"));
            let mut speech = vec![0f32; RATE as usize];
            speech.extend_from_slice(&clean);
            speech.extend(std::iter::repeat_n(0f32, RATE as usize / 2));
            let level = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
            let (vl, fl) = (level(&clean), level(&fan).max(1e-6));
            let noisy: Vec<f32> =
                speech.iter().enumerate().map(|(i, s)| s + fan[i % fan.len()] * vl / fl * 0.1 + keys[i % keys.len()] * 0.5).collect();
            let frames = denoise(&speech);
            let noisy_frames = denoise(&noisy);
            inputs.push((speech.clone(), frames));
            inputs.push((speech, noisy_frames));
        }
        // keys and the fan alone: how much of it gets out. Heavy typing:
        // press and release 80 ms apart, a body that rings 25 ms, every
        // 150-350 ms, loud (-12 dBFS peaks)
        let mut heavy = vec![0f32; RATE as usize * 10];
        let mut seed = 12345u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        };
        let mut t = 2000;
        while t + 8000 < heavy.len() {
            for (start, level) in [(t, 0.25f32), (t + 3840, 0.15)] {
                // the body: low noise (a key's thud has no pitch)
                let mut low = 0f32;
                for i in 0..2400 {
                    let s = i as f32 / RATE as f32;
                    let click = rnd() * (-s / 0.002).exp();
                    low = low * 0.9 + rnd() * 0.3;
                    let body = low * (-s / 0.025).exp();
                    heavy[start + i] += (click + body) * level;
                }
            }
            t += 7200 + ((rnd() + 1.0) * 4800.0) as usize;
        }
        let only_keys: Vec<f32> = (0..RATE as usize * 10).map(|i| fan[i % fan.len()] * 0.01 + keys[i % keys.len()] * 0.5).collect();
        let key_sets = [("light keys", denoise(&only_keys)), ("heavy keys", denoise(&heavy))];
        println!();
        for (look, onset) in [(4usize, false), (4, true), (6, false), (6, true)] {
            for open_at in [0.6f32] {
                let (mut starts, mut cut, mut lost) = (0, 0, 0f32);
                for (speech, frames) in &inputs {
                    let mut gate = Gate::with(look, open_at, onset);
                    let mut out = Vec::new();
                    for (v, f) in frames {
                        let mut f = *f;
                        gate.run(*v, &mut f);
                        out.extend(f.iter().map(|s| *s as f32 / 32768.0));
                    }
                    let (s, c, l) = word_starts(speech, &out);
                    starts += s;
                    cut += c;
                    lost += l * s as f32;
                }
                let leaks: Vec<String> = key_sets
                    .iter()
                    .map(|(what, frames)| {
                        let mut gate = Gate::with(look, open_at, onset);
                        let open = frames
                            .iter()
                            .filter(|(v, f)| {
                                let mut f = *f;
                                gate.run(*v, &mut f);
                                gate.gain > 0.1
                            })
                            .count();
                        format!("{what} {:4.1} %", open as f32 * 100.0 / frames.len() as f32)
                    })
                    .collect();
                println!(
                    "look {:3} ms open {open_at:.1} onset {onset:5}: starts cut {cut}/{starts} (avg {:5.1} dB) | open on {}",
                    look * 10,
                    lost / starts.max(1) as f32,
                    leaks.join(", ")
                );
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
            let samples: Vec<f32> = bytes[at..].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32768.0).collect();
            let mut denoise = nnnoiseless::DenoiseState::new();
            let (mut e_in, mut e_rn, mut e_df) = (0f32, 0f32, 0f32);
            let (mut t_rn, mut t_df, mut worst) = (0u128, 0u128, 0u128);
            let mut noisy = Array2::<f32>::zeros((1, FRAME));
            let mut enh = Array2::<f32>::zeros((1, FRAME));
            let mut out = [0f32; FRAME];
            let frames = samples.len() / FRAME;
            for chunk in samples.as_chunks::<FRAME>().0 {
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
            let samples: Vec<i16> = bytes[at..].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
            for loudness in [1.0f32, 0.2, 0.05] {
                let mut denoise = nnnoiseless::DenoiseState::new();
                let mut gate = Gate::new();
                let mut out = [0f32; FRAME];
                let (mut frames, mut open, mut loud, mut vad_max) = (0, 0, 0, 0f32);
                for chunk in samples.as_chunks::<FRAME>().0 {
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

