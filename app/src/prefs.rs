//! The Settings window (⌘, in the menu bar menu): the two global shortcuts, recorded by
//! pressing them and changed at once; Open at Login; recording the microphone; where captures
//! go. A plain titled window with AppKit's controls in the classic form layout, so it follows the
//! system appearance and VoiceOver on its own.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSBackingStoreType, NSBeep, NSButton, NSButtonType, NSControlStateValueOff,
    NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSTextField, NSView, NSWindow,
    NSWindowDelegate, NSWindowStyleMask,
};
#[cfg(feature = "snapshot")]
use objc2_core_foundation::CGPoint;
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};

use crate::app::{self, Shortcut};
use crate::settings::{Hotkey, MOD_CMD, MOD_CONTROL, MOD_OPTION, MOD_SHIFT};
use crate::ui::{self, Weight};
use crate::util::{ns, rect};
use crate::{hotkeys, paths, startup};

const HINT: &str = "Click a shortcut, then press the new keys.";
const RECORDER_W: f64 = 132.0;

struct Prefs {
    window: Retained<NSWindow>,
    history: Retained<NSButton>,
    capture: Retained<NSButton>,
    login: Retained<NSButton>,
    mic: Retained<NSButton>,
    note: Retained<NSTextField>,
    /// The shortcut being recorded.
    recording: Cell<Option<Shortcut>>,
    _controller: Retained<Controller>,
    monitor: RefCell<Option<Retained<AnyObject>>>,
}

thread_local! {
    static PREFS: RefCell<Option<Rc<Prefs>>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&Prefs) -> R) -> Option<R> {
    let p = PREFS.with_borrow(|p| p.clone())?;
    Some(f(&p))
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashPrefsController"]
    struct Controller;

    impl Controller {
        #[unsafe(method(recordHistory:))]
        fn record_history(&self, _sender: Option<&AnyObject>) {
            with(|p| p.toggle_recording(Shortcut::History));
        }

        #[unsafe(method(recordCapture:))]
        fn record_capture(&self, _sender: Option<&AnyObject>) {
            with(|p| p.toggle_recording(Shortcut::Capture));
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, _sender: Option<&AnyObject>) {
            with(|p| p.login_changed());
        }

        #[unsafe(method(toggleMic:))]
        fn toggle_mic(&self, _sender: Option<&AnyObject>) {
            with(|p| app::with(|a| a.set_record_microphone(p.mic.state() == NSControlStateValueOn)));
        }

        #[unsafe(method(showCaptures:))]
        fn show_captures(&self, _sender: Option<&AnyObject>) {
            let dir = paths::captures();
            let _ = std::fs::create_dir_all(&dir);
            crate::util::open(&dir.display().to_string());
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _n: &NSNotification) {
            with(|p| p.stop_recording());
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            with(|p| p.stop_recording());
        }
    }
);

/// Open the Settings window (and bring Stash forward, so it takes the keyboard).
pub fn show() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let first = PREFS.with_borrow(|p| p.is_none());
    if first {
        PREFS.set(Some(build(mtm)));
    }
    with(|p| {
        p.refresh();
        if first {
            p.window.center();
        }
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        p.window.makeKeyAndOrderFront(None);
    });
}

/// The window at `origin` without bringing Stash forward, for the snapshot tool.
#[cfg(feature = "snapshot")]
pub fn snapshot(origin: CGPoint) -> Option<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new()?;
    PREFS.set(Some(build(mtm)));
    with(|p| {
        p.refresh();
        p.window.setFrameOrigin(origin);
        p.window.orderFrontRegardless();
        p.window.clone()
    })
}

fn build(mtm: MainThreadMarker) -> Rc<Prefs> {
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
    // SAFETY: NSWindow's designated initializer; the window is owned through `Retained`, so
    // AppKit must not release it on close.
    let window = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, 480.0, 300.0),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };
    window.setTitle(&ns("Stash Settings"));
    let controller: Retained<Controller> = {
        let this = Controller::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    };
    window.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    let target: &AnyObject = &controller;

    let label = |text: &str| -> Retained<NSView> {
        let l = NSTextField::labelWithString(&ns(text), mtm);
        Retained::into_super(Retained::into_super(l))
    };
    let view = |v: &NSView| -> Retained<NSView> { v.retain() };

    let history = recorder(mtm, target, sel!(recordHistory:));
    let capture = recorder(mtm, target, sel!(recordCapture:));
    let note = ui::label(mtm, HINT, 11.0, Weight::Regular, &ui::text_secondary());
    // SAFETY: the controller outlives the buttons (both owned by `Prefs`).
    let login = unsafe {
        NSButton::checkboxWithTitle_target_action(&ns("Open Stash at login"), Some(target), Some(sel!(toggleLogin:)), mtm)
    };
    // SAFETY: as above.
    let mic = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &ns("Record the microphone in videos"),
            Some(target),
            Some(sel!(toggleMic:)),
            mtm,
        )
    };
    let folder = NSTextField::labelWithString(&ns(&tilde(&paths::captures())), mtm);
    // SAFETY: as above.
    let reveal =
        unsafe { NSButton::buttonWithTitle_target_action(&ns("Show in Finder"), Some(target), Some(sel!(showCaptures:)), mtm) };

    // A form: labels right-aligned against the controls, rows centred on each other; a gap
    // between groups. Each row: its label, its controls, the space above it.
    type Row = (Option<Retained<NSView>>, Vec<Retained<NSView>>, f64);
    let rows: [Row; 6] = [
        (Some(label("Clipboard history:")), vec![view(&history)], 0.0),
        (Some(label("Capture region:")), vec![view(&capture)], 10.0),
        (None, vec![view(&note)], 6.0),
        (Some(label("General:")), vec![view(&login)], 20.0),
        (None, vec![view(&mic)], 8.0),
        (Some(label("Captures:")), vec![view(&folder), view(&reveal)], 20.0),
    ];
    let (pad_x, pad_y) = (28.0, 22.0);
    let label_w = rows.iter().filter_map(|r| r.0.as_ref()).map(|l| l.fittingSize().width.ceil()).fold(0.0, f64::max);
    let x_ctrl = pad_x + label_w + 8.0;
    let size = |v: &NSView| {
        let s = v.fittingSize();
        let w = if std::ptr::eq(v, &**history as &NSView) || std::ptr::eq(v, &**capture as &NSView) { RECORDER_W } else { s.width.ceil() };
        (w, s.height.ceil())
    };
    // Frames from the top (flipped), turned over once the height is known.
    let mut placed: Vec<(Retained<NSView>, CGRect)> = Vec::new();
    let (mut y, mut right) = (pad_y, 0.0f64);
    for (lbl, ctrls, gap) in rows {
        y += gap;
        let h = ctrls.iter().map(|c| size(c).1).chain(lbl.iter().map(|l| size(l).1)).fold(0.0, f64::max);
        let mut x = x_ctrl;
        for c in ctrls {
            let (w, ch) = size(&c);
            placed.push((c, rect(x, y + (h - ch) / 2.0, w, ch)));
            x += w + 10.0;
        }
        right = right.max(x - 10.0);
        if let Some(l) = lbl {
            let (w, lh) = size(&l);
            placed.push((l, rect(x_ctrl - 8.0 - w, y + (h - lh) / 2.0, w, lh)));
        }
        y += h;
    }
    let (w, h) = ((right + pad_x).max(440.0), y + pad_y);
    // Centred when the window is wider than the form.
    let dx = ((w - right - pad_x) / 2.0).floor();
    let content = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, w, h));
    for (v, f) in placed {
        v.setFrame(rect(f.origin.x + dx, h - f.origin.y - f.size.height, f.size.width, f.size.height));
        content.addSubview(&v);
    }
    window.setContentView(Some(&content));
    window.setContentSize(objc2_core_foundation::CGSize { width: w, height: h });

    let prefs = Rc::new(Prefs {
        window,
        history,
        capture,
        login,
        mic,
        note,
        recording: Cell::new(None),
        _controller: controller,
        monitor: RefCell::new(None),
    });
    *prefs.monitor.borrow_mut() = key_monitor();
    prefs
}

/// A shortcut field: a push button showing the shortcut; on while recording.
fn recorder(mtm: MainThreadMarker, target: &AnyObject, action: Sel) -> Retained<NSButton> {
    // SAFETY: the controller outlives the button (both owned by `Prefs`).
    let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(""), Some(target), Some(action), mtm) };
    b.setButtonType(NSButtonType::PushOnPushOff);
    b.setFont(Some(&ui::font(13.0, Weight::Medium)));
    b
}

/// `~/…` for a path in the home folder.
fn tilde(p: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    match p.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => p.display().to_string(),
    }
}

fn key_monitor() -> Option<Retained<AnyObject>> {
    let block = RcBlock::new(|ev: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event.
        let e = unsafe { ev.as_ref() };
        if with(|p| p.handle_key(e)).unwrap_or(false) { std::ptr::null_mut() } else { ev.as_ptr() }
    });
    // SAFETY: the handler returns the event or null, as documented.
    unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown | NSEventMask::FlagsChanged, &block)
    }
}

fn carbon(flags: NSEventModifierFlags) -> u32 {
    let mut m = 0;
    for (f, bit) in [
        (NSEventModifierFlags::Control, MOD_CONTROL),
        (NSEventModifierFlags::Option, MOD_OPTION),
        (NSEventModifierFlags::Shift, MOD_SHIFT),
        (NSEventModifierFlags::Command, MOD_CMD),
    ] {
        if flags.contains(f) {
            m |= bit;
        }
    }
    m
}

/// ⌃⌥⇧⌘ held so far, while recording.
fn modifier_glyphs(m: u32) -> String {
    [(MOD_CONTROL, '⌃'), (MOD_OPTION, '⌥'), (MOD_SHIFT, '⇧'), (MOD_CMD, '⌘')]
        .iter()
        .filter(|(bit, _)| m & bit != 0)
        .map(|(_, c)| *c)
        .collect()
}

impl Prefs {
    fn button(&self, which: Shortcut) -> &NSButton {
        match which {
            Shortcut::History => &self.history,
            Shortcut::Capture => &self.capture,
        }
    }

    /// Show the current shortcuts and switches.
    fn refresh(&self) {
        for which in [Shortcut::History, Shortcut::Capture] {
            let key = app::with(|a| a.hotkey(which));
            let b = self.button(which);
            if self.recording.get() != Some(which) {
                b.setTitle(&ns(&key.label()));
                b.setState(NSControlStateValueOff);
            }
            b.setAccessibilityLabel(Some(&ns(&format!("{} shortcut, {}", which.name(), key.spoken()))));
            b.setToolTip(Some(&ns(&format!("Click to change the {} shortcut", which.name().to_lowercase()))));
        }
        let installed = startup::plist().exists();
        self.login.setEnabled(installed);
        self.login.setState(if startup::enabled() { NSControlStateValueOn } else { NSControlStateValueOff });
        self.login.setToolTip((!installed).then(|| ns("The login agent is not installed (cargo xtask install)")).as_deref());
        let mic = app::with(|a| a.record_microphone());
        self.mic.setState(if mic { NSControlStateValueOn } else { NSControlStateValueOff });
    }

    fn set_note(&self, text: &str, error: bool) {
        self.note.setStringValue(&ns(text));
        self.note.setTextColor(Some(&*if error { ui::destructive() } else { ui::text_secondary() }));
        if error {
            ui::announce(text);
        }
    }

    fn toggle_recording(&self, which: Shortcut) {
        if self.recording.get() == Some(which) {
            self.stop_recording();
            return;
        }
        self.stop_recording();
        self.recording.set(Some(which));
        // The current shortcuts must reach this window as key presses, not run.
        hotkeys::suspend();
        let b = self.button(which);
        b.setState(NSControlStateValueOn);
        b.setTitle(&ns("Type Shortcut"));
        self.set_note("Press the new shortcut, or Esc to cancel.", false);
        ui::announce("Press the new shortcut");
    }

    fn stop_recording(&self) {
        if self.recording.take().is_some() {
            hotkeys::resume();
        }
        self.set_note(HINT, false);
        self.refresh();
    }

    /// Keys while the window is key: ⌘W closes; while recording, keys become the shortcut.
    fn handle_key(&self, e: &NSEvent) -> bool {
        let ours = e.window(self.window.mtm()).is_some_and(|w| std::ptr::eq(&*w, &*self.window));
        if !ours {
            return false;
        }
        let mods = carbon(e.modifierFlags());
        let Some(which) = self.recording.get() else {
            if e.r#type() == NSEventType::KeyDown && mods == MOD_CMD && e.keyCode() == 13 {
                self.window.performClose(None);
                return true;
            }
            return false;
        };
        let b = self.button(which);
        if e.r#type() == NSEventType::FlagsChanged {
            let held = modifier_glyphs(mods);
            b.setTitle(&ns(if held.is_empty() { "Type Shortcut" } else { &held }));
            return false;
        }
        if e.keyCode() == 53 && mods == 0 {
            self.stop_recording();
            return true;
        }
        match Hotkey::from_code(e.keyCode() as u32, mods) {
            Ok(key) => {
                self.recording.set(None);
                hotkeys::resume();
                let result = app::with(|a| a.set_hotkey(which, key));
                self.refresh();
                match result {
                    Ok(()) => {
                        self.set_note(&format!("{} is now {}.", which.name(), key.label()), false);
                        ui::announce(&format!("{} shortcut is now {}", which.name(), key.spoken()));
                    }
                    Err(msg) => {
                        NSBeep();
                        self.set_note(&msg, true);
                    }
                }
            }
            Err(msg) => {
                NSBeep();
                self.set_note(&msg, true);
            }
        }
        true
    }

    fn login_changed(&self) {
        let on = self.login.state() == NSControlStateValueOn;
        if let Err(e) = startup::set_enabled(on) {
            tracing::warn!("open at login: {e}");
            self.set_note(&format!("Could not change Open at Login: {e}"), true);
        }
        self.refresh();
    }
}
