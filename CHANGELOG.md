# Changelog

Every version of Zrzur Voice, newest first. The files of each version are on its [release page](https://github.com/zrzur/voice/releases).

## [Unreleased]

**Security**
- A newer JSON library, which can no longer be stopped by crafted data.
- The installers are built with exact versions of every build tool from other projects, so a changed tag there cannot change our files.

**Changed**

- The README says what each folder is.

## [0.3.0] - 2026-12-12

**Game overlay (Windows)**
- While you are in a call, a see-through overlay over your game shows who is in the call and new messages. It never takes clicks away from the game.
- Shift + the key left of 1 (only while a game is in front) opens it: mute, deafen, share and leave, a clock, and three widgets you can move and pin: voice with a volume for each person, notifications, and the call's chat, where you can write.
- Esc, the same key or switching apps hands the keyboard back to the game. Widget places are saved per screen.
- In all seven languages, with Arabic mirrored.
- Light on memory: the overlay is made only for a call with it on and let go when the call ends (about 18 MB while open, back to idle after).

**Encrypted calls**
- Direct message and group calls that are end-to-end encrypted cannot be joined from Zrzur Voice yet. Instead of joining without hearing anything, it now says so and asks you to join in Zrzur on the web or desktop.

## [0.2.2] - 2026-12-07

**Your voice sounds like the Zrzur app**
- The microphone now goes through the same steps as Zrzur in the browser and on desktop: echo and level control, a low cut, the same noise filter (or the AI one), a soft limiter and a quiet-room gate. Background noise between words is cut far more.
- Noise filtering only runs while a filter level is on, so it uses no memory when it is off.

**Share one screen or one app**
- The share button opens a small window: pick **Screen** or **App**, with a picture of each, then press Enter.
- Next comes the quality: **Best**, **Smooth** for fast games, or **Light** to go easy on your PC.
- Want the same quality every time? Turn off **Settings → Screen share → Ask for the quality each time**, and the quality set there is used straight away.
- If you close the app you are sharing, sharing stops by itself and tells you why.

**Message alerts**
- When Zrzur Voice is minimised or in the background, a new message flashes its taskbar button and puts a dot with the count on the tray icon.
- Turn it off in **Settings → App → Message alerts**.

## [0.2.1] - 2026-12-07

**Screenshots show Zrzur Voice again**
- Hiding from captures is now your choice: **Settings → Screen share → Hide from screenshots and streams**. It starts **off**, so screenshots, recordings and screen shares show the app like any other window.
- Streaming? Turn it on, and OBS, recordings and screenshots leave Zrzur Voice out while you still see it (Windows, macOS).
- If you had 0.2.0, the option is switched off once for you (it was on for everyone before). Turn it back on any time; it stays as you set it.

**Fixes**
- The in-game overlay follows the setting straight away, not only the next time it appears.
- A settings file saved by another editor (with a byte-order mark) no longer resets all your settings.

## [0.2.0] - 2026-12-07

Talk with your friends while you play, in about 15 MB of memory.

**The room's chat**
- Every voice room has its chat inside the call: read, reply and react, then one click back to the people.

**A tab on the screen's edge**
- A small dark tab sits flush with the right, left or top edge, covering nothing of the game. Click it, or press keys you choose (up to three, or a controller button), and the window slides out; back in the game, it tucks itself away. A dot shows new messages.
- Show only one server if you like.

**Screen share**
- Share your screen into the room. Everyone shares at **720p 30**, Zrzur Plus at **1080p 60**.
- The stream holds the size and frame rate you chose, even when the screen stands still. Pick Best, Smooth or Light in the settings.
- **Hide from streams**: Zrzur Voice's windows stay out of OBS and recordings (Windows, macOS).

**The app**
- A resizable window, a live ring around whoever talks, a LIVE badge on whoever shares, a new overlay look.
- Windows: only one copy runs; starting it again shows the first window.

**Clearer, steadier calls**
- Smoother playback, whole words through noise isolation, and hear-yourself sounds as friends hear you.
- Microphones and speakers that are unplugged and come back keep working; picking a device takes effect again.
- Sturdier connection, bounded picture downloads, and settings brought back into range.

**Light**: about 13 MB of memory and 0 % CPU while hidden, about 15 MB in a call with the chat open (Windows 11).

## [0.1.2] - 2026-12-05

**Clearer voice**
- Words no longer lose their first syllable at the Strong and AI noise levels.
- Headsets and Bluetooth microphones that don't run at 48 kHz sound clean now (better sample rate conversion).
- Noise isolation starts at **Standard**, the same sound as the Zrzur app (Settings → Voice settings → Noise isolation).

**Overlay over games**
- See who's in the call and who's talking over full-screen games (Settings → Voice settings → Overlay).
- macOS: shows over full-screen games, and only the names show, with no dark box behind them.

**New: AI noise isolation** (DeepFilterNet 3), for typing and loud games, as an option.

## [0.1.1] - 2026-12-05

A small repair for Windows.

### What is new

- The window has one title bar, ours, instead of two
- The Zrzur icon shows in the taskbar

## [0.1.0] - 2026-12-05

The first version of Zrzur Voice: a small app for your voice rooms, for Windows, macOS and Linux.

[0.3.0]: https://github.com/zrzur/voice/releases/tag/v0.3.0
[0.2.2]: https://github.com/zrzur/voice/releases/tag/v0.2.2
[0.2.1]: https://github.com/zrzur/voice/releases/tag/v0.2.1
[0.2.0]: https://github.com/zrzur/voice/releases/tag/v0.2.0
[0.1.2]: https://github.com/zrzur/voice/releases/tag/v0.1.2
[0.1.1]: https://github.com/zrzur/voice/releases/tag/v0.1.1
[0.1.0]: https://github.com/zrzur/voice/releases/tag/v0.1.0
