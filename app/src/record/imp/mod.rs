//! The recording session on the main thread (SPEC §4–5): the red frame, the pill, the pointer
//! stick and the recorder. Capture and encoding run on the stream's dispatch queue (and, for GIF,
//! an encoder thread); the main thread only updates the UI.

mod audio;
mod cm;
mod gif;
mod naming;
mod pill;
mod stick;
mod stream;
mod video;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSPanel, NSScreen, NSView};
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopTimer, CGRect, kCFRunLoopCommonModes,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSNumber;
use stash_geom::types::Rect as GRect;

use super::{Kind, Region};
use crate::util::{after_main, ns, on_main, rect};
use crate::{app, img, paths, toast, ui};

/// The region and its screen, in the coordinate systems the windows need.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    /// The screen's frame (AppKit global, bottom-left origin).
    pub screen: CGRect,
    /// The region (AppKit global).
    pub region: CGRect,
    /// The region and the visible frame in screen points, top-left origin.
    pub region_local: GRect,
    pub work_local: GRect,
    pub scale: f64,
}

fn screen_number(s: &NSScreen) -> Option<u32> {
    let value = s.deviceDescription().objectForKey(&ns("NSScreenNumber"))?;
    Some(value.downcast_ref::<NSNumber>()?.unsignedIntValue())
}

impl Geometry {
    fn new(mtm: MainThreadMarker, r: &Region) -> Option<Geometry> {
        let screen = NSScreen::screens(mtm).iter().find(|s| screen_number(s) == Some(r.display))?;
        let sf = screen.frame();
        let vf = screen.visibleFrame();
        let (x, y, w, h) = (r.rect.origin.x, r.rect.origin.y, r.rect.size.width, r.rect.size.height);
        Some(Geometry {
            screen: sf,
            region: ui::from_top(sf, x, y, w, h),
            region_local: GRect::new(x, y, w, h),
            work_local: GRect::new(
                vf.origin.x - sf.origin.x,
                sf.origin.y + sf.size.height - (vf.origin.y + vf.size.height),
                vf.size.width,
                vf.size.height,
            ),
            scale: r.scale,
        })
    }
}

struct Recorder {
    progress: Arc<stream::Progress>,
    stream: stream::Stream,
    video: Option<Arc<video::VideoSink>>,
}

struct Session {
    id: u64,
    kind: Kind,
    region: Region,
    geo: Geometry,
    path: PathBuf,
    frame: Retained<NSPanel>,
    pill: pill::Pill,
    stick: RefCell<Option<stick::Stick>>,
    recorder: RefCell<Option<Recorder>>,
    timer: RefCell<Option<CFRetained<CFRunLoopTimer>>>,
    stopping: Cell<bool>,
    mic: Cell<bool>,
    pointer: Cell<bool>,
    preview: RefCell<Option<CFRetained<CGImage>>>,
}

thread_local! {
    static SESSION: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

fn current() -> Option<Rc<Session>> {
    SESSION.with_borrow(|s| s.clone())
}

fn current_id(id: u64) -> Option<Rc<Session>> {
    current().filter(|s| s.id == id)
}

/// Click-through red outline 4 pt outside the region (2 pt `#FF453A`, radius 3).
fn frame_window(mtm: MainThreadMarker, region: CGRect) -> Retained<NSPanel> {
    const PAD: f64 = 4.0;
    let f = rect(
        region.origin.x - PAD,
        region.origin.y - PAD,
        region.size.width + 2.0 * PAD,
        region.size.height + 2.0 * PAD,
    );
    let panel = ui::floating_panel(mtm, f, true);
    panel.setHasShadow(false);
    panel.setLevel(pill::level());
    let v = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, f.size.width, f.size.height));
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setBorderWidth(2.0);
        l.setBorderColor(Some(&crate::util::argb(ui::RECORD_RED).CGColor()));
        l.setCornerRadius(3.0);
    }
    panel.setContentView(Some(&v));
    panel
}

pub fn start(region: Region, kind: Kind) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if current().is_some() {
        tracing::warn!("recording: already recording, ignoring a new {kind:?}");
        return;
    }
    let Some(geo) = Geometry::new(mtm, &region) else {
        tracing::error!("recording: no screen for display {}", region.display);
        toast::show("Recording failed", "Check stash.log for details", None);
        return;
    };
    let dir = paths::captures();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::error!("recording: cannot create {}: {e}", dir.display());
        toast::show("Recording failed", "Check stash.log for details", None);
        return;
    }
    let path = naming::unique_path(&dir, &naming::stem(&stash_history::now_local()), naming::ext(kind));
    let mic = kind == Kind::Video && app::with(|a| a.record_microphone());
    let hotkey = app::with(|a| a.capture_hotkey());
    let frame = frame_window(mtm, geo.region);
    let pill = pill::Pill::new(mtm, kind, mic, &hotkey, &geo);
    frame.orderFrontRegardless();
    pill.show();
    let id = NEXT_ID.get();
    NEXT_ID.set(id + 1);
    tracing::info!("recording {kind:?} of display {} {:?} at scale {}", region.display, region.rect, region.scale);
    SESSION.set(Some(Rc::new(Session {
        id,
        kind,
        region,
        geo,
        path,
        frame,
        pill,
        stick: RefCell::new(None),
        recorder: RefCell::new(None),
        timer: RefCell::new(None),
        stopping: Cell::new(false),
        mic: Cell::new(mic),
        pointer: Cell::new(false),
        preview: RefCell::new(None),
    })));
    // Let the capture overlay finish disappearing.
    after_main(Duration::from_millis(150), move || begin(id));
}

/// 150 ms after the start: open the file and the stream.
fn begin(id: u64) {
    let Some(s) = current_id(id) else { return };
    if s.stopping.get() {
        return;
    }
    let video = s.kind == Kind::Video;
    let r = s.region.rect;
    let px = naming::pixels((r.origin.x, r.origin.y, r.size.width, r.size.height), s.region.scale, video);
    let progress = Arc::new(stream::Progress::default());
    let (sink, video_sink): (Arc<dyn stream::Sink>, Option<Arc<video::VideoSink>>) = if video {
        match video::VideoSink::new(&s.path, px.width, px.height, true, progress.clone()) {
            Ok(v) => {
                let v = Arc::new(v);
                (v.clone(), Some(v))
            }
            Err(e) => return finished(id, Err(e)),
        }
    } else {
        match gif::GifSink::new(&s.path, px.width, px.height, progress.clone()) {
            Ok(g) => (Arc::new(g), None),
            Err(e) => return finished(id, Err(e)),
        }
    };
    let (sx, sy, sw, sh) = px.source;
    let params = stream::Params {
        display: s.region.display,
        source: rect(sx, sy, sw, sh),
        width: px.width,
        height: px.height,
        fps: if video { video::FPS } else { stash_gif::FPS as i32 },
        queue_depth: if video { 6 } else { 4 },
        audio: video,
        mic: s.mic.get(),
        cursor: !s.pointer.get(),
        exclude: vec![s.frame.windowNumber() as u32, s.pill.window_number()],
    };
    let done: stream::Done = Box::new(move |result| on_main(move || finished(id, result)));
    let stream = stream::Stream::start(params, sink, progress.clone(), done);
    *s.recorder.borrow_mut() = Some(Recorder { progress, stream, video: video_sink });
    start_timer(&s);
}

fn start_timer(s: &Session) {
    // SAFETY: a repeating timer with a callout of the right type and no context.
    let timer = unsafe {
        CFRunLoopTimer::new(None, CFAbsoluteTimeGetCurrent() + 0.2, 0.2, 0, 0, Some(on_timer), std::ptr::null_mut())
    };
    if let (Some(rl), Some(t)) = (CFRunLoop::current(), timer.as_deref()) {
        // SAFETY: reading an immutable CoreFoundation constant; common modes include tracking.
        rl.add_timer(Some(t), unsafe { kCFRunLoopCommonModes });
    }
    *s.timer.borrow_mut() = timer;
}

fn stop_timer(s: &Session) {
    if let Some(t) = s.timer.borrow_mut().take() {
        t.invalidate();
    }
}

unsafe extern "C-unwind" fn on_timer(_t: *mut CFRunLoopTimer, _info: *mut c_void) {
    let Some(s) = current() else { return };
    let elapsed = s.recorder.borrow().as_ref().and_then(|r| r.progress.elapsed());
    s.pill.set_elapsed(elapsed);
    if s.kind == Kind::Gif && elapsed.is_some_and(|e| e >= f64::from(stash_gif::MAX_SECONDS)) {
        tracing::info!("recording: GIF limit of {} s reached", stash_gif::MAX_SECONDS);
        stop();
    }
}

fn close_stick(s: &Session) {
    if let Some(st) = s.stick.borrow_mut().take() {
        st.close();
    }
}

/// Stop and copy (the Stop button, the capture hotkey, the GIF limit).
pub fn stop() {
    let Some(s) = current() else { return };
    if s.stopping.replace(true) {
        return;
    }
    stop_timer(&s);
    let has_recorder = s.recorder.borrow().is_some();
    if !has_recorder {
        // Stopped within the first 150 ms: nothing was recorded.
        SESSION.set(None);
        close_stick(&s);
        s.frame.orderOut(None);
        s.pill.close();
        return;
    }
    if let Some(r) = s.recorder.borrow().as_ref() {
        // The frame and pill are not in the capture, so the last frame is exactly the last picture.
        if let Some(v) = &r.video {
            *s.preview.borrow_mut() = v.last_frame(256.0, 176.0);
        }
        r.stream.stop(false);
    }
    close_stick(&s);
    s.frame.orderOut(None);
    s.pill.show_saving();
}

/// Discard the recording (the ✕ button): no file, no toast.
fn cancel() {
    let Some(s) = current() else { return };
    if s.stopping.replace(true) {
        return;
    }
    SESSION.set(None);
    stop_timer(&s);
    if let Some(r) = s.recorder.borrow_mut().take() {
        r.stream.stop(true);
    }
    close_stick(&s);
    s.frame.orderOut(None);
    s.pill.close();
    tracing::info!("recording cancelled");
}

/// The recorder is done (or failed): close everything, copy the file, show the toast.
fn finished(id: u64, result: Result<PathBuf, String>) {
    let Some(s) = current_id(id) else { return };
    SESSION.set(None);
    stop_timer(&s);
    close_stick(&s);
    s.frame.orderOut(None);
    s.pill.close();
    let recorder = s.recorder.borrow_mut().take();
    let elapsed = recorder.as_ref().and_then(|r| r.progress.elapsed()).unwrap_or(0.0);
    // Stopped by the system rather than by Stop: no preview was taken yet.
    let no_preview = s.preview.borrow().is_none();
    if no_preview && let Some(v) = recorder.as_ref().and_then(|r| r.video.as_ref()) {
        *s.preview.borrow_mut() = v.last_frame(256.0, 176.0);
    }
    match result {
        Ok(path) => deliver(&s, &path, elapsed),
        Err(e) => {
            tracing::error!("recording failed: {e}");
            toast::show("Recording failed", "Check stash.log for details", None);
        }
    }
}

fn deliver(s: &Session, path: &Path, elapsed: f64) {
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let copied = crate::clip::pboard::write_files(&[path]).is_some();
    let what = if s.kind == Kind::Gif { "GIF" } else { "Video" };
    let title =
        if copied { format!("{what} copied to clipboard") } else { format!("{what} saved, clipboard copy failed") };
    let thumb = match s.kind {
        Kind::Video => s.preview.borrow_mut().take(),
        Kind::Gif => img::thumbnail(path, 128.0, 88.0),
    };
    let image = thumb.map(|t| img::nsimage(&t, s.region.scale.max(1.0)));
    tracing::info!(
        "recording saved: {} ({} s, {} bytes, copied {copied})",
        path.display(),
        naming::whole_seconds(elapsed),
        bytes
    );
    toast::show(&title, &naming::summary(elapsed, bytes), image.as_deref());
}

/// A pill button was clicked.
fn clicked(b: pill::Btn) {
    match b {
        pill::Btn::Pointer => {
            let on = current().is_some_and(|s| !s.pointer.get());
            set_pointer(on);
        }
        pill::Btn::Mic => toggle_mic(),
        pill::Btn::Stop => stop(),
        pill::Btn::Cancel => cancel(),
    }
}

/// Show or put away the pointer stick.
fn set_pointer(on: bool) {
    let Some(s) = current() else { return };
    if s.stopping.get() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else { return };
    s.pointer.set(on);
    if on {
        if s.stick.borrow().is_none() {
            *s.stick.borrow_mut() = Some(stick::Stick::new(mtm, s.geo.region));
        }
        if let Some(st) = s.stick.borrow().as_ref() {
            st.show();
        }
        s.pill.bring_to_front();
    } else if let Some(st) = s.stick.borrow().as_ref() {
        st.hide();
    }
    s.pill.set_pointer(on);
    // The hand replaces the cursor in the recording while the stick is out.
    if let Some(r) = s.recorder.borrow().as_ref() {
        r.stream.set_cursor(!on);
    }
}

/// The pointer stick played a tap: put the same sound into the video (SPEC §5 "Tap sound").
fn tap_played(samples: &[f32]) {
    let Some(s) = current() else { return };
    if let Some(v) = s.recorder.borrow().as_ref().and_then(|r| r.video.as_ref()) {
        v.tap(samples);
    }
}

fn toggle_mic() {
    let Some(s) = current() else { return };
    if s.stopping.get() || s.kind != Kind::Video {
        return;
    }
    let on = !s.mic.get();
    s.mic.set(on);
    s.pill.set_mic(on);
    app::with(|a| a.set_record_microphone(on));
    if let Some(r) = s.recorder.borrow().as_ref() {
        r.stream.set_microphone(on);
    }
    tracing::info!("recording: microphone {}", if on { "on" } else { "off" });
}

pub fn is_recording() -> bool {
    current().is_some()
}

/// On quit: finish the file of a running recording (waits up to 10 s).
pub fn shutdown() {
    let Some(s) = current() else { return };
    SESSION.set(None);
    stop_timer(&s);
    close_stick(&s);
    s.frame.orderOut(None);
    s.pill.close();
    let Some(r) = s.recorder.borrow_mut().take() else { return };
    if !s.stopping.get() {
        r.stream.stop(false);
    }
    if r.stream.wait(Duration::from_secs(10)) {
        tracing::info!("recording: finished on quit ({})", s.path.display());
    } else {
        tracing::warn!("recording: did not finish in time on quit");
    }
}
