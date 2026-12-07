//! Sharing your screen in the call, as the Zrzur app does: the whole screen
//! the person picks (`list_screens`, with a picture of each), at the best size and frame rate your account (Plus) or the server's level
//! allows (`GET /billing/entitlements`). The picture is taken by WebRTC's own
//! screen capturer (Windows Graphics Capture / DXGI, ScreenCaptureKit on a
//! Mac), turned to I420 here, made smaller when the screen is bigger than
//! allowed (the voice server drops a share above the limit), and coded by
//! the graphics card when there is one (H.264), so a game keeps its frames.

use livekit::options::{DegradationPreference, TrackPublishOptions, VideoCodec, VideoEncoderBackend, VideoEncoding};
use livekit::prelude::*;
use livekit::webrtc::desktop_capturer::{DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions, DesktopFrame};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How big and how smooth a share may be
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Limit {
    /// What everyone may share (the server's default without Plus or a level)
    pub const BASIC: Limit = Limit { width: 1280, height: 720, fps: 30 };

    /// From `GET /billing/entitlements`: `video_resolution: [w, h]`, `video_framerate`
    pub fn from_entitlements(v: &serde_json::Value) -> Limit {
        let res = v["video_resolution"].as_array();
        let w = res.and_then(|r| r.first()).and_then(|x| x.as_u64()).unwrap_or(1280) as u32;
        let h = res.and_then(|r| r.get(1)).and_then(|x| x.as_u64()).unwrap_or(720) as u32;
        let fps = v["video_framerate"].as_u64().unwrap_or(30) as u32;
        Limit { width: w.clamp(320, 3840), height: h.clamp(240, 2160), fps: fps.clamp(5, 120) }
    }

    /// The person's choice within it: 0 the best allowed, 1 smooth (720p at
    /// the allowed rate), 2 light (720p30, for a weak computer or line)
    pub fn pick(self, choice: u8) -> Limit {
        match choice {
            1 => Limit { width: self.width.min(1280), height: self.height.min(720), fps: self.fps },
            2 => Limit { width: self.width.min(1280), height: self.height.min(720), fps: self.fps.min(30) },
            _ => self,
        }
    }

    /// The bits a second: a little above the web app's, so a fast game
    /// stays sharp (screen pictures change all at once when the camera turns)
    pub fn bitrate(self) -> u64 {
        let pixels = self.width as u64 * self.height as u64;
        match (pixels, self.fps) {
            (p, f) if p <= 1280 * 720 && f <= 30 => 3_000_000,
            (p, _) if p <= 1280 * 720 => 5_000_000,
            (p, f) if p <= 1920 * 1080 && f <= 30 => 6_000_000,
            (p, f) if p <= 1920 * 1080 && f <= 60 => 10_000_000,
            (p, _) if p <= 1920 * 1080 => 14_000_000,
            // 1440p and up
            (_, f) if f <= 30 => 10_000_000,
            _ => 16_000_000,
        }
    }

    /// "1080p 60"
    pub fn label(self) -> String {
        format!("{}p {}", self.height, self.fps)
    }
}

/// The size a frame is sent at: the screen's, made smaller (same shape,
/// even sides) until it fits the limit
pub fn fit(w: u32, h: u32, limit: Limit) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let scale = (limit.width as f64 / w as f64).min(limit.height as f64 / h as f64).min(1.0);
    let even = |x: f64| ((x as u32) & !1).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

/// A share going on: stopping it takes the picture out of the call
pub struct Share {
    stop: Arc<AtomicBool>,
    /// The app's window that was shared is gone (closed)
    gone: Arc<AtomicBool>,
    sid: TrackSid,
    pub limit: Limit,
}

impl Share {
    /// The app shared was closed: the share has nothing left to show
    pub fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    /// Take the screen out of the call
    pub async fn end(self, room: &Room) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = room.local_participant().unpublish_track(&self.sid).await;
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The last picture sent: sent again when the screen has not changed, so
/// the share keeps its frame rate (Windows gives no new frame for a still
/// screen, and the others would see it fall to 0 fps)
type Last = Arc<Mutex<Option<VideoFrame<I420Buffer>>>>;

/// One frame from the screen into the call
fn send(frame: &DesktopFrame, source: &NativeVideoSource, limit: Limit, sent: &AtomicU32, started: Instant, last: &Last) {
    let (w, h) = (frame.width().max(0) as u32 & !1, frame.height().max(0) as u32 & !1);
    if w < 2 || h < 2 {
        return;
    }
    let mut full = I420Buffer::new(w, h);
    let (sy, su, sv) = full.strides();
    let (y, u, v) = full.data_mut();
    yuv_helper::argb_to_i420(frame.data(), frame.stride(), y, sy, u, su, v, sv, w as i32, h as i32);
    let (tw, th) = fit(w, h, limit);
    let buffer = if (tw, th) == (w, h) { full } else { full.scale(tw as i32, th as i32) };
    sent.store(tw << 16 | th, Ordering::Relaxed);
    let frame = VideoFrame {
        rotation: VideoRotation::VideoRotation0,
        timestamp_us: started.elapsed().as_micros() as i64,
        frame_metadata: None,
        buffer,
    };
    source.capture_frame(&frame);
    if let Ok(mut l) = last.lock() {
        *l = Some(frame);
    }
}

/// The screen did not change: the last picture again, with the time of now
fn send_again(source: &NativeVideoSource, started: Instant, last: &Last) {
    if let Ok(mut l) = last.lock() {
        if let Some(frame) = l.as_mut() {
            frame.timestamp_us = started.elapsed().as_micros() as i64;
            source.capture_frame(frame);
        }
    }
}

/// What is shared: a whole screen, or the window of one app
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Screen,
    Window,
}

impl Kind {
    fn source_type(self) -> DesktopCaptureSourceType {
        match self {
            Kind::Screen => DesktopCaptureSourceType::Screen,
            Kind::Window => DesktopCaptureSourceType::Window,
        }
    }
}

/// A screen or an app's window the person can pick to share
#[derive(Clone, Debug)]
pub struct Screen {
    pub kind: Kind,
    /// The capturer's id of it (kept in the settings for the share key)
    pub id: u64,
    /// "Screen 1", or the window's title
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// A small picture of what is on it now (RGBA, THUMB wide)
    pub thumb: Option<(u32, u32, Vec<u8>)>,
}

/// How wide the picture of a screen in the picker is
pub const THUMB: u32 = 320;

/// The most app windows offered (the ones in front first)
const MAX_WINDOWS: usize = 30;

/// The screens of this computer, the main one first, each with a small
/// picture of it. Takes one frame of each (a moment); call it off the UI
/// and the async threads. On a Mac the system asks instead: empty.
pub fn list_screens() -> Vec<Screen> {
    list(Kind::Screen)
}

/// The apps' windows that can be shared, in front first, each with a small
/// picture; Zrzur Voice's own windows are left out. Empty on a Mac.
pub fn list_windows() -> Vec<Screen> {
    list(Kind::Window)
}

fn list(kind: Kind) -> Vec<Screen> {
    if cfg!(target_os = "macos") {
        return Vec::new();
    }
    let options = || {
        let mut o = DesktopCapturerOptions::new(kind.source_type());
        o.set_include_cursor(false);
        o
    };
    let Some(lister) = DesktopCapturer::new(options()) else { return Vec::new() };
    let mut sources = lister.get_source_list();
    drop(lister);
    if kind == Kind::Window {
        sources.retain(|s| {
            let t = s.title();
            let t = t.trim();
            !t.is_empty() && !t.starts_with("Zrzur Voice")
        });
        sources.truncate(MAX_WINDOWS);
    }
    // pictures for the whole list within a few seconds at most: a window
    // that gives none in time is listed without one
    let budget = Instant::now() + Duration::from_secs(4);
    let wait = Duration::from_millis(if kind == Kind::Screen { 700 } else { 350 });
    let mut out = Vec::new();
    for (n, source) in sources.into_iter().enumerate() {
        let title = source.title();
        let name = match kind {
            Kind::Window => title.trim().to_string(),
            Kind::Screen if title.trim().is_empty() || title.trim().chars().all(|c| c.is_ascii_digit()) => {
                format!("Screen {}", n + 1)
            }
            Kind::Screen => format!("Screen {} \u{b7} {}", n + 1, title.trim()),
        };
        let mut item = Screen { kind, id: source.id(), name, width: 0, height: 0, thumb: None };
        if Instant::now() < budget {
            if let Some(mut capturer) = DesktopCapturer::new(options()) {
                let got: Arc<Mutex<Option<(u32, u32, (u32, u32, Vec<u8>))>>> = Arc::new(Mutex::new(None));
                let g = got.clone();
                capturer.start_capture(Some(source), move |result| {
                    if let Ok(frame) = result {
                        let (w, h) = (frame.width().max(0) as u32, frame.height().max(0) as u32);
                        if let (Some(t), Ok(mut slot)) = (thumbnail(&frame, THUMB), g.lock()) {
                            *slot = Some((w, h, t));
                        }
                    }
                });
                // the first frames can come late (Windows Graphics Capture)
                let until = (Instant::now() + wait).min(budget);
                while Instant::now() < until {
                    capturer.capture_frame();
                    if got.lock().map(|g| g.is_some()).unwrap_or(true) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if let Some((w, h, t)) = got.lock().ok().and_then(|mut g| g.take()) {
                    (item.width, item.height, item.thumb) = (w, h, Some(t));
                }
            }
        }
        out.push(item);
    }
    out
}

/// A screen's frame (BGRA) made `width` wide, as RGBA: each pixel the
/// mean of the block it stands for, so text stays readable
fn thumbnail(frame: &DesktopFrame, width: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (frame.width().max(0) as usize, frame.height().max(0) as usize);
    let stride = frame.stride() as usize;
    let data = frame.data();
    if w < 2 || h < 2 || data.len() < stride * (h - 1) + w * 4 {
        return None;
    }
    Some(shrink(data, w, h, stride, width))
}

/// BGRA (w x h, rows `stride` bytes apart) to RGBA `width` wide (box filter)
fn shrink(data: &[u8], w: usize, h: usize, stride: usize, width: u32) -> (u32, u32, Vec<u8>) {
    let tw = (width as usize).min(w).max(1);
    let th = (h * tw / w).max(1);
    let mut out = vec![0u8; tw * th * 4];
    for ty in 0..th {
        let (y0, y1) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (x0, x1) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1));
            // at most 4 x 4 samples a pixel: enough for a picture this small
            let (sy, sx) = (((y1 - y0) / 4).max(1), ((x1 - x0) / 4).max(1));
            let (mut b, mut g, mut r, mut n) = (0u32, 0u32, 0u32, 0u32);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let i = y * stride + x * 4;
                    b += data[i] as u32;
                    g += data[i + 1] as u32;
                    r += data[i + 2] as u32;
                    n += 1;
                    x += sx;
                }
                y += sy;
            }
            let o = (ty * tw + tx) * 4;
            out[o..o + 4].copy_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8, 255]);
        }
    }
    (tw as u32, th as u32, out)
}

/// Put your screen in the call. `what`: the screen or the app's window
/// picked (`list_screens`, `list_windows`); `None`, or a screen no longer
/// there: the main screen. An app no longer there is an error: never the
/// whole screen instead of one app.
pub async fn start(room: &Room, what: Option<(Kind, u64)>, limit: Limit) -> anyhow::Result<Share> {
    let source = NativeVideoSource::new(
        VideoResolution { width: limit.width, height: limit.height },
        true,
    );
    let stop = Arc::new(AtomicBool::new(false));
    let gone = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicU32::new(0));
    let kind = what.map(|(k, _)| k).unwrap_or(Kind::Screen);
    let wanted = what.map(|(_, id)| id);

    // the capturer lives on its own thread (it is not Send); it says at once
    // whether the screen can be taken
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    {
        let (source, stop, sent, gone) = (source.clone(), stop.clone(), sent.clone(), gone.clone());
        std::thread::Builder::new().name("screen-share".into()).spawn(move || {
            let mut options = DesktopCapturerOptions::new(kind.source_type());
            options.set_include_cursor(true);
            let Some(mut capturer) = DesktopCapturer::new(options) else {
                let _ = ready_tx.send(Err("This computer doesn't let Zrzur Voice see the screen.".into()));
                return;
            };
            // on a Mac the system's own picker asks which screen (and the
            // permission to record it): no source is chosen here
            let screens = if cfg!(target_os = "macos") { Vec::new() } else { capturer.get_source_list() };
            let found = screens.iter().find(|s| Some(s.id()) == wanted);
            let chosen = match kind {
                Kind::Screen => found.or(screens.first()).cloned(),
                Kind::Window => found.cloned(),
            };
            if chosen.is_none() && !cfg!(target_os = "macos") {
                let why = match kind {
                    Kind::Screen => "No screen found to share.",
                    Kind::Window => "That app is closed. Pick it again with the share button.",
                };
                let _ = ready_tx.send(Err(why.into()));
                return;
            }
            let started = Instant::now();
            let failed = Arc::new(AtomicBool::new(false));
            let fresh = Arc::new(AtomicBool::new(false));
            let last: Last = Arc::new(Mutex::new(None));
            let (f, fr, l, src) = (failed.clone(), fresh.clone(), last.clone(), source.clone());
            capturer.start_capture(chosen, move |result| match result {
                Ok(frame) => {
                    send(&frame, &src, limit, &sent, started, &l);
                    fr.store(true, Ordering::Relaxed);
                }
                Err(livekit::webrtc::desktop_capturer::CaptureError::Temporary) => {}
                Err(e) => {
                    log::debug!("screen frame: {e:?}");
                    f.store(true, Ordering::Relaxed);
                }
            });
            let _ = ready_tx.send(Ok(()));
            // one picture per frame time; a slow frame does not pile up
            let every = Duration::from_secs_f64(1.0 / limit.fps.max(1) as f64);
            let mut next = Instant::now();
            let mut checked = Instant::now() - Duration::from_secs(2);
            while !stop.load(Ordering::Relaxed) {
                // a frame failed: is the app's window still there (once a
                // second at most)? Closed: nothing more to show. Minimised
                // or busy: the last picture stays, as for a still screen.
                if kind == Kind::Window && failed.swap(false, Ordering::Relaxed) && checked.elapsed() > Duration::from_secs(1) {
                    checked = Instant::now();
                    if !capturer.get_source_list().iter().any(|s| Some(s.id()) == wanted) {
                        gone.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                fresh.store(false, Ordering::Relaxed);
                capturer.capture_frame();
                if !fresh.load(Ordering::Relaxed) {
                    send_again(&source, started, &last);
                }
                next += every;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
            if failed.load(Ordering::Relaxed) {
                log::info!("screen share: some frames could not be taken");
            }
        })?;
    }
    match tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(10))).await? {
        Ok(Ok(())) => {}
        Ok(Err(why)) => anyhow::bail!(why),
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            anyhow::bail!("The screen didn't start in time.");
        }
    }

    let track = LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source));
    let options = TrackPublishOptions {
        source: TrackSource::Screenshare,
        video_codec: VideoCodec::H264,
        video_encoder: VideoEncoderBackend::Hardware,
        video_encoding: Some(VideoEncoding { max_bitrate: limit.bitrate(), max_framerate: limit.fps as f64 }),
        simulcast: false,
        // the size and the frame rate chosen, both: LiveKit's default for a
        // screen keeps the size by dropping frames (60 fps fell to 0 and
        // back), which is wrong for games
        degradation_preference: Some(DegradationPreference::MaintainFramerateAndResolution),
        ..Default::default()
    };
    match room.local_participant().publish_track(LocalTrack::Video(track), options).await {
        Ok(publication) => Ok(Share { stop, gone, sid: publication.sid(), limit }),
        Err(e) => {
            stop.store(true, Ordering::Relaxed);
            anyhow::bail!("The call doesn't allow sharing your screen here ({e}).")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_big_screen_is_made_to_fit() {
        let l = Limit { width: 1920, height: 1080, fps: 60 };
        assert_eq!(fit(3840, 2160, l), (1920, 1080));
        assert_eq!(fit(2560, 1440, l), (1920, 1080));
        // an ultrawide keeps its shape
        assert_eq!(fit(3440, 1440, l), (1920, 802));
        assert_eq!(fit(1280, 720, l), (1280, 720));
        assert_eq!(fit(1365, 767, l), (1364, 766));
    }

    #[test]
    fn limits_from_the_account() {
        let l = Limit::from_entitlements(&serde_json::json!({"video_resolution": [1920, 1080], "video_framerate": 60}));
        assert_eq!(l, Limit { width: 1920, height: 1080, fps: 60 });
        assert_eq!(l.bitrate(), 10_000_000);
        assert_eq!(Limit::BASIC.bitrate(), 3_000_000);
        assert_eq!(l.pick(1), Limit { width: 1280, height: 720, fps: 60 });
        assert_eq!(l.pick(2).fps, 30);
        assert_eq!(Limit::from_entitlements(&serde_json::json!({})), Limit::BASIC);
        assert_eq!(l.label(), "1080p 60");
    }

    /// The picture of a screen keeps its shape, its colours (BGRA to RGBA)
    /// and the mean of what each pixel stands for
    #[test]
    fn a_screen_is_pictured_small() {
        let (w, h) = (1920usize, 1080usize);
        let stride = w * 4 + 64;
        let mut data = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * stride + x * 4;
                // left half blue, right half red
                data[i..i + 4].copy_from_slice(if x < w / 2 { &[255, 0, 0, 255] } else { &[0, 0, 255, 255] });
            }
        }
        let (tw, th, rgba) = shrink(&data, w, h, stride, THUMB);
        assert_eq!((tw, th), (320, 180));
        assert_eq!(rgba.len(), 320 * 180 * 4);
        assert_eq!(&rgba[..4], &[0, 0, 255, 255]);
        let right = (10 * 320 + 300) * 4;
        assert_eq!(&rgba[right..right + 4], &[255, 0, 0, 255]);
        // a screen smaller than the picture is not made bigger
        let (tw, th, _) = shrink(&data, 100, 50, stride, THUMB);
        assert_eq!((tw, th), (100, 50));
    }
}
