<h1>
  <img src="assets/app_icon.svg" width="44" height="44" alt="" align="absmiddle">
  Eave
</h1>

A personal corner that opens beneath the MacBook notch. Rest the pointer on the
notch and a small panel drops down; move away and it is gone.

Written in Rust with [GPUI](https://github.com/zed-industries/gpui), talking to
AppKit and CoreAudio directly through `objc2`.

## What it does

- **Home row** with a greeting and today's date.
- **Audio section**, shown only while something is playing: the volume of each
  app, on its own.
  - Several apps share one row. Their icons stack; click the stack to bring the
    next app forward, scroll over it to change the front app's volume.
  - Click an app's name to mute it.
  - Volumes and mutes are remembered per app between launches.
- **A sheltering pair** to the left of the panel: a big sleepy shape and the
  small dot it looks after. They dance while audio plays and both doze off when
  everything is muted. Each time the panel opens, the dot is either blue or the
  same color as the big one.
- **Light and dark**, following the system unless you pick one from the menu
  bar item.
- **Menu bar item** with Appearance, Launch at Login and Quit. The app has no Dock icon.

## Requirements

- macOS 15 or later, on a Mac with a notch. On a display without one, a pill
  at the top center of the screen stands in for it.
- A Rust toolchain (edition 2024).

## Build and run

Install into `/Applications` and start it:

```bash
script/install
```

Build a debug bundle without installing:

```bash
script/bundle
```

The app has to run from a bundle: macOS only lets a bundled app ask for
permission to capture other apps' audio. The first time an app plays, macOS
asks for that permission once.

### Signing

`script/bundle` signs with a certificate named `Eave Local Signing` if the
keychain has one, and ad-hoc otherwise. With an ad-hoc signature macOS treats
every rebuild as a new app and asks for audio permission again, so a local
self-signed code signing certificate is worth creating once. Set
`CODESIGN_IDENTITY` to use a different identity.

## Layout

```
src/
  main.rs            startup, settings, window
  panel.rs           the notch trigger, the panel and its sections
  avatar.rs          the pair beside the panel
  home_section.rs    greeting and date
  audio_section.rs   per-app volume controls
  mixer.rs           which apps are playing and how loud each should be
  slider.rs          the volume slider
  menu_bar.rs        menu bar item, launch at login
  notch_window.rs    notch geometry, window placement
  settings.rs        what is remembered between launches
  theme.rs           light and dark colors, motion, type sizes
audio/               CoreAudio: process list, taps, realtime callback
assets/              app and menu bar icons
script/              bundle and install
```

### Adding a section

The panel knows nothing about what it shows. A section implements
`PanelSection` (see `src/panel.rs`) and is added in `src/main.rs`:

```rust
view.add_section(my_section, cx);
```

A section reports its height up front, and one that reports no height is left
out of the panel entirely. `src/home_section.rs` is the smallest example.

## How per-app volume works

Each app that plays gets a CoreAudio process tap. While its volume is
untouched the tap only listens, to tell sound from silence. Once its volume is
changed, the tap mutes the app's own playback and a realtime callback replays
the captured audio at the chosen volume.

Settings live in `~/Library/Application Support/Eave/settings.json`.

## Development

```bash
cargo clippy --all-targets
cargo test --workspace
```

## License

[MIT](LICENSE)
