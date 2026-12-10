//! Per-frame palette builder. Screen content often has few distinct colours, in which case they are used exactly
//! (open-addressing hash); otherwise a median cut over a 15-bit (5-5-5) histogram. No dithering.
//! Port of `Quantizer` in `GifEncoder.cs`.

/// Marker for "unchanged pixel" in the pixel buffers handed to the quantizer (never a valid 0x00RRGGBB value).
pub(crate) const TRANSPARENT: u32 = 0x8000_0000;
const EMPTY: u32 = u32::MAX;
const SLOTS: usize = 2048;
const BINS: usize = 32768;
/// Placeholder index for transparent pixels until the colour count is known (only used when `max_colors <= 255`).
const T_MARK: u8 = 255;

#[derive(Clone, Copy)]
struct ColorBox {
    start: usize,
    end: usize,
    axis: u8,
    range: u32,
    pop: u64,
}

pub(crate) struct Quantizer {
    keys: Vec<u32>,
    vals: Vec<u8>,
    hist: Vec<u32>,
    sum_r: Vec<u64>,
    sum_g: Vec<u64>,
    sum_b: Vec<u64>,
    lut: Vec<u8>,
    bins: Vec<u16>,
    boxes: Vec<ColorBox>,
}

#[inline]
fn bin_of(c: u32) -> usize {
    (((c >> 19) & 31) << 10 | ((c >> 11) & 31) << 5 | ((c >> 3) & 31)) as usize
}

#[inline]
fn channel(bin: u16, axis: u8) -> u16 {
    match axis {
        0 => (bin >> 10) & 31,
        1 => (bin >> 5) & 31,
        _ => bin & 31,
    }
}

fn make_box(bins: &[u16], hist: &[u32], start: usize, end: usize) -> ColorBox {
    let (mut r_min, mut r_max, mut g_min, mut g_max, mut b_min, mut b_max) = (31u32, 0u32, 31u32, 0u32, 31u32, 0u32);
    let mut pop = 0u64;
    for &bin in &bins[start..end] {
        let r = u32::from((bin >> 10) & 31);
        let g = u32::from((bin >> 5) & 31);
        let b = u32::from(bin & 31);
        r_min = r_min.min(r);
        r_max = r_max.max(r);
        g_min = g_min.min(g);
        g_max = g_max.max(g);
        b_min = b_min.min(b);
        b_max = b_max.max(b);
        pop += u64::from(hist[usize::from(bin)]);
    }
    let rr = r_max.saturating_sub(r_min);
    let gr = g_max.saturating_sub(g_min);
    let br = b_max.saturating_sub(b_min);
    let axis = if rr >= gr && rr >= br {
        0
    } else if gr >= br {
        1
    } else {
        2
    };
    ColorBox { start, end, axis, range: rr.max(gr).max(br), pop }
}

impl Quantizer {
    pub(crate) fn new() -> Self {
        Quantizer {
            keys: vec![EMPTY; SLOTS],
            vals: vec![0; SLOTS],
            hist: vec![0; BINS],
            sum_r: vec![0; BINS],
            sum_g: vec![0; BINS],
            sum_b: vec![0; BINS],
            lut: vec![0; BINS],
            bins: Vec::with_capacity(BINS),
            boxes: Vec::with_capacity(256),
        }
    }

    /// Fills `palette` (RGB triples) and `indices` (one per pixel in `px`) and returns the colour count.
    /// Transparent pixels get index == the returned count. `has_transparent` says whether `px` contains
    /// [`TRANSPARENT`] (then `max_colors` must be at most 255).
    pub(crate) fn quantize(
        &mut self,
        px: &[u32],
        has_transparent: bool,
        max_colors: usize,
        palette: &mut [u8; 768],
        indices: &mut [u8],
    ) -> usize {
        debug_assert!(!has_transparent || max_colors <= 255);
        match self.try_exact(px, has_transparent, max_colors, palette, indices) {
            Some(count) => count,
            None => self.median_cut(px, max_colors, palette, indices),
        }
    }

    fn try_exact(
        &mut self,
        px: &[u32],
        has_transparent: bool,
        max_colors: usize,
        palette: &mut [u8; 768],
        indices: &mut [u8],
    ) -> Option<usize> {
        self.keys.fill(EMPTY);
        let mut count = 0usize;
        // Runs of identical pixels are very common on screens; skip the hash for them.
        let mut last_c = EMPTY;
        let mut last_i = 0u8;
        for (&c, out) in px.iter().zip(indices.iter_mut()) {
            if c == last_c {
                *out = last_i;
                continue;
            }
            let idx = if c == TRANSPARENT {
                T_MARK
            } else {
                let mut h = (c.wrapping_mul(2_654_435_761) >> 21) as usize;
                loop {
                    let k = self.keys[h];
                    if k == c {
                        break self.vals[h];
                    }
                    if k == EMPTY {
                        if count >= max_colors {
                            return None;
                        }
                        self.keys[h] = c;
                        self.vals[h] = count as u8;
                        palette[count * 3] = (c >> 16) as u8;
                        palette[count * 3 + 1] = (c >> 8) as u8;
                        palette[count * 3 + 2] = c as u8;
                        count += 1;
                        break (count - 1) as u8;
                    }
                    h = (h + 1) & (SLOTS - 1);
                }
            };
            *out = idx;
            last_c = c;
            last_i = idx;
        }
        if has_transparent {
            // With transparency at most 255 colours exist, so 255 is free as a placeholder.
            let t = count as u8;
            for v in indices.iter_mut() {
                if *v == T_MARK {
                    *v = t;
                }
            }
        }
        Some(count)
    }

    fn median_cut(&mut self, px: &[u32], max_colors: usize, palette: &mut [u8; 768], indices: &mut [u8]) -> usize {
        self.hist.fill(0);
        self.sum_r.fill(0);
        self.sum_g.fill(0);
        self.sum_b.fill(0);
        for &c in px {
            if c == TRANSPARENT {
                continue;
            }
            let b = bin_of(c);
            self.hist[b] += 1;
            self.sum_r[b] += u64::from((c >> 16) & 255);
            self.sum_g[b] += u64::from((c >> 8) & 255);
            self.sum_b[b] += u64::from(c & 255);
        }
        self.bins.clear();
        for (b, &h) in self.hist.iter().enumerate() {
            if h > 0 {
                self.bins.push(b as u16);
            }
        }

        self.boxes.clear();
        self.boxes.push(make_box(&self.bins, &self.hist, 0, self.bins.len()));
        while self.boxes.len() < max_colors {
            let mut best = None;
            let mut best_score = 0u64;
            for (i, bx) in self.boxes.iter().enumerate() {
                if bx.end - bx.start < 2 {
                    continue;
                }
                let score = bx.pop * (u64::from(bx.range) + 1);
                if score > best_score {
                    best_score = score;
                    best = Some(i);
                }
            }
            let Some(best) = best else { break };

            let bx = self.boxes[best];
            let axis = bx.axis;
            self.bins[bx.start..bx.end].sort_unstable_by_key(|&b| (channel(b, axis), b));
            let half = bx.pop / 2;
            let mut acc = 0u64;
            let mut split = bx.end - 1;
            for k in bx.start..bx.end - 1 {
                acc += u64::from(self.hist[usize::from(self.bins[k])]);
                if acc >= half {
                    split = k + 1;
                    break;
                }
            }
            self.boxes[best] = make_box(&self.bins, &self.hist, bx.start, split);
            self.boxes.push(make_box(&self.bins, &self.hist, split, bx.end));
        }

        for (i, bx) in self.boxes.iter().enumerate() {
            let (mut r, mut g, mut b, mut p) = (0u64, 0u64, 0u64, 0u64);
            for &bin in &self.bins[bx.start..bx.end] {
                let bin = usize::from(bin);
                r += self.sum_r[bin];
                g += self.sum_g[bin];
                b += self.sum_b[bin];
                p += u64::from(self.hist[bin]);
                self.lut[bin] = i as u8;
            }
            let p = p.max(1);
            palette[i * 3] = (r / p) as u8;
            palette[i * 3 + 1] = (g / p) as u8;
            palette[i * 3 + 2] = (b / p) as u8;
        }

        let count = self.boxes.len();
        let t = count as u8;
        for (&c, out) in px.iter().zip(indices.iter_mut()) {
            *out = if c == TRANSPARENT { t } else { self.lut[bin_of(c)] };
        }
        count
    }
}
