//! Sharing your screen in the call, as the Zrzur app does: the whole screen,
//! at the best size and frame rate your account (Plus) or the server's level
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
    sid: TrackSid,
    pub limit: Limit,
}

impl Share {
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

/// Put your screen in the call. `screen`: which one (0 the main one).
pub async fn start(room: &Room, screen: usize, limit: Limit) -> anyhow::Result<Share> {
    let source = NativeVideoSource::new(
        VideoResolution { width: limit.width, height: limit.height },
        true,
    );
    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicU32::new(0));

    // the capturer lives on its own thread (it is not Send); it says at once
    // whether the screen can be taken
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    {
        let (source, stop, sent) = (source.clone(), stop.clone(), sent.clone());
        std::thread::Builder::new().name("screen-share".into()).spawn(move || {
            let mut options = DesktopCapturerOptions::new(DesktopCaptureSourceType::Screen);
            options.set_include_cursor(true);
            let Some(mut capturer) = DesktopCapturer::new(options) else {
                let _ = ready_tx.send(Err("This computer doesn't let Zrzur Voice see the screen.".into()));
                return;
            };
            // on a Mac the system's own picker asks which screen (and the
            // permission to record it): no source is chosen here
            let screens = if cfg!(target_os = "macos") { Vec::new() } else { capturer.get_source_list() };
            let chosen = screens.get(screen).or(screens.first()).cloned();
            if chosen.is_none() && !cfg!(target_os = "macos") {
                let _ = ready_tx.send(Err("No screen found to share.".into()));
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
            while !stop.load(Ordering::Relaxed) {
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
        Ok(publication) => Ok(Share { stop, sid: publication.sid(), limit }),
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
}
