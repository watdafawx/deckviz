# DeckViz

[![CI](https://github.com/watdafawx/deckviz/actions/workflows/ci.yml/badge.svg)](https://github.com/watdafawx/deckviz/actions/workflows/ci.yml)

> Unofficial. Not affiliated with or endorsed by Elgato / Corsair. "Stream Deck" is their trademark.

Download: [latest release](https://github.com/watdafawx/deckviz/releases/latest) (Windows 10/11, x64, Stream Deck 6.5+).

DeckViz turns an idle **Stream Deck XL** (8 × 4 keys) into an audio visualizer while music plays and
a screensaver when it goes quiet. Press a regular key to return to your usual profile, or add scene
buttons for media controls you can use while DeckViz is active.

![Stream Deck XL render showing a glowing clock over Spectrum, then Aurora](docs/media/stream-deck-xl.gif)

*Stream Deck XL render from DeckViz’s live preview. The same 32-key scene shows Spectrum with the
demo beat and switches to Aurora in quiet mode while the clock stays visible.*

## Install

1. Download `com.deckviz.visualizer.streamDeckPlugin` from the latest release.
2. Double-click it. The Stream Deck app installs the plugin and the "Visualizer" profile.
3. DeckViz starts with the Stream Deck app. Its tray icon opens the settings.

Updates install themselves from GitHub releases (checked at start and every 12 hours; can be turned off
in Settings > When to show > Updates, or run from the tray menu).

## Features

- **Music visualizers and screensavers.** Try Spectrum, Ripples, line or ring Oscilloscope, Radial,
  Tunnel, Plasma, an audio-reactive clock, or lightweight per-key effects. When audio goes quiet,
  switch to a clock, Matrix, Starfield, Aurora, Fireflies, Game of Life, Mystify, Fire, or Snow.
- **Scene editor.** Drag and resize layers on the key grid. Set blend modes, opacity, and whether a
  layer shows during music, in quiet, or both. Combine effects with album art, images and GIFs,
  scrolling text with track and time tokens, or volume, loudness, and bass meters.
- **On-deck controls and pop-ups.** Add buttons for playback, volume, scene switching, or returning
  to your profile. Preview and customize the volume and Now Playing overlays in the Pop-ups tab.
- **Audio and timing.** Choose a Windows playback or recording device, check the live audio meter,
  and tune sensitivity and the silence delay. Set the key inactivity timeout or use **Show on deck now**.
- **Display and shortcuts.** Adjust brightness and frame rate, choose how images cross key gaps, or
  enable GPU rendering for music visualizers. Save effect presets, rotate effects with shuffle or
  **Ctrl+Alt+N**, schedule a dim red night clock, or start a focus countdown.

When the PC is locked or the display is off, DeckViz blanks the deck and stops drawing (turn that off
in Settings > When to show, or in the tray menu). In silence, a
clock with a plain background is drawn at 5 FPS.

## Settings preview

![DeckViz Settings showing the Clock over bars scene and its Clock, Aurora, and Spectrum layers](docs/media/settings.gif)

The settings window previews effects and scenes with live audio, a built-in demo beat, or quiet mode.

## Performance and memory

DeckViz v0.1.3 measured on Windows 11 with a Ryzen 9 5900X and an RTX 3080, with no Stream Deck attached.
CPU is the 10-second average as a percentage of total system CPU. RAM is the process working set.

| State | CPU | RAM |
| --- | ---: | ---: |
| Settings closed, background process idle | ~0.03% | 22–26 MiB |
| Settings open, live Visualizer preview | ~1.1% additional | 120–125 MiB additional |

Settings runs in a separate process. Closing the window stops the previews and releases its memory.

On a connected deck, rendering cost varies by effect and frame rate (30 FPS by default). Classic
per-key effects are the lightest. Optional GPU rendering reduces CPU work for music visualizers
and can add roughly 150–400 MB of memory while rendering. DeckViz releases those resources when it
hands the keys back. Screensavers render on the CPU. Run `deckviz.exe --bench <secs>` with a
Stream Deck XL attached to measure FPS, CPU, and memory per effect on your system.

## Effects gallery

Every built-in effect rendered on the Stream Deck XL’s 8 × 4 key grid. Visualizers use the built-in
demo beat and screensavers run in quiet mode.

### Music visualizers

| | | |
| --- | --- | --- |
| **Ripples**<br>![Ripples on the Stream Deck XL](docs/media/effects/music-hd-ripples.gif) | **Spectrum**<br>![Spectrum on the Stream Deck XL](docs/media/effects/music-hd-spectrum.gif) | **Oscilloscope · Line**<br>![Oscilloscope · Line on the Stream Deck XL](docs/media/effects/music-hd-scope.gif) |
| **Oscilloscope · Ring**<br>![Oscilloscope · Ring on the Stream Deck XL](docs/media/effects/music-hd-scope-ring.gif) | **Radial**<br>![Radial on the Stream Deck XL](docs/media/effects/music-hd-radial.gif) | **Tunnel**<br>![Tunnel on the Stream Deck XL](docs/media/effects/music-hd-tunnel.gif) |
| **Plasma**<br>![Plasma on the Stream Deck XL](docs/media/effects/music-hd-plasma.gif) | **Bars (classic)**<br>![Bars (classic) on the Stream Deck XL](docs/media/effects/music-bars.gif) | **Mirror (classic)**<br>![Mirror (classic) on the Stream Deck XL](docs/media/effects/music-mirror.gif) |
| **Pulse (classic)**<br>![Pulse (classic) on the Stream Deck XL](docs/media/effects/music-pulse.gif) | **Clock · Segments**<br>![Clock · Segments on the Stream Deck XL](docs/media/effects/music-cv-clock.gif) | **Clock · LED dots**<br>![Clock · LED dots on the Stream Deck XL](docs/media/effects/music-cv-clock-dots.gif) |
| **Clock · Big glow**<br>![Clock · Big glow on the Stream Deck XL](docs/media/effects/music-cv-clock-glow.gif) | **Clock · Analog**<br>![Clock · Analog on the Stream Deck XL](docs/media/effects/music-cv-clock-analog.gif) |  |

### Screensavers

| | | |
| --- | --- | --- |
| **Matrix**<br>![Matrix on the Stream Deck XL](docs/media/effects/quiet-ss-matrix.gif) | **Starfield**<br>![Starfield on the Stream Deck XL](docs/media/effects/quiet-ss-starfield.gif) | **Aurora**<br>![Aurora on the Stream Deck XL](docs/media/effects/quiet-ss-aurora.gif) |
| **Fireflies**<br>![Fireflies on the Stream Deck XL](docs/media/effects/quiet-ss-fireflies.gif) | **Game of Life**<br>![Game of Life on the Stream Deck XL](docs/media/effects/quiet-ss-life.gif) | **Mystify**<br>![Mystify on the Stream Deck XL](docs/media/effects/quiet-ss-mystify.gif) |
| **Fire**<br>![Fire on the Stream Deck XL](docs/media/effects/quiet-ss-fire.gif) | **Snow**<br>![Snow on the Stream Deck XL](docs/media/effects/quiet-ss-snow.gif) | **Plasma**<br>![Plasma on the Stream Deck XL](docs/media/effects/quiet-hd-plasma.gif) |
| **Rain (classic)**<br>![Rain (classic) on the Stream Deck XL](docs/media/effects/quiet-rain.gif) | **Waves (classic)**<br>![Waves (classic) on the Stream Deck XL](docs/media/effects/quiet-waves.gif) | **Twinkle (classic)**<br>![Twinkle (classic) on the Stream Deck XL](docs/media/effects/quiet-twinkle.gif) |
| **Clock · Segments**<br>![Clock · Segments on the Stream Deck XL](docs/media/effects/quiet-ss-clock.gif) | **Clock · LED dots**<br>![Clock · LED dots on the Stream Deck XL](docs/media/effects/quiet-ss-clock-dots.gif) | **Clock · Big glow**<br>![Clock · Big glow on the Stream Deck XL](docs/media/effects/quiet-ss-clock-glow.gif) |
| **Clock · Analog**<br>![Clock · Analog on the Stream Deck XL](docs/media/effects/quiet-ss-clock-analog.gif) | **Off**<br>![Off on the Stream Deck XL](docs/media/effects/quiet-off.gif) |  |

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
