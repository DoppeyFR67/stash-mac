//! Frame-delay arithmetic from `GifRecorder.cs`.

/// Capture rate of the GIF recorder.
pub const FPS: u32 = 15;
/// GIF recordings stop automatically after this many seconds.
pub const MAX_SECONDS: u32 = 180;
/// Duration given to the last frame, in milliseconds (`1000 / FPS`, truncated like the C# `(long)(1000.0 / fps)`).
pub const LAST_FRAME_MS: i64 = (1000 / FPS) as i64;
/// Smallest delay written for a frame, in centiseconds.
pub const MIN_DELAY_CS: u16 = 2;

/// Converts millisecond frame durations to GIF centisecond delays, carrying the rounding error forward so that
/// playback keeps real time. Minimum 2 cs per frame (the carry then goes negative and is paid back later).
#[derive(Debug, Clone, Default)]
pub struct DelayConverter {
    carry: f64,
}

impl DelayConverter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Delay in centiseconds for a frame that lasted `ms` milliseconds.
    /// Rounds half to even (like C# `Math.Round`), clamps to `2..=65535`.
    pub fn delay_cs(&mut self, ms: i64) -> u16 {
        let exact = ms as f64 / 10.0 + self.carry;
        let cs = exact.round_ties_even().clamp(f64::from(MIN_DELAY_CS), f64::from(u16::MAX));
        self.carry = exact - cs;
        cs as u16
    }

    /// Delay of the last frame of a recording: `1000 / FPS` ms (66 ms, normally 7 cs).
    pub fn last_frame_delay_cs(&mut self) -> u16 {
        self.delay_cs(LAST_FRAME_MS)
    }
}

/// Turns capture timestamps into per-frame delays. Each frame's delay is only known once the next frame's
/// timestamp arrives, so [`FrameClock::frame`] returns the delay of the *previous* frame.
///
/// ```
/// # use stash_gif::FrameClock;
/// let mut clock = FrameClock::new();
/// assert_eq!(clock.frame(0), None);
/// assert_eq!(clock.frame(67), Some(7)); // delay of frame 0
/// assert_eq!(clock.finish(), Some(6)); // last frame: 6.6 cs minus the 0.3 cs carried = 6
/// ```
#[derive(Debug, Clone, Default)]
pub struct FrameClock {
    conv: DelayConverter,
    last_ms: Option<i64>,
}

impl FrameClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a frame captured at `timestamp_ms` (milliseconds since the recording started). Returns the delay
    /// (cs) of the previous frame, or `None` for the first frame.
    pub fn frame(&mut self, timestamp_ms: i64) -> Option<u16> {
        let prev = self.last_ms.replace(timestamp_ms)?;
        Some(self.conv.delay_cs(timestamp_ms - prev))
    }

    /// Ends the recording. Returns the delay of the last frame, or `None` if no frame was registered.
    pub fn finish(&mut self) -> Option<u16> {
        self.last_ms.take()?;
        Some(self.conv.last_frame_delay_cs())
    }
}

/// Capacity of the capture-to-encoder frame queue for frames of `frame_bytes` bytes:
/// `clamp(32 MiB / nextPow2(frame_bytes) - 3, 1, 8)` (the 3 accounts for the producer, pending frame and encoder).
pub fn queue_capacity(frame_bytes: usize) -> usize {
    let rented = (frame_bytes as u64).max(1).next_power_of_two();
    let raw = (32u64 << 20) / rented;
    raw.saturating_sub(3).clamp(1, 8) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants() {
        assert_eq!(FPS, 15);
        assert_eq!(MAX_SECONDS, 180);
        assert_eq!(LAST_FRAME_MS, 66);
    }

    #[test]
    fn exact_multiples_have_no_carry() {
        let mut c = DelayConverter::new();
        assert_eq!(c.delay_cs(100), 10);
        assert_eq!(c.delay_cs(40), 4);
        assert_eq!(c.carry, 0.0);
    }

    #[test]
    fn rounding_error_is_carried() {
        // 66.67 ms frames: 6.667 cs -> 7, 6.667 - 0.333 = 6.334 -> 6, ... average stays 6.667.
        let mut c = DelayConverter::new();
        let total: u32 = (0..30).map(|_| u32::from(c.delay_cs(67))).sum(); // 30 * 6.7 = 201
        assert_eq!(total, 201);
        let mut c = DelayConverter::new();
        let d: Vec<u16> = (0..6).map(|_| c.delay_cs(64)).collect(); // 6.4 each
        assert_eq!(d.iter().map(|&v| u32::from(v)).sum::<u32>(), 38); // round(38.4)
        assert_eq!(d, vec![6, 7, 6, 7, 6, 6]);
    }

    #[test]
    fn minimum_two_cs_and_debt_is_repaid() {
        let mut c = DelayConverter::new();
        assert_eq!(c.delay_cs(0), 2);
        assert_eq!(c.delay_cs(0), 2);
        assert_eq!(c.delay_cs(10), 2); // exact is -3, clamped to 2
        assert!((c.carry - (-5.0)).abs() < 1e-9);
        // Long frame repays the accumulated debt.
        assert_eq!(c.delay_cs(100), 5);
        assert_eq!(c.carry, 0.0);
    }

    #[test]
    fn rounds_half_to_even_like_csharp() {
        let mut c = DelayConverter::new();
        assert_eq!(c.delay_cs(25), 2); // 2.5 -> 2 (even)
        let mut c = DelayConverter::new();
        assert_eq!(c.delay_cs(35), 4); // 3.5 -> 4 (even)
        let mut c = DelayConverter::new();
        assert_eq!(c.delay_cs(45), 4); // 4.5 -> 4
    }

    #[test]
    fn clamps_to_u16() {
        let mut c = DelayConverter::new();
        assert_eq!(c.delay_cs(10_000_000), u16::MAX);
    }

    #[test]
    fn last_frame_is_seven_cs() {
        let mut c = DelayConverter::new();
        assert_eq!(c.last_frame_delay_cs(), 7);
        // with carry from earlier frames it can differ by rounding
        let mut c = DelayConverter::new();
        c.delay_cs(64); // carry +0.4
        assert_eq!(c.last_frame_delay_cs(), 7); // 6.6 + 0.4 = 7.0
    }

    #[test]
    fn clock_pairs_timestamps() {
        let mut k = FrameClock::new();
        assert_eq!(k.finish(), None);
        assert_eq!(k.frame(5), None);
        assert_eq!(k.frame(72), Some(7)); // 67 ms
        assert_eq!(k.frame(139), Some(6)); // 67 ms, carry -0.3 -> 6.4 -> 6
        assert_eq!(k.finish(), Some(7));
        assert_eq!(k.finish(), None);
    }

    #[test]
    fn queue_capacity_formula() {
        // 3840x2160 BGRA = 33,177,600 -> 64 MiB rented -> 0 - 3 -> clamped to 1
        assert_eq!(queue_capacity(3840 * 2160 * 4), 1);
        // 1920x1080 -> 8 MiB -> 4 - 3 = 1
        assert_eq!(queue_capacity(1920 * 1080 * 4), 1);
        // 1280x720 -> 3.5 MB -> 4 MiB -> 8 - 3 = 5
        assert_eq!(queue_capacity(1280 * 720 * 4), 5);
        // exactly a power of two is not rounded up: 4 MiB -> 5
        assert_eq!(queue_capacity(4 << 20), 5);
        assert_eq!(queue_capacity((4 << 20) + 1), 1); // 8 MiB -> 1
        // 2 MiB -> 16 - 3 = 13 -> clamped to 8
        assert_eq!(queue_capacity(2 << 20), 8);
        assert_eq!(queue_capacity(0), 8);
        assert_eq!(queue_capacity(1), 8);
        assert_eq!(queue_capacity(usize::MAX / 2), 1);
    }
}
