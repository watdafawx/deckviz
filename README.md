# DeckViz

[![CI](https://github.com/watdafawx/deckviz/actions/workflows/ci.yml/badge.svg)](https://github.com/watdafawx/deckviz/actions/workflows/ci.yml)

> Unofficial. Not affiliated with or endorsed by Elgato / Corsair. "Stream Deck" is their trademark.

Download: [latest release](https://github.com/watdafawx/deckviz/releases/latest) (Windows 10/11, x64, Stream Deck 6.5+).

An audio visualizer and screensaver for the **Stream Deck XL** (8×4 keys). When the deck sits idle it
takes over the keys: a music visualizer while something plays, a screensaver when it's quiet. Press any
key and your normal profile comes back.

Rust, one small exe (CPU rendering by default, ~20 MB RAM; optional GPU path), run by a tiny Stream Deck
plugin that switches to a blank profile while it draws.

## Install

1. Download `com.deckviz.visualizer.streamDeckPlugin` from the latest release.
2. Double-click it. The Stream Deck app installs the plugin and the "Visualizer" profile.
3. DeckViz starts with the Stream Deck app. Its tray icon opens the settings.

Updates install themselves from GitHub releases (checked at start and every 12 hours; can be turned off
in Settings > When to show > Updates, or run from the tray menu).

## What it does

- **Visualizers**: Ripples, Spectrum, Oscilloscope (line or ring), Radial, Tunnel, Plasma, a music clock,
  plus light "classic" per-key effects.
- **Screensavers**: Clock (segments, LED dots, glow, analog), Matrix, Starfield, Aurora, Fireflies,
  Game of Life, Mystify, Fire, Snow.
- **Scenes**: stack layers on the deck, each on its own block of keys, with blend modes, opacity and
  "show when music plays / when quiet". Layers can be any visualizer or screensaver, scrolling text with
  `{title}` `{artist}` `{time}` tokens, album art, a volume meter, a picture or GIF, or media buttons
  (play/pause, next, volume...) that work without leaving the visualizer.
- **Pop-ups**: volume bar and Now Playing (album art, then the title in LED dots) over whatever runs.
- **Key gaps**: pictures can skip the bezels between keys (all detail) or keep their true shape.
- Focus timer, night mode (dim red clock), shuffle, presets, a Ctrl+Alt+N hotkey.

The settings window shows live previews of everything. It only runs while it's open, so the deck
itself stays light.

## Build

```
cd app
cargo build --release
```

`tools\install.ps1` builds the exe, copies it into `plugin\com.deckviz.visualizer.sdPlugin\bin` and
restarts the plugin. For development, link that plugin folder into
`%APPDATA%\Elgato\StreamDeck\Plugins\` and run `npm install` in it once. Builds running from a git
checkout never update themselves.

Useful flags: `deckviz.exe --settings`, `--render-test <dir>` (renders pop-ups and scenes to PNGs,
no deck needed), `--gpu-check`, `--bench <secs>`.

## Release

Bump the version in `app/Cargo.toml` and `plugin/.../manifest.json`, then push a tag `vX.Y.Z`.
The Release workflow builds the exe, packs the plugin (`.streamDeckPlugin`), writes `SHA256SUMS.txt`
and publishes them. Installed copies pick the new release up and verify it against the checksums.

## License

MIT
