//! Audio maths for the MP4 (pure, unit tested): PCM to interleaved stereo float, linear
//! resampling, and mixing system audio and the microphone onto one sample-accurate timeline
//! that starts at the first video frame. Where a source has nothing (silence, muted, missing)
//! the mix holds zeros, so audio and video stay in sync (SPEC §4 "Audio").

use std::collections::VecDeque;

/// Output rate of the mix and the AAC track.
pub const RATE: u32 = 48_000;
/// The mix is interleaved stereo.
pub const CHANNELS: usize = 2;
/// Sources: system audio, the microphone, and Stash's own sounds (the pointer stick's taps),
/// which are mixed in directly rather than captured.
pub const SYSTEM: usize = 0;
pub const MIC: usize = 1;
pub const TAPS: usize = 2;
const SOURCES: usize = 3;
/// A buffer that starts within this many frames (20 ms) of where the previous one of the same
/// source ended continues it: timestamp jitter must not leave clicks or gaps.
pub const SNAP: i64 = 960;
/// The live mix stays at least this far behind real time (seconds)...
pub const LATENCY: f64 = 0.1;
/// ... waits for a source that is delivering (heard within `ACTIVE`) until its data is in...
pub const ACTIVE: f64 = 0.5;
/// ... but never falls further behind than this.
pub const MAX_LAG: f64 = 1.0;

/// How far the live mix can go at host time `now`, in timeline frames (`start` = host time of
/// frame 0). `sources`: per source, when it last delivered (host time) and where its data ends.
pub fn horizon(now: f64, start: f64, sources: &[(Option<f64>, Option<i64>)]) -> i64 {
    let at = |t: f64| ((t - start) * f64::from(RATE)).floor() as i64;
    let mut target = at(now - LATENCY);
    for &(heard, end) in sources {
        if let (Some(h), Some(end)) = (heard, end)
            && now - h < ACTIVE
        {
            target = target.min(end);
        }
    }
    target.max(at(now - MAX_LAG))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    F32,
    I16,
    I32,
}

impl SampleKind {
    pub fn bytes(self) -> usize {
        match self {
            SampleKind::F32 | SampleKind::I32 => 4,
            SampleKind::I16 => 2,
        }
    }
}

/// Linear PCM layout in native byte order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PcmFormat {
    pub rate: f64,
    pub channels: usize,
    pub sample: SampleKind,
    /// One buffer with all channels interleaved, else one buffer per channel.
    pub interleaved: bool,
}

fn sample(kind: SampleKind, b: &[u8]) -> f32 {
    match kind {
        SampleKind::F32 => f32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
        SampleKind::I16 => f32::from(i16::from_ne_bytes([b[0], b[1]])) / 32768.0,
        SampleKind::I32 => i32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
    }
}

/// Append the frames of `buffers` to `out` as interleaved stereo: mono is duplicated, more than
/// two channels keep the first two. Returns the number of frames appended.
pub fn to_stereo(fmt: &PcmFormat, buffers: &[&[u8]], out: &mut Vec<f32>) -> usize {
    let bps = fmt.sample.bytes();
    let ch = fmt.channels;
    if ch == 0 || buffers.is_empty() {
        return 0;
    }
    let frames = if fmt.interleaved {
        buffers[0].len() / (bps * ch)
    } else {
        if buffers.len() < ch.min(2) {
            return 0;
        }
        buffers.iter().take(ch.min(2)).map(|b| b.len() / bps).min().unwrap_or(0)
    };
    out.reserve(frames * CHANNELS);
    if fmt.interleaved {
        let b = buffers[0];
        let stride = bps * ch;
        for f in 0..frames {
            let at = f * stride;
            let l = sample(fmt.sample, &b[at..]);
            let r = if ch == 1 { l } else { sample(fmt.sample, &b[at + bps..]) };
            out.push(l);
            out.push(r);
        }
    } else {
        let (lb, rb) = (buffers[0], if ch == 1 { buffers[0] } else { buffers[1] });
        for f in 0..frames {
            let at = f * bps;
            out.push(sample(fmt.sample, &lb[at..]));
            out.push(sample(fmt.sample, &rb[at..]));
        }
    }
    frames
}

/// Largest absolute sample value (0 for silence).
pub fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |m, s| m.max(s.abs()))
}

/// Name of a source in the log.
pub fn source_name(src: usize) -> &'static str {
    match src {
        MIC => "microphone",
        TAPS => "taps",
        _ => "system audio",
    }
}

/// Decode a 16-bit PCM WAV file (mono or more channels, any rate) to interleaved stereo float at
/// [`RATE`].
pub fn decode_wav(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut fmt, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = u32_at(bytes, at + 4) as usize;
        let body = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
        match &bytes[at..at + 4] {
            b"fmt " if body.len() >= 16 => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    let (fmt, data) = (fmt.ok_or("no fmt chunk")?, data.ok_or("no data chunk")?);
    let (tag, channels, rate, bits) = (u16_at(fmt, 0), u16_at(fmt, 2), u32_at(fmt, 4), u16_at(fmt, 14));
    // 1 = PCM; 0xFFFE = WAVE_FORMAT_EXTENSIBLE, which these 16-bit files may use as well.
    if !(tag == 1 || tag == 0xFFFE) || bits != 16 || channels == 0 || rate == 0 {
        return Err(format!("unsupported WAV: format {tag:#x}, {bits} bits, {channels} channels, {rate} Hz"));
    }
    let samples: Vec<u8> = data.as_chunks::<2>().0.iter().flat_map(|&s| i16::from_le_bytes(s).to_ne_bytes()).collect();
    let fmt = PcmFormat { rate: f64::from(rate), channels: channels.into(), sample: SampleKind::I16, interleaved: true };
    let mut stereo = Vec::new();
    to_stereo(&fmt, &[&samples], &mut stereo);
    if rate == RATE {
        return Ok(stereo);
    }
    // The resampler holds the last frame back until more input comes: a silent frame flushes it.
    stereo.extend([0.0; CHANNELS]);
    let mut out = Vec::new();
    Resampler::new(f64::from(rate), f64::from(RATE)).process(&stereo, &mut out);
    Ok(out)
}

/// What one source delivered during a recording. Logged at the end, so a recording without
/// sound shows whether the buffers never came, could not be read, came too late or were silent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceStats {
    pub buffers: u32,
    pub unreadable: u32,
    /// Frames read, at [`RATE`].
    pub frames: i64,
    /// Frames dropped because that part of the timeline was already written.
    pub late: i64,
    pub peak: f32,
}

impl SourceStats {
    /// One line for the log, e.g. "system audio: 380 buffers (0 unreadable), 8.0 s read, 0.0 s
    /// too late, peak 0.412".
    pub fn summary(&self, src: usize) -> String {
        let name = source_name(src);
        if self.buffers == 0 {
            return format!("{name}: no buffers");
        }
        let secs = |f: i64| f as f64 / f64::from(RATE);
        let silent = if self.frames > 0 && self.peak == 0.0 { " (silent)" } else { "" };
        format!(
            "{name}: {} buffers ({} unreadable), {:.1} s read, {:.1} s too late, peak {:.3}{silent}",
            self.buffers,
            self.unreadable,
            secs(self.frames),
            secs(self.late),
            self.peak
        )
    }
}

/// Streaming linear-interpolation resampler for interleaved stereo (only used when a source
/// does not run at 48 kHz, e.g. some microphones).
#[derive(Clone, Debug)]
pub struct Resampler {
    in_rate: f64,
    /// Input frames per output frame.
    step: f64,
    /// Position of the next output frame in input frames, relative to the start of the next
    /// input block (−1 = the previous block's last frame).
    pos: f64,
    prev: [f32; 2],
}

impl Resampler {
    pub fn new(in_rate: f64, out_rate: f64) -> Self {
        Resampler { in_rate, step: in_rate / out_rate, pos: 0.0, prev: [0.0; 2] }
    }

    pub fn in_rate(&self) -> f64 {
        self.in_rate
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let n = input.len() / CHANNELS;
        if n == 0 {
            return;
        }
        let frame = |i: isize, c: usize| if i < 0 { self.prev[c] } else { input[i as usize * CHANNELS + c] };
        let mut pos = self.pos;
        while pos < (n - 1) as f64 {
            let base = pos.floor();
            let t = (pos - base) as f32;
            let i = base as isize;
            for c in 0..CHANNELS {
                let (a, b) = (frame(i, c), frame(i + 1, c));
                out.push(a + (b - a) * t);
            }
            pos += self.step;
        }
        self.prev = [input[(n - 1) * CHANNELS], input[(n - 1) * CHANNELS + 1]];
        self.pos = pos - n as f64;
    }
}

/// One source on the timeline: unmixed frames from `start` on.
#[derive(Default)]
struct Track {
    start: i64,
    data: VecDeque<f32>,
    /// Timeline frame right after the last pushed frame (continuity reference).
    next: Option<i64>,
}

impl Track {
    fn frames(&self) -> i64 {
        (self.data.len() / CHANNELS) as i64
    }

    fn drop_before(&mut self, at: i64) {
        let k = (at - self.start).clamp(0, self.frames());
        self.data.drain(..k as usize * CHANNELS);
        self.start += k;
    }
}

/// Mixes the sources frame-accurately. Timeline frame 0 is the first video frame.
#[derive(Default)]
pub struct Mixer {
    emitted: i64,
    tracks: [Track; SOURCES],
}

impl Mixer {
    pub fn new() -> Self {
        Mixer::default()
    }

    /// Frames already mixed (the next mix starts here).
    pub fn emitted(&self) -> i64 {
        self.emitted
    }

    /// Where the data pushed for `src` ends (`None` before the first push).
    pub fn end(&self, src: usize) -> Option<i64> {
        self.tracks.get(src)?.next
    }

    /// Add `frames` (interleaved stereo at [`RATE`]) of source `src`, starting at timeline frame
    /// `pos`. What is already mixed is dropped (too late); an overlap with data still waiting
    /// keeps the earlier data. Returns the number of frames dropped as too late.
    pub fn push(&mut self, src: usize, pos: i64, frames: &[f32]) -> i64 {
        let Some(t) = self.tracks.get_mut(src) else { return 0 };
        let n = (frames.len() / CHANNELS) as i64;
        if n == 0 {
            return 0;
        }
        let mut pos = match t.next {
            Some(next) if (pos - next).abs() <= SNAP => next,
            _ => pos,
        };
        t.next = Some(pos + n);
        let mut frames = frames;
        let late = (self.emitted - pos).max(0);
        if late >= n {
            return n;
        }
        pos += late;
        frames = &frames[late as usize * CHANNELS..];
        if t.data.is_empty() {
            t.start = pos;
        } else {
            let end = t.start + t.frames();
            if pos > end {
                t.data.extend(std::iter::repeat_n(0.0, (pos - end) as usize * CHANNELS));
            } else if pos < end {
                let overlap = ((end - pos) as usize).min(frames.len() / CHANNELS);
                frames = &frames[overlap * CHANNELS..];
            }
        }
        t.data.extend(frames.iter().copied());
        late
    }

    /// Mix a one-shot sound (interleaved stereo at [`RATE`]) into source `src` at timeline frame
    /// `pos`, on top of what is already waiting there, so overlapping sounds add up. What is already
    /// mixed is dropped. Returns the number of frames dropped as too late.
    pub fn add(&mut self, src: usize, pos: i64, frames: &[f32]) -> i64 {
        let emitted = self.emitted;
        let Some(t) = self.tracks.get_mut(src) else { return 0 };
        let n = (frames.len() / CHANNELS) as i64;
        let late = (emitted - pos).clamp(0, n);
        if late == n {
            return n;
        }
        let (pos, frames) = (pos + late, &frames[late as usize * CHANNELS..n as usize * CHANNELS]);
        let end = pos + n - late;
        if t.data.is_empty() {
            t.start = pos;
        } else if pos < t.start {
            for _ in 0..(t.start - pos) as usize * CHANNELS {
                t.data.push_front(0.0);
            }
            t.start = pos;
        }
        let have = t.start + t.frames();
        if end > have {
            t.data.extend(std::iter::repeat_n(0.0, (end - have) as usize * CHANNELS));
        }
        let at = (pos - t.start) as usize * CHANNELS;
        for (i, s) in frames.iter().enumerate() {
            t.data[at + i] += s;
        }
        t.next = Some(t.next.map_or(end, |e| e.max(end)));
        late
    }

    /// Mix the next `n` frames into `out` (cleared first, `n`·2 samples), clamped to ±1.
    pub fn mix(&mut self, n: usize, out: &mut Vec<f32>) {
        out.clear();
        out.resize(n * CHANNELS, 0.0);
        let from = self.emitted;
        let to = from + n as i64;
        for t in &mut self.tracks {
            t.drop_before(from);
            let a = t.start.max(from);
            let b = (t.start + t.frames()).min(to);
            for f in a..b {
                let src = (f - t.start) as usize * CHANNELS;
                let dst = (f - from) as usize * CHANNELS;
                out[dst] += t.data[src];
                out[dst + 1] += t.data[src + 1];
            }
            t.drop_before(to);
        }
        for s in out.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
        self.emitted = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f32_bytes(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|s| s.to_ne_bytes()).collect()
    }

    #[test]
    fn planar_float_stereo() {
        let fmt = PcmFormat { rate: 48000.0, channels: 2, sample: SampleKind::F32, interleaved: false };
        let (l, r) = (f32_bytes(&[0.1, 0.2, 0.3]), f32_bytes(&[-0.1, -0.2, -0.3]));
        let mut out = vec![9.0];
        assert_eq!(to_stereo(&fmt, &[&l, &r], &mut out), 3);
        assert_eq!(out, vec![9.0, 0.1, -0.1, 0.2, -0.2, 0.3, -0.3]);
    }

    #[test]
    fn mono_int16_is_duplicated() {
        let fmt = PcmFormat { rate: 44100.0, channels: 1, sample: SampleKind::I16, interleaved: true };
        let b: Vec<u8> = [16384i16, -32768, 0].iter().flat_map(|s| s.to_ne_bytes()).collect();
        let mut out = Vec::new();
        assert_eq!(to_stereo(&fmt, &[&b], &mut out), 3);
        assert_eq!(out, vec![0.5, 0.5, -1.0, -1.0, 0.0, 0.0]);
    }

    #[test]
    fn surround_keeps_front_left_right() {
        let fmt = PcmFormat { rate: 48000.0, channels: 4, sample: SampleKind::F32, interleaved: true };
        let b = f32_bytes(&[0.1, 0.2, 0.7, 0.8, 0.3, 0.4, 0.7, 0.8, 0.5]); // trailing partial frame
        let mut out = Vec::new();
        assert_eq!(to_stereo(&fmt, &[&b], &mut out), 2);
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);
        let i32fmt = PcmFormat { rate: 48000.0, channels: 1, sample: SampleKind::I32, interleaved: false };
        let b: Vec<u8> = i32::MIN.to_ne_bytes().to_vec();
        out.clear();
        to_stereo(&i32fmt, &[&b], &mut out);
        assert_eq!(out, vec![-1.0, -1.0]);
    }

    #[test]
    fn resampler_identity_and_constant() {
        let mut r = Resampler::new(48000.0, 48000.0);
        let input: Vec<f32> = (0..10).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let mut out = Vec::new();
        r.process(&input[..8], &mut out);
        r.process(&input[8..], &mut out);
        // The last input frame is held back until the next block arrives.
        assert_eq!(out, input[..18].to_vec());

        let mut r = Resampler::new(44100.0, 48000.0);
        let mut out = Vec::new();
        for _ in 0..100 {
            r.process(&[0.25; 882], &mut out); // 10 ms blocks
        }
        assert!(out.iter().all(|&s| (s - 0.25).abs() < 1e-6));
        let frames = out.len() / 2;
        assert!((frames as i64 - 48000).abs() <= 2, "{frames}");
    }

    #[test]
    fn resampler_interpolates_across_blocks() {
        // 2:1 upsampling of a ramp: midpoints appear, including across the block boundary.
        let mut r = Resampler::new(1.0, 2.0);
        let mut out = Vec::new();
        r.process(&[0.0, 0.0, 1.0, 1.0], &mut out);
        r.process(&[2.0, 2.0, 3.0, 3.0], &mut out);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        assert_eq!(left, vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5]);
    }

    #[test]
    fn mixes_two_sources_and_fills_gaps_with_zeros() {
        let mut m = Mixer::new();
        m.push(SYSTEM, 0, &[0.5; 8]); // frames 0..4
        m.push(MIC, 2, &[0.25; 8]); // frames 2..6
        let mut out = Vec::new();
        m.mix(8, &mut out);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        assert_eq!(left, vec![0.5, 0.5, 0.75, 0.75, 0.25, 0.25, 0.0, 0.0]);
        assert_eq!(m.emitted(), 8);
        // Nothing pushed: silence.
        m.mix(3, &mut out);
        assert_eq!(out, vec![0.0; 6]);
    }

    #[test]
    fn late_audio_is_dropped_and_clamped() {
        let mut m = Mixer::new();
        let mut out = Vec::new();
        m.mix(4, &mut out);
        // Frames 0..6 arrive late: only 4..6 can still be used.
        assert_eq!(m.push(SYSTEM, 0, &[0.9; 12]), 4);
        assert_eq!(m.push(MIC, 4 + SNAP + 1, &[0.9; 4]), 0);
        // Entirely in the past: all dropped.
        let mut past = Mixer::new();
        past.mix(100, &mut out);
        assert_eq!(past.push(SYSTEM, 10, &[0.5; 20]), 10);
        m.mix(2, &mut out);
        assert_eq!(out, vec![0.9; 4]);
        let mut m = Mixer::new();
        m.push(SYSTEM, 0, &[0.8; 2]);
        m.push(MIC, 0, &[0.8; 2]);
        m.mix(1, &mut out);
        assert_eq!(out, vec![1.0, 1.0]);
    }

    fn left(out: &[f32]) -> Vec<f32> {
        out.iter().step_by(2).copied().collect()
    }

    #[test]
    fn jitter_snaps_and_jumps_resync() {
        let mut m = Mixer::new();
        let mut out = Vec::new();
        m.push(SYSTEM, 100, &[0.1; 20]); // frames 100..110
        m.push(SYSTEM, 112, &[0.2; 20]); // 2 frames of jitter: continues at 110..120
        m.mix(100, &mut out);
        assert_eq!(out, vec![0.0; 200]);
        m.mix(30, &mut out); // frames 100..130
        let l = left(&out);
        assert_eq!(&l[..10], &[0.1; 10]);
        assert_eq!(&l[10..20], &[0.2; 10]);
        assert_eq!(&l[20..], &[0.0; 10]);
        // A jump past SNAP is taken at face value: zeros in between.
        let at = 120 + SNAP + 10;
        m.push(SYSTEM, at, &[0.4; 2]);
        m.mix((at - 130 + 1) as usize, &mut out); // frames 130..=at
        let l = left(&out);
        let n = l.len();
        assert_eq!(l[n - 1], 0.4);
        assert!(l[..n - 1].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn horizon_waits_for_delivering_sources_only() {
        let r = f64::from(RATE);
        // Nobody delivering: LATENCY behind real time.
        assert_eq!(horizon(10.0, 0.0, &[(None, None), (None, None)]), ((10.0 - LATENCY) * r) as i64);
        // System audio delivered 20 ms ago, data up to 9.5 s: wait for it.
        let sys = (Some(9.98), Some((9.5 * r) as i64));
        assert_eq!(horizon(10.0, 0.0, &[sys, (None, None)]), (9.5 * r) as i64);
        // A source silent for a second (mic turned off) does not hold the mix back.
        let mic = (Some(9.0), Some((8.0 * r) as i64));
        assert_eq!(horizon(10.0, 0.0, &[(None, None), mic]), ((10.0 - LATENCY) * r) as i64);
        // A delivering source far behind is not waited for beyond MAX_LAG.
        let slow = (Some(9.99), Some((5.0 * r) as i64));
        assert_eq!(horizon(10.0, 0.0, &[slow, (None, None)]), ((10.0 - MAX_LAG) * r) as i64);
        // Relative to the first frame.
        assert_eq!(horizon(10.0, 4.0, &[(None, None)]), ((6.0 - LATENCY) * r) as i64);
    }

    #[test]
    fn added_sounds_overlap_and_late_parts_are_dropped() {
        let mut m = Mixer::new();
        let mut out = Vec::new();
        m.mix(10, &mut out);
        // A tap at frames 12..16 and an overlapping one at 14..18 add up.
        assert_eq!(m.add(TAPS, 12, &[0.25; 8]), 0);
        assert_eq!(m.add(TAPS, 14, &[0.5; 8]), 0);
        // One that starts before the waiting data (10..12) and one partly in the past (8..11).
        assert_eq!(m.add(TAPS, 10, &[0.125; 4]), 0);
        assert_eq!(m.add(TAPS, 8, &[0.0625; 6]), 2);
        // System audio underneath.
        m.push(SYSTEM, 10, &[0.1; 20]);
        m.mix(10, &mut out); // frames 10..20
        let want = [0.2875, 0.225, 0.35, 0.35, 0.85, 0.85, 0.6, 0.6, 0.1, 0.1];
        let got = left(&out);
        assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-6), "{got:?}");
        // Entirely in the past: all dropped. Odd sample counts do not overrun.
        assert_eq!(m.add(TAPS, 0, &[1.0; 8]), 4);
        assert_eq!(m.add(TAPS, 30, &[1.0; 5]), 0);
    }

    #[test]
    fn decodes_the_tap_sounds() {
        let tap = decode_wav(include_bytes!("../../../assets/tap1.wav")).expect("tap1.wav");
        assert_eq!(tap.len() / CHANNELS, 2669, "55.6 ms at 48 kHz");
        assert!((peak(&tap) - 0.8).abs() < 0.01, "{}", peak(&tap));
        assert!(tap.chunks(2).all(|f| f[0] == f[1]), "mono is duplicated");
        // A 2-frame stereo file at 24 kHz is upsampled; garbage is refused.
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\xc0\x5d\0\0\0\0\0\0\x04\0\x10\0data\x08\0\0\0".to_vec();
        for s in [16384i16, -16384, 16384, -16384] {
            wav.extend(s.to_le_bytes());
        }
        let up = decode_wav(&wav).expect("24 kHz stereo");
        assert_eq!(left(&up), vec![0.5, 0.5, 0.5, 0.25]);
        assert!(decode_wav(b"RIFX....").is_err());
        let mut eight_bit = wav.clone();
        eight_bit[34] = 8;
        assert!(decode_wav(&eight_bit).unwrap_err().contains("8 bits"));
    }

    #[test]
    fn stats_summarise_each_source() {
        assert_eq!(peak(&[0.1, -0.7, 0.3]), 0.7);
        assert_eq!(peak(&[]), 0.0);
        assert_eq!(SourceStats::default().summary(MIC), "microphone: no buffers");
        let s = SourceStats { buffers: 375, unreadable: 0, frames: 384_000, late: 4800, peak: 0.0 };
        assert_eq!(
            s.summary(SYSTEM),
            "system audio: 375 buffers (0 unreadable), 8.0 s read, 0.1 s too late, peak 0.000 (silent)"
        );
        let s = SourceStats { peak: 0.4123, ..s };
        assert!(s.summary(SYSTEM).ends_with("peak 0.412"), "{}", s.summary(SYSTEM));
    }

    #[test]
    fn overlap_keeps_the_earlier_data() {
        let mut m = Mixer::new();
        m.push(SYSTEM, 5000, &[0.1; 4000]); // frames 5000..7000
        m.push(SYSTEM, 5100, &[0.3; 200]); // jumps back past SNAP into waiting data: dropped
        m.push(SYSTEM, 7000, &[0.2; 2]); // far from 5200: taken at 7000, right after the data
        let mut out = Vec::new();
        m.mix(7001, &mut out);
        let l = left(&out);
        assert_eq!(l[4999], 0.0);
        assert_eq!(l[5000], 0.1);
        assert_eq!(l[5150], 0.1);
        assert_eq!(l[6999], 0.1);
        assert_eq!(l[7000], 0.2);
    }
}
