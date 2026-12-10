//! Decodes the encoder's output with the `gif` crate and checks structure, timing, rectangles, transparency and
//! pixel fidelity.

use gif::{ColorOutput, DecodeOptions, DisposalMethod, Repeat};
use stash_gif::GifEncoder;
use std::io::Cursor;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

/// Tight (stride = w*4) BGRA image.
#[derive(Clone)]
struct Img {
    w: usize,
    h: usize,
    bgra: Vec<u8>,
}

impl Img {
    fn solid(w: usize, h: usize, rgb: [u8; 3]) -> Img {
        let mut bgra = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
        Img { w, h, bgra }
    }
    fn from_fn(w: usize, h: usize, mut f: impl FnMut(usize, usize) -> [u8; 3]) -> Img {
        let mut bgra = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let c = f(x, y);
                bgra.extend_from_slice(&[c[2], c[1], c[0], 255]);
            }
        }
        Img { w, h, bgra }
    }
    fn set(&mut self, x: usize, y: usize, rgb: [u8; 3]) {
        let o = (y * self.w + x) * 4;
        self.bgra[o..o + 3].copy_from_slice(&[rgb[2], rgb[1], rgb[0]]);
    }
    fn fill_rect(&mut self, x0: usize, y0: usize, w: usize, h: usize, rgb: [u8; 3]) {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                self.set(x, y, rgb);
            }
        }
    }
    fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let o = (y * self.w + x) * 4;
        [self.bgra[o + 2], self.bgra[o + 1], self.bgra[o]]
    }
}

fn encode(frames: &[(&Img, u16)]) -> Vec<u8> {
    let (w, h) = (frames[0].0.w, frames[0].0.h);
    let mut enc = GifEncoder::new(Vec::new(), w as u16, h as u16).unwrap();
    for (img, d) in frames {
        enc.push_frame(&img.bgra, w * 4, *d).unwrap();
    }
    enc.finish().unwrap()
}

struct Dec {
    left: usize,
    top: usize,
    w: usize,
    h: usize,
    delay: u16,
    dispose: DisposalMethod,
    transparent_index: Option<u8>,
    rgba: Vec<u8>,
    /// Canvas (RGBA, transparent black initially) after compositing this frame with disposal "keep".
    canvas: Vec<u8>,
}

fn decode(data: &[u8]) -> (usize, usize, Vec<Dec>) {
    let mut opts = DecodeOptions::new();
    opts.set_color_output(ColorOutput::RGBA);
    let mut d = opts.read_info(Cursor::new(data)).expect("valid GIF header");
    let (cw, ch) = (usize::from(d.width()), usize::from(d.height()));
    let mut canvas = vec![0u8; cw * ch * 4];
    let mut out = Vec::new();
    while let Some(f) = d.read_next_frame().expect("valid frame") {
        let (l, t, w, h) = (usize::from(f.left), usize::from(f.top), usize::from(f.width), usize::from(f.height));
        let rgba = f.buffer.to_vec();
        assert!(l + w <= cw && t + h <= ch, "frame outside the screen");
        for y in 0..h {
            for x in 0..w {
                let s = (y * w + x) * 4;
                if rgba[s + 3] != 0 {
                    let o = ((t + y) * cw + l + x) * 4;
                    canvas[o..o + 4].copy_from_slice(&rgba[s..s + 4]);
                }
            }
        }
        out.push(Dec {
            left: l,
            top: t,
            w,
            h,
            delay: f.delay,
            dispose: f.dispose,
            transparent_index: f.transparent,
            rgba,
            canvas: canvas.clone(),
        });
    }
    (cw, ch, out)
}

fn assert_canvas_eq(img: &Img, dec: &Dec) {
    for y in 0..img.h {
        for x in 0..img.w {
            let o = (y * img.w + x) * 4;
            assert_eq!(&dec.canvas[o..o + 3], &img.rgb(x, y), "pixel ({x},{y})");
            assert_eq!(dec.canvas[o + 3], 255, "pixel ({x},{y}) left uncovered");
        }
    }
}

/// Mean absolute RGB error between canvas and image.
fn mean_error(img: &Img, dec: &Dec) -> f64 {
    let mut sum = 0u64;
    for y in 0..img.h {
        for x in 0..img.w {
            let o = (y * img.w + x) * 4;
            let p = img.rgb(x, y);
            for c in 0..3 {
                sum += u64::from(dec.canvas[o + c].abs_diff(p[c]));
            }
        }
    }
    sum as f64 / (img.w * img.h * 3) as f64
}

/// Walks the raw stream and checks the block structure; returns the number of frames.
fn walk(data: &[u8]) -> usize {
    assert_eq!(&data[..6], b"GIF89a");
    assert_eq!(data[10], 0x70, "packed byte: no global colour table");
    assert_eq!(&data[13..16], &[0x21, 0xFF, 11]);
    assert_eq!(&data[16..27], b"NETSCAPE2.0");
    assert_eq!(&data[27..32], &[3, 1, 0, 0, 0]);
    let mut p = 32;
    let mut frames = 0;
    loop {
        match data[p] {
            0x3B => {
                assert_eq!(p, data.len() - 1, "trailer must be the last byte");
                return frames;
            }
            0x21 => {
                assert_eq!(&data[p + 1..p + 3], &[0xF9, 4]);
                let packed = data[p + 3];
                assert_eq!((packed >> 2) & 7, 1, "disposal method 1");
                assert!(u16::from_le_bytes([data[p + 4], data[p + 5]]) >= 2, "delay >= 2");
                assert_eq!(data[p + 7], 0);
                p += 8;
                assert_eq!(data[p], 0x2C);
                let w = usize::from(u16::from_le_bytes([data[p + 5], data[p + 6]]));
                let h = usize::from(u16::from_le_bytes([data[p + 7], data[p + 8]]));
                assert!(w > 0 && h > 0);
                assert_eq!(data[p + 9], 0x87, "local colour table, 256 entries");
                p += 10 + 768;
                assert_eq!(data[p], 8, "minimum code size 8");
                p += 1;
                let mut prev_full = true;
                loop {
                    let n = usize::from(data[p]);
                    p += 1;
                    if n == 0 {
                        break;
                    }
                    assert!(prev_full, "only the last data sub-block may be short");
                    assert!(n <= 254, "sub-block of {n} bytes");
                    prev_full = n == 254;
                    p += n;
                }
                frames += 1;
            }
            b => panic!("unexpected block 0x{b:02X} at {p}"),
        }
    }
}

#[test]
fn header_loop_and_structure() {
    let mut a = Img::solid(40, 30, [10, 20, 30]);
    let data = encode(&[(&a, 5)]);
    assert_eq!(&data[6..10], &[40, 0, 30, 0]);
    assert_eq!(walk(&data), 1);
    let mut opts = DecodeOptions::new();
    opts.set_color_output(ColorOutput::RGBA);
    let d = opts.read_info(Cursor::new(&data[..])).unwrap();
    assert_eq!(d.repeat(), Repeat::Infinite);
    a.set(1, 1, [1, 2, 3]);
}

#[test]
fn no_frames_is_valid() {
    let enc = GifEncoder::new(Vec::new(), 8, 8).unwrap();
    let data = enc.finish().unwrap();
    assert_eq!(*data.last().unwrap(), 0x3B);
    assert_eq!(walk(&data), 0);
    let (w, h, frames) = decode(&data);
    assert_eq!((w, h, frames.len()), (8, 8, 0));
}

#[test]
fn delays_and_merging() {
    let a = Img::solid(32, 32, [200, 10, 10]);
    let mut b = a.clone();
    b.fill_rect(4, 4, 8, 8, [0, 0, 200]);
    let mut c = b.clone();
    c.fill_rect(20, 20, 4, 4, [0, 200, 0]);
    // a(7) a(5) -> 12; b(3) b(1) b(0) -> 4; c(1) -> clamped to 2
    let data = encode(&[(&a, 7), (&a, 5), (&b, 3), (&b, 1), (&b, 0), (&c, 1)]);
    assert_eq!(walk(&data), 3);
    let (_, _, f) = decode(&data);
    assert_eq!(f.len(), 3);
    assert_eq!(f.iter().map(|d| d.delay).collect::<Vec<_>>(), vec![12, 4, 2]);
    assert!(f.iter().all(|d| d.dispose == DisposalMethod::Keep));
    assert_canvas_eq(&a, &f[0]);
    assert_canvas_eq(&b, &f[1]);
    assert_canvas_eq(&c, &f[2]);
}

#[test]
fn minimum_delay_applies_to_single_and_zero_delays() {
    let a = Img::solid(8, 8, [1, 1, 1]);
    let mut b = a.clone();
    b.set(0, 0, [9, 9, 9]);
    let data = encode(&[(&a, 0), (&b, 1)]);
    let (_, _, f) = decode(&data);
    assert_eq!(f.iter().map(|d| d.delay).collect::<Vec<_>>(), vec![2, 2]);
}

#[test]
fn merged_delay_is_clamped_to_u16() {
    let a = Img::solid(8, 8, [1, 1, 1]);
    let frames: Vec<(&Img, u16)> = (0..4).map(|_| (&a, 40000)).collect();
    let data = encode(&frames);
    let (_, _, f) = decode(&data);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].delay, 65535);
}

#[test]
fn first_frame_is_full_without_transparency() {
    let a = Img::solid(50, 20, [5, 6, 7]);
    let (_, _, f) = decode(&encode(&[(&a, 10)]));
    let d = &f[0];
    assert_eq!((d.left, d.top, d.w, d.h), (0, 0, 50, 20));
    assert_eq!(d.transparent_index, None);
    assert!(d.rgba.chunks(4).all(|p| p[3] == 255));
}

#[test]
fn changed_rectangle_is_the_bounding_box() {
    let a = Img::solid(100, 80, [30, 30, 30]);
    // one changed pixel
    let mut b = a.clone();
    b.set(37, 55, [255, 255, 255]);
    // two distant single-pixel changes
    let mut c = b.clone();
    c.set(5, 10, [255, 0, 0]);
    c.set(90, 70, [0, 255, 0]);
    // change touching all four edges
    let mut d = c.clone();
    d.set(0, 40, [1, 1, 1]);
    d.set(99, 41, [2, 2, 2]);
    d.set(50, 0, [3, 3, 3]);
    d.set(51, 79, [4, 4, 4]);
    let data = encode(&[(&a, 5), (&b, 5), (&c, 5), (&d, 5)]);
    let (_, _, f) = decode(&data);
    assert_eq!(f.len(), 4);
    assert_eq!((f[1].left, f[1].top, f[1].w, f[1].h), (37, 55, 1, 1));
    assert_eq!((f[2].left, f[2].top, f[2].w, f[2].h), (5, 10, 86, 61));
    assert_eq!((f[3].left, f[3].top, f[3].w, f[3].h), (0, 0, 100, 80));
    for (img, dec) in [&a, &b, &c, &d].into_iter().zip(&f) {
        assert_canvas_eq(img, dec);
    }
}

#[test]
fn unchanged_pixels_in_the_box_are_transparent() {
    let a = Img::solid(60, 60, [100, 100, 100]);
    let mut b = a.clone();
    b.set(10, 10, [255, 0, 0]);
    b.set(49, 39, [0, 0, 255]);
    let (_, _, f) = decode(&encode(&[(&a, 5), (&b, 5)]));
    let d = &f[1];
    assert_eq!((d.left, d.top, d.w, d.h), (10, 10, 40, 30));
    assert!(d.transparent_index.is_some());
    for y in 0..d.h {
        for x in 0..d.w {
            let alpha = d.rgba[(y * d.w + x) * 4 + 3];
            let changed = (x, y) == (0, 0) || (x, y) == (39, 29);
            assert_eq!(alpha != 0, changed, "({x},{y})");
        }
    }
    // No transparency flag when everything in the box changed.
    let mut c = b.clone();
    c.fill_rect(0, 0, 60, 60, [9, 9, 9]);
    let (_, _, f) = decode(&encode(&[(&b, 5), (&c, 5)]));
    assert_eq!(f[1].transparent_index, None);
}

#[test]
fn few_colours_roundtrip_exactly() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let pal: Vec<[u8; 3]> = (0..200).map(|_| [rng.next() as u8, rng.next() as u8, rng.next() as u8]).collect();
    let (w, h) = (97, 61); // odd sizes
    let mut img = Img::from_fn(w, h, |x, y| pal[(x / 7 + y / 5 * 3) % pal.len()]);
    let mut frames = vec![img.clone()];
    for step in 0..12 {
        let (rx, ry) = (rng.next() as usize % 70, rng.next() as usize % 40);
        let (rw, rh) = (1 + rng.next() as usize % 25, 1 + rng.next() as usize % 20);
        let c = pal[rng.next() as usize % pal.len()];
        img.fill_rect(rx, ry, rw.min(w - rx), rh.min(h - ry), c);
        if step % 4 == 3 {
            frames.push(img.clone()); // duplicate frame to exercise merging
        }
        frames.push(img.clone());
    }
    let input: Vec<(&Img, u16)> = frames.iter().map(|f| (f, 4)).collect();
    let data = encode(&input);
    walk(&data);
    let (_, _, dec) = decode(&data);
    // Compare every distinct (non-duplicate) frame in order.
    let mut distinct: Vec<&Img> = Vec::new();
    for f in &frames {
        if distinct.last().is_none_or(|l| l.bgra != f.bgra) {
            distinct.push(f);
        }
    }
    assert_eq!(dec.len(), distinct.len());
    for (img, d) in distinct.into_iter().zip(&dec) {
        assert_canvas_eq(img, d);
    }
    // Merged duplicates sum their delays.
    assert_eq!(dec.iter().map(|d| u32::from(d.delay)).sum::<u32>(), 4 * frames.len() as u32);
}

#[test]
fn exactly_256_colours_in_first_frame_is_exact() {
    let img = Img::from_fn(64, 64, |x, y| {
        let i = (x / 4) + 16 * (y / 4); // 256 distinct cells
        [i as u8, (i * 7) as u8, 255 - i as u8]
    });
    let (_, _, f) = decode(&encode(&[(&img, 5)]));
    assert_canvas_eq(&img, &f[0]);
}

#[test]
fn colours_with_transparency_up_to_255_are_exact() {
    // Frame 2 changes 255 distinct colours (254 + corner) inside a box with unchanged pixels (transparent) around.
    let a = Img::solid(32, 32, [0, 0, 0]);
    let mut b = a.clone();
    for i in 0..254usize {
        b.set(1 + i % 30, 1 + i / 30, [i as u8 + 1, 3, 4]);
    }
    b.set(0, 0, [0, 0, 1]); // widen the box: 255 colours in total, the rest stays transparent
    let (_, _, f) = decode(&encode(&[(&a, 5), (&b, 5)]));
    assert!(f[1].transparent_index.is_some());
    assert_canvas_eq(&b, &f[1]);
}

#[test]
fn more_than_256_colours_use_median_cut_with_small_error() {
    // Photo-like: smooth gradients + noise, thousands of colours, animated by a moving bright blob.
    let (w, h) = (160, 120);
    let mut rng = Rng(42);
    let base = Img::from_fn(w, h, |x, y| {
        let n = (rng.next() % 5) as i32 - 2;
        let c = |v: usize, m: usize| (v * 255 / m) as i32;
        [
            (c(x, w) + n).clamp(0, 255) as u8,
            (c(y, h) + n).clamp(0, 255) as u8,
            (c(x + y, w + h) + n).clamp(0, 255) as u8,
        ]
    });
    let mut frames = vec![base.clone()];
    for k in 1..4 {
        let mut f = base.clone();
        f.fill_rect(10 + k * 20, 20 + k * 10, 30, 30, [250, 240, (k * 40) as u8]);
        frames.push(f);
    }
    let input: Vec<(&Img, u16)> = frames.iter().map(|f| (f, 6)).collect();
    let data = encode(&input);
    walk(&data);
    let (_, _, dec) = decode(&data);
    assert_eq!(dec.len(), 4);
    let e0 = mean_error(&frames[0], &dec[0]);
    assert!(e0 < 4.0, "first frame mean error {e0}");
    for (k, (img, d)) in frames.iter().zip(&dec).enumerate().skip(1) {
        let e = mean_error(img, d);
        assert!(e < 6.0, "frame {k} mean error {e}");
        if k >= 2 {
            assert!(d.transparent_index.is_some(), "frame {k} should use transparency");
        }
    }
    // The blob moved, so each diff box must be smaller than the screen.
    assert!(dec[1].w < w && dec[1].h < h);
}

#[test]
fn median_cut_with_transparency_keeps_unchanged_pixels_out_of_the_frame() {
    let (w, h) = (128, 128);
    let a = Img::from_fn(w, h, |x, y| [(x * 2) as u8, (y * 2) as u8, ((x + y) % 256) as u8]);
    let mut b = a.clone();
    // 20x20 gradient patch with many colours, plus a far pixel to enlarge the box
    for y in 30..50 {
        for x in 30..50 {
            b.set(x, y, [(x * 12) as u8, (y * 5) as u8, (x * y) as u8]);
        }
    }
    b.set(100, 100, [1, 2, 3]);
    let (_, _, f) = decode(&encode(&[(&a, 5), (&b, 5)]));
    let d = &f[1];
    assert_eq!((d.left, d.top, d.w, d.h), (30, 30, 71, 71));
    assert!(d.transparent_index.is_some());
    // A pixel far from the changes inside the box is transparent.
    assert_eq!(d.rgba[(60 * d.w + 5) * 4 + 3], 0);
    let (e_all, e_a) = (mean_error(&b, &f[1]), mean_error(&a, &f[0]));
    eprintln!("errors: all={e_all} first={e_a}");
    assert!(e_all < e_a + 1.0, "patch must not add much error on top of the first frame");
}

#[test]
fn full_screen_change_gives_full_rectangle() {
    let a = Img::solid(40, 40, [0, 0, 0]);
    let b = Img::solid(40, 40, [255, 255, 255]);
    let (_, _, f) = decode(&encode(&[(&a, 5), (&b, 5)]));
    assert_eq!((f[1].left, f[1].top, f[1].w, f[1].h), (0, 0, 40, 40));
    assert_eq!(f[1].transparent_index, None);
    assert_canvas_eq(&b, &f[1]);
}

#[test]
fn stride_padding_and_alpha_are_ignored() {
    let (w, h, stride) = (13usize, 9usize, 13 * 4 + 20);
    let mut rng = Rng(7);
    let make = |rng: &mut Rng, alpha: u8, junk: u8| {
        let mut v = vec![junk; stride * h];
        let mut img = Img::solid(w, h, [0, 0, 0]);
        let mut local = Rng(99);
        for y in 0..h {
            for x in 0..w {
                let c = [(local.next() % 4) as u8 * 50, (local.next() % 3) as u8 * 80, 9];
                let o = y * stride + x * 4;
                v[o..o + 4].copy_from_slice(&[c[2], c[1], c[0], alpha]);
                img.set(x, y, c);
            }
        }
        let _ = rng.next();
        (v, img)
    };
    let (f1, img1) = make(&mut rng, 255, 0xAA);
    let (f2, _) = make(&mut rng, 3, 0x55); // identical pixels, different alpha and padding
    let mut enc = GifEncoder::new(Vec::new(), w as u16, h as u16).unwrap();
    enc.push_frame(&f1, stride, 5).unwrap();
    enc.push_frame(&f2, stride, 6).unwrap();
    let data = enc.finish().unwrap();
    let (_, _, d) = decode(&data);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].delay, 11);
    assert_canvas_eq(&img1, &d[0]);
}

#[test]
fn incompressible_data_resets_the_lzw_table_and_roundtrips() {
    let mut rng = Rng(2024);
    let img = Img::from_fn(300, 200, |_, _| {
        let v = rng.next() as u8;
        [v, v.wrapping_mul(3), v.wrapping_mul(7)] // 256 distinct colours in random order
    });
    let data = encode(&[(&img, 5)]);
    walk(&data);
    let (_, _, f) = decode(&data);
    assert_canvas_eq(&img, &f[0]);
}

#[test]
fn tiny_images() {
    let mut a = Img::solid(1, 1, [1, 2, 3]);
    let b = Img::solid(1, 1, [4, 5, 6]);
    let (_, _, f) = decode(&encode(&[(&a, 5), (&b, 5), (&b, 5)]));
    assert_eq!(f.len(), 2);
    assert_canvas_eq(&b, &f[1]);
    assert_eq!(f[1].delay, 10);
    a.set(0, 0, [1, 2, 3]);
    let wide = Img::from_fn(500, 1, |x, _| [(x % 7) as u8, 0, 0]);
    let (_, _, f) = decode(&encode(&[(&wide, 5)]));
    assert_canvas_eq(&wide, &f[0]);
    let tall = Img::from_fn(1, 500, |_, y| [0, (y % 9) as u8, 0]);
    let (_, _, f) = decode(&encode(&[(&tall, 5)]));
    assert_canvas_eq(&tall, &f[0]);
}

#[test]
fn invalid_arguments_are_errors() {
    use std::io::ErrorKind::InvalidInput;
    assert_eq!(GifEncoder::new(Vec::new(), 0, 5).err().unwrap().kind(), InvalidInput);
    assert_eq!(GifEncoder::new(Vec::new(), 5, 0).err().unwrap().kind(), InvalidInput);
    let mut enc = GifEncoder::new(Vec::new(), 4, 4).unwrap();
    assert_eq!(enc.push_frame(&[0; 64], 15, 5).unwrap_err().kind(), InvalidInput); // stride < 16
    assert_eq!(enc.push_frame(&[0; 63], 16, 5).unwrap_err().kind(), InvalidInput); // buffer too small
    enc.push_frame(&[0; 64], 16, 5).unwrap();
    // The last row needs only width*4 bytes, not a full stride.
    enc.push_frame(&[0; 3 * 20 + 16], 20, 5).unwrap();
}

#[test]
fn writer_errors_are_propagated() {
    struct Failing;
    impl std::io::Write for Failing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    assert!(GifEncoder::new(Failing, 4, 4).is_err());
}
