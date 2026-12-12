//! Clipboard history (SPEC §1–2): the watcher, the store with its saves, thumbnails, and the
//! history panel.

mod panel;
mod paste;
pub mod pboard;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSImage, NSWorkspace};
use objc2_core_foundation::{CFAbsoluteTimeGetCurrent, CFRunLoop, CFRunLoopTimer, kCFRunLoopCommonModes};
use stash_history::{ClipItem, History, now_local};

use crate::img::{self, SendImage};
use crate::util::{after_main, on_main};
use crate::{app, paths};

pub use panel::Target;

const POLL_SECS: f64 = 0.25;
const SAVE_DELAY: Duration = Duration::from_millis(600);
const THUMB_BYTES: usize = 8 << 20;
const THUMB_ENTRIES: usize = 32;
const THUMB_DECODES: usize = 2;
/// Thumbnails are decoded at most this big (pixels): 2× the 324×150 row box, as on Windows.
const THUMB_MAX: (f64, f64) = (640.0, 300.0);

/// The frontmost app when a copy was noticed (macOS has no clipboard owner).
struct Source {
    app: Option<String>,
    exe: Option<String>,
}

enum Read {
    Text { text: String, html: Option<String>, rtf: Option<String> },
    Files(Vec<String>),
    /// PNG already written to `images/`.
    Image(ClipItem),
}

pub struct Clip {
    history: RefCell<History>,
    /// Marks our own image writes on the pasteboard.
    token: String,
    last_count: Cell<isize>,
    reader: mpsc::Sender<Source>,
    save_scheduled: Cell<bool>,
    /// A background save is running; a new one waits for it (no overtaking renames, one `.tmp` writer).
    save_running: Cell<bool>,
    /// The running (or last) background save; gives its revision once it is on disk. `save_now` waits for it.
    save_worker: RefCell<Option<std::thread::JoinHandle<Option<u64>>>>,
    thumbs: RefCell<Thumbs>,
    icons: RefCell<HashMap<String, Option<Retained<NSImage>>>>,
}

#[derive(Default)]
struct Thumbs {
    map: HashMap<String, (Retained<NSImage>, usize)>,
    order: VecDeque<String>,
    bytes: usize,
    loading: HashSet<String>,
    waiting: VecDeque<(String, PathBuf)>,
    failed: HashSet<String>,
}

impl Clip {
    pub fn new() -> Rc<Clip> {
        let history = match History::load(&paths::history()) {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("history.json unreadable, starting empty (file kept): {e}");
                let _ = std::fs::copy(paths::history(), paths::data().join("history.json.bad"));
                History::new()
            }
        };
        tracing::info!("history: {} items", history.len());
        let token = stash_history::new_id();
        let (tx, rx) = mpsc::channel::<Source>();
        let reader_token = token.clone();
        std::thread::Builder::new()
            .name("clipboard-reader".into())
            .spawn(move || reader(rx, reader_token))
            .expect("spawn the clipboard reader");
        let clip = Rc::new(Clip {
            history: RefCell::new(history),
            token,
            last_count: Cell::new(pboard::change_count()),
            reader: tx,
            save_scheduled: Cell::new(false),
            save_running: Cell::new(false),
            save_worker: RefCell::new(None),
            thumbs: RefCell::new(Thumbs::default()),
            icons: RefCell::new(HashMap::new()),
        });
        start_poll_timer();
        clip
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn len(&self) -> usize {
        self.history.borrow().len()
    }

    pub fn with_history<R>(&self, f: impl FnOnce(&History) -> R) -> R {
        f(&self.history.borrow())
    }

    /// Main-thread timer tick: an integer read; the content is read only when it changed.
    fn poll(&self) {
        #[cfg(feature = "snapshot")]
        if crate::snapshot::active() {
            return;
        }
        let count = pboard::change_count();
        if count == self.last_count.get() {
            return;
        }
        self.last_count.set(count);
        let _ = self.reader.send(frontmost());
    }

    fn apply(&self, read: Read, source: Source) {
        let now = now_local();
        let outcome = {
            let mut h = self.history.borrow_mut();
            match read {
                Read::Text { text, html, rtf } => h.add_text(text, html, rtf, source.app, source.exe, now),
                Read::Files(files) => h.add_files(files, source.app, source.exe, now),
                Read::Image(mut item) => {
                    item.source_app = source.app;
                    item.source_exe = source.exe;
                    let file = item.thumbnail_path(&paths::images());
                    let o = h.add_image(item, now);
                    if o.touched {
                        delete_files(file.into_iter().collect());
                    }
                    o
                }
            }
        };
        self.forget(&outcome.removed);
        self.changed();
    }

    /// Add a screenshot whose PNG is already in `images/` (source "Stash").
    pub fn add_screenshot(&self, item: ClipItem) {
        let file = item.thumbnail_path(&paths::images());
        let outcome = self.history.borrow_mut().add_image(item, now_local());
        if outcome.touched {
            delete_files(file.into_iter().collect());
        }
        self.forget(&outcome.removed);
        self.changed();
    }

    pub fn remove(&self, id: &str) {
        let removed = self.history.borrow_mut().remove(id);
        if let Some(item) = removed {
            self.forget(std::slice::from_ref(&item));
            self.changed();
        }
    }

    pub fn toggle_pin(&self, id: &str) {
        if self.history.borrow_mut().toggle_pin(id).is_some() {
            self.changed();
        }
    }

    pub fn touch(&self, hash: &str) {
        if self.history.borrow_mut().touch(hash, now_local()) {
            self.changed();
        }
    }

    pub fn clear_unpinned(&self) {
        let removed = self.history.borrow_mut().clear_unpinned();
        tracing::info!("cleared {} items", removed.len());
        self.forget(&removed);
        self.changed();
    }

    /// Delete the PNGs and cached thumbnails of removed items.
    fn forget(&self, removed: &[Arc<ClipItem>]) {
        if removed.is_empty() {
            return;
        }
        let mut thumbs = self.thumbs.borrow_mut();
        let mut files = Vec::new();
        for item in removed {
            thumbs.evict(&item.id);
            if item.kind == stash_history::ClipKind::Image
                && let Some(p) = item.thumbnail_path(&paths::images())
            {
                files.push(p);
            }
        }
        delete_files(files);
    }

    fn changed(&self) {
        self.schedule_save();
        panel::refresh();
    }

    fn schedule_save(&self) {
        if self.save_scheduled.replace(true) {
            return;
        }
        after_main(SAVE_DELAY, || app::with(|a| a.clip().save_in_background()));
    }

    fn save_in_background(&self) {
        self.save_scheduled.set(false);
        if self.save_running.get() {
            self.schedule_save(); // try again after SAVE_DELAY
            return;
        }
        let (rev, items) = {
            let h = self.history.borrow();
            if !h.is_dirty() {
                return;
            }
            h.snapshot()
        };
        self.save_running.set(true);
        let worker = std::thread::spawn(move || {
            let json = stash_history::items_to_json(&items);
            let result = stash_history::write_atomic(&paths::history(), &json);
            if let Err(e) = &result {
                tracing::warn!("saving history failed: {e}");
            }
            let saved = result.is_ok().then_some(rev);
            on_main(move || {
                app::with(|a| {
                    let clip = a.clip();
                    clip.save_running.set(false);
                    if let Some(rev) = saved {
                        clip.history.borrow().mark_saved(rev);
                    }
                })
            });
            saved
        });
        self.save_worker.replace(Some(worker));
    }

    /// Synchronous save on quit (skipped when nothing changed).
    pub fn save_now(&self) {
        // Let a running background save finish first, or its older list could land on top of this one.
        let worker = self.save_worker.take();
        let saved = worker.and_then(|w| w.join().ok().flatten());
        let h = self.history.borrow();
        if let Some(rev) = saved {
            h.mark_saved(rev);
        }
        if h.is_dirty() {
            match h.save_atomic(&paths::history()) {
                Ok(()) => h.mark_saved(h.revision()),
                Err(e) => tracing::warn!("saving history failed: {e}"),
            }
        }
    }

    /// The cached thumbnail, or `None` while it decodes (the panel redraws when it arrives).
    pub fn thumbnail(&self, item: &ClipItem) -> Option<Retained<NSImage>> {
        let mut t = self.thumbs.borrow_mut();
        if let Some((img, _)) = t.map.get(&item.id) {
            let img = img.clone();
            t.touch(&item.id);
            return Some(img);
        }
        if t.loading.contains(&item.id) || t.failed.contains(&item.id) {
            return None;
        }
        let path = item.thumbnail_path(&paths::images())?;
        t.loading.insert(item.id.clone());
        t.waiting.push_back((item.id.clone(), path));
        drop(t);
        self.pump_decodes();
        None
    }

    fn pump_decodes(&self) {
        let mut t = self.thumbs.borrow_mut();
        while t.loading.len() - t.waiting.len() < THUMB_DECODES {
            let Some((id, path)) = t.waiting.pop_front() else { break };
            std::thread::spawn(move || {
                let thumb = img::thumbnail(&path, THUMB_MAX.0, THUMB_MAX.1).map(SendImage);
                on_main(move || app::with(|a| a.clip().thumbnail_done(id, thumb)));
            });
        }
    }

    fn thumbnail_done(&self, id: String, thumb: Option<SendImage>) {
        {
            let mut t = self.thumbs.borrow_mut();
            t.loading.remove(&id);
            match thumb {
                Some(SendImage(cg)) => {
                    let (w, h) = img::size(&cg);
                    t.insert(id, img::nsimage(&cg, 2.0), w * h * 4);
                }
                None => {
                    t.failed.insert(id);
                }
            }
        }
        self.pump_decodes();
        panel::refresh_thumbnails();
    }

    /// The source app's icon, cached per app.
    pub fn app_icon(&self, exe: &str) -> Option<Retained<NSImage>> {
        self.icons
            .borrow_mut()
            .entry(exe.to_string())
            .or_insert_with(|| {
                std::path::Path::new(exe).exists().then(|| NSWorkspace::sharedWorkspace().iconForFile(&crate::util::ns(exe)))
            })
            .clone()
    }

    pub fn toggle_panel(&self, target: Option<Target>) {
        panel::toggle(target);
    }

    pub fn hide_panel(&self) {
        panel::hide();
    }
}

#[cfg(feature = "snapshot")]
pub use panel::snapshot as panel_snapshot;

/// Hide the history panel (the snapshot tool).
#[cfg(feature = "snapshot")]
pub fn hide_panel_now() {
    panel::hide();
}

impl Clip {

    pub fn paste(&self, id: &str, plain: bool, target: Option<Target>) {
        let item = self.history.borrow().get(id).cloned();
        if let Some(item) = item {
            paste::paste(self, &item, plain, target);
        }
    }
}

impl Thumbs {
    fn touch(&mut self, id: &str) {
        if let Some(i) = self.order.iter().position(|x| x == id) {
            let k = self.order.remove(i).unwrap_or_default();
            self.order.push_back(k);
        }
    }

    fn insert(&mut self, id: String, img: Retained<NSImage>, bytes: usize) {
        self.evict(&id);
        self.bytes += bytes;
        self.order.push_back(id.clone());
        self.map.insert(id, (img, bytes));
        while (self.bytes > THUMB_BYTES || self.map.len() > THUMB_ENTRIES) && self.order.len() > 1 {
            let Some(old) = self.order.pop_front() else { break };
            if let Some((_, b)) = self.map.remove(&old) {
                self.bytes -= b;
            }
        }
    }

    fn evict(&mut self, id: &str) {
        if let Some((_, b)) = self.map.remove(id) {
            self.bytes -= b;
            self.order.retain(|x| x != id);
        }
        self.failed.remove(id);
    }
}

fn delete_files(files: Vec<PathBuf>) {
    if files.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for f in files {
            let _ = std::fs::remove_file(&f);
        }
    });
}

fn frontmost() -> Source {
    let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else { return Source { app: None, exe: None } };
    if app.processIdentifier() == std::process::id() as i32 {
        return Source { app: Some("Stash".into()), exe: None };
    }
    let exe = app.bundleURL().and_then(|u| u.path()).map(|p| p.to_string());
    Source { app: app.localizedName().map(|n| n.to_string()), exe }
}

/// The reader thread: one read at a time; requests that arrive meanwhile collapse into one.
fn reader(rx: mpsc::Receiver<Source>, token: String) {
    while let Ok(mut source) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            source = newer;
        }
        let read = match pboard::read(&token) {
            pboard::Content::Files(f) => Some(Read::Files(f)),
            pboard::Content::Text { text, html, rtf } => Some(Read::Text { text, html, rtf }),
            pboard::Content::Image { bytes, png } => store_image(&bytes, png).map(Read::Image),
            pboard::Content::Nothing(why) => {
                tracing::debug!("clipboard change skipped: {why}");
                None
            }
        };
        if let Some(read) = read {
            on_main(move || app::with(|a| a.clip().apply(read, source)));
        }
    }
}

/// Decode, hash and write the PNG for a copied image (reader thread).
fn store_image(bytes: &[u8], is_png: bool) -> Option<ClipItem> {
    let cg = img::decode(bytes)?;
    let (w, h) = img::size(&cg);
    if !stash_history::image_within_limit(w as u32, h as u32) {
        tracing::info!("image {w}x{h} too large to keep");
        return None;
    }
    let (pixels, _, _) = img::bgra(&cg)?;
    let hash = stash_history::image_hash(&pixels, w as u32, h as u32);
    drop(pixels);
    let item = ClipItem::new_image(w as u32, h as u32, hash, None, None, now_local());
    let path = item.thumbnail_path(&paths::images())?;
    let png = if is_png { bytes.to_vec() } else { img::png(&cg)? };
    if let Err(e) = std::fs::write(&path, &png) {
        tracing::warn!("cannot store image {}: {e}", path.display());
        return None;
    }
    Some(item)
}

unsafe extern "C-unwind" fn poll_tick(_t: *mut CFRunLoopTimer, _info: *mut c_void) {
    app::with(|a| a.clip().poll());
}

fn start_poll_timer() {
    let _ = MainThreadMarker::new().expect("main thread");
    // SAFETY: repeating timer with a callout of the right type and no context.
    let timer = unsafe {
        CFRunLoopTimer::new(None, CFAbsoluteTimeGetCurrent() + POLL_SECS, POLL_SECS, 0, 0, Some(poll_tick), std::ptr::null_mut())
    };
    if let (Some(rl), Some(t)) = (CFRunLoop::current(), timer.as_deref()) {
        // SAFETY: reading an immutable CoreFoundation constant; common modes include menu tracking.
        rl.add_timer(Some(t), unsafe { kCFRunLoopCommonModes });
    }
}
