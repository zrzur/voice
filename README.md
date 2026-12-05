# Zrzur Voice

A small Zrzur app for voice only: your Zrzur rooms and calls, light enough to
leave running while you play. Built in Rust with [Slint](https://slint.dev)
and LiveKit, so it uses a few dozen MB of memory instead of a browser's
hundreds.

- **Same account, same rooms.** Sign in with the Zrzur app in one click
  (“Continue with Zrzur”, then Allow), or with email and password, two-step
  codes included.
- **Only the rooms you may use.** Rooms follow the server's permissions as the
  Zrzur app shows them: locked, full and listen-only rooms are marked, and
  changes arrive live.
- **Made for games.** Push to talk that leaves the key to your game, mute and
  deafen, a person's volume or mute just for you, and a tray icon.
- **Noise isolation.** Off, Standard, or Strong: a neural noise filter plus a
  voice gate that keeps keys, mouse clicks, fans and the game out between
  words. Settings has a sound test to hear yourself as friends hear you.

## Download

Installers for macOS (Apple silicon and Intel), Windows and Linux are on the
[releases page](https://github.com/zrzur/voice/releases). The apps are not
signed yet: on a Mac, right-click the app and choose Open the first time; on
Windows, choose More info → Run anyway.

## Build

```sh
cargo test --workspace --release
cargo build --release
zsh scripts/bundle-mac.sh   # macOS: target/Zrzur Voice.app
```

Linux needs the ALSA, X11, GTK and xkbcommon development packages (see
`.github/workflows/build.yml`). `ZRZUR_DEMO=main|call|ptt|login|mfa|handoff|settings`
shows sample data without an account.

## License

AGPL-3.0-only, see [LICENSE](LICENSE) and [NOTICE](NOTICE).
