//! The app icon: the Windows app's artwork (`app/assets/icon-preview.png`) resampled to every
//! ICNS size and packed into an ICNS container, in Rust.

use std::path::Path;

use anyhow::{Context, Result};

/// ICNS entries: (type, pixel size).
const ENTRIES: [(&[u8; 4], usize); 11] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"icp6", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic13", 256),
    (b"ic14", 512),
];

struct Image {
    w: usize,
    h: usize,
    /// Premultiplied RGBA, linear 0..1 per channel (alpha-weighted resampling).
    px: Vec<[f32; 4]>,
}

pub fn write(out: &Path) -> Result<Vec<u8>> {
    let src = decode(&crate::root().join("app").join("assets").join("icon-preview.png"))?;
    let mut entries = Vec::new();
    for (ty, size) in ENTRIES {
        entries.push((ty, encode(&resample(&src, size, size))?));
    }
    let icns = icns(&entries);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(out, &icns).with_context(|| format!("write {}", out.display()))?;
    Ok(icns)
}

fn decode(path: &Path) -> Result<Image> {
    let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().context("png size")?];
    let info = reader.next_frame(&mut buf)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    let px = buf[..info.buffer_size()]
        .chunks_exact(ch)
        .map(|p| {
            let (r, g, b, a) = match ch {
                4 => (p[0], p[1], p[2], p[3]),
                3 => (p[0], p[1], p[2], 255),
                2 => (p[0], p[0], p[0], p[1]),
                _ => (p[0], p[0], p[0], 255),
            };
            let a = a as f32 / 255.0;
            [r as f32 / 255.0 * a, g as f32 / 255.0 * a, b as f32 / 255.0 * a, a]
        })
        .collect();
    Ok(Image { w, h, px })
}

/// Area average when shrinking, bilinear when enlarging (separable passes).
fn resample(src: &Image, w: usize, h: usize) -> Image {
    let tmp = resample_axis(src, w, src.h, true);
    resample_axis(&tmp, w, h, false)
}

fn resample_axis(src: &Image, w: usize, h: usize, horizontal: bool) -> Image {
    let (n_src, n_dst) = if horizontal { (src.w, w) } else { (src.h, h) };
    let scale = n_src as f32 / n_dst as f32;
    let weights: Vec<Vec<(usize, f32)>> = (0..n_dst)
        .map(|i| {
            if scale > 1.0 {
                let (a, b) = (i as f32 * scale, (i + 1) as f32 * scale);
                let mut v = Vec::new();
                let mut j = a.floor() as usize;
                while (j as f32) < b && j < n_src {
                    let cover = (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0);
                    v.push((j, cover / scale));
                    j += 1;
                }
                v
            } else {
                let x = ((i as f32 + 0.5) * scale - 0.5).clamp(0.0, (n_src - 1) as f32);
                let j = x.floor() as usize;
                let t = x - j as f32;
                vec![(j, 1.0 - t), ((j + 1).min(n_src - 1), t)]
            }
        })
        .collect();
    let mut px = vec![[0.0f32; 4]; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 4];
            for &(j, wt) in &weights[if horizontal { x } else { y }] {
                let p = if horizontal { src.px[y * src.w + j] } else { src.px[j * src.w + x] };
                for c in 0..4 {
                    acc[c] += p[c] * wt;
                }
            }
            px[y * w + x] = acc;
        }
    }
    Image { w, h, px }
}

fn encode(img: &Image) -> Result<Vec<u8>> {
    let rgba: Vec<u8> = img
        .px
        .iter()
        .flat_map(|p| {
            let a = p[3].clamp(0.0, 1.0);
            let un = |v: f32| if a > 0.0 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
            [un(p[0]), un(p[1]), un(p[2]), a].map(|v| (v * 255.0).round() as u8)
        })
        .collect();
    let mut buf = Vec::new();
    let mut enc = png::Encoder::new(&mut buf, img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let mut wr = enc.write_header()?;
    wr.write_image_data(&rgba)?;
    wr.finish()?;
    Ok(buf)
}

/// ICNS container: 'icns' + total length, then (type, length incl. 8-byte header, PNG data).
fn icns(entries: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let total = 8 + entries.iter().map(|(_, d)| 8 + d.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&(total as u32).to_be_bytes());
    for (ty, data) in entries {
        out.extend_from_slice(&ty[..]);
        out.extend_from_slice(&((8 + data.len()) as u32).to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_flat_colour_and_size() {
        let src = Image { w: 4, h: 4, px: vec![[0.25, 0.5, 0.125, 0.5]; 16] };
        for n in [1, 2, 3, 8] {
            let out = resample(&src, n, n);
            assert_eq!((out.w, out.h, out.px.len()), (n, n, n * n));
            for p in &out.px {
                for c in 0..4 {
                    assert!((p[c] - src.px[0][c]).abs() < 1e-5, "{n}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn icns_layout() {
        let data = icns(&[(b"icp4", vec![1, 2, 3])]);
        assert_eq!(&data[..4], b"icns");
        assert_eq!(u32::from_be_bytes(data[4..8].try_into().unwrap()), 19);
        assert_eq!(&data[8..12], b"icp4");
        assert_eq!(u32::from_be_bytes(data[12..16].try_into().unwrap()), 11);
    }
}
