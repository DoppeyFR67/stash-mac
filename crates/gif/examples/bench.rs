//! `cargo run -p stash-gif --release --example bench [WIDTH HEIGHT]` (default 1920x1080): encodes 60 frames of a
//! synthetic screen recording (flat UI + gradient header + scrolling text-like blocks + moving cursor, a few
//! identical frames and two full-screen photo-like changes) and prints ms per frame and the output size.

use stash_gif::GifEncoder;
use std::io::{self, Write};
use std::time::Instant;

struct Counter(usize);
impl Write for Counter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0 += b.len();
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    fn rect(&mut self, x0: usize, y0: usize, w: usize, h: usize, bgr: [u8; 3]) {
        for y in y0..(y0 + h).min(self.h) {
            for x in x0..(x0 + w).min(self.w) {
                let o = (y * self.w + x) * 4;
                self.px[o..o + 4].copy_from_slice(&[bgr[0], bgr[1], bgr[2], 255]);
            }
        }
    }

    /// Static desktop: light background, dark sidebar, gradient title bar (64 levels).
    fn ui(&mut self) {
        self.rect(0, 0, self.w, self.h, [245, 243, 242]);
        self.rect(0, 0, self.w / 8, self.h, [60, 52, 48]);
        for y in 0..self.h / 14 {
            let v = 255 - (y * 64 / (self.h / 14)) as u8;
            self.rect(self.w / 8, y, self.w, 1, [v, v / 2 + 100, 90]);
        }
    }

    /// Text-like block: lines of small glyph-ish rectangles with a few anti-aliasing greys.
    fn text(&mut self, x0: usize, y0: usize, w: usize, lines: usize, seed: usize) {
        self.rect(x0, y0, w, lines * 18, [250, 250, 250]);
        for l in 0..lines {
            let mut x = x0 + 6;
            let mut s = seed.wrapping_mul(2654435761).wrapping_add(l * 97);
            while x + 12 < x0 + w {
                s = s.wrapping_mul(1103515245).wrapping_add(12345);
                let gw = 4 + (s >> 16) % 7;
                let grey = 20 + ((s >> 20) % 4) as u8 * 30;
                self.rect(x, y0 + l * 18 + 3, gw, 11, [grey, grey, grey]);
                if (s >> 24).is_multiple_of(3) {
                    self.rect(x, y0 + l * 18 + 14, gw, 2, [150, 150, 150]);
                }
                x += gw + 3 + (s >> 28) % 4;
            }
        }
    }

    /// Full-screen photo-like frame: smooth diagonal gradients plus noise (tens of thousands of colours).
    fn photo(&mut self, phase: usize) {
        let mut s = 0x9E37_79B9u32 ^ phase as u32;
        for y in 0..self.h {
            for x in 0..self.w {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (s >> 29) as i32 - 3;
                let v = |a: usize, m: usize| ((a * 255 / m) as i32 + n).clamp(0, 255) as u8;
                let o = (y * self.w + x) * 4;
                self.px[o..o + 4].copy_from_slice(&[
                    v(x + phase * 40, self.w + 600),
                    v(y, self.h),
                    v(x + y, self.w + self.h),
                    255,
                ]);
            }
        }
    }
}

fn main() {
    let args: Vec<usize> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (w, h) = (args.first().copied().unwrap_or(1920), args.get(1).copied().unwrap_or(1080));
    let mut c = Canvas { w, h, px: vec![0; w * h * 4] };
    let mut enc = GifEncoder::new(Counter(0), w as u16, h as u16).unwrap();

    let mut stats: Vec<(&str, Vec<f64>)> = vec![
        ("first (full UI)", vec![]),
        ("partial (text+cursor)", vec![]),
        ("identical", vec![]),
        ("full-screen photo", vec![]),
        ("back to UI (full change)", vec![]),
    ];
    let t_all = Instant::now();
    for f in 0..60usize {
        let kind = match f {
            0 => 0,
            20 | 40 => 3,
            21 | 41 => 4,
            _ if f % 7 == 0 => 2,
            _ => 1,
        };
        match kind {
            0 | 4 => {
                c.ui();
                c.text(w / 8 + 40, h / 6, w / 2, 40, 1);
            }
            1 => {
                c.text(w / 8 + 40, h / 6, w / 2, 40, f); // scrolling text region changes every frame
                let cx = (f * 37) % (w - 20);
                c.rect(cx, h - 60, 12, 12, [30, 30, 220]); // cursor-like blob
                c.rect(w - 80, 20, 24, 24, [(f * 4) as u8, 200, 60]); // spinner-like corner element
            }
            2 => {}
            _ => c.photo(f),
        }
        let t = Instant::now();
        enc.push_frame(&c.px, w * 4, 7).unwrap();
        stats[kind].1.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let total = t_all.elapsed();
    let out = enc.finish().unwrap();

    println!("{w}x{h}, 60 frames, output {} bytes ({:.2} MiB)", out.0, out.0 as f64 / 1048576.0);
    let encode_ms: f64 = stats.iter().flat_map(|s| s.1.iter()).sum();
    println!(
        "encode total {:.1} ms = {:.2} ms/frame average (wall incl. synthetic content: {:.0} ms)",
        encode_ms,
        encode_ms / 60.0,
        total.as_secs_f64() * 1000.0
    );
    for (name, v) in &stats {
        if v.is_empty() {
            continue;
        }
        let avg = v.iter().sum::<f64>() / v.len() as f64;
        let max = v.iter().cloned().fold(0.0, f64::max);
        println!("  {name:<26} n={:<3} avg {avg:7.2} ms  max {max:7.2} ms", v.len());
    }
    println!("budget at 15 fps: 66.7 ms/frame");
}
