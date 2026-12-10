//! File names, sizes and texts of a recording (pure, unit tested).

use std::path::{Path, PathBuf};

use stash_history::Timestamp;

use crate::record::Kind;

pub fn ext(kind: Kind) -> &'static str {
    match kind {
        Kind::Gif => "gif",
        Kind::Video => "mp4",
    }
}

/// `Recording yyyy-MM-dd HHmmss` (SPEC §4).
pub fn stem(t: &Timestamp) -> String {
    format!("Recording {}", t.format("%Y-%m-%d %H%M%S"))
}

/// `dir/stem.ext`, or `dir/stem (2).ext`, ... when that name is taken (two recordings in the same
/// second, or a cancelled one whose file is still being removed: AVAssetWriter refuses an
/// existing file).
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() && n < 1000 {
        path = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    path
}

/// The pill's clock: "m:ss", "h:mm:ss" from an hour on; fractions dropped.
pub fn clock(secs: f64) -> String {
    stash_history::format::duration(whole_seconds(secs))
}

/// The toast subtitle: `m:ss  ·  size`.
pub fn summary(secs: f64, bytes: u64) -> String {
    format!("{}  ·  {}", clock(secs), stash_history::format::size(bytes))
}

pub fn whole_seconds(secs: f64) -> u64 {
    if secs.is_finite() && secs > 0.0 { secs as u64 } else { 0 }
}

/// What the stream delivers for a region: `width`×`height` pixels of the source rectangle
/// `(x, y, w, h)` in display points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pixels {
    pub width: usize,
    pub height: usize,
    pub source: (f64, f64, f64, f64),
}

/// Full physical resolution of `(x, y, w, h)` points at `scale` pixels per point. Video
/// encoders need even sizes: `even` rounds down to even, at least 2. The source rectangle is
/// shrunk to match the pixel size exactly so no resampling blurs the picture.
pub fn pixels(rect: (f64, f64, f64, f64), scale: f64, even: bool) -> Pixels {
    let (x, y, w, h) = rect;
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let px = |v: f64| -> usize {
        let p = if v.is_finite() && v > 0.0 { (v * scale).round() as usize } else { 0 };
        if even { (p & !1).max(2) } else { p.max(1) }
    };
    let (width, height) = (px(w), px(h));
    Pixels { width, height, source: (x, y, width as f64 / scale, height as f64 / scale) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        let t = stash_history::parse_timestamp("2026-12-09T16:05:07.0000000+01:00").unwrap();
        assert_eq!(stem(&t), "Recording 2026-12-09 160507");
        assert_eq!(ext(Kind::Gif), "gif");
        assert_eq!(ext(Kind::Video), "mp4");
    }

    #[test]
    fn unique_names_skip_existing_files() {
        let dir = std::env::temp_dir().join(format!("stash-record-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique_path(&dir, "Recording x", "gif");
        assert_eq!(first, dir.join("Recording x.gif"));
        std::fs::write(&first, b"1").unwrap();
        let second = unique_path(&dir, "Recording x", "gif");
        assert_eq!(second, dir.join("Recording x (2).gif"));
        std::fs::write(&second, b"2").unwrap();
        assert_eq!(unique_path(&dir, "Recording x", "gif"), dir.join("Recording x (3).gif"));
        assert_eq!(unique_path(&dir, "Recording x", "mp4"), dir.join("Recording x.mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clock_text() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(-3.0), "0:00");
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(clock(9.99), "0:09");
        assert_eq!(clock(61.5), "1:01");
        assert_eq!(clock(180.0), "3:00");
        assert_eq!(clock(3600.0 + 62.0), "1:01:02");
    }

    #[test]
    fn toast_summary() {
        assert_eq!(summary(75.2, 1536), "1:15  ·  2 KB");
        assert_eq!(summary(3.0, 3 * 1024 * 1024 + 300_000), "0:03  ·  3.3 MB");
    }

    #[test]
    fn pixel_sizes() {
        // Retina: exact.
        let p = pixels((10.0, 20.0, 300.5, 200.0), 2.0, false);
        assert_eq!((p.width, p.height), (601, 400));
        assert_eq!(p.source, (10.0, 20.0, 300.5, 200.0));
        // Video: rounded down to even, source shrunk to match.
        let v = pixels((10.0, 20.0, 300.5, 200.0), 2.0, true);
        assert_eq!((v.width, v.height), (600, 400));
        assert_eq!(v.source, (10.0, 20.0, 300.0, 200.0));
        // Tiny and odd regions.
        let t = pixels((0.0, 0.0, 0.4, 1.0), 1.0, true);
        assert_eq!((t.width, t.height), (2, 2));
        let g = pixels((0.0, 0.0, 0.2, 3.0), 1.0, false);
        assert_eq!((g.width, g.height), (1, 3));
        // Garbage scale falls back to 1.
        assert_eq!(pixels((0.0, 0.0, 5.0, 5.0), 0.0, false).width, 5);
    }
}
