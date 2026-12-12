<img src="docs/images/banner.webp" width="100%" alt="stash. Copy it. Snap it. Record it. Now on your Mac. A plastic pointing hand taps through a list of copied things.">

**Stash is a little Mac app that remembers everything you copy.** It takes screenshots and records your screen too.

You only need two shortcuts:

| Press | You get |
| :-- | :-- |
| <kbd>Control</kbd> + <kbd>V</kbd> | Everything you copied |
| <kbd>Control</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd> | A screenshot, GIF or video |

Don't like them? Change them in Settings.

<br>

<img src="docs/images/copy.webp" width="100%" alt="Copy now. Find it later. Searching the clipboard for the word cat.">

Text, pictures, files, links, colours. Type to search, press <kbd>Return</kbd> to paste, and pin the things you use all the time.

<br>

<img src="docs/images/snap.webp" width="100%" alt="Snap it. Scribble on it. A screenshot of a chat with an arrow drawn on it and a password blurred out.">

Drag a box or click a window. Draw, highlight, add arrows and text, or hide the bits nobody should see. Then hit **Copy**.

<br>

<img src="docs/images/record.webp" width="100%" alt="Record it. Point at stuff. The plastic hand draws a red circle around the sun during a recording.">

Make a GIF, or a video with sound. Turn on the pointing hand to tap and draw on your screen while you record. Yes, it makes a little tap sound.

<br>

## It stays on your Mac

- **No account and no internet.** Stash never sends anything anywhere.
- **Passwords are skipped** if your password manager marks them as private.
- **It keeps your last 500 things.** Pinned ones stay until you remove them.

## Get it

There's no download yet, so you build it yourself. You need macOS 15 or newer.

**1. Get the two free tools it needs:** [Rust](https://rustup.rs), and Apple's command line tools:

```bash
xcode-select --install
```

**2. Build and start Stash**

```bash
git clone https://github.com/DoppeyFR67/stash-mac.git
cd stash-mac
cargo xtask deploy
```

**3. Say yes when your Mac asks.** You can find these later in **System Settings → Privacy & Security**:

| Allow | So Stash can |
| :-- | :-- |
| Screen Recording | Take screenshots and record |
| Accessibility | Paste into the app you're using |
| Paste from Other Apps | Remember what you copy |
| Microphone | Record your voice, only if you turn it on |

That's it. Stash now lives in your menu bar.

## Want to help?

Bug reports and ideas are welcome in [Issues](https://github.com/DoppeyFR67/stash-mac/issues). If you write code, start with the [developer guide](docs/DEVELOPMENT.md).

<sub>Free to use and change under the <a href="LICENSE">MIT license</a>.</sub>
