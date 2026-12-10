//! Dedup hashes and ids, byte-identical to the Windows app.

use sha1::{Digest, Sha1};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn hex_upper(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// `"T"` + UPPERCASE hex SHA-1 of the UTF-8 text. Hashes the borrowed bytes without copying.
pub fn text_hash(text: &str) -> String {
    let mut h = Sha1::new();
    h.update(text.as_bytes());
    format!("T{}", hex_upper(&h.finalize()))
}

/// `"F"` + UPPERCASE hex SHA-1 of the UTF-8 paths joined with `"|"`.
pub fn files_hash<S: AsRef<str>>(files: &[S]) -> String {
    let mut h = Sha1::new();
    for (i, f) in files.iter().enumerate() {
        if i > 0 {
            h.update(b"|");
        }
        h.update(f.as_ref().as_bytes());
    }
    format!("F{}", hex_upper(&h.finalize()))
}

/// `"I"` + UPPERCASE hex SHA-1 of the BGRA pixel bytes + `"{w}x{h}"` (the size is appended to the hex digest
/// as text, as in `ClipboardWatcher.ToImageData`).
pub fn image_hash(bgra: &[u8], width: u32, height: u32) -> String {
    let mut h = Sha1::new();
    h.update(bgra);
    format!("I{}{}x{}", hex_upper(&h.finalize()), width, height)
}

/// A fresh item id: 32 lowercase hex characters (a random version-4 GUID in .NET's "N" format).
/// Randomness comes from the std hasher's per-process random keys mixed with a counter and the clock.
pub fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let mut bytes = [0u8; 16];
    for (half, chunk) in bytes.chunks_mut(8).enumerate() {
        // `RandomState::new()` is randomly keyed from the OS, so every call yields a distinct hasher.
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(n);
        hasher.write_u64(nanos);
        hasher.write_u8(half as u8);
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3F) | 0x80; // RFC 4122 variant
    let mut s = String::with_capacity(32);
    for b in bytes {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 15) as u32, 16).unwrap());
    }
    s
}
