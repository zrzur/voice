# Zrzur Voice

<p>
  <a href="https://github.com/zrzur/voice/releases/latest"><img src="https://img.shields.io/github/v/release/zrzur/voice?label=release" alt="Latest release"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/github/license/zrzur/voice" alt="License: AGPL-3.0"></a>
</p>

[Download](https://github.com/zrzur/voice/releases/latest) · [What changed](./CHANGELOG.md) · [Website](https://zrzur.com) · [Official server](https://zrzur.cc/zrzur) · [Zrzur on GitHub](https://github.com/zrzur/zrzur)

**Talk with your friends while you play, in about 15 MB of memory.**

Zrzur Voice is a small voice app for [Zrzur](https://zrzur.com): your voice
rooms, the chat of the room you are in, and screen share. It is so light you
forget it is running, and your game never feels it.

<p align="center">
  <img src="docs/screenshots/rooms.png" width="260" alt="Zrzur Voice: servers and their voice rooms">
  <img src="docs/screenshots/live.png" width="260" alt="Zrzur Voice in a call, sharing the screen live at 1080p 60">
  <img src="docs/screenshots/settings-share.png" width="260" alt="Zrzur Voice settings: screen share quality and hide from streams">
</p>

| | |
|---|---|
| **~13 MB** | of memory while hidden, measured on a real account |
| **0 % CPU** | while hidden |
| **720p 30** | screen share, free for everyone; **1080p 60** with Zrzur Plus |

## What it is

Zrzur Voice is not a second Zrzur. It is a small companion to it: you sign in
with the same account and find only what you need while you play. Everything
else (big settings, designs, running a server) stays in the full Zrzur app.

## The problem

**Voice apps grew heavier than the games themselves.**

- **A whole browser in the background.** Most chat apps are built on a
  browser: hundreds of megabytes of memory and some CPU the whole time they
  are open, even when nobody talks.
- **You have to leave the game.** Want to see who is talking? Alt+Tab, the
  game minimises, sometimes it stutters or you lose the round.
- **Things pop over your screen.** Windows and notifications appear
  mid-match, and they show up in your stream too.

## Why we made it

**Because playing with friends should not cost your game its speed.**

Zrzur was made for friends and communities, and most of ours play together.
Playing and talking with a big app open beside the game, we felt it in every
frame.

So we made a small app that does one thing well: connect you to your friends'
voices and get out of your way. The same Zrzur account, the same voice rooms,
nothing new to learn.

## Memory

**Your friends' voices should not eat your computer.**

Zrzur Voice is written in Rust with [Slint](https://slint.dev) and
[LiveKit](https://livekit.io), not a browser. It draws itself, and the moment
you hide it, it hands its memory back to the system. Everything stays with
your game.

| | Memory |
|---|---|
| Zrzur Voice, hidden | ~13 MB |
| Zrzur Voice, in a call with the chat open | ~15 MB |
| A typical browser-based chat app | hundreds of MB |

Measured on Windows 11 (private memory). The optional AI noise isolation adds
about 50 MB while you are in a call.

## The app

### Voice rooms: open it, see who is there, join

<img src="docs/screenshots/rooms.png" width="300" align="right" alt="The list of servers and their voice rooms">

Your servers and only their voice rooms, with who is in each. One glance tells
you where your friends are; one click and you are in.

Rooms follow the server's permissions as the Zrzur app shows them: locked,
full and listen-only rooms are marked, and changes arrive live.

<br clear="right">

### In the room: everything in one place

<img src="docs/screenshots/call.png" width="300" align="right" alt="A call: the room, who is in it, share screen and the room's chat">

Who is in the room and whose mic is off, a ring around whoever talks, the
share button, and the room's chat with its last message. Mic, headphones,
settings and leave are always at hand.

**The room's chat.** What is said in the room stays in the room: a link, a
picture, "who is ready?". One click opens the chat to read, reply and react;
one click takes you back to the people.

<br clear="right">

### Screen share: at the quality you chose, first frame to last

<p>
  <img src="docs/screenshots/live.png" width="300" alt="Sharing the screen: Live, 1080p 60, Stop">
  <img src="docs/screenshots/settings-share.png" width="300" alt="Screen share quality: Best, Smooth, Light">
</p>

Everyone shares at 720p and 30 fps for free, and with Zrzur Plus at Full HD
and 60 fps. The share button asks what to share: a whole screen, or just one
app (only its window: your other windows, chats and notifications stay
private), each with a picture of what is on it, and how good: Best, Smooth or Light, each showing what it really is
on your account ("Best · 1080p 60"). The share key shares the screen or app you
picked last without asking, so a game stays in front. The graphics card
encodes, and the stream keeps its size and frame rate even when the screen
stands still.

**Hidden from your stream.** Zrzur Voice's windows can stay out of OBS and
recordings (Windows and macOS), so when you stream your game nobody reads your
messages.

### The tab and your keys: a small tab on the screen's edge

<img src="docs/screenshots/settings-side-button.png" width="300" align="right" alt="Side button settings: which edge, hide when clicking the game, keys">

A small dark tab sits flush with the edge of the screen (right, left or top),
covering nothing of the game. Click it, or press one, two or three keys you
choose, or a controller button, and the window slides out. Back in the game,
it tucks itself away. A dot on the tab tells you about new messages.

Also made for games: push to talk that leaves the key to your game, mute and
deafen keys, a person's volume or mute just for you, an overlay that shows
who is talking in a corner of your game, and a tray icon.

<br clear="right">

### Clear voice

The same sound as the Zrzur app's calls: the same RNNoise model, the same
input gate between words and the same limiter, in the same order. Noise
isolation at Off, Standard, Strong or AI (DeepFilterNet 3): keys, mouse
clicks, fans and the game stay out between your words. Echo cancellation and
automatic volume are on by default, and a music-quality mode sends 128 kbps
without voice filters. Settings has a sound test to hear yourself as friends
hear you.

## Stream quality

| | Screen share |
|---|---|
| Everyone | **720p 30**, free with any Zrzur account |
| Zrzur Plus | **1080p 60**, smooth Full HD in any server |

The server sets the limit for each account; the app never sends more than it
allows.

## How it works

1. **Sign in with Zrzur.** One click with the Zrzur app ("Continue with
   Zrzur", then Allow), or email and password, two-step codes included.
2. **Join a room and go back to your game.** The window hides; the small tab
   stays on the edge.
3. **Talk, type, share.** Push to talk if you like, write in the room's chat,
   share your screen.

## Questions

**Does it cost my game frames?**
That is exactly why we made it. Hidden, it draws nothing at 0 % CPU, and the
stream is encoded on the graphics card.

**Do I need a Zrzur account?**
Yes. You sign in with your Zrzur account and find your own servers and calls.

**Does it replace the Zrzur app?**
No, it is for voice while you play. Settings, designs and running a server
stay in the full Zrzur app.

**Is it free?**
Yes, and open source. Only the screen-share quality differs: 720p 30 for
everyone, 1080p 60 with Zrzur Plus.

**Windows, Mac, Linux?**
Yes, the same app on all three.

## Download

Installers for macOS (Apple silicon and Intel), Windows and Linux are on the
[releases page](https://github.com/zrzur/voice/releases). The apps are not
signed yet: on a Mac, right-click the app and choose Open the first time; on
Windows, choose More info → Run anyway.

## What is where

| Folder or file | What it is |
| --- | --- |
| [`src/`](./src) | The app, in Rust |
| [`ui/`](./ui) | The windows, written in Slint |
| [`crates/`](./crates) | Keys that work in other apps, and noise suppression |
| [`assets/`](./assets) | Icons and avatars |
| [`docs/`](./docs) | The pictures in this README |
| [`scripts/`](./scripts) | The macOS bundle, and memory measuring |
| [`.github/`](./.github) | Builds and tests that run on GitHub |
| [`build.rs`](./build.rs), [`Cargo.toml`](./Cargo.toml), [`Cargo.lock`](./Cargo.lock), [`.cargo/`](./.cargo) | Settings of the Rust build |
| [`CHANGELOG.md`](./CHANGELOG.md) | What changed in every version |
| [`LICENSE`](./LICENSE), [`NOTICE`](./NOTICE) | The licence, and where the code comes from |

## Build

```sh
cargo test --workspace --release
cargo build --release
zsh scripts/bundle-mac.sh   # macOS: target/Zrzur Voice.app
```

Linux needs the ALSA, X11, GTK and xkbcommon development packages (see
`.github/workflows/build.yml`). `ZRZUR_DEMO=main|call|ptt|login|mfa|handoff|settings`
shows sample data without an account.

The screenshots in this README are real, taken from Zrzur Voice on Windows 11.

## License

AGPL-3.0-only, see [LICENSE](LICENSE) and [NOTICE](NOTICE).
