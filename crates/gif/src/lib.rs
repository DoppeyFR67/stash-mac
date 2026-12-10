//! GIF encoder and GIF-recording timing helpers (port of `Gif/GifEncoder.cs` and the timing parts of
//! `Gif/GifRecorder.cs`). Pure Rust, no platform code: the caller feeds BGRA frames.
//!
//! # Public API
//!
//! ```text
//! pub const FPS: u32 = 15;
//! pub const MAX_SECONDS: u32 = 180;
//! pub const LAST_FRAME_MS: i64 = 66;     // 1000 / FPS, the last frame's duration
//! pub const MIN_DELAY_CS: u16 = 2;
//!
//! pub struct GifEncoder<W: io::Write>;
//! impl<W: io::Write> GifEncoder<W> {
//!     pub fn new(out: W, width: u16, height: u16) -> io::Result<Self>;
//!     pub fn push_frame(&mut self, bgra: &[u8], stride: usize, delay_cs: u16) -> io::Result<()>;
//!     pub fn finish(self) -> io::Result<W>;
//! }
//!
//! pub struct DelayConverter;             // ms -> cs with rounding carry, min 2 cs, ties-to-even
//! impl DelayConverter { pub fn new() -> Self; pub fn delay_cs(&mut self, ms: i64) -> u16;
//!                       pub fn last_frame_delay_cs(&mut self) -> u16; }
//!
//! pub struct FrameClock;                 // capture timestamps -> per-frame delays
//! impl FrameClock { pub fn new() -> Self; pub fn frame(&mut self, timestamp_ms: i64) -> Option<u16>;
//!                   pub fn finish(&mut self) -> Option<u16>; }
//!
//! pub fn queue_capacity(frame_bytes: usize) -> usize;   // clamp(32 MiB / nextPow2(bytes) - 3, 1, 8)
//! ```
//!
//! # Semantics
//!
//! * `push_frame(bgra, stride, delay_cs)`: `bgra` is top-down BGRA rows, `stride` bytes apart (>= `width * 4`),
//!   alpha ignored. `delay_cs` is how long *this* frame is shown. A frame identical to the previous one adds its
//!   delay to the previous (still pending) frame instead of being written; a changed frame writes the previous
//!   one (delay patched into its Graphic Control Extension) and becomes pending. The delay written for a frame is
//!   clamped to 2..=65535 cs. The first frame is always a full frame without transparency.
//! * `finish` writes the pending frame (its delay as pushed plus merged ones) and the trailer.
//! * Typical use with timestamps: the delay of frame *n* is only known when frame *n+1* is captured, so keep one
//!   frame back: `if let Some(cs) = clock.frame(ts) { enc.push_frame(prev_pixels, stride, cs)? }`, and at the end
//!   `clock.finish()` gives the delay for the last frame. (Alternatively push every frame with a nominal delay.)
//! * Output is not buffered beyond one frame; wrap a file in `BufWriter` if desired. Errors from the writer are
//!   returned; invalid dimensions, stride or buffer sizes give `ErrorKind::InvalidInput`.

mod encoder;
mod lzw;
mod quant;
mod timing;

pub use encoder::GifEncoder;
pub use timing::{DelayConverter, FPS, FrameClock, LAST_FRAME_MS, MAX_SECONDS, MIN_DELAY_CS, queue_capacity};
