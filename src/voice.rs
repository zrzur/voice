//! One voice call: the LiveKit room, the microphone track, and the people
//! we hear. Only microphone tracks are subscribed: cameras and shared
//! screens in the same room are never downloaded.

use crate::audio::{self, Shared, FRAME, RATE};
use futures_util::StreamExt;
use livekit::options::{AudioEncoding, TrackPublishOptions};
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug)]
pub enum CallEvent {
    /// Ids of the people speaking now (from the voice server)
    Speakers(Vec<String>),
    /// Ids of the people sharing their screen in this call now (the LIVE
    /// badge; the screens themselves are never downloaded)
    Sharing(Vec<String>),
    Reconnecting,
    Reconnected,
    Ended(String),
    /// What the voice server lets you do here: speak (Speak permission, no
    /// server mute, a speaker on a stage) and hear (Listen, no server deafen)
    Rights { speak: bool, hear: bool },
}

/// May our microphone be heard? From the voice token / live permission.
fn may_speak(p: &Option<livekit_protocol::ParticipantPermission>) -> bool {
    let mic = livekit_protocol::TrackSource::Microphone as i32;
    match p {
        None => true,
        Some(p) => p.can_publish && (p.can_publish_sources.is_empty() || p.can_publish_sources.contains(&mic)),
    }
}

fn may_hear(p: &Option<livekit_protocol::ParticipantPermission>) -> bool {
    p.as_ref().map(|p| p.can_subscribe).unwrap_or(true)
}

fn mic_published(room: &Room) -> Option<TrackSid> {
    room.local_participant()
        .track_publications()
        .into_values()
        .find(|p| p.source() == TrackSource::Microphone)
        .map(|p| p.sid())
}

/// Put the microphone in the call, or take it out, as the server allows.
async fn follow_rights(room: &Room, mic: &LocalAudioTrack, quality: Quality, speak: bool) {
    let published = mic_published(room);
    if speak && published.is_none() {
        if let Err(e) = room.local_participant().publish_track(LocalTrack::Audio(mic.clone()), publish_options(quality)).await {
            log::warn!("microphone not allowed in this call: {e}");
        }
    } else if !speak {
        if let Some(sid) = published {
            let _ = room.local_participant().unpublish_track(&sid).await;
        }
    }
}

pub struct Call {
    #[allow(dead_code)]
    pub channel: String,
    room: Arc<Room>,
    mic: LocalAudioTrack,
    engine: Option<audio::Engine>,
    /// Where the microphone's frames go (for a new engine on a device change)
    frames: mpsc::Sender<Vec<i16>>,
    /// This call's number among the people heard (see `audio::Peer`)
    tag: u64,
    tasks: Vec<JoinHandle<()>>,
    shared: Arc<Shared>,
}

/// Numbers the calls of this run (0 is "no call")
static NEXT_TAG: AtomicU64 = AtomicU64::new(1);

pub struct Devices {
    pub input: String,
    pub output: String,
}

/// Opus quality of what we send. Voice: the server's rate (64 kbps, more on
/// supercharged servers). Music: at least 128 kbps (its other difference, no
/// voice treatment, is the microphone chain's). No DTX in either: its
/// own silence detection clips the soft start and the fading end of words
/// (and our microphone chain already sends silence between words when the
/// gate is on, which Opus codes in very few bits anyway). RED always: a
/// lost packet is covered by the next one.
#[derive(Clone, Copy, Debug)]
pub struct Quality {
    pub bitrate: u64,
}

fn publish_options(q: Quality) -> TrackPublishOptions {
    TrackPublishOptions {
        source: TrackSource::Microphone,
        dtx: false,
        red: true,
        audio_encoding: Some(AudioEncoding { max_bitrate: q.bitrate }),
        ..Default::default()
    }
}

/// Who shares a screen in the room now, sorted (so a change is easy to see)
fn sharing(room: &Room) -> Vec<String> {
    let mut ids: Vec<String> = room
        .remote_participants()
        .into_values()
        .filter(|p| p.track_publications().values().any(|t| t.source() == TrackSource::Screenshare))
        .map(|p| p.identity().as_str().to_string())
        .collect();
    ids.sort();
    ids
}

fn subscribe_if_voice(publication: &RemoteTrackPublication) {
    if publication.kind() == TrackKind::Audio && publication.source() == TrackSource::Microphone {
        publication.set_subscribed(true);
    }
}

impl Call {
    // the join's parts, each from a different place in the controller
    #[allow(clippy::too_many_arguments)]
    pub async fn connect(
        channel: String,
        url: &str,
        token: &str,
        shared: Arc<Shared>,
        devices: Devices,
        volumes: HashMap<String, f32>,
        quality: Quality,
        events: mpsc::UnboundedSender<CallEvent>,
    ) -> anyhow::Result<Self> {
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 100);
        let mic = LocalAudioTrack::create_audio_track("microphone", RtcAudioSource::Native(source.clone()));

        let mut options = RoomOptions::default();
        options.auto_subscribe = false;
        options.adaptive_stream = false;
        options.dynacast = false;
        // two connections (send / receive), as the web app: on one shared
        // connection, other people's stereo Opus clashes with ours
        options.single_peer_connection = false;

        // join first, then add the microphone only if this room lets you
        // speak: in a listen-only room (no Speak, server mute, the audience
        // of a stage) the call still works and you hear everyone
        let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
        let (room, mut room_events) = Room::connect(url, token, options).await?;
        let room = Arc::new(room);
        let rights = room.local_participant().permission();
        let (speak, hear) = (may_speak(&rights), may_hear(&rights));
        follow_rights(&room, &mic, quality, speak).await;
        let speak = speak && mic_published(&room).is_some();
        let _ = events.send(CallEvent::Rights { speak, hear });

        // microphone frames -> the call
        let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<i16>>(32);
        let feeder = tokio::spawn(async move {
            while let Some(samples) = frame_rx.recv().await {
                let frame = AudioFrame {
                    data: samples.into(),
                    sample_rate: RATE,
                    num_channels: 1,
                    samples_per_channel: FRAME as u32,
                };
                if let Err(e) = source.capture_frame(&frame).await {
                    log::debug!("capture: {e}");
                }
            }
        });

        let engine = audio::start(shared.clone(), devices.input, devices.output, frame_tx.clone());

        // people already in the room
        for (_, p) in room.remote_participants() {
            for (_, publication) in p.track_publications() {
                subscribe_if_voice(&publication);
            }
        }

        let watcher = {
            let shared = shared.clone();
            let (room, mic) = (room.clone(), mic.clone());
            tokio::spawn(async move {
                let mut readers = Readers::default();
                let mut shared_screens = sharing(&room);
                let _ = events.send(CallEvent::Sharing(shared_screens.clone()));
                while let Some(event) = room_events.recv().await {
                    // a screen share started or stopped, someone came or went
                    if matches!(
                        event,
                        RoomEvent::Connected { .. }
                            | RoomEvent::TrackPublished { .. }
                            | RoomEvent::TrackUnpublished { .. }
                            | RoomEvent::ParticipantConnected(_)
                            | RoomEvent::ParticipantDisconnected(_)
                            | RoomEvent::Reconnected
                    ) {
                        let now = sharing(&room);
                        if now != shared_screens {
                            shared_screens = now;
                            let _ = events.send(CallEvent::Sharing(shared_screens.clone()));
                        }
                    }
                    match event {
                        RoomEvent::Connected { participants_with_tracks } => {
                            for (_, pubs) in participants_with_tracks {
                                pubs.iter().for_each(subscribe_if_voice);
                            }
                        }
                        RoomEvent::TrackPublished { publication, .. } => subscribe_if_voice(&publication),
                        RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), participant, publication } => {
                            if publication.source() != TrackSource::Microphone {
                                continue;
                            }
                            let id = participant.identity().as_str().to_string();
                            shared.add_call_peer(tag, &id, volumes.get(&id).copied().unwrap_or(1.0));
                            let s = shared.clone();
                            let who = id.clone();
                            let reader = tokio::spawn(async move {
                                let mut stream = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
                                while let Some(frame) = stream.next().await {
                                    s.push_peer(&who, &frame.data);
                                }
                            });
                            if let Some(old) = readers.insert(id, reader) {
                                old.abort();
                            }
                        }
                        RoomEvent::TrackUnsubscribed { participant, publication, .. } => {
                            if publication.source() == TrackSource::Microphone {
                                let id = participant.identity().as_str().to_string();
                                if let Some(r) = readers.remove(&id) {
                                    r.abort();
                                }
                                shared.remove_call_peer(tag, &id);
                            }
                        }
                        RoomEvent::ParticipantDisconnected(participant) => {
                            let id = participant.identity().as_str().to_string();
                            if let Some(r) = readers.remove(&id) {
                                r.abort();
                            }
                            shared.remove_call_peer(tag, &id);
                        }
                        RoomEvent::ActiveSpeakersChanged { speakers } => {
                            let ids = speakers.iter().map(|p| p.identity().as_str().to_string()).collect();
                            let _ = events.send(CallEvent::Speakers(ids));
                        }
                        // a moderator changed what you may do (server mute,
                        // a role, made you a stage speaker): follow it live
                        RoomEvent::ParticipantPermissionChanged { participant: Participant::Local(_), permission } => {
                            let speak = may_speak(&permission);
                            follow_rights(&room, &mic, quality, speak).await;
                            let speak = speak && mic_published(&room).is_some();
                            let _ = events.send(CallEvent::Rights { speak, hear: may_hear(&permission) });
                        }
                        RoomEvent::Reconnecting => {
                            let _ = events.send(CallEvent::Reconnecting);
                        }
                        RoomEvent::Reconnected => {
                            let _ = events.send(CallEvent::Reconnected);
                        }
                        RoomEvent::Disconnected { reason } => {
                            let _ = events.send(CallEvent::Ended(format!("{reason:?}")));
                            break;
                        }
                        _ => {}
                    }
                }
                for (_, r) in readers.drain() {
                    r.abort();
                }
            })
        };

        Ok(Self {
            channel,
            room,
            mic,
            engine: Some(engine),
            frames: frame_tx,
            tag,
            tasks: vec![feeder, watcher],
            shared,
        })
    }

    /// Stop the microphone and speakers and forget this call's people now
    /// (the room may take a moment longer to close).
    pub fn stop_audio(&mut self) {
        self.engine = None;
        self.shared.clear_call_peers(self.tag);
    }

    /// Another microphone or speakers, in the call: only the devices are
    /// opened again (the call, and what others see, stays as it is).
    pub fn set_devices(&mut self, devices: Devices) {
        // the old streams close before the new ones open
        self.engine = None;
        self.engine = Some(audio::start(self.shared.clone(), devices.input, devices.output, self.frames.clone()));
    }

    /// Mute shows as muted to everyone (the track stops sending).
    pub fn set_muted(&self, muted: bool) {
        if muted {
            self.mic.mute();
        } else {
            self.mic.unmute();
        }
    }

    /// The room (to share a screen in it)
    pub fn room(&self) -> Arc<Room> {
        self.room.clone()
    }

    pub async fn leave(self) {
        let _ = self.room.close().await;
        // the rest happens in drop
    }
}

/// Who is heard: one reading task per voice track. When the watcher is
/// stopped (the call ends), its readers stop with it, never left running.
#[derive(Default)]
struct Readers(HashMap<String, JoinHandle<()>>);

impl std::ops::Deref for Readers {
    type Target = HashMap<String, JoinHandle<()>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Readers {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for Readers {
    fn drop(&mut self) {
        for (_, t) in self.0.drain() {
            t.abort();
        }
    }
}

/// A call that ends in any way (left, a join no longer wanted, a leave that
/// took too long) stops its tasks and devices and forgets only its own people.
impl Drop for Call {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        self.stop_audio();
    }
}
