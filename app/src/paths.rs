//! Where Stash keeps its data (SPEC §0).

use std::path::PathBuf;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// `~/Library/Application Support/Stash`, or `STASH_DATA_DIR` (tests, a second dev copy).
pub fn data() -> PathBuf {
    match std::env::var_os("STASH_DATA_DIR").filter(|v| !v.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => home().join("Library").join("Application Support").join("Stash"),
    }
}

pub fn images() -> PathBuf {
    data().join("images")
}

pub fn history() -> PathBuf {
    data().join("history.json")
}

pub fn settings() -> PathBuf {
    data().join("settings.toml")
}

pub fn log() -> PathBuf {
    data().join("stash.log")
}

pub fn lock() -> PathBuf {
    data().join("stash.lock")
}

/// `~/Pictures/Stash`: saved screenshots and recordings.
pub fn captures() -> PathBuf {
    home().join("Pictures").join("Stash")
}

pub fn ensure() -> std::io::Result<()> {
    std::fs::create_dir_all(images())
}
