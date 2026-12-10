use crate::lzw::LzwEncoder;
use crate::quant::{Quantizer, TRANSPARENT};
use std::io::{self, Write};

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// Streaming GIF writer tuned for screen recordings: each frame stores only the rectangle that changed,
/// unchanged pixels inside it become transparent, and frames with no change just extend the previous frame's
/// delay. See the crate docs for the API contract.
pub struct GifEncoder<W: Write> {
    out: W,
    width: usize,
    height: usize,
    /// Previous / current frame as 0x00RRGGBB.
    prev: Vec<u32>,
    cur: Vec<u32>,
    /// Pixels of the changed rectangle (with `TRANSPARENT` for unchanged ones) and their palette indices.
    sub: Vec<u32>,
    indices: Vec<u8>,
    palette: Box<[u8; 768]>,
    quantizer: Quantizer,
    lzw: LzwEncoder,
    first: bool,
    /// The encoded, not yet written frame (its delay field is patched on flush).
    frame: Vec<u8>,
    has_pending: bool,
    delay_offset: usize,
    pending_delay: u32,
}

impl<W: Write> GifEncoder<W> {
    /// Writes the header (`GIF89a`, logical screen, no global colour table, NETSCAPE2.0 loop forever).
    /// Errors with `InvalidInput` if `width` or `height` is 0. Wrap files in a `BufWriter` if you like; the
    /// encoder itself writes whole frames at a time.
    pub fn new(mut out: W, width: u16, height: u16) -> io::Result<Self> {
        if width == 0 || height == 0 {
            return Err(invalid("GIF dimensions must be non-zero"));
        }
        let mut header = Vec::with_capacity(64);
        header.extend_from_slice(b"GIF89a");
        header.extend_from_slice(&width.to_le_bytes());
        header.extend_from_slice(&height.to_le_bytes());
        header.extend_from_slice(&[0x70, 0, 0]); // no global colour table, 8-bit colour resolution
        header.extend_from_slice(&[0x21, 0xFF, 11]);
        header.extend_from_slice(b"NETSCAPE2.0");
        header.extend_from_slice(&[3, 1, 0, 0, 0]); // loop count 0 = forever
        out.write_all(&header)?;
        let n = usize::from(width) * usize::from(height);
        Ok(GifEncoder {
            out,
            width: usize::from(width),
            height: usize::from(height),
            prev: vec![0; n],
            cur: vec![0; n],
            sub: Vec::new(),
            indices: Vec::new(),
            palette: Box::new([0; 768]),
            quantizer: Quantizer::new(),
            lzw: LzwEncoder::new(),
            first: true,
            frame: Vec::new(),
            has_pending: false,
            delay_offset: 0,
            pending_delay: 0,
        })
    }

    /// Adds a frame that is shown for `delay_cs` centiseconds (until the next `push_frame`).
    ///
    /// `bgra` holds top-down BGRA rows, `stride` bytes apart (at least `width * 4`); alpha is ignored.
    /// A frame identical to the previous one only extends the previous frame's delay. When a frame's total
    /// delay (own plus merged ones) is written it is clamped to 2..=65535 cs.
    pub fn push_frame(&mut self, bgra: &[u8], stride: usize, delay_cs: u16) -> io::Result<()> {
        let (w, h) = (self.width, self.height);
        let row_bytes = w * 4;
        if stride < row_bytes {
            return Err(invalid("stride is smaller than one row of pixels"));
        }
        if bgra.len() < (h - 1) * stride + row_bytes {
            return Err(invalid("pixel buffer is too small for width, height and stride"));
        }
        for (dst, src) in self.cur.chunks_exact_mut(w).zip(bgra.chunks(stride)) {
            for (d, s) in dst.iter_mut().zip(src[..row_bytes].as_chunks::<4>().0) {
                *d = u32::from_le_bytes(*s) & 0x00FF_FFFF; // screen alpha is meaningless
            }
        }

        let (x0, y0, x1, y1) = if self.first {
            (0, 0, w - 1, h - 1)
        } else {
            match self.changed_bounds() {
                Some(b) => b,
                None => {
                    self.pending_delay = self.pending_delay.saturating_add(u32::from(delay_cs));
                    return Ok(());
                }
            }
        };
        self.flush_pending()?;

        let fw = x1 - x0 + 1;
        let fh = y1 - y0 + 1;
        let n = fw * fh;
        if self.sub.len() < n {
            self.sub.resize(n, 0);
            self.indices.resize(n, 0);
        }
        let mut any_transparent = false;
        if self.first {
            for (dst, src) in self.sub.chunks_exact_mut(fw).zip(self.cur.chunks_exact(w)) {
                dst.copy_from_slice(&src[x0..=x1]);
            }
        } else {
            for y in 0..fh {
                let row = (y0 + y) * w + x0;
                let cur = &self.cur[row..row + fw];
                let prev = &self.prev[row..row + fw];
                let dst = &mut self.sub[y * fw..(y + 1) * fw];
                let mut same = false;
                for ((d, &c), &p) in dst.iter_mut().zip(cur).zip(prev) {
                    let eq = c == p;
                    same |= eq;
                    *d = if eq { TRANSPARENT } else { c };
                }
                any_transparent |= same;
            }
        }

        let colors = self.quantizer.quantize(
            &self.sub[..n],
            any_transparent,
            if any_transparent { 255 } else { 256 },
            &mut self.palette,
            &mut self.indices[..n],
        );
        self.palette[colors * 3..].fill(0);

        let f = &mut self.frame;
        f.clear();
        // Graphic Control Extension: disposal 1 (leave in place), optional transparency, delay patched later.
        f.extend_from_slice(&[0x21, 0xF9, 4, (1 << 2) | u8::from(any_transparent)]);
        self.delay_offset = f.len();
        f.extend_from_slice(&[0, 0, if any_transparent { colors as u8 } else { 0 }, 0]);
        f.push(0x2C);
        for v in [x0, y0, fw, fh] {
            f.extend_from_slice(&(v as u16).to_le_bytes());
        }
        f.push(0x87); // local colour table, 256 entries
        f.extend_from_slice(&self.palette[..]);
        self.lzw.encode(f, &self.indices[..n], 8);

        self.has_pending = true;
        self.pending_delay = u32::from(delay_cs);
        std::mem::swap(&mut self.prev, &mut self.cur);
        self.first = false;
        Ok(())
    }

    /// Writes the pending frame and the trailer, flushes, and returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.flush_pending()?;
        self.out.write_all(&[0x3B])?;
        self.out.flush()?;
        Ok(self.out)
    }

    /// Bounding box `(x0, y0, x1, y1)` (inclusive) of the pixels that differ between `cur` and `prev`.
    fn changed_bounds(&self) -> Option<(usize, usize, usize, usize)> {
        let w = self.width;
        let (mut x0, mut x1) = (w, 0);
        let mut y0 = None;
        let mut y1 = 0;
        for (y, (a, b)) in self.cur.chunks_exact(w).zip(self.prev.chunks_exact(w)).enumerate() {
            if a == b {
                continue;
            }
            y0.get_or_insert(y);
            y1 = y;
            let l = a.iter().zip(b).position(|(p, q)| p != q).unwrap_or(0);
            let r = w - 1 - a.iter().zip(b).rev().position(|(p, q)| p != q).unwrap_or(0);
            x0 = x0.min(l);
            x1 = x1.max(r);
        }
        y0.map(|y0| (x0, y0, x1, y1))
    }

    fn flush_pending(&mut self) -> io::Result<()> {
        if !self.has_pending {
            return Ok(());
        }
        let d = self.pending_delay.clamp(2, 65535) as u16;
        self.frame[self.delay_offset..self.delay_offset + 2].copy_from_slice(&d.to_le_bytes());
        self.out.write_all(&self.frame)?;
        self.has_pending = false;
        Ok(())
    }
}
