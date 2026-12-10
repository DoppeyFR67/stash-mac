//! The capture session (SPEC §3): every display is frozen with ScreenCaptureKit (in parallel),
//! one overlay per screen sits above the menu bar, the user selects, annotates, then copies,
//! saves or records. Overlay geometry is kept in y-down points of its screen (the
//! `sourceRect` space of ScreenCaptureKit); views are non-flipped, so frames are converted.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSColor,
    NSControl, NSControlTextEditingDelegate, NSCursor, NSEvent, NSEventModifierFlags, NSImageScaling, NSImageView,
    NSResponder, NSRunningApplication, NSSavePanel, NSScreen, NSScreenSaverWindowLevel, NSTextField,
    NSTextFieldDelegate, NSTextView, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace, NSApplicationActivationOptions,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNotification, NSNumber, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_quartz_core::{CAShapeLayer, CATransaction, kCAFillRuleEvenOdd};
use objc2_screen_capture_kit::{SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration};
use stash_geom::annot::{self, Handle, SizeLevel, Tool};
use stash_geom::place;
use stash_geom::types::{Point, Rect, Size};
use stash_history::{ClipItem, now_local};

use super::draw::{self, Annot, COLORS};
use super::toolbar::{self, Item, ToolbarView};
use crate::clip::pboard;
use crate::img::{self, SendImage};
use crate::record::{self, Kind, Region};
use crate::ui::{self, Weight};
use crate::util::{after_main, argb, ns, on_main, rect};
use crate::{app, paths, toast};

const LOUPE: f64 = 128.0;
const LOUPE_PX: usize = 15;
const LOUPE_ZOOM: usize = 17;

thread_local! {
    static SESSION: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
    /// Opening (screens being frozen), copying or saving.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// The hotkey was pressed while busy: open another capture afterwards.
    static AGAIN: Cell<bool> = const { Cell::new(false) };
}

fn session() -> Option<Rc<Session>> {
    SESSION.with_borrow(|s| s.clone())
}

pub fn toggle() {
    if BUSY.get() {
        AGAIN.set(true);
        return;
    }
    if session().is_some() {
        close(true);
        return;
    }
    open();
}

pub fn shutdown() {
    if session().is_some() {
        close(false);
    }
}

fn done_busy() {
    BUSY.set(false);
    if AGAIN.replace(false) {
        after_main(Duration::from_millis(30), toggle);
    }
}

// ---- opening -------------------------------------------------------------------------------

struct Frozen {
    display: u32,
    image: SendImage,
}

fn open() {
    BUSY.set(true);
    let started = Instant::now();
    let prev = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|a| a.processIdentifier())
        .filter(|&p| p != std::process::id() as i32);
    let block = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: ScreenCaptureKit passes valid (possibly null) objects for the block's duration.
        let content = unsafe { content.as_ref() };
        let Some(content) = content else {
            let msg = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
            on_main(move || fail_open(&format!("no shareable content: {msg}")));
            return;
        };
        freeze(content, started, prev);
    });
    // SAFETY: the block lives until ScreenCaptureKit calls it.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
}

fn fail_open(why: &str) {
    tracing::warn!("capture: {why}");
    toast::show("Screen capture failed", "Allow Stash under Screen Recording, then try again.", None);
    done_busy();
}

/// Screenshot every display in parallel; build the overlays when the last one arrives.
fn freeze(content: &SCShareableContent, started: Instant, prev: Option<i32>) {
    // SAFETY: reading a property of valid shareable content.
    let displays: Vec<Retained<SCDisplay>> = unsafe { content.displays() }.iter().collect();
    if displays.is_empty() {
        on_main(|| fail_open("no displays"));
        return;
    }
    let results: Arc<Mutex<Vec<Frozen>>> = Arc::new(Mutex::new(Vec::new()));
    let left = Arc::new(AtomicUsize::new(displays.len()));
    for d in displays {
        // SAFETY: plain property reads and initialisers on valid objects.
        let (filter, config) = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &d, &NSArray::new());
            let scale = filter.pointPixelScale() as f64;
            let r = filter.contentRect();
            let config = SCStreamConfiguration::new();
            config.setWidth((r.size.width * scale).round() as usize);
            config.setHeight((r.size.height * scale).round() as usize);
            config.setShowsCursor(false);
            (filter, config)
        };
        let id = unsafe { d.displayID() };
        let (results, left) = (results.clone(), left.clone());
        let block = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
            // SAFETY: valid (possibly null) objects for the block's duration.
            match unsafe { image.as_ref() } {
                Some(img) => {
                    // SAFETY: a valid CGImage; we take our own reference.
                    let retained = unsafe { CFRetained::retain(std::ptr::NonNull::from(img)) };
                    results.lock().unwrap().push(Frozen { display: id, image: SendImage(retained) });
                }
                None => {
                    let msg = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
                    tracing::warn!("capture of display {id} failed: {msg}");
                }
            }
            if left.fetch_sub(1, Ordering::AcqRel) == 1 {
                let frozen = std::mem::take(&mut *results.lock().unwrap());
                on_main(move || show(frozen, started, prev));
            }
        });
        // SAFETY: the block lives until ScreenCaptureKit calls it.
        unsafe { SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &config, Some(&block)) };
    }
}

fn screen_id(s: &NSScreen) -> Option<u32> {
    let d = s.deviceDescription();
    let n = d.objectForKey(&ns("NSScreenNumber"))?;
    n.downcast_ref::<NSNumber>().map(|n| n.unsignedIntValue())
}

/// Visible windows, front to back, in global y-down points (for click-to-select).
fn window_rects() -> Vec<Rect> {
    let opts = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(opts, 0) else { return Vec::new() };
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of NSDictionary.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> = unsafe { &*(&*list as *const _ as *const NSArray<NSDictionary<NSString, AnyObject>>) };
    let num = |d: &NSDictionary<NSString, AnyObject>, k: &str| -> Option<f64> {
        d.objectForKey(&ns(k)).and_then(|o| o.downcast_ref::<NSNumber>().map(|n| n.doubleValue()))
    };
    let me = std::process::id() as f64;
    list.iter()
        .filter(|w| num(w, "kCGWindowLayer") == Some(0.0))
        .filter(|w| num(w, "kCGWindowOwnerPID") != Some(me))
        .filter(|w| num(w, "kCGWindowAlpha").unwrap_or(1.0) > 0.0)
        .filter_map(|w| {
            let b = w.objectForKey(&ns("kCGWindowBounds"))?;
            let b = b.downcast_ref::<NSDictionary>()?;
            // SAFETY: the bounds dictionary maps NSString keys to NSNumbers.
            let b: &NSDictionary<NSString, AnyObject> = unsafe { &*(b as *const NSDictionary as *const NSDictionary<NSString, AnyObject>) };
            let r = Rect::new(num(b, "X")?, num(b, "Y")?, num(b, "Width")?, num(b, "Height")?);
            (r.w >= 8.0 && r.h >= 8.0).then_some(r)
        })
        .collect()
}

fn show(frozen: Vec<Frozen>, started: Instant, prev: Option<i32>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if frozen.is_empty() {
        fail_open("no display could be captured");
        return;
    }
    let screens = NSScreen::screens(mtm);
    let primary_h = screens.firstObject().map(|s| s.frame().size.height).unwrap_or(0.0);
    let windows = window_rects();
    let controller = Controller::new(mtm);
    let mut overlays = Vec::new();
    for s in screens.iter() {
        let Some(id) = screen_id(&s) else { continue };
        let Some(f) = frozen.iter().find(|f| f.display == id) else { continue };
        let frame = s.frame();
        // This screen's top-left in global y-down points.
        let (gx, gy) = (frame.origin.x, primary_h - (frame.origin.y + frame.size.height));
        let size = Size { w: frame.size.width, h: frame.size.height };
        let local: Vec<Rect> = windows
            .iter()
            .map(|r| Rect::new(r.x - gx, r.y - gy, r.w, r.h))
            .filter_map(|r| clip_rect(r, Rect::new(0.0, 0.0, size.w, size.h)))
            .collect();
        let scale = s.backingScaleFactor();
        overlays.push(Overlay::new(mtm, overlays.len(), frame, id, scale, f.image.0.clone(), local, &controller));
    }
    if overlays.is_empty() {
        fail_open("no screen matched a captured display");
        return;
    }
    let session = Rc::new(Session { overlays, prev, copying: Cell::new(false), _controller: controller });
    SESSION.set(Some(session.clone()));
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    let mouse = NSEvent::mouseLocation();
    for ov in &session.overlays {
        ov.window.orderFrontRegardless();
    }
    let key = session.overlays.iter().find(|o| ui::contains(o.frame, mouse)).unwrap_or(&session.overlays[0]);
    key.window.makeKeyAndOrderFront(None);
    key.window.makeFirstResponder(Some(&key.view));
    for ov in &session.overlays {
        ov.update();
    }
    BUSY.set(false);
    tracing::info!("capture: {} screen(s) frozen in {} ms", session.overlays.len(), started.elapsed().as_millis());
    if AGAIN.replace(false) {
        // The hotkey was pressed again while freezing: that closes it.
        close(true);
    }
}

fn clip_rect(r: Rect, bounds: Rect) -> Option<Rect> {
    let x0 = r.x.max(bounds.x);
    let y0 = r.y.max(bounds.y);
    let x1 = r.right().min(bounds.right());
    let y1 = r.bottom().min(bounds.bottom());
    (x1 - x0 >= 1.0 && y1 - y0 >= 1.0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// Close every overlay; `restore` gives the keyboard back to the app that was in front.
fn close(restore: bool) {
    let Some(s) = SESSION.take() else { return };
    for ov in &s.overlays {
        ov.window.orderOut(None);
    }
    if restore {
        restore_focus(s.prev);
    }
}

fn restore_focus(pid: Option<i32>) {
    if let Some(app) = pid.and_then(NSRunningApplication::runningApplicationWithProcessIdentifier) {
        app.activateWithOptions(NSApplicationActivationOptions::empty());
    }
}

// ---- session / overlay ---------------------------------------------------------------------

struct Session {
    overlays: Vec<Rc<Overlay>>,
    prev: Option<i32>,
    copying: Cell<bool>,
    _controller: Retained<Controller>,
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Idle,
    Pending { start: Point },
    Selecting { start: Point },
    Moving { at: Rect, down: Point },
    Resizing { handle: Handle, at: Rect, down: Point },
    Ink,
    Shape { start: Point },
}

struct OState {
    mode: Mode,
    sel: Option<Rect>,
    hover: Option<Rect>,
    tool: Tool,
    color: usize,
    size: SizeLevel,
    annots: Vec<Annot>,
    live: Option<Annot>,
    cursor: Option<Point>,
    editing: Option<(Point, Retained<NSTextField>)>,
}

struct Overlay {
    index: usize,
    frame: CGRect,
    display: u32,
    scale: f64,
    size: Size,
    image: CFRetained<CGImage>,
    windows: Vec<Rect>,
    window: Retained<OverlayWindow>,
    view: Retained<OverlayView>,
    ink: Retained<InkView>,
    dim: Retained<CAShapeLayer>,
    hover_layer: Retained<CAShapeLayer>,
    border: Retained<CAShapeLayer>,
    handles: Retained<CAShapeLayer>,
    hint: Retained<PassView>,
    hint_glass: ui::Glass,
    hint_label: Retained<NSTextField>,
    size_box: Retained<PassView>,
    size_glass: ui::Glass,
    size_label: Retained<NSTextField>,
    loupe: Retained<PassView>,
    loupe_image: Retained<NSImageView>,
    loupe_box: Retained<PassView>,
    loupe_glass: ui::Glass,
    loupe_swatch: Retained<PassView>,
    loupe_label: Retained<NSTextField>,
    bar: Retained<NSView>,
    toolbar: Retained<ToolbarView>,
    st: RefCell<OState>,
}

fn session_overlay(index: usize) -> Option<Rc<Overlay>> {
    session().and_then(|s| s.overlays.get(index).cloned())
}

// ---- classes -------------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashCaptureWindow"]
    struct OverlayWindow;

    impl OverlayWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            true
        }
    }
);

pub struct ViewIvars {
    index: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashCaptureView"]
    #[ivars = ViewIvars]
    struct OverlayView;

    impl OverlayView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            self.with(|ov, p| ov.moved(Some(p)), e);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            if let Some(ov) = session_overlay(self.ivars().index.get()) {
                ov.moved(None);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let clicks = e.clickCount();
            self.with(|ov, p| ov.down(p, clicks), e);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            self.with(|ov, p| ov.dragged(p), e);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            self.with(|ov, p| ov.up(p), e);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _e: &NSEvent) {}

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _e: &NSEvent) {
            if let Some(ov) = session_overlay(self.ivars().index.get()) {
                ov.right_click();
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            if let Some(ov) = session_overlay(self.ivars().index.get()) {
                ov.key(e);
            }
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, e: &NSEvent) -> bool {
            e.modifierFlags().contains(NSEventModifierFlags::Command)
                && session_overlay(self.ivars().index.get()).is_some_and(|ov| ov.key(e))
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            close(true);
        }
    }
);

impl OverlayView {
    fn with(&self, f: impl FnOnce(&Overlay, Point), e: &NSEvent) {
        let Some(ov) = session_overlay(self.ivars().index.get()) else { return };
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        // The view is not flipped: convert to y-down points.
        f(&ov, Point { x: p.x, y: ov.size.h - p.y });
    }
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashCaptureInk"]
    #[ivars = ViewIvars]
    struct InkView;

    impl InkView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _p: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            if let Some(ov) = session_overlay(self.ivars().index.get()) {
                let st = ov.st.borrow();
                if let Some(sel) = st.sel {
                    draw::draw_all(&st.annots, st.live.as_ref(), sel);
                }
            }
        }
    }
);

// A view that never takes the mouse (labels, the hint, the magnifier).
define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashPassThroughView"]
    struct PassView;

    impl PassView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _p: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashCaptureController"]
    struct Controller;

    impl Controller {
        #[unsafe(method(controlTextDidChange:))]
        fn text_did_change(&self, _n: &NSNotification) {
            if let Some(s) = session() {
                for ov in &s.overlays {
                    ov.fit_text_field();
                }
            }
        }
    }

    unsafe impl NSObjectProtocol for Controller {}
    unsafe impl NSTextFieldDelegate for Controller {}

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _tv: &NSTextView, command: Sel) -> bool {
            // ↵ and Esc commit; ⇧↵ (insertNewlineIgnoringFieldEditor:) inserts a line break.
            let commit = command == sel!(insertNewline:) || command == sel!(cancelOperation:);
            if commit && let Some(s) = session() {
                for ov in &s.overlays {
                    ov.commit_text();
                }
            }
            commit
        }
    }
);

impl Controller {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn pass_view(mtm: MainThreadMarker) -> Retained<PassView> {
    let this = PassView::alloc(mtm).set_ivars(());
    // SAFETY: NSView's designated initializer.
    unsafe { msg_send![super(this), initWithFrame: CGRect::default()] }
}

// ---- overlay -------------------------------------------------------------------------------

impl Overlay {
    #[allow(clippy::too_many_arguments)]
    fn new(
        mtm: MainThreadMarker,
        index: usize,
        frame: CGRect,
        display: u32,
        scale: f64,
        image: CFRetained<CGImage>,
        windows: Vec<Rect>,
        controller: &Controller,
    ) -> Rc<Overlay> {
        let size = Size { w: frame.size.width, h: frame.size.height };
        let bounds = rect(0.0, 0.0, size.w, size.h);
        let this = OverlayWindow::alloc(mtm).set_ivars(());
        // SAFETY: NSWindow's designated initializer.
        let window: Retained<OverlayWindow> = unsafe {
            msg_send![super(this), initWithContentRect: frame, styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered, defer: false]
        };
        // SAFETY: owned through `Retained`.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setLevel(NSScreenSaverWindowLevel);
        window.setOpaque(true);
        window.setBackgroundColor(Some(&NSColor::blackColor()));
        window.setHasShadow(false);
        window.setAcceptsMouseMovedEvents(true);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        // SAFETY: reading an immutable AppKit constant.
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            window.setAppearance(Some(&dark));
        }
        window.setFrame_display(frame, false);

        let view: Retained<OverlayView> = {
            let this = OverlayView::alloc(mtm).set_ivars(ViewIvars { index: Cell::new(index) });
            // SAFETY: NSView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: bounds] }
        };
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is the view the area is added to.
        let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), bounds, opts, Some(&view), None) };
        view.addTrackingArea(&area);

        // The frozen screen (NSImageView keeps it upright and GPU-composited).
        let frozen = NSImageView::imageViewWithImage(&img::nsimage(&image, scale), mtm);
        frozen.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        frozen.setFrame(bounds);
        view.addSubview(&frozen);

        // Shapes over it, in a plain layer (bottom-left origin: we convert y).
        let stage = pass_view(mtm);
        stage.setFrame(bounds);
        stage.setWantsLayer(true);
        view.addSubview(&stage);
        let shape = || {
            let l = CAShapeLayer::new();
            l.setFrame(bounds);
            l
        };
        let (dim, hover_layer, border, handles) = (shape(), shape(), shape(), shape());
        dim.setFillColor(Some(&argb(0x8C00_0000).CGColor()));
        // SAFETY: reading an immutable QuartzCore constant.
        dim.setFillRule(unsafe { kCAFillRuleEvenOdd });
        hover_layer.setFillColor(None);
        hover_layer.setStrokeColor(Some(&ui::accent().CGColor()));
        hover_layer.setLineWidth(2.0);
        border.setFillColor(None);
        border.setStrokeColor(Some(&NSColor::whiteColor().CGColor()));
        border.setLineWidth(1.0);
        border.setShadowColor(Some(&NSColor::blackColor().CGColor()));
        border.setShadowOpacity(0.8);
        border.setShadowRadius(2.5);
        border.setShadowOffset(CGSize { width: 0.0, height: 0.0 });
        handles.setFillColor(Some(&NSColor::whiteColor().CGColor()));
        handles.setStrokeColor(Some(&argb(0x7000_0000).CGColor()));
        handles.setLineWidth(1.0);
        if let Some(root) = stage.layer() {
            for l in [&dim, &hover_layer, &border] {
                root.addSublayer(l);
            }
        }

        // Annotations (drawn), then the handles above them.
        let ink: Retained<InkView> = {
            let this = InkView::alloc(mtm).set_ivars(ViewIvars { index: Cell::new(index) });
            // SAFETY: NSView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: bounds] }
        };
        view.addSubview(&ink);
        let handle_view = pass_view(mtm);
        handle_view.setFrame(bounds);
        handle_view.setWantsLayer(true);
        if let Some(root) = handle_view.layer() {
            root.addSublayer(&handles);
        }
        view.addSubview(&handle_view);

        // Hint pill, size label and colour readout: Liquid Glass capsules on click-through
        // hosts (their radius follows the height in `layout`).
        let hint = pass_view(mtm);
        let hint_glass = ui::Glass::fill(mtm, &hint, 16.0, ui::Backdrop::Window, ui::Tone::Dark);
        let hint_label = ui::label(mtm, "Drag to select  ·  Click a window  ·  Esc to cancel", 13.0, Weight::Medium, &ui::text());
        hint_glass.content.addSubview(&hint_label);
        view.addSubview(&hint);

        // Size label.
        let size_box = pass_view(mtm);
        let size_glass = ui::Glass::fill(mtm, &size_box, 10.0, ui::Backdrop::Window, ui::Tone::Dark);
        let size_label = ui::label(mtm, "", 11.5, Weight::Semibold, &ui::text());
        size_glass.content.addSubview(&size_label);
        size_box.setHidden(true);
        view.addSubview(&size_box);

        // Magnifier.
        let loupe = pass_view(mtm);
        loupe.setFrame(rect(0.0, 0.0, LOUPE, LOUPE));
        ui::style_layer(&loupe, 0xFF11_1111, LOUPE / 2.0, Some(0xE6FF_FFFF));
        if let Some(l) = loupe.layer() {
            l.setBorderWidth(2.0);
            l.setMasksToBounds(true);
        }
        let loupe_image = NSImageView::new(mtm);
        loupe_image.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        loupe_image.setFrame(rect(0.0, 0.0, LOUPE, LOUPE));
        loupe.addSubview(&loupe_image);
        let cell = LOUPE / LOUPE_PX as f64;
        let centre = pass_view(mtm);
        centre.setFrame(rect((LOUPE - cell) / 2.0, (LOUPE - cell) / 2.0, cell, cell));
        ui::style_layer(&centre, 0, 1.0, Some(0xFFFF_FFFF));
        if let Some(l) = centre.layer() {
            l.setBorderWidth(1.5);
        }
        loupe.addSubview(&centre);
        loupe.setHidden(true);
        view.addSubview(&loupe);
        let loupe_box = pass_view(mtm);
        let loupe_glass = ui::Glass::fill(mtm, &loupe_box, 11.0, ui::Backdrop::Window, ui::Tone::Dark);
        let loupe_swatch = pass_view(mtm);
        loupe_swatch.setFrame(rect(8.0, 6.0, 10.0, 10.0));
        ui::style_layer(&loupe_swatch, 0xFF00_0000, 5.0, Some(0x66FF_FFFF));
        loupe_glass.content.addSubview(&loupe_swatch);
        let loupe_label = ui::label(mtm, "", 11.0, Weight::Regular, &ui::text_secondary());
        loupe_label.setFont(Some(&objc2_app_kit::NSFont::monospacedDigitSystemFontOfSize_weight(11.0, 0.0)));
        loupe_glass.content.addSubview(&loupe_label);
        loupe_box.setHidden(true);
        view.addSubview(&loupe_box);

        // Toolbar: a Liquid Glass capsule over the frozen screen, the hand-drawn items on top.
        let toolbar = ToolbarView::new(mtm, move |item| {
            if let Some(ov) = session_overlay(index) {
                ov.toolbar_item(item);
            }
        });
        let bw = toolbar.width();
        let bar = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, bw, toolbar::HEIGHT));
        let glass = ui::Glass::new(mtm, rect(0.0, 0.0, bw, toolbar::HEIGHT), toolbar::HEIGHT / 2.0, ui::Backdrop::Window, ui::Tone::Dark);
        if !glass.is_liquid() {
            // Liquid Glass brings its own shadow; the blur that stands in for it needs one.
            bar.setWantsLayer(true);
            if let Some(l) = bar.layer() {
                l.setShadowColor(Some(&NSColor::blackColor().CGColor()));
                l.setShadowOpacity(0.5);
                l.setShadowRadius(16.0);
                l.setShadowOffset(CGSize { width: 0.0, height: -8.0 });
            }
        }
        glass.content.addSubview(&toolbar);
        bar.addSubview(&glass.view);
        bar.setHidden(true);
        view.addSubview(&bar);

        let _ = controller;
        Rc::new(Overlay {
            index,
            frame,
            display,
            scale,
            size,
            image,
            windows,
            window,
            view,
            ink,
            dim,
            hover_layer,
            border,
            handles,
            hint,
            hint_glass,
            hint_label,
            size_box,
            size_glass,
            size_label,
            loupe,
            loupe_image,
            loupe_box,
            loupe_glass,
            loupe_swatch,
            loupe_label,
            bar,
            toolbar,
            st: RefCell::new(OState {
                mode: Mode::Idle,
                sel: None,
                hover: None,
                tool: Tool::Select,
                color: 0,
                size: SizeLevel::Medium,
                annots: Vec::new(),
                live: None,
                cursor: None,
                editing: None,
            }),
        })
    }

    /// y-down rect → this view's (bottom-left) coordinates.
    fn flip(&self, x: f64, y: f64, w: f64, h: f64) -> CGRect {
        rect(x, self.size.h - y - h, w, h)
    }

    fn bounds(&self) -> Rect {
        Rect::new(0.0, 0.0, self.size.w, self.size.h)
    }

    fn copying() -> bool {
        session().is_some_and(|s| s.copying.get())
    }

    // ---- mouse ---------------------------------------------------------------------------

    fn moved(&self, p: Option<Point>) {
        {
            let mut st = self.st.borrow_mut();
            st.cursor = p;
            if st.sel.is_none() {
                st.hover = p.and_then(|p| self.windows.iter().find(|r| r.contains(p)).copied());
            }
        }
        self.set_cursor(p);
        self.update();
    }

    fn down(&self, p: Point, clicks: isize) {
        if Self::copying() {
            return;
        }
        if self.st.borrow().editing.is_some() {
            self.commit_text();
            return;
        }
        let (sel, tool) = {
            let st = self.st.borrow();
            (st.sel, st.tool)
        };
        let mut st = self.st.borrow_mut();
        match sel {
            None => st.mode = Mode::Pending { start: p },
            Some(sel) => match tool {
                Tool::Select => {
                    if let Some(h) = annot::hit_handle(sel, p, annot::HANDLE_HIT_RADIUS) {
                        st.mode = Mode::Resizing { handle: h, at: sel, down: p };
                    } else if sel.contains(p) {
                        if clicks >= 2 {
                            drop(st);
                            copy(self.index);
                            return;
                        }
                        st.mode = Mode::Moving { at: sel, down: p };
                    } else {
                        st.sel = None;
                        st.annots.clear();
                        st.mode = Mode::Pending { start: p };
                    }
                }
                _ if !sel.contains(p) => {}
                Tool::Pen => {
                    st.live = Some(Annot::Pen { points: vec![p], color: COLORS[st.color].0, width: st.size.pen_width() });
                    st.mode = Mode::Ink;
                }
                Tool::Highlighter => {
                    st.live = Some(Annot::Highlighter {
                        points: vec![p],
                        color: COLORS[st.color].0,
                        tip_w: st.size.highlighter_width(),
                        tip_h: st.size.highlighter_height(),
                    });
                    st.mode = Mode::Ink;
                }
                Tool::Arrow | Tool::Rect | Tool::Pixelate => st.mode = Mode::Shape { start: p },
                Tool::Text => {
                    drop(st);
                    self.begin_text(p);
                    return;
                }
            },
        }
        drop(st);
        self.update();
    }

    fn dragged(&self, p: Point) {
        if Self::copying() {
            return;
        }
        let mode = self.st.borrow().mode;
        let bounds = self.size;
        let mut clear_others = false;
        {
            let mut st = self.st.borrow_mut();
            match mode {
                Mode::Pending { start } if start.distance(p) >= annot::DRAG_THRESHOLD => {
                    st.mode = Mode::Selecting { start };
                    st.sel = Some(annot::normalize(start, p, bounds));
                    st.hover = None;
                    clear_others = true;
                }
                Mode::Selecting { start } => st.sel = Some(annot::normalize(start, p, bounds)),
                Mode::Moving { at, down } => {
                    st.sel = Some(annot::move_clamped(at, Point { x: p.x - down.x, y: p.y - down.y }, bounds))
                }
                Mode::Resizing { handle, at, down } => {
                    st.sel = Some(annot::resize_by(at, handle, Point { x: p.x - down.x, y: p.y - down.y }, bounds))
                }
                Mode::Ink => {
                    let sel = st.sel.unwrap_or(self.bounds());
                    let q = Point { x: p.x.clamp(sel.x, sel.right()), y: p.y.clamp(sel.y, sel.bottom()) };
                    if let Some(Annot::Pen { points, .. } | Annot::Highlighter { points, .. }) = st.live.as_mut()
                        && points.last().is_none_or(|l| l.distance(q) >= 1.0)
                    {
                        points.push(q);
                    }
                }
                Mode::Shape { start } => {
                    let sel = st.sel.unwrap_or(self.bounds());
                    let q = Point { x: p.x.clamp(sel.x, sel.right()), y: p.y.clamp(sel.y, sel.bottom()) };
                    let color = COLORS[st.color].0;
                    st.live = match st.tool {
                        Tool::Arrow => Some(Annot::Arrow { a: start, b: q, color, size: st.size }),
                        Tool::Rect => Some(Annot::Rect { r: Rect::from_points(start, q), color, size: st.size }),
                        // The pixelation preview: a dashed box (drawn by update via the hover layer).
                        _ => None,
                    };
                    if st.tool == Tool::Pixelate {
                        st.hover = Some(Rect::from_points(start, q));
                    }
                }
                _ => {}
            }
        }
        if clear_others {
            self.clear_others();
        }
        self.update();
    }

    fn up(&self, p: Point) {
        if Self::copying() {
            return;
        }
        let mode = std::mem::replace(&mut self.st.borrow_mut().mode, Mode::Idle);
        match mode {
            Mode::Pending { .. } => {
                // A click without a drag selects the window under it, or the whole screen.
                let pick = self.windows.iter().find(|r| r.contains(p)).copied().unwrap_or(self.bounds());
                {
                    let mut st = self.st.borrow_mut();
                    st.sel = Some(pick);
                    st.hover = None;
                }
                self.clear_others();
                self.window.makeKeyAndOrderFront(None);
                self.window.makeFirstResponder(Some(&self.view));
            }
            Mode::Selecting { .. } => {
                let mut st = self.st.borrow_mut();
                if let Some(sel) = st.sel
                    && (sel.w * self.scale < annot::MIN_SELECTION_PX || sel.h * self.scale < annot::MIN_SELECTION_PX)
                {
                    st.sel = None;
                }
                drop(st);
                self.window.makeKeyAndOrderFront(None);
                self.window.makeFirstResponder(Some(&self.view));
            }
            Mode::Ink => {
                let mut st = self.st.borrow_mut();
                if let Some(a) = st.live.take() {
                    st.annots.push(a);
                }
            }
            Mode::Shape { start } => {
                let mut st = self.st.borrow_mut();
                let live = st.live.take();
                st.hover = None;
                let sel = st.sel.unwrap_or(self.bounds());
                let q = Point { x: p.x.clamp(sel.x, sel.right()), y: p.y.clamp(sel.y, sel.bottom()) };
                match st.tool {
                    Tool::Pixelate => {
                        let (size, r) = (st.size, Rect::from_points(start, q));
                        drop(st);
                        if let Some(a) = draw::pixelate(&self.image, r, self.scale, size) {
                            self.st.borrow_mut().annots.push(a);
                        }
                    }
                    _ if start.distance(q) >= annot::MIN_SHAPE_LEN => {
                        if let Some(a) = live {
                            st.annots.push(a);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        self.update();
    }

    fn right_click(&self) {
        if Self::copying() {
            return;
        }
        let (editing, has) = {
            let st = self.st.borrow();
            (st.editing.is_some(), st.sel.is_some() || !matches!(st.mode, Mode::Idle))
        };
        if editing {
            self.cancel_text();
        } else if has {
            self.reset();
        } else {
            close(true);
        }
    }

    fn reset(&self) {
        {
            let mut st = self.st.borrow_mut();
            st.sel = None;
            st.mode = Mode::Idle;
            st.annots.clear();
            st.live = None;
            st.tool = Tool::Select;
        }
        self.update();
    }

    /// A selection started here: other screens drop theirs.
    fn clear_others(&self) {
        if let Some(s) = session() {
            for ov in s.overlays.iter().filter(|o| o.index != self.index) {
                ov.cancel_text();
                ov.reset();
            }
        }
    }

    fn set_cursor(&self, p: Option<Point>) {
        let st = self.st.borrow();
        let kind = match (st.sel, p) {
            (Some(sel), Some(p)) => annot::cursor_kind(sel, p, st.tool),
            _ => annot::CursorKind::Crosshair,
        };
        let resize = |p: objc2_app_kit::NSCursorFrameResizePosition| {
            NSCursor::frameResizeCursorFromPosition_inDirections(p, objc2_app_kit::NSCursorFrameResizeDirections::All)
        };
        use objc2_app_kit::NSCursorFrameResizePosition as Pos;
        let c = match kind {
            annot::CursorKind::Crosshair => NSCursor::crosshairCursor(),
            annot::CursorKind::Arrow => NSCursor::arrowCursor(),
            annot::CursorKind::IBeam => NSCursor::IBeamCursor(),
            annot::CursorKind::Move => NSCursor::openHandCursor(),
            annot::CursorKind::ResizeNs => resize(Pos::Top),
            annot::CursorKind::ResizeEw => resize(Pos::Left),
            annot::CursorKind::ResizeNwse => resize(Pos::TopLeft),
            annot::CursorKind::ResizeNesw => resize(Pos::TopRight),
        };
        c.set();
    }

    // ---- keys ----------------------------------------------------------------------------

    /// `true` if handled.
    fn key(&self, e: &NSEvent) -> bool {
        if self.st.borrow().editing.is_some() {
            return false;
        }
        if Self::copying() {
            if e.keyCode() == 53 {
                close(true);
            }
            return true;
        }
        let flags = e.modifierFlags();
        let cmd = flags.contains(NSEventModifierFlags::Command);
        let plain = !(cmd || flags.contains(NSEventModifierFlags::Control) || flags.contains(NSEventModifierFlags::Option));
        let chars = e.charactersIgnoringModifiers().map(|s| s.to_string().to_lowercase()).unwrap_or_default();
        let has_sel = self.st.borrow().sel.is_some();
        match (e.keyCode(), cmd, chars.as_str()) {
            (53, _, _) => close(true),
            (36 | 76, false, _) if has_sel => copy(self.index),
            (_, true, "c") if has_sel => copy(self.index),
            (_, true, "s") if has_sel => save(self.index),
            (_, true, "z") => self.undo(),
            (_, false, c) if plain && has_sel => {
                let tool = match c {
                    "v" => Some(Tool::Select),
                    "p" => Some(Tool::Pen),
                    "h" => Some(Tool::Highlighter),
                    "a" => Some(Tool::Arrow),
                    "r" => Some(Tool::Rect),
                    "t" => Some(Tool::Text),
                    "b" => Some(Tool::Pixelate),
                    _ => None,
                };
                match (tool, c) {
                    (Some(t), _) => self.set_tool(t),
                    (None, "g") => record_selection(self.index, Kind::Gif),
                    (None, "m") => record_selection(self.index, Kind::Video),
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }

    fn set_tool(&self, t: Tool) {
        self.commit_text();
        self.st.borrow_mut().tool = t;
        self.update();
    }

    fn undo(&self) {
        if self.st.borrow().editing.is_some() {
            return;
        }
        self.st.borrow_mut().annots.pop();
        self.update();
    }

    fn toolbar_item(&self, item: Item) {
        match item {
            Item::Tool(t) => self.set_tool(t),
            Item::Color(c) => {
                self.st.borrow_mut().color = c;
                self.restyle_text();
                self.update();
            }
            Item::Size(s) => {
                self.st.borrow_mut().size = s;
                self.restyle_text();
                self.update();
            }
            Item::Undo => self.undo(),
            Item::RecordGif => record_selection(self.index, Kind::Gif),
            Item::RecordVideo => record_selection(self.index, Kind::Video),
            Item::Save => save(self.index),
            Item::Copy => copy(self.index),
            Item::Close => close(true),
            Item::Sep => {}
        }
    }

    // ---- text tool -----------------------------------------------------------------------

    fn begin_text(&self, p: Point) {
        let mtm = self.window.mtm();
        let (color, font) = {
            let st = self.st.borrow();
            (COLORS[st.color].0, st.size.text_font())
        };
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), CGRect::default());
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        field.setFont(Some(&ui::font(font, Weight::Semibold)));
        field.setTextColor(Some(&argb(color)));
        if let Some(cell) = field.cell() {
            cell.setWraps(false);
            cell.setScrollable(false);
            cell.setUsesSingleLineMode(false);
        }
        if let Some(s) = session() {
            // SAFETY: the controller outlives the field (both owned by the session).
            unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*s._controller))) };
        }
        self.view.addSubview(&field);
        let top_left = Point { x: p.x, y: p.y - annot::TEXT_TOP_FACTOR * font };
        self.st.borrow_mut().editing = Some((top_left, field.clone()));
        self.fit_text_field();
        self.window.makeFirstResponder(Some(&field));
    }

    fn fit_text_field(&self) {
        let st = self.st.borrow();
        let Some((p, field)) = st.editing.as_ref() else { return };
        // While typing, the text lives in the field editor: copy it into the cell (editing and the
        // caret stay as they are), then measure the cell. `fittingSize` has no width for this
        // multi-line field, and the cell alone still holds the old text, so the field stayed one
        // letter wide until the text was committed.
        field.validateEditing();
        let s = field.cell().map_or_else(|| field.fittingSize(), |c| c.cellSize());
        let w = s.width.max(10.0) + 8.0;
        field.setFrame(self.flip(p.x, p.y, w, s.height));
    }

    fn restyle_text(&self) {
        let st = self.st.borrow();
        if let Some((_, field)) = st.editing.as_ref() {
            field.setTextColor(Some(&argb(COLORS[st.color].0)));
            field.setFont(Some(&ui::font(st.size.text_font(), Weight::Semibold)));
        }
        drop(st);
        self.fit_text_field();
    }

    fn commit_text(&self) {
        let Some((p, field)) = self.st.borrow_mut().editing.take() else { return };
        let text = field.stringValue().to_string();
        field.removeFromSuperview();
        if !text.trim().is_empty() {
            let mut st = self.st.borrow_mut();
            let (color, font) = (COLORS[st.color].0, st.size.text_font());
            st.annots.push(Annot::Text { origin: Point { x: p.x + 2.0, y: p.y }, text, color, font });
        }
        self.window.makeFirstResponder(Some(&self.view));
        self.update();
    }

    fn cancel_text(&self) {
        if let Some((_, field)) = self.st.borrow_mut().editing.take() {
            field.removeFromSuperview();
            self.window.makeFirstResponder(Some(&self.view));
        }
    }

    // ---- appearance ----------------------------------------------------------------------

    /// Refresh every layer and label from the state.
    fn update(&self) {
        let st = self.st.borrow();
        let copying = Self::copying();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let hole = st.sel.or(if matches!(st.mode, Mode::Idle | Mode::Pending { .. }) { st.hover } else { None });
        let dim = objc2_app_kit::NSBezierPath::bezierPathWithRect(rect(0.0, 0.0, self.size.w, self.size.h));
        if let Some(h) = hole {
            dim.appendBezierPathWithRect(self.flip(h.x, h.y, h.w, h.h));
        }
        self.dim.setPath(Some(&dim.CGPath()));
        // Hover outline (before a selection) or the pixelation preview (dashed).
        match (st.sel, st.hover) {
            (None, Some(h)) if !copying => {
                let r = self.flip(h.x + 1.0, h.y + 1.0, (h.w - 2.0).max(0.0), (h.h - 2.0).max(0.0));
                let p = objc2_app_kit::NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 2.0, 2.0);
                self.hover_layer.setLineDashPattern(None);
                self.hover_layer.setStrokeColor(Some(&ui::accent().CGColor()));
                self.hover_layer.setLineWidth(2.0);
                self.hover_layer.setFillColor(None);
                self.hover_layer.setPath(Some(&p.CGPath()));
            }
            (Some(_), Some(h)) => {
                let p = objc2_app_kit::NSBezierPath::bezierPathWithRect(self.flip(h.x, h.y, h.w, h.h));
                let dash = NSArray::from_retained_slice(&[NSNumber::new_f64(4.0), NSNumber::new_f64(3.0)]);
                self.hover_layer.setLineDashPattern(Some(&dash));
                self.hover_layer.setStrokeColor(Some(&argb(0xCCFF_FFFF).CGColor()));
                self.hover_layer.setLineWidth(1.0);
                self.hover_layer.setFillColor(Some(&argb(0x26FF_FFFF).CGColor()));
                self.hover_layer.setPath(Some(&p.CGPath()));
            }
            _ => self.hover_layer.setPath(None),
        }
        match st.sel {
            Some(s) => {
                let p = objc2_app_kit::NSBezierPath::bezierPathWithRect(self.flip(s.x, s.y, s.w, s.h));
                self.border.setPath(Some(&p.CGPath()));
                if st.tool == Tool::Select && !copying {
                    let hp = objc2_app_kit::NSBezierPath::bezierPath();
                    let r = annot::HANDLE_DIAMETER / 2.0;
                    for c in annot::handle_points(s) {
                        hp.appendBezierPathWithOvalInRect(self.flip(c.x - r, c.y - r, 2.0 * r, 2.0 * r));
                    }
                    self.handles.setPath(Some(&hp.CGPath()));
                } else {
                    self.handles.setPath(None);
                }
            }
            None => {
                self.border.setPath(None);
                self.handles.setPath(None);
            }
        }
        CATransaction::commit();

        // Hint.
        let show_hint = copying || (st.sel.is_none() && !matches!(st.mode, Mode::Selecting { .. }));
        self.hint.setHidden(!show_hint);
        if show_hint {
            let text = if copying { "Copying screenshot…" } else { "Drag to select  ·  Click a window  ·  Esc to cancel" };
            self.hint_label.setStringValue(&ns(text));
            let s = self.hint_label.fittingSize();
            let (w, h) = (s.width + 36.0, s.height + 17.0);
            self.hint.setFrame(self.flip((self.size.w - w) / 2.0, 28.0, w, h));
            self.hint_glass.set_radius(h / 2.0);
            self.hint_label.setFrame(rect(18.0, 8.0, s.width, s.height));
        }

        // Size label.
        match st.sel {
            Some(s) if !copying => {
                let text = format!("{} × {}", (s.w * self.scale).round(), (s.h * self.scale).round());
                self.size_label.setStringValue(&ns(&text));
                let ls = self.size_label.fittingSize();
                let (w, h) = (ls.width + 20.0, ls.height + 7.0);
                let p = place::size_label(s, Size { w, h }, self.size);
                self.size_box.setFrame(self.flip(p.x, p.y, w, h));
                self.size_glass.set_radius(h / 2.0);
                self.size_label.setFrame(rect(10.0, 3.5, ls.width, ls.height));
                self.size_box.setHidden(false);
            }
            _ => self.size_box.setHidden(true),
        }

        // Magnifier (only before a selection exists).
        let loupe_at = if st.sel.is_none() && !copying { st.cursor } else { None };
        match loupe_at {
            Some(c) => self.show_loupe(c),
            None => {
                self.loupe.setHidden(true);
                self.loupe_box.setHidden(true);
            }
        }

        // Toolbar.
        match st.sel {
            Some(s) if !matches!(st.mode, Mode::Selecting { .. }) && !copying => {
                let bar = Size { w: self.bar.frame().size.width, h: toolbar::HEIGHT };
                let p = place::toolbar(s, bar, self.size);
                self.bar.setFrame(self.flip(p.x, p.y, bar.w, bar.h));
                self.bar.setHidden(false);
                self.toolbar.set_selection(toolbar::Selection {
                    tool: st.tool,
                    color: st.color,
                    size: st.size,
                    can_undo: !st.annots.is_empty(),
                });
            }
            _ => self.bar.setHidden(true),
        }
        drop(st);
        self.ink.setNeedsDisplay(true);
    }

    fn show_loupe(&self, c: Point) {
        let (iw, ih) = img::size(&self.image);
        let px = ((c.x * self.scale) as usize).min(iw.saturating_sub(1));
        let py = ((c.y * self.scale) as usize).min(ih.saturating_sub(1));
        let half = LOUPE_PX / 2;
        // 15×15 pixels around the cursor, magnified with nearest-neighbour (edges padded black).
        let src = CGImage::with_image_in_rect(
            Some(&self.image),
            rect(px.saturating_sub(half) as f64, py.saturating_sub(half) as f64, LOUPE_PX as f64, LOUPE_PX as f64),
        );
        let ox = half.saturating_sub(px);
        let oy = half.saturating_sub(py);
        let zoomed = src.as_deref().and_then(img::bgra).and_then(|(pix, w, h)| {
            let n = LOUPE_PX * LOUPE_ZOOM;
            let mut out = vec![0u8; n * n * 4];
            for y in 0..n {
                for x in 0..n {
                    let (sx, sy) = ((x / LOUPE_ZOOM) as isize - ox as isize, (y / LOUPE_ZOOM) as isize - oy as isize);
                    let o = (y * n + x) * 4;
                    if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                        let i = (sy as usize * w + sx as usize) * 4;
                        out[o..o + 4].copy_from_slice(&pix[i..i + 4]);
                    } else {
                        out[o + 3] = 255;
                    }
                }
            }
            img::from_bgra(&out, n, n, n * 4)
        });
        if let Some(z) = zoomed {
            self.loupe_image.setImage(Some(&img::nsimage(&z, LOUPE_ZOOM as f64 * LOUPE_PX as f64 / LOUPE)));
        }
        let rgb = draw::pixel(&self.image, px, py).unwrap_or([0, 0, 0]);
        let label = format!("{}, {}   #{:02X}{:02X}{:02X}", px, py, rgb[0], rgb[1], rgb[2]);
        self.loupe_label.setStringValue(&ns(&label));
        if let Some(l) = self.loupe_swatch.layer() {
            let col = objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(
                rgb[0] as f64 / 255.0,
                rgb[1] as f64 / 255.0,
                rgb[2] as f64 / 255.0,
                1.0,
            );
            l.setBackgroundColor(Some(&col.CGColor()));
        }
        let ls = self.loupe_label.fittingSize();
        let (bw, bh) = (ls.width + 32.0, 22.0);
        let total = Size { w: LOUPE.max(bw), h: LOUPE + 8.0 + bh };
        let p = place::magnifier(c, total, self.size);
        self.loupe.setFrame(self.flip(p.x + (total.w - LOUPE) / 2.0, p.y, LOUPE, LOUPE));
        self.loupe_box.setFrame(self.flip(p.x + (total.w - bw) / 2.0, p.y + LOUPE + 8.0, bw, bh));
        self.loupe_glass.set_radius(bh / 2.0);
        self.loupe_label.setFrame(rect(24.0, (bh - ls.height) / 2.0, ls.width, ls.height));
        self.loupe.setHidden(false);
        self.loupe_box.setHidden(false);
    }
}

// ---- actions -------------------------------------------------------------------------------

fn rendered(index: usize) -> Option<(Rc<Overlay>, CFRetained<CGImage>, Rect)> {
    let ov = session_overlay(index)?;
    ov.commit_text();
    let (sel, annots) = {
        let st = ov.st.borrow();
        (st.sel?, st.annots.clone())
    };
    let out = draw::render(&ov.image, sel, ov.scale, &annots)?;
    Some((ov, out, sel))
}

fn copy(index: usize) {
    let Some(s) = session() else { return };
    if s.copying.get() {
        return;
    }
    let Some((_, image, _)) = rendered(index) else {
        toast::show("Screenshot copy failed", "Check stash.log for details", None);
        return;
    };
    s.copying.set(true);
    BUSY.set(true);
    for ov in &s.overlays {
        ov.update();
    }
    let token = app::with(|a| a.clip().token().to_string());
    let image = SendImage(image);
    std::thread::spawn(move || {
        let result = store_screenshot(&image.0);
        on_main(move || finish_copy(result, image, token));
    });
}

/// Hash and PNG-encode the screenshot once, store it in `images/` (worker thread).
fn store_screenshot(image: &CGImage) -> Result<(ClipItem, Vec<u8>), String> {
    let (pixels, w, h) = img::bgra(image).ok_or("no pixels")?;
    let hash = stash_history::image_hash(&pixels, w as u32, h as u32);
    drop(pixels);
    let png = img::png(image).ok_or("PNG encoding failed")?;
    let item = ClipItem::new_image(w as u32, h as u32, hash, Some("Stash".into()), None, now_local());
    let path = item.thumbnail_path(&paths::images()).ok_or("no image path")?;
    std::fs::write(&path, &png).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((item, png))
}

fn finish_copy(result: Result<(ClipItem, Vec<u8>), String>, image: SendImage, token: String) {
    let scale = session().and_then(|s| s.overlays.first().map(|o| o.scale)).unwrap_or(2.0);
    close(true);
    match result {
        Ok((item, png)) => {
            let (w, h) = (item.image_width, item.image_height);
            pboard::write_png(&png, &token);
            app::with(|a| a.clip().add_screenshot(item));
            toast::show("Copied to clipboard", &format!("Screenshot  ·  {w} × {h}"), Some(&img::nsimage(&image.0, scale)));
            tracing::info!("screenshot {w}x{h} copied ({} KB)", png.len() / 1024);
        }
        Err(e) => {
            tracing::warn!("screenshot copy failed: {e}");
            toast::show("Screenshot copy failed", "Check stash.log for details", None);
        }
    }
    done_busy();
}

fn save(index: usize) {
    let Some((ov, image, _)) = rendered(index) else { return };
    let scale = ov.scale;
    let prev = session().and_then(|s| s.prev);
    close(false);
    let Some(mtm) = MainThreadMarker::new() else { return };
    BUSY.set(true);
    let dir = paths::captures();
    let _ = std::fs::create_dir_all(&dir);
    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&ns("Save screenshot")));
    panel.setNameFieldStringValue(&ns(&format!("Screenshot {}.png", now_local().format("%Y-%m-%d %H%M%S"))));
    panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&ns(&dir.to_string_lossy()))));
    panel.setCanCreateDirectories(true);
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    let ok = panel.runModal() == objc2_app_kit::NSModalResponseOK;
    let path = ok.then(|| panel.URL()).flatten().and_then(|u| u.path()).map(|p| std::path::PathBuf::from(p.to_string()));
    restore_focus(prev);
    let Some(mut path) = path else {
        done_busy();
        return;
    };
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    let jpeg = matches!(ext.as_deref(), Some("jpg" | "jpeg"));
    if !jpeg && ext.as_deref() != Some("png") {
        path.set_extension("png");
    }
    let image = SendImage(image);
    std::thread::spawn(move || {
        let bytes = if jpeg { img::jpeg(&image.0, 0.92) } else { img::png(&image.0) };
        let result = bytes.ok_or_else(|| "encoding failed".to_string()).and_then(|b| {
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&tmp, &b).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
        });
        on_main(move || {
            match result {
                Ok(()) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    toast::show("Screenshot saved", &name, Some(&img::nsimage(&image.0, scale)));
                    tracing::info!("screenshot saved to {}", path.display());
                }
                Err(e) => toast::show("Couldn’t save screenshot", &e, None),
            }
            done_busy();
        });
    });
}

fn record_selection(index: usize, kind: Kind) {
    let Some(ov) = session_overlay(index) else { return };
    ov.commit_text();
    let Some(sel) = ov.st.borrow().sel else { return };
    let region = Region { display: ov.display, rect: rect(sel.x, sel.y, sel.w, sel.h), scale: ov.scale };
    close(true);
    record::start(region, kind);
}
