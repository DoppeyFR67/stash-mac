[← Back to the README](../README.md)

<div align="center">

<img src="../app/assets/icon-preview.png" width="128" height="128" alt="Stash app icon">

# Stash for macOS: developer guide

**Clipboard history, annotated screenshots and screen recording in one menu bar app.**<br>
Native Rust on AppKit. No Electron, no web view, no network, no account.

[![CI](https://github.com/DoppeyFR67/stash-mac/actions/workflows/ci.yml/badge.svg)](https://github.com/DoppeyFR67/stash-mac/actions/workflows/ci.yml)
[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-000000?logo=apple&logoColor=white)](#install)
[![Liquid Glass](https://img.shields.io/badge/macOS_26-Liquid_Glass-5AC8FA?logo=apple&logoColor=white)](#-feels-native)
[![Rust 2024](https://img.shields.io/badge/Rust-2024_edition-B7410E?logo=rust&logoColor=white)](../Cargo.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/DoppeyFR67/stash-mac)](https://github.com/DoppeyFR67/stash-mac/commits/main)

[Features](#features) · [Install](#install) · [Shortcuts](#shortcuts) · [Development](#development) · [How it works](#how-it-works) · [Spec](SPEC.md)

<br>

<img src="screenshots/history-light.png" width="400" alt="Clipboard history in light mode">&nbsp;&nbsp;<img src="screenshots/history-dark.png" width="400" alt="Clipboard history in dark mode">

</div>

---

## Features

### 📋 Clipboard history: <kbd>⌃</kbd><kbd>V</kbd>

- **Remembers text, images and files.** The last 500 items, with pins that never expire. Copying something again moves it back to the top instead of duplicating it.
- **Finds things fast.** Live search across text, file paths and source apps, plus **All · Pinned · Text · Images · Files** filters.
- **Pastes where you were.** <kbd>↩</kbd> pastes into the app you came from, <kbd>⇧</kbd><kbd>↩</kbd> as plain text, <kbd>⌘</kbd><kbd>1</kbd>–<kbd>9</kbd> picks an item directly.
- **Shows context.** The source app's icon and name, how long ago, image thumbnails, links in your link colour, and a colour swatch for hex codes like `#5AC8FA`.
- **Skips secrets.** Respects the [nspasteboard.org](http://nspasteboard.org) markers that password managers set (concealed, transient, auto-generated), so passwords never land in the history.

### ✂️ Region capture: <kbd>⌃</kbd><kbd>⇧</kbd><kbd>S</kbd>

- **Freezes every display** the moment you press the shortcut, so menus and tooltips stay put.
- **Pixel-exact selection.** Drag a region, click a window to take it whole, or click empty space for the full screen. A magnifier shows the pixel under the cursor and its hex colour.
- **Annotate in place.** Pen, Highlighter, Arrow, Rectangle, Text and Pixelate, in three sizes and a colour palette, with undo.
- **Copy or save.** <kbd>↩</kbd> or <kbd>⌘</kbd><kbd>C</kbd> copies (and adds the image to the history), <kbd>⌘</kbd><kbd>S</kbd> saves to `~/Pictures/Stash`.

### 🎬 Screen recording

- **One key from the capture toolbar:** <kbd>G</kbd> records a GIF, <kbd>M</kbd> an MP4.
- **GIF:** Stash's own encoder (changed-rectangle diffs, exact palette or median cut, LZW), up to 3 minutes.
- **MP4:** hardware HEVC with an H.264 fallback, system audio through ScreenCaptureKit, and your microphone if you turn it on.
- **A floating glass pill** with a timer, Stop, Cancel and the mic toggle. It and the red frame are left out of the recording.
- **Pointer stick:** a telescoping presenter's pointer for tutorials. Click to tap (with a sound), drag to draw trails that fade, right-click to put it away. It is part of the recording.

### 🫧 Feels native

- **Liquid Glass** (`NSGlassEffectView`) on macOS 26, with a vibrancy fallback on macOS 15.
- SF Pro, SF Symbols, continuous corners and your accent colour throughout.
- **Accessible:** every custom control has a VoiceOver label and state, and Stash follows Reduce Transparency, Increase Contrast and Reduce Motion.
- **Lives in the menu bar.** Opens at login through a LaunchAgent that restarts it after a crash, while **Quit** stays quit.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/settings-dark.png">
  <img src="screenshots/settings-light.png" width="500" alt="The Settings window">
</picture>
<br>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/toast-image-dark.png">
  <img src="screenshots/toast-image-light.png" width="350" alt="The toast shown after a screenshot is copied">
</picture>
</div>

## Install

There are no prebuilt releases yet, so you build Stash yourself. You need:

- macOS 15 or later (Liquid Glass needs macOS 26)
- [Rust](https://rustup.rs) stable (the workspace uses the 2024 edition)
- Xcode Command Line Tools (`xcode-select --install`)

```bash
git clone https://github.com/DoppeyFR67/stash-mac.git
cd stash-mac
cargo xtask deploy
```

`deploy` builds a release binary, bundles `~/Applications/Stash.app`, signs it, and starts it through the LaunchAgent `local.stash.mac`. The first run creates a self-signed code-signing identity in its own keychain, so the permissions you grant survive rebuilds.

### Permissions

Allow **Stash** in **System Settings → Privacy & Security** under:

| Permission | Why |
| --- | --- |
| Screen Recording | Freezing the screen for captures, and recording |
| Accessibility | Pasting into the app you were in |
| Paste from Other Apps | Reading the clipboard for the history (macOS asks the first time) |
| Microphone | Only if you turn the mic on in the recording pill |

## Shortcuts

| Global | |
| --- | --- |
| <kbd>⌃</kbd><kbd>V</kbd> | Show or hide the clipboard history |
| <kbd>⌃</kbd><kbd>⇧</kbd><kbd>S</kbd> | Capture a region, or stop a recording |

Both can be changed in **Settings…** (<kbd>⌘</kbd><kbd>,</kbd> from the menu bar icon) by pressing the new keys.

<details>
<summary><b>In the clipboard history</b></summary>

| Key | Action |
| --- | --- |
| <kbd>↑</kbd> <kbd>↓</kbd> · <kbd>PgUp</kbd> <kbd>PgDn</kbd> | Move the selection |
| <kbd>↩</kbd> | Paste |
| <kbd>⇧</kbd><kbd>↩</kbd> | Paste as plain text |
| <kbd>⌘</kbd><kbd>1</kbd>–<kbd>9</kbd> | Paste the Nth item |
| <kbd>⌘</kbd><kbd>P</kbd> | Pin or unpin |
| <kbd>⌫</kbd> · <kbd>⌘</kbd><kbd>⌫</kbd> | Remove the item |
| <kbd>Tab</kbd> · <kbd>⇧</kbd><kbd>Tab</kbd> | Cycle the filters |
| <kbd>Esc</kbd> | Clear the search, then close |
| anything else | Search |

</details>

<details>
<summary><b>While capturing</b></summary>

| Key | Action |
| --- | --- |
| <kbd>V</kbd> <kbd>P</kbd> <kbd>H</kbd> <kbd>A</kbd> <kbd>R</kbd> <kbd>T</kbd> <kbd>B</kbd> | Select, Pen, Highlighter, Arrow, Rectangle, Text, Pixelate |
| <kbd>↩</kbd> · <kbd>⌘</kbd><kbd>C</kbd> | Copy |
| <kbd>⌘</kbd><kbd>S</kbd> | Save |
| <kbd>⌘</kbd><kbd>Z</kbd> | Undo |
| <kbd>G</kbd> · <kbd>M</kbd> | Record a GIF · an MP4 |
| Right-click | Reset the selection, or close |
| <kbd>Esc</kbd> | Close |

</details>

## Configuration and data

Everything stays on your Mac:

| Path | Contents |
| --- | --- |
| `~/Library/Application Support/Stash/history.json` | The history (the same schema as Stash for Windows) |
| `~/Library/Application Support/Stash/images/` | Copied images as PNG |
| `~/Library/Application Support/Stash/settings.toml` | Shortcuts and preferences |
| `~/Library/Application Support/Stash/stash.log` | The log, capped at 1 MB |
| `~/Pictures/Stash/` | Saved screenshots and recordings |

```toml
# settings.toml: read at launch. Settings… writes it for you.
history_hotkey = "cmd+shift+v"
```

## Development

```bash
cargo test --workspace --release                       # tests
cargo clippy --workspace --release --all-targets       # lints
cargo build --release -p stash-mac --features snapshot # the snapshot tool…
target/release/stash --snapshot /tmp/stash-shots       # …renders every window to PNGs with made-up data
```

The screenshots on this page come from that snapshot tool. It draws only its own windows, so it needs no Screen Recording permission and never touches your real history.

<details>
<summary><b>All <code>cargo xtask</code> commands</b></summary>

On the Mac:

| Command | Does |
| --- | --- |
| `cargo xtask deploy` | Release build, bundle, sign, (re)start the LaunchAgent |
| `cargo xtask bundle` | `~/Applications/Stash.app` from `target/release`, signed |
| `cargo xtask install` | Install or refresh the LaunchAgent and (re)start Stash |
| `cargo xtask signing-identity` | Create the stable local code-signing identity |
| `cargo xtask icon` | Regenerate `target/AppIcon.icns` (ICNS written in Rust) |
| `cargo xtask logs [lines]` | Tail `stash.log` |

From another machine, with an SSH host alias `mac`, `cargo xtask mac sync | check | build | deploy | logs | stop | start` streams the sources to `~/src/stash-mac` and runs the same steps there. The pure crates (`stash-history`, `stash-gif`, `stash-geom`, `xtask`) build and test on Windows and Linux too.

</details>

## How it works

```
stash-mac
├── app/              objc2 AppKit app: clip/, capture/, record/, menu bar, Settings, hotkeys, toasts, snapshot
├── crates/
│   ├── history/      history.json store: dedup hashes, the 500-item limit, search, formatting
│   ├── gif/          GIF encoder: changed-rectangle diffs, exact palette or median cut, LZW
│   └── geom/         pointer-stick motion, annotation geometry, window placement, continuous corners
├── xtask/            sync, build, ICNS icon, bundle, sign, LaunchAgent
└── docs/SPEC.md      the behaviour spec
```

- **AppKit straight from Rust** through the [`objc2`](https://github.com/madsmtm/objc2) crates, with framework features trimmed to what the app uses. Only the app crate links macOS frameworks. The other crates are plain Rust, and CI tests them on Linux and Windows too.
- **Clipboard watching:** macOS has no clipboard-change notification, so Stash reads the pasteboard's change counter four times a second and reads the content, on a background thread, only when it changed.
- **Global hotkeys** use Carbon `RegisterEventHotKey`, so they need no Accessibility permission of their own.
- **Recording** uses ScreenCaptureKit into AVFoundation (HEVC, or H.264 where HEVC isn't available) or Stash's own GIF encoder. ScreenCaptureKit takes system audio before the output volume, so recordings don't depend on how loud your Mac is.

### A port of Stash for Windows

Stash began as a Windows app, and this is a ground-up native port. [`docs/SPEC.md`](SPEC.md) is the behaviour spec, derived from the Windows source: the Mac version matches it unless a **Mac** note says otherwise. The history file uses the same schema on both platforms. The main differences:

| | Windows | macOS |
| --- | --- | --- |
| Video codec | AV1 | HEVC, H.264 fallback |
| Clipboard changes | Listener notification | Change counter, polled at 4 Hz |
| Source app | Clipboard owner | Frontmost app when the copy is noticed |
| Window material | Acrylic | Liquid Glass |
| Shortcuts inside Stash | <kbd>Ctrl</kbd> | <kbd>⌘</kbd> |

## Contributing

Issues and pull requests are welcome. Before opening a PR, run the tests and clippy (above), and check the behaviour against [`docs/SPEC.md`](SPEC.md), updating it if you change what Stash does.

## License

[MIT](../LICENSE)
