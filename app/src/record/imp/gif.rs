//! GIF recorder (SPEC §4 "GIF recorder"): frames are copied out of the stream into recycled
//! buffers and handed to an encoder thread through a bounded queue. When the encoder falls
//! behind, frames are dropped (the newest one is held back and sent when there is room), so
//! memory stays bounded. Delays come from the frame timestamps: a still screen sends nothing
//! and simply extends the last frame.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::CVPixelBuffer;
use stash_gif::{FrameClock, GifEncoder, LAST_FRAME_MS, queue_capacity};

use super::cm;
use super::stream::{Progress, Sink};

pub struct Frame {
    pixels: Vec<u8>,
    /// Milliseconds since the first frame.
    ms: i64,
}

pub enum Msg {
    Frame(Frame),
    /// The recording ended at this many milliseconds.
    End(i64),
}

struct State {
    tx: Option<SyncSender<Msg>>,
    recycled: Receiver<Vec<u8>>,
    /// The newest frame, waiting for room in the queue.
    pending: Option<Frame>,
    allocated: usize,
    limit: usize,
    worker: Option<JoinHandle<Result<u64, String>>>,
    captured: u64,
    dropped: u64,
}

pub struct GifSink {
    path: PathBuf,
    width: usize,
    height: usize,
    progress: Arc<Progress>,
    cancel: Arc<AtomicBool>,
    state: Mutex<State>,
}

impl GifSink {
    pub fn new(path: &Path, width: usize, height: usize, progress: Arc<Progress>) -> Result<GifSink, String> {
        if width == 0 || height == 0 || width > usize::from(u16::MAX) || height > usize::from(u16::MAX) {
            return Err(format!("cannot record a {width}x{height} GIF"));
        }
        let file = File::create(path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        let capacity = queue_capacity(width * height * 4);
        let (tx, rx) = sync_channel(capacity);
        let (back, recycled) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("stash-gif-encode".into())
            .spawn(move || encode(file, width, height, rx, back, stop))
            .map_err(|e| format!("cannot start the GIF encoder: {e}"))?;
        tracing::info!("recording GIF: {width}x{height} px, queue {capacity} frames, {}", path.display());
        Ok(GifSink {
            path: path.to_path_buf(),
            width,
            height,
            progress,
            cancel,
            state: Mutex::new(State {
                tx: Some(tx),
                recycled,
                pending: None,
                allocated: 0,
                // Queue + the frame being encoded + the one held back by the encoder + pending.
                limit: capacity + 3,
                worker: Some(worker),
                captured: 0,
                dropped: 0,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn end_ms(&self) -> Option<i64> {
        Some(((self.progress.end()? - self.progress.start()?) * 1000.0).round() as i64)
    }
}

impl State {
    fn buffer(&mut self) -> Option<Vec<u8>> {
        if let Some(f) = self.pending.take() {
            self.dropped += 1;
            return Some(f.pixels);
        }
        if let Ok(b) = self.recycled.try_recv() {
            return Some(b);
        }
        (self.allocated < self.limit).then(|| {
            self.allocated += 1;
            Vec::new()
        })
    }

    fn send(&mut self, f: Frame) {
        let Some(tx) = &self.tx else { return };
        match tx.try_send(Msg::Frame(f)) {
            Ok(()) => {}
            Err(TrySendError::Full(Msg::Frame(f))) => self.pending = Some(f),
            Err(_) => {} // the encoder stopped (error): drop
        }
    }
}

impl Sink for GifSink {
    fn frame(&self, pixels: CFRetained<CVPixelBuffer>, pts: CMTime) {
        let t = cm::seconds(pts);
        let start = self.progress.begin(t);
        let ms = ((t - start) * 1000.0).round() as i64;
        let mut st = self.lock();
        if st.tx.is_none() {
            return;
        }
        let Some(mut buf) = st.buffer() else {
            st.dropped += 1;
            tracing::debug!("GIF frame at {ms} ms dropped: all buffers in use");
            return;
        };
        let (w, h) = (self.width, self.height);
        if cm::with_bgra(&pixels, |px, pw, ph, stride| cm::copy_tight(px, pw, ph, stride, w, h, &mut buf)).is_none() {
            tracing::debug!("GIF frame at {ms} ms skipped: unreadable pixel buffer");
            st.allocated -= 1;
            return;
        }
        drop(pixels);
        st.captured += 1;
        st.send(Frame { pixels: buf, ms });
    }

    fn audio(&self, _sb: &CMSampleBuffer, _mic: bool) {}

    fn tick(&self) {
        let mut st = self.lock();
        if let Some(f) = st.pending.take() {
            st.send(f);
        }
    }

    fn finish(&self, discard: bool) -> Result<PathBuf, String> {
        let worker = {
            let mut st = self.lock();
            if discard {
                self.cancel.store(true, Ordering::Relaxed);
            } else if let Some(tx) = st.tx.take() {
                if let Some(f) = st.pending.take() {
                    let _ = tx.send(Msg::Frame(f));
                }
                if let Some(end) = self.end_ms() {
                    let _ = tx.send(Msg::End(end));
                }
            }
            st.tx = None;
            tracing::info!("GIF: {} frames captured, {} dropped", st.captured, st.dropped);
            st.worker.take()
        };
        let result = match worker.map(|w| w.join()) {
            Some(Ok(r)) => r,
            Some(Err(_)) => Err("the GIF encoder panicked".to_string()),
            None => Err("the GIF encoder is gone".to_string()),
        };
        match result {
            Ok(frames) if !discard => {
                tracing::info!("GIF: {frames} frames written to {}", self.path.display());
                Ok(self.path.clone())
            }
            other => {
                let _ = std::fs::remove_file(&self.path);
                Err(other.err().unwrap_or_else(|| "cancelled".to_string()))
            }
        }
    }
}

/// The encoder thread. A frame's delay is known when the next one arrives; the last frame
/// lasts until the end of the recording (at least one frame interval).
pub fn encode(
    file: File,
    width: usize,
    height: usize,
    rx: Receiver<Msg>,
    back: Sender<Vec<u8>>,
    cancel: Arc<AtomicBool>,
) -> Result<u64, String> {
    let io = |e: std::io::Error| format!("writing the GIF: {e}");
    let mut enc = GifEncoder::new(BufWriter::with_capacity(1 << 16, file), width as u16, height as u16).map_err(io)?;
    let stride = width * 4;
    let mut clock = FrameClock::new();
    let mut prev: Option<Frame> = None;
    let mut end = None;
    let mut written = 0u64;
    for msg in &rx {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        match msg {
            Msg::Frame(f) => {
                if let Some(cs) = clock.frame(f.ms)
                    && let Some(p) = prev.take()
                {
                    enc.push_frame(&p.pixels, stride, cs).map_err(io)?;
                    written += 1;
                    let _ = back.send(p.pixels);
                }
                prev = Some(f);
            }
            Msg::End(ms) => {
                end = Some(ms);
                break;
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let last = prev.ok_or("no frames were captured")?;
    let cs = match end {
        Some(e) if e - last.ms > LAST_FRAME_MS => clock.frame(e),
        _ => clock.finish(),
    }
    .unwrap_or(stash_gif::MIN_DELAY_CS);
    enc.push_frame(&last.pixels, stride, cs).map_err(io)?;
    written += 1;
    let mut out = enc.finish().map_err(io)?;
    out.flush().map_err(io)?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, shade: u8, ms: i64) -> Msg {
        Msg::Frame(Frame { pixels: vec![shade; w * h * 4], ms })
    }

    fn run(msgs: Vec<Msg>, name: &str) -> (Result<u64, String>, PathBuf) {
        let path = std::env::temp_dir().join(format!("stash-gif-{name}-{}.gif", std::process::id()));
        let file = File::create(&path).unwrap();
        let (tx, rx) = sync_channel(8);
        let (back, _recycled) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let t = std::thread::spawn(move || encode(file, 4, 3, rx, back, cancel));
        for m in msgs {
            tx.send(m).unwrap();
        }
        drop(tx);
        (t.join().unwrap(), path)
    }

    /// The delays (cs) of the frames in a GIF file.
    fn delays(bytes: &[u8]) -> Vec<u16> {
        (0..bytes.len().saturating_sub(6))
            .filter(|&i| bytes[i] == 0x21 && bytes[i + 1] == 0xF9 && bytes[i + 2] == 4)
            .map(|i| u16::from_le_bytes([bytes[i + 4], bytes[i + 5]]))
            .collect()
    }

    #[test]
    fn delays_follow_the_timestamps_and_the_end() {
        let (r, path) =
            run(vec![frame(4, 3, 10, 0), frame(4, 3, 200, 500), frame(4, 3, 90, 530), Msg::End(2530)], "delays");
        assert_eq!(r, Ok(3));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..6], b"GIF89a");
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 4);
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 3);
        // 500 ms, 30 ms, then the still screen until the end: 2 s.
        assert_eq!(delays(&bytes), vec![50, 3, 200]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_stop_right_after_the_last_frame_gives_one_frame_interval() {
        let (r, path) = run(vec![frame(4, 3, 10, 0), frame(4, 3, 99, 100), Msg::End(120)], "short");
        assert_eq!(r, Ok(2));
        assert_eq!(delays(&std::fs::read(&path).unwrap()), vec![10, 7]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn no_frames_is_an_error() {
        let (r, path) = run(vec![Msg::End(100)], "empty");
        assert!(r.is_err());
        let _ = std::fs::remove_file(path);
    }
}
