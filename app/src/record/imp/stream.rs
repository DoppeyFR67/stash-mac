//! ScreenCaptureKit stream of one display region (SPEC §4 "Mac"). Frames, audio and a 50 ms
//! tick reach the [`Sink`] on one serial dispatch queue, so a sink never sees two calls at once.
//! The stream delivers frames only when the picture changes; sinks work from the presentation
//! timestamps (host clock).

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{CVPixelBuffer, kCVPixelFormatType_32BGRA};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use super::cm;

const TICK: Duration = Duration::from_millis(50);

/// What a stream records.
pub struct Params {
    pub display: u32,
    /// Display points, top-left origin.
    pub source: CGRect,
    pub width: usize,
    pub height: usize,
    pub fps: i32,
    pub queue_depth: isize,
    /// System audio (and the microphone output, used while `mic` is on).
    pub audio: bool,
    pub mic: bool,
    pub cursor: bool,
    /// Window numbers to leave out of the picture (the frame and the pill).
    pub exclude: Vec<u32>,
}

/// Receives the stream's media on the stream queue.
pub trait Sink: Send + Sync {
    /// A complete frame (BGRA) shown at `pts`.
    fn frame(&self, pixels: CFRetained<CVPixelBuffer>, pts: CMTime);
    /// System audio or microphone samples.
    fn audio(&self, sb: &CMSampleBuffer, mic: bool);
    /// Every 50 ms while the stream runs.
    fn tick(&self);
    /// The stream has stopped: complete the file, or delete it when `discard`. Called once.
    fn finish(&self, discard: bool) -> Result<PathBuf, String>;
}

/// Recording time, shared with the pill's timer. Starts at the first frame.
#[derive(Default)]
pub struct Progress {
    times: Mutex<(Option<f64>, Option<f64>)>,
}

impl Progress {
    fn lock(&self) -> MutexGuard<'_, (Option<f64>, Option<f64>)> {
        self.times.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first frame's host time (only the first call counts). Returns the start.
    pub fn begin(&self, t: f64) -> f64 {
        *self.lock().0.get_or_insert(t)
    }

    pub fn start(&self) -> Option<f64> {
        self.lock().0
    }

    /// Host time the stop was asked for (only the first call counts).
    pub fn end_at(&self, t: f64) {
        self.lock().1.get_or_insert(t);
    }

    pub fn end(&self) -> Option<f64> {
        self.lock().1
    }

    /// Seconds recorded, `None` until the first frame.
    pub fn elapsed(&self) -> Option<f64> {
        let (start, end) = *self.lock();
        let start = start?;
        Some((end.unwrap_or_else(cm::now) - start).max(0.0))
    }
}

pub type Done = Box<dyn FnOnce(Result<PathBuf, String>) + Send>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Starting,
    Running,
    Stopping,
    Finished,
}

struct State {
    phase: Phase,
    discard: bool,
    error: Option<String>,
    mic: bool,
    cursor: bool,
    stream: Option<Retained<SCStream>>,
    config: Option<Retained<SCStreamConfiguration>>,
    output: Option<Retained<Output>>,
    done: Option<Done>,
}

// SAFETY: SCStream and SCStreamConfiguration are used from any thread by design (completion
// handlers run on ScreenCaptureKit's queues); every access goes through the mutex.
unsafe impl Send for State {}

struct Inner {
    queue: DispatchRetained<DispatchQueue>,
    sink: Arc<dyn Sink>,
    progress: Arc<Progress>,
    state: Mutex<State>,
    finished: (Mutex<bool>, Condvar),
}

/// A running (or starting) capture. Dropping the handle does not stop it.
pub struct Stream {
    inner: Arc<Inner>,
}

fn error_text(e: *mut NSError, what: &str) -> String {
    // SAFETY: ScreenCaptureKit passes a valid error or null.
    match unsafe { e.as_ref() } {
        Some(e) => format!("{what}: {} ({} {})", e.localizedDescription(), e.domain(), e.code()),
        None => what.to_string(),
    }
}

impl Stream {
    /// Ask for the shareable content, then build and start the stream. `done` gets the sink's
    /// result once the stream has stopped (or failed to start).
    pub fn start(params: Params, sink: Arc<dyn Sink>, progress: Arc<Progress>, done: Done) -> Stream {
        let queue = DispatchQueue::new("local.stash.record", None);
        let inner = Arc::new(Inner {
            queue,
            sink,
            progress,
            state: Mutex::new(State {
                phase: Phase::Starting,
                discard: false,
                error: None,
                mic: params.mic,
                cursor: params.cursor,
                stream: None,
                config: None,
                output: None,
                done: Some(done),
            }),
            finished: (Mutex::new(false), Condvar::new()),
        });
        let me = inner.clone();
        let params = Arc::new(params);
        let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes valid content or null.
            let opened = match unsafe { content.as_ref() } {
                Some(c) => me.open(c, &params),
                None => Err(error_text(err, "cannot list shareable content")),
            };
            if let Err(e) = opened {
                me.fail(e);
            }
        });
        // SAFETY: the block lives as long as ScreenCaptureKit needs it (it copies it).
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false, true, &block,
            )
        };
        schedule_tick(&inner);
        Stream { inner }
    }

    /// Stop capturing and finish the file (`discard`: delete it instead).
    pub fn stop(&self, discard: bool) {
        self.inner.stop(discard);
    }

    /// Turn the microphone on or off, live.
    pub fn set_microphone(&self, on: bool) {
        self.inner.update(|st| st.mic = on, move |c| unsafe { c.setCaptureMicrophone(on) });
    }

    /// Show or hide the cursor in the recording (hidden while the pointer stick replaces it).
    pub fn set_cursor(&self, on: bool) {
        self.inner.update(|st| st.cursor = on, move |c| unsafe { c.setShowsCursor(on) });
    }

    /// Block until the sink has finished, at most `timeout`. True if it did.
    pub fn wait(&self, timeout: Duration) -> bool {
        let (lock, cv) = &self.inner.finished;
        let done = lock.lock().unwrap_or_else(|e| e.into_inner());
        let (done, _) = cv.wait_timeout_while(done, timeout, |d| !*d).unwrap_or_else(|e| e.into_inner());
        *done
    }
}

fn schedule_tick(inner: &Arc<Inner>) {
    let weak = Arc::downgrade(inner);
    let when = DispatchTime::try_from(TICK).unwrap_or(DispatchTime::NOW);
    let _ = inner.queue.after(when, move || {
        let Some(me) = weak.upgrade() else { return };
        let phase = me.lock().phase;
        match phase {
            Phase::Finished => return,
            Phase::Running => me.sink.tick(),
            Phase::Starting | Phase::Stopping => {}
        }
        schedule_tick(&me);
    });
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open(self: &Arc<Self>, content: &SCShareableContent, p: &Params) -> Result<(), String> {
        // SAFETY: reading ScreenCaptureKit's immutable content lists.
        let displays = unsafe { content.displays() };
        let display = displays
            .iter()
            .find(|d| unsafe { d.displayID() } == p.display)
            .ok_or_else(|| format!("display {} is not available for capture", p.display))?;
        let windows = unsafe { content.windows() };
        let excluded: Vec<Retained<SCWindow>> =
            windows.iter().filter(|w| p.exclude.contains(&unsafe { w.windowID() })).collect();
        if excluded.len() != p.exclude.len() {
            tracing::warn!("recording: found {} of the {} windows to hide", excluded.len(), p.exclude.len());
        }
        let excluded = NSArray::from_retained_slice(&excluded);
        // SAFETY: a display and windows from the same shareable content.
        let filter =
            unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &excluded) };

        let (mic, cursor) = {
            let st = self.lock();
            (st.mic, st.cursor)
        };
        // SAFETY: setting documented configuration properties on a fresh object.
        let config = unsafe {
            let c = SCStreamConfiguration::new();
            c.setSourceRect(p.source);
            c.setWidth(p.width);
            c.setHeight(p.height);
            c.setPixelFormat(kCVPixelFormatType_32BGRA);
            c.setShowsCursor(cursor);
            c.setMinimumFrameInterval(CMTime::new(1, p.fps));
            c.setQueueDepth(p.queue_depth);
            // sRGB pixels: what GIF viewers assume, and BT.709 primaries for the video.
            c.setColorSpaceName(kCGColorSpaceSRGB);
            if p.audio {
                c.setCapturesAudio(true);
                c.setSampleRate(48_000);
                c.setChannelCount(2);
                // Stash's own tap sounds are mixed into the video directly (ScreenCaptureKit did
                // not record them): leave them out here so they can never be in it twice.
                c.setExcludesCurrentProcessAudio(true);
                c.setCaptureMicrophone(mic);
            }
            c
        };

        let output = Output::new(Arc::downgrade(self));
        let delegate: &ProtocolObject<dyn SCStreamDelegate> = ProtocolObject::from_ref(&*output);
        let sink_output: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output);
        // SAFETY: the delegate and outputs are kept alive in `State` while the stream runs.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, Some(delegate))
        };
        let add = |kind: SCStreamOutputType| {
            // SAFETY: a serial queue owned by this stream.
            unsafe { stream.addStreamOutput_type_sampleHandlerQueue_error(sink_output, kind, Some(&self.queue)) }
                .map_err(|e| error_text(Retained::as_ptr(&e) as *mut NSError, "cannot add stream output"))
        };
        add(SCStreamOutputType::Screen)?;
        if p.audio {
            add(SCStreamOutputType::Audio)?;
            if let Err(e) = add(SCStreamOutputType::Microphone) {
                tracing::warn!("recording: no microphone output: {e}");
            }
        }

        {
            let mut st = self.lock();
            if st.phase != Phase::Starting {
                // Stopped or cancelled while the content was being listed: nothing was captured.
                drop(st);
                let me = self.clone();
                self.queue.exec_async(move || me.finish());
                return Ok(());
            }
            st.phase = Phase::Running;
            st.stream = Some(stream.clone());
            st.config = Some(config);
            st.output = Some(output);
        }
        tracing::info!(
            "recording: capturing display {} {:?} at {}x{} px, {} fps, audio {}, mic {}",
            p.display,
            p.source,
            p.width,
            p.height,
            p.fps,
            p.audio,
            p.audio && mic
        );
        let me = self.clone();
        let started = RcBlock::new(move |err: *mut NSError| {
            if !err.is_null() {
                me.fail(error_text(err, "cannot start capture"));
            }
        });
        // SAFETY: ScreenCaptureKit copies the block.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&started)) };
        Ok(())
    }

    /// The stream could not be set up or started (so no samples will come): discard the file
    /// and report `e`.
    fn fail(self: &Arc<Self>, e: String) {
        {
            let mut st = self.lock();
            if st.phase == Phase::Finished {
                return;
            }
            st.error.get_or_insert(e);
            st.discard = true;
            st.phase = Phase::Stopping;
        }
        self.progress.end_at(cm::now());
        let me = self.clone();
        self.queue.exec_async(move || me.finish());
    }

    fn stop(self: &Arc<Self>, discard: bool) {
        self.progress.end_at(cm::now());
        let stream = {
            let mut st = self.lock();
            st.discard |= discard;
            match st.phase {
                Phase::Running => {
                    st.phase = Phase::Stopping;
                    st.stream.clone()
                }
                Phase::Starting => {
                    // `open` sees this and finishes without starting.
                    st.phase = Phase::Stopping;
                    return;
                }
                Phase::Stopping | Phase::Finished => return,
            }
        };
        let Some(stream) = stream else { return };
        let me = self.clone();
        let stopped = RcBlock::new(move |err: *mut NSError| {
            if !err.is_null() {
                tracing::debug!("recording: {}", error_text(err, "stop capture"));
            }
            let me2 = me.clone();
            me.queue.exec_async(move || me2.finish());
        });
        // SAFETY: ScreenCaptureKit copies the block; its completion runs once.
        unsafe { stream.stopCaptureWithCompletionHandler(Some(&stopped)) };
    }

    /// The system stopped the stream (display gone, permission revoked, ...): keep what was
    /// recorded.
    fn stopped_by_system(self: &Arc<Self>, error: &NSError) {
        tracing::warn!(
            "recording: capture stopped: {} ({} {})",
            error.localizedDescription(),
            error.domain(),
            error.code()
        );
        self.progress.end_at(cm::now());
        {
            let mut st = self.lock();
            if matches!(st.phase, Phase::Finished) {
                return;
            }
            st.phase = Phase::Stopping;
        }
        let me = self.clone();
        self.queue.exec_async(move || me.finish());
    }

    /// On the queue, after the stream stopped: let the sink complete or discard the file.
    fn finish(self: &Arc<Self>) {
        let (discard, error, done) = {
            let mut st = self.lock();
            if st.phase == Phase::Finished {
                return;
            }
            st.phase = Phase::Finished;
            st.stream = None;
            st.config = None;
            st.output = None;
            (st.discard, st.error.take(), st.done.take())
        };
        let result = match error {
            Some(e) => {
                let _ = self.sink.finish(true);
                Err(e)
            }
            None if discard => {
                let _ = self.sink.finish(true);
                Err("cancelled".to_string())
            }
            None => self.sink.finish(false),
        };
        match &result {
            Ok(path) => tracing::info!("recording: finished {}", path.display()),
            Err(e) if discard && e == "cancelled" => tracing::info!("recording: discarded"),
            Err(e) => tracing::error!("recording failed: {e}"),
        }
        if let Some(done) = done {
            done(result);
        }
        let (lock, cv) = &self.finished;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    fn update(&self, remember: impl FnOnce(&mut State), apply: impl FnOnce(&SCStreamConfiguration)) {
        let mut st = self.lock();
        remember(&mut st);
        if st.phase != Phase::Running {
            return;
        }
        let (Some(stream), Some(config)) = (&st.stream, &st.config) else { return };
        apply(config);
        let block = RcBlock::new(|err: *mut NSError| {
            if !err.is_null() {
                tracing::warn!("recording: {}", error_text(err, "cannot update the stream"));
            }
        });
        // SAFETY: ScreenCaptureKit copies the configuration and the block.
        unsafe { stream.updateConfiguration_completionHandler(config, Some(&block)) };
    }

    fn sample(&self, sb: &CMSampleBuffer, kind: SCStreamOutputType) {
        // SAFETY: a valid sample buffer from ScreenCaptureKit.
        let pts = unsafe { sb.presentation_time_stamp() };
        if let Some(end) = self.progress.end()
            && cm::seconds(pts) > end
        {
            return; // after the stop was asked for
        }
        if kind == SCStreamOutputType::Screen {
            if !frame_complete(sb) {
                return;
            }
            // SAFETY: as above.
            if let Some(pixels) = unsafe { sb.image_buffer() } {
                self.sink.frame(pixels, pts);
            }
        } else if kind == SCStreamOutputType::Audio {
            self.sink.audio(sb, false);
        } else if kind == SCStreamOutputType::Microphone {
            self.sink.audio(sb, true);
        }
    }
}

/// True for frames with new content (idle frames repeat the previous picture and carry none).
fn frame_complete(sb: &CMSampleBuffer) -> bool {
    // SAFETY: reading the attachments ScreenCaptureKit put on its own sample buffer.
    let Some(attachments) = (unsafe { sb.sample_attachments_array(false) }) else { return true };
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of NSDictionary.
    let array: &NSArray<NSDictionary<NSString, objc2::runtime::AnyObject>> =
        unsafe { &*(CFRetained::as_ptr(&attachments).as_ptr() as *const NSArray<NSDictionary<_, _>>) };
    let Some(info) = array.firstObject() else { return true };
    // SAFETY: reading an immutable ScreenCaptureKit constant.
    let key = unsafe { SCStreamFrameInfoStatus };
    let Some(status) = info.objectForKey(key) else { return true };
    let Some(n) = status.downcast_ref::<NSNumber>() else { return true };
    n.integerValue() == SCFrameStatus::Complete.0
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "StashRecordStreamOutput"]
    #[ivars = Weak<Inner>]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _stream: &SCStream, sb: &CMSampleBuffer, kind: SCStreamOutputType) {
            if let Some(inner) = self.ivars().upgrade() {
                inner.sample(sb, kind);
            }
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            if let Some(inner) = self.ivars().upgrade() {
                inner.stopped_by_system(error);
            }
        }
    }
);

impl Output {
    fn new(inner: Weak<Inner>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(inner);
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_counts_from_the_first_frame_to_the_stop() {
        let p = Progress::default();
        assert_eq!(p.elapsed(), None);
        assert_eq!(p.begin(100.0), 100.0);
        assert_eq!(p.begin(105.0), 100.0);
        p.end_at(102.5);
        p.end_at(110.0);
        assert_eq!(p.elapsed(), Some(2.5));
        assert_eq!(p.start(), Some(100.0));
        assert_eq!(p.end(), Some(102.5));
    }
}
