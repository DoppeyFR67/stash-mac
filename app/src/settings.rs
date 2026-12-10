//! `settings.toml`: hotkeys and remembered choices. A missing or broken file means defaults; a
//! broken value is logged and replaced by its default.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Show / hide the clipboard history. With GuluGuluBeam's PC layout this is Win+V.
    pub history_hotkey: String,
    /// Capture a region; stops a running recording. With GuluGuluBeam's PC layout: Win+Shift+S.
    pub capture_hotkey: String,
    /// Record the microphone along with system audio in MP4 recordings.
    pub record_microphone: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { history_hotkey: "ctrl+v".into(), capture_hotkey: "ctrl+shift+s".into(), record_microphone: false }
    }
}

const HEADER: &str = "# Stash settings (Stash > Settings… changes them). Hotkeys look like \"ctrl+v\", \"ctrl+shift+s\",\n\
# \"cmd+opt+v\" or \"f13\". After editing this file by hand, restart Stash (menu bar > Quit Stash).\n";

impl Settings {
    pub fn load(path: &Path) -> Settings {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) => {
                tracing::warn!("cannot read {}: {e}", path.display());
                return Settings::default();
            }
        };
        let mut s: Settings = match toml::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("{} is invalid, using defaults: {e}", path.display());
                return Settings::default();
            }
        };
        let d = Settings::default();
        for (value, default) in [(&mut s.history_hotkey, d.history_hotkey), (&mut s.capture_hotkey, d.capture_hotkey)] {
            if let Err(e) = Hotkey::parse(value) {
                tracing::warn!("hotkey {value:?}: {e}; using {default:?}");
                *value = default;
            }
        }
        s
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let body = toml::to_string(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, format!("{HEADER}{body}"))?;
        std::fs::rename(&tmp, path)
    }
}

/// Carbon modifier bits (`cmdKey`, `shiftKey`, `optionKey`, `controlKey`).
pub const MOD_CMD: u32 = 1 << 8;
pub const MOD_SHIFT: u32 = 1 << 9;
pub const MOD_OPTION: u32 = 1 << 11;
pub const MOD_CONTROL: u32 = 1 << 12;

/// A global hotkey: macOS virtual key code (ANSI position) plus Carbon modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub key_code: u32,
    pub modifiers: u32,
    key: char,
    fkey: u8,
}

impl Hotkey {
    pub fn parse(s: &str) -> Result<Hotkey, String> {
        let mut modifiers = 0;
        let mut key = None;
        for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
            match part.as_str() {
                "ctrl" | "control" => modifiers |= MOD_CONTROL,
                "shift" => modifiers |= MOD_SHIFT,
                "opt" | "option" | "alt" => modifiers |= MOD_OPTION,
                "cmd" | "command" => modifiers |= MOD_CMD,
                "" => return Err("empty part".into()),
                k if key.is_none() => key = Some(k.to_string()),
                k => return Err(format!("two keys ({k})")),
            }
        }
        let key = key.ok_or("no key")?;
        if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
            let code = fkey_code(n).ok_or_else(|| format!("unknown key f{n}"))?;
            return Ok(Hotkey { key_code: code, modifiers, key: 'F', fkey: n });
        }
        let mut chars = key.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { return Err(format!("unknown key {key:?}")) };
        let code = key_code(c).ok_or_else(|| format!("unknown key {key:?}"))?;
        if modifiers == 0 {
            return Err("a hotkey needs at least one modifier".into());
        }
        Ok(Hotkey { key_code: code, modifiers, key: c.to_ascii_uppercase(), fkey: 0 })
    }

    /// The hotkey for a key pressed with Carbon `modifiers` (a shortcut recorder). Letters and
    /// digits need ⌃, ⌥ or ⌘ (⇧ alone would take a capital letter away from typing); F-keys
    /// work alone.
    pub fn from_code(code: u32, modifiers: u32) -> Result<Hotkey, String> {
        let modifiers = modifiers & (MOD_CONTROL | MOD_OPTION | MOD_SHIFT | MOD_CMD);
        if let Some(n) = (1..=20).find(|&n| fkey_code(n) == Some(code)) {
            return Ok(Hotkey { key_code: code, modifiers, key: 'F', fkey: n });
        }
        let c = KEYS.chars().find(|&c| key_code(c) == Some(code)).ok_or("Use a letter, a digit or an F-key.")?;
        if modifiers & (MOD_CONTROL | MOD_OPTION | MOD_CMD) == 0 {
            return Err("Add ⌃, ⌥ or ⌘.".into());
        }
        Ok(Hotkey { key_code: code, modifiers, key: c.to_ascii_uppercase(), fkey: 0 })
    }

    /// The `settings.toml` spelling, which [`Hotkey::parse`] reads back.
    pub fn to_setting(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (bit, name) in [(MOD_CONTROL, "ctrl"), (MOD_OPTION, "opt"), (MOD_SHIFT, "shift"), (MOD_CMD, "cmd")] {
            if self.modifiers & bit != 0 {
                parts.push(name.into());
            }
        }
        parts.push(if self.fkey > 0 { format!("f{}", self.fkey) } else { self.key.to_ascii_lowercase().to_string() });
        parts.join("+")
    }

    /// For VoiceOver: "Control-Shift-S".
    pub fn spoken(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (bit, name) in [(MOD_CONTROL, "Control"), (MOD_OPTION, "Option"), (MOD_SHIFT, "Shift"), (MOD_CMD, "Command")] {
            if self.modifiers & bit != 0 {
                parts.push(name.into());
            }
        }
        parts.push(if self.fkey > 0 { format!("F{}", self.fkey) } else { self.key.to_string() });
        parts.join("-")
    }

    /// Menu-style label in macOS order: ⌃⌥⇧⌘ then the key.
    pub fn label(&self) -> String {
        let mut s = String::new();
        for (bit, sym) in [(MOD_CONTROL, '⌃'), (MOD_OPTION, '⌥'), (MOD_SHIFT, '⇧'), (MOD_CMD, '⌘')] {
            if self.modifiers & bit != 0 {
                s.push(sym);
            }
        }
        if self.fkey > 0 {
            s.push_str(&format!("F{}", self.fkey));
        } else {
            s.push(self.key);
        }
        s
    }
}

/// The keys a hotkey can use besides F1–F20.
const KEYS: &str = "abcdefghijklmnopqrstuvwxyz0123456789";

/// ANSI-position virtual key codes (`kVK_ANSI_*`).
fn key_code(c: char) -> Option<u32> {
    Some(match c.to_ascii_lowercase() {
        'a' => 0x00,
        's' => 0x01,
        'd' => 0x02,
        'f' => 0x03,
        'h' => 0x04,
        'g' => 0x05,
        'z' => 0x06,
        'x' => 0x07,
        'c' => 0x08,
        'v' => 0x09,
        'b' => 0x0B,
        'q' => 0x0C,
        'w' => 0x0D,
        'e' => 0x0E,
        'r' => 0x0F,
        'y' => 0x10,
        't' => 0x11,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '6' => 0x16,
        '5' => 0x17,
        '9' => 0x19,
        '7' => 0x1A,
        '8' => 0x1C,
        '0' => 0x1D,
        'o' => 0x1F,
        'u' => 0x20,
        'i' => 0x22,
        'p' => 0x23,
        'l' => 0x25,
        'j' => 0x26,
        'k' => 0x28,
        'n' => 0x2D,
        'm' => 0x2E,
        _ => return None,
    })
}

fn fkey_code(n: u8) -> Option<u32> {
    Some(match n {
        1 => 0x7A,
        2 => 0x78,
        3 => 0x63,
        4 => 0x76,
        5 => 0x60,
        6 => 0x61,
        7 => 0x62,
        8 => 0x64,
        9 => 0x65,
        10 => 0x6D,
        11 => 0x67,
        12 => 0x6F,
        13 => 0x69,
        14 => 0x6B,
        15 => 0x71,
        16 => 0x6A,
        17 => 0x40,
        18 => 0x4F,
        19 => 0x50,
        20 => 0x5A,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        let h = Hotkey::parse("ctrl+v").unwrap();
        assert_eq!((h.key_code, h.modifiers, h.label().as_str()), (0x09, MOD_CONTROL, "⌃V"));
        let s = Hotkey::parse("Ctrl + Shift + S").unwrap();
        assert_eq!((s.key_code, s.modifiers, s.label().as_str()), (0x01, MOD_CONTROL | MOD_SHIFT, "⌃⇧S"));
        assert_eq!(Hotkey::parse("cmd+opt+shift+ctrl+1").unwrap().label(), "⌃⌥⇧⌘1");
        assert_eq!(Hotkey::parse("f13").unwrap().label(), "F13");
        for bad in ["v", "ctrl+", "ctrl+v+s", "ctrl+é", "ctrl+f99", ""] {
            assert!(Hotkey::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn recorded_hotkeys() {
        let s = Hotkey::from_code(0x01, MOD_CONTROL | MOD_SHIFT).unwrap();
        assert_eq!(s, Hotkey::parse("ctrl+shift+s").unwrap());
        assert_eq!((s.to_setting().as_str(), s.spoken().as_str()), ("ctrl+shift+s", "Control-Shift-S"));
        let f = Hotkey::from_code(0x69, 0).unwrap();
        assert_eq!((f.label().as_str(), f.to_setting().as_str()), ("F13", "f13"));
        assert!(Hotkey::from_code(0x09, MOD_SHIFT).is_err(), "shift alone takes a capital letter");
        assert!(Hotkey::from_code(0x09, 0).is_err());
        assert!(Hotkey::from_code(0x31, MOD_CMD).is_err(), "space is not offered");
        // Every key round-trips through settings.toml.
        for c in KEYS.chars() {
            let h = Hotkey::from_code(key_code(c).unwrap(), MOD_CMD | MOD_OPTION).unwrap();
            assert_eq!(Hotkey::parse(&h.to_setting()).unwrap(), h, "{c}");
        }
        for n in 1..=20 {
            let h = Hotkey::from_code(fkey_code(n).unwrap(), MOD_SHIFT).unwrap();
            assert_eq!(Hotkey::parse(&h.to_setting()).unwrap(), h, "f{n}");
        }
    }

    #[test]
    fn settings_file() {
        let dir = std::env::temp_dir().join(format!("stash-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        assert_eq!(Settings::load(&path), Settings::default());
        let s = Settings { record_microphone: true, capture_hotkey: "cmd+shift+s".into(), ..Default::default() };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        std::fs::write(&path, "history_hotkey = \"v\"\nrecord_microphone = true\n").unwrap();
        let back = Settings::load(&path);
        assert_eq!((back.history_hotkey.as_str(), back.record_microphone), ("ctrl+v", true));
        std::fs::write(&path, "not toml [").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
