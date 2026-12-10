//! The clipboard history panel (SPEC §2). A non-activating panel takes the keyboard without
//! taking focus from the app underneath, so ↩ can paste straight back into it. It is a Liquid
//! Glass surface that follows light and dark mode, with AppKit's search field and segmented
//! control. The rows and the footer are drawn by hand (one view each) to stay cheap with 500
//! items; VoiceOver gets an element per row, with Pin and Remove as actions.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAccessibilityListRole, NSAccessibilityStaticTextRole,
    NSAnimatablePropertyContainer, NSBezierPath, NSButton, NSColor, NSCompositingOperation, NSControlSize, NSEvent,
    NSEventMask, NSEventModifierFlags, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage,
    NSImageSymbolConfiguration, NSLineBreakMode, NSMenu, NSMenuItem, NSMutableParagraphStyle, NSPanel,
    NSParagraphStyleAttributeName, NSResponder, NSScreen, NSScrollView, NSSearchField, NSSegmentDistribution,
    NSSegmentSwitchTracking, NSSegmentedControl, NSStatusWindowLevel, NSStringDrawing, NSStringDrawingOptions,
    NSStringNSExtendedStringDrawing, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow,
    NSWindowDelegate, NSWorkspace,
};
use objc2_core_foundation::{CFRetained, CFString, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSCopying, NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSString};
use stash_geom::place::{self, Anchor};
use stash_geom::types::{Rect as GRect, Size as GSize};
use stash_history::{ClipItem, ClipKind, Filter, Timestamp, now_local};

use crate::app;
use crate::toast::animate;
use crate::ui::{self, Weight};
use crate::util::{after_main, ns, on_main, rect};

const W: f64 = 384.0;
const H: f64 = 560.0;
/// The window is larger than the glass by this much on every side, for its shadow.
const MARGIN: f64 = ui::GLASS_MARGIN;
/// The window's corners (Liquid Glass, continuous).
const RADIUS: f64 = 18.0;
/// Side margin of the header, search field and filter.
const M: f64 = 14.0;
const FOOTER_H: f64 = 34.0;
/// Rows: a rounded selection inset from the window edge, content inset again.
const ROW_X: f64 = 8.0;
const ROW_W: f64 = W - 2.0 * ROW_X;
const ROW_RADIUS: f64 = 10.0;
const ROW_GAP: f64 = 2.0;
const INNER_X: f64 = ROW_X + 12.0;
const INNER_W: f64 = ROW_W - 24.0;
const LINE_H: f64 = 19.0;
const THUMB_BOX: (f64, f64) = (INNER_W, 150.0);

/// The app a paste goes back into.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub pid: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Pin,
    Delete,
}

struct Row {
    id: String,
    frame: CGRect,
    content_h: f64,
    thumb: Option<CGSize>,
}

impl Row {
    fn pin_btn(&self) -> CGRect {
        let y = self.frame.origin.y + self.frame.size.height - 9.0 - 22.0;
        rect(INNER_X + INNER_W - 52.0, y, 26.0, 26.0)
    }

    fn del_btn(&self) -> CGRect {
        let y = self.frame.origin.y + self.frame.size.height - 9.0 - 22.0;
        rect(INNER_X + INNER_W - 26.0, y, 26.0, 26.0)
    }

    fn button_at(&self, p: CGPoint) -> Option<Btn> {
        if ui::contains(self.pin_btn(), p) {
            Some(Btn::Pin)
        } else if ui::contains(self.del_btn(), p) {
            Some(Btn::Delete)
        } else {
            None
        }
    }
}

struct State {
    visible: bool,
    filter: Filter,
    query: String,
    rows: Vec<Row>,
    selected: usize,
    hover: Option<usize>,
    hover_btn: Option<Btn>,
    target: Option<Target>,
    clear_armed: u64,
    text_heights: HashMap<String, f64>,
    /// VoiceOver's elements for the rows, made when it first asks.
    ax: Option<Vec<Retained<ui::AxItem>>>,
}

struct Panel {
    window: Retained<KeyPanel>,
    search: Retained<NSSearchField>,
    filters: Retained<NSSegmentedControl>,
    count: Retained<NSTextField>,
    clear_btn: Retained<NSButton>,
    scroll: Retained<NSScrollView>,
    rows_view: Retained<RowsView>,
    state: RefCell<State>,
    /// The accessibility display settings the glass was made for (rebuilt when they change).
    built_for: ui::A11y,
    _glass: ui::Glass,
    controller: Retained<Controller>,
    monitor: Option<Retained<AnyObject>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(m) = self.monitor.take() {
            // SAFETY: the monitor was returned by addLocalMonitorForEventsMatchingMask.
            unsafe { NSEvent::removeMonitor(&m) };
        }
        self.window.setDelegate(None);
        self.window.orderOut(None);
    }
}

/// Tinted symbol images by (name, size·10, colour).
type SymbolCache = HashMap<(String, u32, u32), Option<Retained<NSImage>>>;

thread_local! {
    static PANEL: RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
    static SYMBOLS: RefCell<SymbolCache> = RefCell::new(HashMap::new());
}

fn with<R>(f: impl FnOnce(&Panel) -> R) -> Option<R> {
    let p = PANEL.with_borrow(|p| p.clone())?;
    Some(f(&p))
}

// ---- classes -------------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashKeyPanel"]
    struct KeyPanel;

    impl KeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashFlippedView"]
    struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashRowsView"]
    struct RowsView;

    impl RowsView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: CGRect) {
            with(|p| p.draw_rows(dirty));
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            let pt = self.convertPoint_fromView(e.locationInWindow(), None);
            with(|p| p.hover_at(Some(pt)));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            with(|p| p.hover_at(None));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            // ⌃-click is a right click.
            if e.modifierFlags().contains(NSEventModifierFlags::Control) {
                let pt = self.convertPoint_fromView(e.locationInWindow(), None);
                if let Some(menu) = with(|p| p.context_menu(pt)).flatten() {
                    NSMenu::popUpContextMenu_withEvent_forView(&menu, e, self);
                }
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            if e.modifierFlags().contains(NSEventModifierFlags::Control) {
                return;
            }
            let pt = self.convertPoint_fromView(e.locationInWindow(), None);
            with(|p| p.click_rows(pt));
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, e: &NSEvent) -> Option<Retained<NSMenu>> {
            let pt = self.convertPoint_fromView(e.locationInWindow(), None);
            with(|p| p.context_menu(pt)).flatten()
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray>> {
            with(|p| p.ax_children(self)).flatten()
        }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashFooterView"]
    struct FooterView;

    impl FooterView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            draw_footer(self.window().map_or(2.0, |w| w.backingScaleFactor()));
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashHistoryController"]
    struct Controller;

    impl Controller {
        #[unsafe(method(searchChanged:))]
        fn search_changed(&self, _sender: Option<&AnyObject>) {
            with(|p| p.query_changed());
        }

        #[unsafe(method(filterChanged:))]
        fn filter_changed(&self, _sender: Option<&AnyObject>) {
            with(|p| {
                let i = p.filters.selectedSegment().max(0) as usize;
                p.set_filter(Filter::ALL.get(i).copied().unwrap_or(Filter::All));
            });
        }

        #[unsafe(method(captureClicked:))]
        fn capture_clicked(&self, _sender: Option<&AnyObject>) {
            hide();
            // Let the panel disappear before the screen is frozen.
            after_main(Duration::from_millis(60), || app::with(|a| a.toggle_capture()));
        }

        #[unsafe(method(clearClicked:))]
        fn clear_clicked(&self, _sender: Option<&AnyObject>) {
            with(|p| p.clear_clicked());
        }

        #[unsafe(method(menuPaste:))]
        fn menu_paste(&self, sender: &NSMenuItem) {
            with(|p| p.paste_index(sender.tag() as usize, false));
        }

        #[unsafe(method(menuPastePlain:))]
        fn menu_paste_plain(&self, sender: &NSMenuItem) {
            with(|p| p.paste_index(sender.tag() as usize, true));
        }

        #[unsafe(method(menuPin:))]
        fn menu_pin(&self, sender: &NSMenuItem) {
            with(|p| p.toggle_pin_at(sender.tag() as usize));
        }

        #[unsafe(method(menuRemove:))]
        fn menu_remove(&self, sender: &NSMenuItem) {
            with(|p| p.remove_at(sender.tag() as usize));
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _n: &NSNotification) {
            hide();
        }
    }
);

fn new_view<T>(mtm: MainThreadMarker, frame: CGRect) -> Retained<T>
where
    T: objc2::ClassType<Super = NSView> + MainThreadOnly + DefinedClass<Ivars = ()>,
{
    let this = T::alloc(mtm).set_ivars(());
    // SAFETY: NSView's designated initializer.
    unsafe { msg_send![super(this), initWithFrame: frame] }
}

// ---- building ------------------------------------------------------------------------------

fn build(mtm: MainThreadMarker) -> Rc<Panel> {
    let built_for = ui::a11y();
    let style =
        objc2_app_kit::NSWindowStyleMask::Borderless | objc2_app_kit::NSWindowStyleMask::NonactivatingPanel;
    let this = KeyPanel::alloc(mtm).set_ivars(());
    // SAFETY: NSPanel's designated initializer.
    let window: Retained<KeyPanel> = unsafe {
        msg_send![super(this), initWithContentRect: frame_at(CGPoint { x: 0.0, y: 0.0 }), styleMask: style,
            backing: objc2_app_kit::NSBackingStoreType::Buffered, defer: false]
    };
    // SAFETY: the panel is owned through `Retained`.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(true);
    window.setLevel(NSStatusWindowLevel);
    window.setHidesOnDeactivate(false);
    window.setBecomesKeyOnlyIfNeeded(false);
    window.setCollectionBehavior(
        objc2_app_kit::NSWindowCollectionBehavior::CanJoinAllSpaces
            | objc2_app_kit::NSWindowCollectionBehavior::FullScreenAuxiliary
            | objc2_app_kit::NSWindowCollectionBehavior::Transient,
    );
    // Never shown (borderless), but VoiceOver reads it.
    window.setTitle(&ns("Clipboard History"));

    let container = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, W + 2.0 * MARGIN, H + 2.0 * MARGIN));
    window.setContentView(Some(&container));
    let glass = ui::Glass::new(mtm, rect(MARGIN, MARGIN, W, H), RADIUS, ui::Backdrop::Desktop, ui::Tone::System);
    container.addSubview(&glass.view);
    // Liquid Glass draws its own shadow; a window shadow would outline the whole window.
    window.setHasShadow(!glass.is_liquid());
    let root: Retained<FlippedView> = new_view(mtm, rect(0.0, 0.0, W, H));
    root.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    glass.content.addSubview(&root);

    let controller = {
        let this = Controller::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        let c: Retained<Controller> = unsafe { msg_send![super(this), init] };
        c
    };
    window.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    let target: &AnyObject = &controller;

    // Header.
    let title = ui::label(mtm, "Clipboard", 14.0, Weight::Semibold, &ui::text());
    title.setFrame(rect(M + 4.0, 18.0, 80.0, 18.0));
    root.addSubview(&title);
    let count = ui::label(mtm, "", 12.0, Weight::Regular, &ui::text_secondary());
    count.setFrame(rect(M + 4.0 + title.fittingSize().width + 8.0, 19.5, 160.0, 16.0));
    root.addSubview(&count);
    let capture_tip = app::with(|a| a.capture_hotkey());
    let capture_btn = icon_button(
        mtm,
        "crop",
        target,
        sel!(captureClicked:),
        "Capture Region",
        &format!("Capture region ({capture_tip})"),
    );
    capture_btn.setFrame(rect(W - M - 58.0, 12.0, 28.0, 28.0));
    root.addSubview(&capture_btn);
    let clear_btn =
        icon_button(mtm, "trash", target, sel!(clearClicked:), "Clear History", "Clear everything except pinned");
    clear_btn.setFrame(rect(W - M - 28.0, 12.0, 28.0, 28.0));
    root.addSubview(&clear_btn);

    // Search.
    let search = NSSearchField::initWithFrame(NSSearchField::alloc(mtm), rect(M, 50.0, W - 2.0 * M, 28.0));
    search.setControlSize(NSControlSize::Large);
    search.setFont(Some(&ui::font(13.0, Weight::Regular)));
    search.setPlaceholderString(Some(&ns("Search")));
    search.setSendsSearchStringImmediately(true);
    search.setAccessibilityLabel(Some(&ns("Search clipboard history")));
    // SAFETY: the controller outlives the field (both owned by the panel).
    unsafe {
        search.setTarget(Some(target));
        search.setAction(Some(sel!(searchChanged:)));
    }
    let sh = search.intrinsicContentSize().height;
    let sh = if sh > 10.0 { sh } else { 28.0 };
    search.setFrame(rect(M, 50.0, W - 2.0 * M, sh));
    root.addSubview(&search);

    // Filter.
    let labels: Vec<Retained<NSString>> = Filter::ALL.iter().map(|f| ns(f.label())).collect();
    // SAFETY: the controller outlives the control (both owned by the panel).
    let filters = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&labels),
            NSSegmentSwitchTracking::SelectOne,
            Some(target),
            Some(sel!(filterChanged:)),
            mtm,
        )
    };
    filters.setSegmentDistribution(NSSegmentDistribution::FillEqually);
    filters.setSelectedSegment(0);
    filters.setRefusesFirstResponder(true);
    filters.setAccessibilityLabel(Some(&ns("Show")));
    let fy = 50.0 + sh + 10.0;
    let fh = filters.intrinsicContentSize().height.max(20.0);
    filters.setFrame(rect(M, fy, W - 2.0 * M, fh));
    root.addSubview(&filters);

    // List.
    let list_top = fy + fh + 8.0;
    let list_h = H - list_top - FOOTER_H;
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), rect(0.0, list_top, W, list_h));
    scroll.setDrawsBackground(false);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setScrollerStyle(objc2_app_kit::NSScrollerStyle::Overlay);
    scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);
    let rows_view: Retained<RowsView> = new_view(mtm, rect(0.0, 0.0, W, list_h));
    rows_view.setAccessibilityElement(true);
    // SAFETY: reading immutable AppKit constants.
    rows_view.setAccessibilityRole(Some(unsafe { NSAccessibilityListRole }));
    rows_view.setAccessibilityLabel(Some(&ns("Clipboard history")));
    track(&rows_view);
    scroll.setDocumentView(Some(&rows_view));
    scroll.contentView().setDrawsBackground(false);
    root.addSubview(&scroll);

    // Footer.
    let footer: Retained<FooterView> = new_view(mtm, rect(0.0, H - FOOTER_H, W, FOOTER_H));
    footer.setAccessibilityElement(true);
    // SAFETY: reading immutable AppKit constants.
    footer.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
    footer.setAccessibilityLabel(Some(&ns(
        "Return to paste, Shift-Return to paste plain text, Command-P to pin, Delete to remove",
    )));
    root.addSubview(&footer);

    let monitor = install_key_monitor();
    Rc::new(Panel {
        window,
        search,
        filters,
        count,
        clear_btn,
        scroll,
        rows_view,
        state: RefCell::new(State {
            visible: false,
            filter: Filter::All,
            query: String::new(),
            rows: Vec::new(),
            selected: 0,
            hover: None,
            hover_btn: None,
            target: None,
            clear_armed: 0,
            text_heights: HashMap::new(),
            ax: None,
        }),
        built_for,
        _glass: glass,
        controller,
        monitor,
    })
}

fn track(view: &NSView) {
    let opts = NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    // SAFETY: the owner is the view the area is added to.
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), view.bounds(), opts, Some(view), None)
    };
    view.addTrackingArea(&area);
}

fn icon_button(
    mtm: MainThreadMarker,
    name: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    label: &str,
    tip: &str,
) -> Retained<NSButton> {
    let img = ui::sf(name, 14.0, Weight::Regular).unwrap_or_default();
    // SAFETY: the target (controller) outlives the button (both owned by the panel).
    let b = unsafe { NSButton::buttonWithImage_target_action(&img, Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setContentTintColor(Some(&ui::text_secondary()));
    b.setRefusesFirstResponder(true);
    b.setToolTip(Some(&ns(tip)));
    b.setAccessibilityLabel(Some(&ns(label)));
    b
}

fn install_key_monitor() -> Option<Retained<AnyObject>> {
    let block = RcBlock::new(|ev: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event.
        let e = unsafe { ev.as_ref() };
        if with(|p| p.handle_key(e)).unwrap_or(false) { std::ptr::null_mut() } else { ev.as_ptr() }
    });
    // SAFETY: the handler returns the event or null, as documented.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) }
}

// ---- show / hide ---------------------------------------------------------------------------

/// The panel, made again when the accessibility display settings changed since it was built.
fn ensure(mtm: MainThreadMarker) {
    if with(|p| p.built_for != ui::a11y()).unwrap_or(true) {
        PANEL.set(None);
        PANEL.set(Some(build(mtm)));
    }
}

pub fn toggle(target: Option<Target>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if with(|p| p.state.borrow().visible).unwrap_or(false) {
        hide();
        return;
    }
    ensure(mtm);
    with(|p| p.show(mtm, target));
}

pub fn hide() {
    with(|p| {
        let was = std::mem::replace(&mut p.state.borrow_mut().visible, false);
        if was {
            tracing::info!("history hidden");
            p.window.orderOut(None);
            let mut s = p.state.borrow_mut();
            s.rows.clear();
            s.ax = None;
        }
    });
}

/// History changed: relayout if visible.
pub fn refresh() {
    with(|p| {
        if p.state.borrow().visible {
            p.relayout(true);
        }
    });
}

pub fn refresh_thumbnails() {
    refresh();
}

/// Show the panel at `origin` without animation, with `query` typed, row `selected` selected
/// and the mouse over row `hover`, for the snapshot tool.
#[cfg(feature = "snapshot")]
pub fn snapshot(origin: CGPoint, query: &str, filter: Filter, selected: usize, hover: Option<usize>) -> Option<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new()?;
    hide();
    PANEL.set(None);
    ensure(mtm);
    with(|p| {
        p.reset(None);
        p.search.setStringValue(&ns(query));
        p.state.borrow_mut().query = query.to_string();
        p.filters.setSelectedSegment(Filter::ALL.iter().position(|f| *f == filter).unwrap_or(0) as isize);
        p.state.borrow_mut().filter = filter;
        p.relayout(false);
        {
            let mut s = p.state.borrow_mut();
            s.selected = selected.min(s.rows.len().saturating_sub(1));
            s.hover = hover;
            s.hover_btn = None;
        }
        p.window.setFrame_display(frame_at(origin), true);
        p.window.setAlphaValue(1.0);
        p.window.makeKeyAndOrderFront(None);
        p.window.makeFirstResponder(Some(&p.search));
        p.rows_view.setNeedsDisplay(true);
        Retained::into_super(Retained::into_super(p.window.clone()))
    })
}

impl Panel {
    fn reset(&self, target: Option<Target>) {
        {
            let mut s = self.state.borrow_mut();
            s.visible = true;
            s.filter = Filter::All;
            s.query.clear();
            s.selected = 0;
            s.hover = None;
            s.target = target;
            s.clear_armed = 0;
        }
        self.search.setStringValue(&ns(""));
        self.filters.setSelectedSegment(0);
        self.disarm_clear();
        self.relayout(false);
        self.scroll.contentView().scrollToPoint(CGPoint { x: 0.0, y: 0.0 });
        self.scroll.reflectScrolledClipView(&self.scroll.contentView());
    }

    fn show(&self, mtm: MainThreadMarker, target: Option<Target>) {
        self.reset(target);
        let origin = placement(mtm, target);
        tracing::info!("history shown (target {:?})", target.map(|t| t.pid));
        let end = frame_at(origin);
        // Reduce Motion: fade only.
        let slide = !ui::a11y().reduce_motion;
        let start = if slide { frame_at(CGPoint { x: origin.x, y: origin.y - 12.0 }) } else { end };
        self.window.setFrame_display(start, false);
        self.window.setAlphaValue(0.0);
        self.window.makeKeyAndOrderFront(None);
        self.window.makeFirstResponder(Some(&self.search));
        self.window.invalidateShadow();
        let w1 = self.window.clone();
        animate(0.14, move |_| w1.animator().setAlphaValue(1.0));
        if slide {
            let w2 = self.window.clone();
            animate(0.24, move |_| w2.animator().setFrame_display(end, true));
        }
    }

    fn list_h(&self) -> f64 {
        self.scroll.frame().size.height
    }

    /// Rebuild the visible rows. `keep`: keep the selected item selected (history changed).
    fn relayout(&self, keep: bool) {
        let clip = app::with(|a| a.clip());
        let mut s = self.state.borrow_mut();
        let selected_id = keep.then(|| s.rows.get(s.selected).map(|r| r.id.clone())).flatten();
        let (filter, query) = (s.filter, s.query.clone());
        let mut rows = Vec::new();
        let mut y = 4.0;
        let total = clip.with_history(|h| {
            for i in h.filtered(filter, &query) {
                let item = &h.items()[i];
                let (content_h, thumb) = content_height(&clip, item, &mut s.text_heights);
                let row_h = 10.0 + content_h + 8.0 + 18.0 + 9.0;
                rows.push(Row { id: item.id.clone(), frame: rect(ROW_X, y, ROW_W, row_h), content_h, thumb });
                y += row_h + ROW_GAP;
            }
            h.len()
        });
        y += 6.0;
        let selected = selected_id.and_then(|id| rows.iter().position(|r| r.id == id)).unwrap_or(0);
        s.selected = selected.min(rows.len().saturating_sub(1));
        s.rows = rows;
        s.hover = None;
        s.ax = None;
        drop(s);
        self.rows_view.setFrameSize(CGSize { width: W, height: y.max(self.list_h()) });
        self.rows_view.setNeedsDisplay(true);
        if self.state.borrow().clear_armed == 0 {
            self.count.setStringValue(&ns(&match total {
                0 => String::new(),
                1 => "1 item".into(),
                n => format!("{n} items"),
            }));
        }
    }

    fn query_changed(&self) {
        let q = self.search.stringValue().to_string();
        {
            let mut s = self.state.borrow_mut();
            if s.query == q {
                return;
            }
            s.query = q;
            s.selected = 0;
        }
        self.relayout(false);
        self.scroll_to_selected();
    }

    fn set_filter(&self, f: Filter) {
        {
            let mut s = self.state.borrow_mut();
            s.filter = f;
            s.selected = 0;
        }
        let i = Filter::ALL.iter().position(|x| *x == f).unwrap_or(0);
        self.filters.setSelectedSegment(i as isize);
        self.relayout(false);
        self.scroll_to_selected();
    }

    fn move_selection(&self, delta: isize) {
        let id = {
            let mut s = self.state.borrow_mut();
            if s.rows.is_empty() {
                return;
            }
            let max = s.rows.len() as isize - 1;
            s.selected = (s.selected as isize + delta).clamp(0, max) as usize;
            s.rows[s.selected].id.clone()
        };
        self.selection_changed();
        self.scroll_to_selected();
        // The keyboard stays in the search field, so VoiceOver hears which row is selected.
        if NSWorkspace::sharedWorkspace().isVoiceOverEnabled() {
            let clip = app::with(|a| a.clip());
            if let Some(label) = clip.with_history(|h| h.get(&id).map(|item| ax_label(item, now_local()))) {
                ui::announce(&label);
            }
        }
    }

    fn selection_changed(&self) {
        self.rows_view.setNeedsDisplay(true);
        let s = self.state.borrow();
        if let Some(ax) = &s.ax {
            for (i, item) in ax.iter().enumerate() {
                item.setAccessibilitySelected(i == s.selected);
            }
        }
    }

    fn scroll_to_selected(&self) {
        let frame = {
            let s = self.state.borrow();
            s.rows.get(s.selected).map(|r| r.frame)
        };
        if let Some(f) = frame {
            let r = rect(f.origin.x, f.origin.y - 4.0, f.size.width, f.size.height + 8.0);
            self.rows_view.scrollRectToVisible(r);
        } else {
            self.scroll.contentView().scrollToPoint(CGPoint { x: 0.0, y: 0.0 });
        }
    }

    fn id_at(&self, index: usize) -> Option<String> {
        self.state.borrow().rows.get(index).map(|r| r.id.clone())
    }

    fn paste_index(&self, index: usize, plain: bool) {
        if let Some(id) = self.id_at(index) {
            self.paste_id(&id, plain);
        }
    }

    fn paste_id(&self, id: &str, plain: bool) {
        let target = self.state.borrow().target;
        hide();
        app::with(|a| a.clip().paste(id, plain, target));
    }

    fn remove_at(&self, index: usize) {
        if let Some(id) = self.id_at(index) {
            app::with(|a| a.clip().remove(&id));
        }
    }

    fn toggle_pin_at(&self, index: usize) {
        if let Some(id) = self.id_at(index) {
            self.toggle_pin_id(&id);
        }
    }

    fn toggle_pin_id(&self, id: &str) {
        app::with(|a| a.clip().toggle_pin(id));
        if self.state.borrow().filter == Filter::Pinned {
            self.relayout(true);
        }
    }

    /// Keys typed while the panel is key. `true` = handled (swallowed).
    fn handle_key(&self, e: &NSEvent) -> bool {
        let is_ours = e.window(self.window.mtm()).is_some_and(|w| std::ptr::eq(&*w, &**self.window as &NSWindow));
        if !is_ours || !self.state.borrow().visible {
            return false;
        }
        let flags = e.modifierFlags();
        let cmd = flags.contains(NSEventModifierFlags::Command);
        let shift = flags.contains(NSEventModifierFlags::Shift);
        let search_empty = self.search.stringValue().length() == 0;
        let selected = self.state.borrow().selected;
        match e.keyCode() {
            125 => self.move_selection(1),
            126 => self.move_selection(-1),
            121 => self.move_selection(5),
            116 => self.move_selection(-5),
            36 | 76 => self.paste_index(selected, shift),
            53 => {
                if search_empty {
                    hide();
                } else {
                    self.search.setStringValue(&ns(""));
                    self.query_changed();
                }
            }
            48 => {
                let f = self.state.borrow().filter;
                self.set_filter(if shift { f.prev() } else { f.next() });
            }
            51 if cmd || search_empty => self.remove_at(selected),
            117 if cmd || search_empty => self.remove_at(selected),
            35 if cmd => self.toggle_pin_at(selected),
            code if cmd && digit(code).is_some() => {
                if let Some(n) = digit(code) {
                    self.paste_index(n - 1, false);
                }
            }
            _ => return false,
        }
        true
    }

    fn clear_clicked(&self) {
        let armed = self.state.borrow().clear_armed;
        if armed != 0 {
            self.disarm_clear();
            app::with(|a| a.clip().clear_unpinned());
            return;
        }
        let token = now_local().timestamp_nanos_opt().unwrap_or(1) as u64 | 1;
        self.state.borrow_mut().clear_armed = token;
        self.clear_btn.setContentTintColor(Some(&ui::destructive()));
        self.count.setStringValue(&ns("Click again to clear"));
        self.count.setTextColor(Some(&ui::destructive()));
        ui::announce("Click again to clear the history");
        after_main(Duration::from_secs(3), move || {
            with(|p| {
                if p.state.borrow().clear_armed == token {
                    p.disarm_clear();
                    p.relayout(true);
                }
            });
        });
    }

    fn disarm_clear(&self) {
        self.state.borrow_mut().clear_armed = 0;
        self.clear_btn.setContentTintColor(Some(&ui::text_secondary()));
        self.count.setTextColor(Some(&ui::text_secondary()));
    }

    // ---- mouse -----------------------------------------------------------------------------

    fn hover_at(&self, p: Option<CGPoint>) {
        let (hover, btn) = {
            let s = self.state.borrow();
            match p.and_then(|p| s.rows.iter().position(|r| ui::contains(r.frame, p)).map(|i| (i, p))) {
                Some((i, p)) => (Some(i), s.rows[i].button_at(p)),
                None => (None, None),
            }
        };
        let mut s = self.state.borrow_mut();
        if s.hover != hover || s.hover_btn != btn {
            s.hover = hover;
            s.hover_btn = btn;
            drop(s);
            self.rows_view.setNeedsDisplay(true);
        }
    }

    fn click_rows(&self, p: CGPoint) {
        let hit = {
            let s = self.state.borrow();
            s.rows.iter().position(|r| ui::contains(r.frame, p)).map(|i| (i, s.rows[i].button_at(p)))
        };
        match hit {
            Some((i, Some(Btn::Pin))) => self.toggle_pin_at(i),
            Some((i, Some(Btn::Delete))) => self.remove_at(i),
            Some((i, None)) => self.paste_index(i, false),
            None => {}
        }
    }

    /// The right-click menu of the row at `p` (which becomes the selected row).
    fn context_menu(&self, p: CGPoint) -> Option<Retained<NSMenu>> {
        let mtm = self.window.mtm();
        let (i, id) = {
            let s = self.state.borrow();
            let i = s.rows.iter().position(|r| ui::contains(r.frame, p))?;
            (i, s.rows[i].id.clone())
        };
        let pinned = app::with(|a| a.clip().with_history(|h| h.get(&id).map(|it| it.pinned)))?;
        self.state.borrow_mut().selected = i;
        self.selection_changed();

        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns(""));
        let target: &AnyObject = &self.controller;
        let entries: [Option<(&str, objc2::runtime::Sel, &str, NSEventModifierFlags)>; 6] = [
            Some(("Paste", sel!(menuPaste:), "\r", NSEventModifierFlags::empty())),
            Some(("Paste as Plain Text", sel!(menuPastePlain:), "\r", NSEventModifierFlags::Shift)),
            None,
            Some((if pinned { "Unpin" } else { "Pin" }, sel!(menuPin:), "p", NSEventModifierFlags::Command)),
            None,
            Some(("Remove", sel!(menuRemove:), "\u{8}", NSEventModifierFlags::empty())),
        ];
        for entry in entries {
            let Some((title, action, key, mods)) = entry else {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            };
            // SAFETY: the controller outlives the menu (the panel owns it).
            let item = unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &ns(title), Some(action), &ns(key));
                item.setTarget(Some(target));
                item
            };
            item.setKeyEquivalentModifierMask(mods);
            item.setTag(i as isize);
            menu.addItem(&item);
        }
        Some(menu)
    }

    // ---- accessibility ---------------------------------------------------------------------

    /// One VoiceOver element per row: pressing it pastes; Paste as Plain Text, Pin and Remove
    /// are actions.
    fn ax_children(&self, view: &RowsView) -> Option<Retained<NSArray>> {
        let mtm = self.window.mtm();
        let mut s = self.state.borrow_mut();
        if s.ax.is_none() {
            let clip = app::with(|a| a.clip());
            let now = now_local();
            let st = &mut *s;
            let items: Vec<Retained<ui::AxItem>> = clip.with_history(|h| {
                st.rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| {
                        let item = h.get(&row.id)?;
                        let id = row.id.clone();
                        // SAFETY: reading immutable AppKit constants.
                        let role = unsafe { NSAccessibilityButtonRole };
                        let paste = {
                            let id = id.clone();
                            move || {
                                let id = id.clone();
                                on_main(move || {
                                    with(|p| p.paste_id(&id, false));
                                })
                            }
                        };
                        let el = ui::AxItem::new(mtm, view, row.frame, role, &ax_label(item, now), paste);
                        el.setAccessibilitySelected(i == st.selected);
                        let (a, b, c) = (id.clone(), id.clone(), id);
                        el.set_actions(vec![
                            (
                                "Paste as Plain Text",
                                Box::new(move || {
                                    let id = a.clone();
                                    on_main(move || {
                                        with(|p| p.paste_id(&id, true));
                                    })
                                }),
                            ),
                            (
                                if item.pinned { "Unpin" } else { "Pin" },
                                Box::new(move || {
                                    let id = b.clone();
                                    on_main(move || {
                                        with(|p| p.toggle_pin_id(&id));
                                    })
                                }),
                            ),
                            (
                                "Remove",
                                Box::new(move || {
                                    let id = c.clone();
                                    on_main(move || app::with(|a| a.clip().remove(&id)))
                                }),
                            ),
                        ]);
                        Some(el)
                    })
                    .collect()
            });
            st.ax = Some(items);
        }
        let ax = s.ax.as_ref()?;
        let objs: Vec<&AnyObject> = ax.iter().map(|i| -> &AnyObject { i }).collect();
        Some(NSArray::from_slice(&objs))
    }

    // ---- drawing ---------------------------------------------------------------------------

    fn draw_rows(&self, dirty: CGRect) {
        let clip = app::with(|a| a.clip());
        let s = self.state.borrow();
        if s.rows.is_empty() {
            let searching = !s.query.trim().is_empty() || s.filter != Filter::All;
            drop(s);
            draw_empty(searching, self.list_h());
            return;
        }
        let now = now_local();
        let hair = 1.0 / self.window.backingScaleFactor().max(1.0);
        let lit = |i: usize| i == s.selected || s.hover == Some(i);
        clip.with_history(|h| {
            for (i, row) in s.rows.iter().enumerate() {
                let f = row.frame;
                if f.origin.y > dirty.origin.y + dirty.size.height || f.origin.y + f.size.height + ROW_GAP < dirty.origin.y {
                    continue;
                }
                // A hairline between two rows that are neither selected nor under the mouse.
                if i + 1 < s.rows.len() && !lit(i) && !lit(i + 1) {
                    ui::separator().setFill();
                    let y = f.origin.y + f.size.height + ROW_GAP / 2.0 - hair / 2.0;
                    NSBezierPath::fillRect(rect(INNER_X, y, INNER_W, hair));
                }
                let Some(item) = h.get(&row.id) else { continue };
                let hover_btn = if s.hover == Some(i) { Some(s.hover_btn) } else { None };
                draw_row(&clip, item, row, i == s.selected, hover_btn, now);
            }
        });
    }
}

/// The window's frame for the glass at `origin` (bottom-left, AppKit coordinates).
fn frame_at(origin: CGPoint) -> CGRect {
    rect(origin.x - MARGIN, origin.y - MARGIN, W + 2.0 * MARGIN, H + 2.0 * MARGIN)
}

fn digit(code: u16) -> Option<usize> {
    [18, 19, 20, 21, 23, 22, 26, 28, 25].iter().position(|&c| c == code).map(|i| i + 1)
}

/// What VoiceOver says for a row.
fn ax_label(item: &ClipItem, now: Timestamp) -> String {
    let what = match item.kind {
        ClipKind::Image => "Image".to_string(),
        ClipKind::Files => item.files_title(),
        _ => item.preview(),
    };
    let pinned = if item.pinned { ", pinned" } else { "" };
    format!("{what}{pinned}, {}", item.meta(now))
}

/// Height of a row's content and, for thumbnails, the drawn image size.
fn content_height(clip: &super::Clip, item: &ClipItem, cache: &mut HashMap<String, f64>) -> (f64, Option<CGSize>) {
    if item.has_thumbnail() {
        let size = match item.kind {
            ClipKind::Image if item.image_width > 0 => {
                Some(CGSize { width: item.image_width as f64 / 2.0, height: item.image_height as f64 / 2.0 })
            }
            _ => clip.thumbnail(item).map(|i| i.size()),
        };
        let fitted = size.map(|s| fit(s, THUMB_BOX)).unwrap_or(CGSize { width: THUMB_BOX.0, height: THUMB_BOX.1 });
        return (fitted.height.max(24.0), Some(fitted));
    }
    match item.kind {
        ClipKind::Files => (36.0, None),
        _ => {
            let h = *cache.entry(item.id.clone()).or_insert_with(|| {
                let width = if item.swatch().is_some() { INNER_W - 27.0 } else { INNER_W };
                let measured = measure(&item.preview(), width, &ui::font(13.0, Weight::Regular));
                let lines = (measured / LINE_H).ceil().clamp(1.0, 3.0);
                lines * LINE_H
            });
            (h, None)
        }
    }
}

fn fit(s: CGSize, (bw, bh): (f64, f64)) -> CGSize {
    if s.width <= 0.0 || s.height <= 0.0 {
        return CGSize { width: bw, height: bh };
    }
    let k = (bw / s.width).min(bh / s.height).min(1.0);
    CGSize { width: (s.width * k).round(), height: (s.height * k).round() }
}

/// The colours of a row's content: the usual ones, or white on the selection.
struct Ink {
    text: Retained<NSColor>,
    secondary: Retained<NSColor>,
    accent: Retained<NSColor>,
    link: Retained<NSColor>,
    /// Placeholders and file tiles.
    well: Retained<NSColor>,
    /// The row buttons under the mouse.
    press: Retained<NSColor>,
    outline: Retained<NSColor>,
}

impl Ink {
    fn new(selected: bool) -> Ink {
        if selected {
            let on = ui::on_selection();
            Ink {
                secondary: on.colorWithAlphaComponent(0.8),
                accent: on.clone(),
                link: on.clone(),
                well: on.colorWithAlphaComponent(0.18),
                press: on.colorWithAlphaComponent(0.22),
                outline: on.colorWithAlphaComponent(0.5),
                text: on,
            }
        } else {
            Ink {
                text: ui::text(),
                secondary: ui::text_secondary(),
                accent: ui::accent(),
                link: ui::link(),
                well: ui::fill_strong(),
                press: ui::fill_strong(),
                outline: ui::separator(),
            }
        }
    }
}

fn draw_row(clip: &super::Clip, item: &ClipItem, row: &Row, selected: bool, hover: Option<Option<Btn>>, now: Timestamp) {
    let f = row.frame;
    if selected {
        fill(f, ROW_RADIUS, &ui::selection());
    } else if hover.is_some() {
        fill(f, ROW_RADIUS, &ui::fill());
    }
    let ink = Ink::new(selected);
    let top = f.origin.y + 10.0;
    let x = INNER_X;
    match item.kind {
        _ if item.has_thumbnail() => {
            let size = row.thumb.unwrap_or(CGSize { width: THUMB_BOX.0, height: THUMB_BOX.1 });
            let r = rect(x, top, size.width, size.height);
            objc2_app_kit::NSGraphicsContext::saveGraphicsState_class();
            ui::rounded(r, 6.0).addClip();
            ink.well.setFill();
            NSBezierPath::fillRect(r);
            if let Some(img) = clip.thumbnail(item) {
                draw_image(&img, r);
            }
            objc2_app_kit::NSGraphicsContext::restoreGraphicsState_class();
            if let Some(badge) = item.badge() {
                let font = ui::font(10.0, Weight::Bold);
                let bw = text_width(badge, &font) + 10.0;
                let br = rect(x + 6.0, top + 6.0, bw, 16.0);
                fill(br, 4.0, &NSColor::colorWithWhite_alpha(0.0, 0.75));
                draw_line(badge, rect(br.origin.x + 5.0, br.origin.y + 2.0, bw - 10.0, 13.0), &font, &NSColor::whiteColor());
            }
        }
        ClipKind::Files => {
            let tile = rect(x, top, 36.0, 36.0);
            fill(tile, 8.0, &ink.well);
            let folder = item.files.as_ref().is_some_and(|f| f.len() == 1 && std::path::Path::new(&f[0]).is_dir());
            draw_symbol(if folder { "folder" } else { "doc" }, 16.0, &ink.accent, tile);
            let tx = x + 46.0;
            draw_line(&item.files_title(), rect(tx, top + 1.0, INNER_W - 46.0, 17.0), &ui::font(13.0, Weight::Regular), &ink.text);
            draw_line(&item.files_subtitle(), rect(tx, top + 20.0, INNER_W - 46.0, 15.0), &ui::font(11.5, Weight::Regular), &ink.secondary);
        }
        _ => {
            let mut tx = x;
            if let Some([r, g, b]) = item.swatch() {
                let sw = rect(x, top + 0.5, 18.0, 18.0);
                let c = NSColor::colorWithSRGBRed_green_blue_alpha(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0);
                fill(sw, 5.0, &c);
                stroke(sw, 5.0, &ink.outline);
                tx += 27.0;
            }
            let color = if item.is_link() { &ink.link } else { &ink.text };
            draw_wrapped(&item.preview(), rect(tx, top, INNER_W - (tx - x), row.content_h), &ui::font(13.0, Weight::Regular), color);
        }
    }
    // Meta row.
    let my = top + row.content_h + 8.0;
    let mut mx = x;
    if let Some(icon) = item.source_exe.as_deref().and_then(|e| clip.app_icon(e)) {
        draw_image(&icon, rect(x, my + 2.0, 14.0, 14.0));
        mx += 21.0;
    }
    let right = INNER_X + INNER_W;
    let meta_w = right - mx - 56.0;
    draw_line(&item.meta(now), rect(mx, my + 1.0, meta_w, 16.0), &ui::font(11.5, Weight::Regular), &ink.secondary);
    match hover {
        Some(btn) => {
            for (b, r, name) in [
                (Btn::Pin, row.pin_btn(), if item.pinned { "pin.slash" } else { "pin" }),
                (Btn::Delete, row.del_btn(), "trash"),
            ] {
                if btn == Some(b) {
                    fill(r, 13.0, &ink.press);
                }
                draw_symbol(name, 12.0, &ink.secondary, r);
            }
        }
        None if item.pinned => {
            draw_symbol("pin.fill", 11.0, &ink.accent, rect(right - 18.0, my, 18.0, 18.0));
        }
        None => {}
    }
}

/// No rows: a large symbol, a title and a hint, centred like AppKit's "content unavailable".
fn draw_empty(searching: bool, list_h: f64) {
    let cy = list_h / 2.0 - 46.0;
    draw_symbol(if searching { "magnifyingglass" } else { "list.clipboard" }, 30.0, &ui::text_secondary(), rect(0.0, cy, W, 40.0));
    let (title, sub) = if searching {
        ("No Results", "Try a different search or filter.")
    } else {
        ("No Clipboard History", "Copy something and it will show up here.")
    };
    let tf = ui::font(15.0, Weight::Semibold);
    let sf = ui::font(12.0, Weight::Regular);
    let tw = text_width(title, &tf);
    let sw = text_width(sub, &sf);
    draw_line(title, rect((W - tw) / 2.0, cy + 52.0, tw + 2.0, 20.0), &tf, &ui::text());
    draw_line(sub, rect((W - sw) / 2.0, cy + 75.0, sw + 2.0, 16.0), &sf, &ui::text_secondary());
}

/// The keyboard hints, written like menu shortcuts.
fn draw_footer(scale: f64) {
    let hair = 1.0 / scale.max(1.0);
    ui::separator().setFill();
    NSBezierPath::fillRect(rect(0.0, 0.0, W, hair));
    let key_font = ui::font(11.5, Weight::Semibold);
    let hint_font = ui::font(11.5, Weight::Regular);
    let mut x = M + 2.0;
    for (keys, hint) in [("↩", "Paste"), ("⇧↩", "Plain Text"), ("⌘P", "Pin"), ("⌫", "Remove")] {
        let kw = text_width(keys, &key_font);
        draw_line(keys, rect(x, 9.5, kw + 2.0, 16.0), &key_font, &ui::text_secondary());
        x += kw + 4.0;
        let hw = text_width(hint, &hint_font);
        draw_line(hint, rect(x, 9.5, hw + 2.0, 16.0), &hint_font, &ui::text_secondary());
        x += hw + 16.0;
    }
}

// ---- placement -----------------------------------------------------------------------------

/// Bottom-left AppKit origin for the panel, near the caret of the target app or the mouse.
fn placement(mtm: MainThreadMarker, target: Option<Target>) -> CGPoint {
    let screens = NSScreen::screens(mtm);
    let primary_h = screens.firstObject().map(|s| s.frame().size.height).unwrap_or(1080.0);
    let mouse = NSEvent::mouseLocation();
    let caret = target.and_then(|t| caret_rect(t.pid));
    // y-down global coordinates (AX already uses them).
    let (anchor, probe) = match caret {
        Some(c) => (
            Anchor::Caret { x: c.origin.x, top: c.origin.y, bottom: c.origin.y + c.size.height },
            CGPoint { x: c.origin.x, y: primary_h - c.origin.y },
        ),
        None => (Anchor::Mouse { x: mouse.x, y: primary_h - mouse.y }, mouse),
    };
    let screen = screens
        .iter()
        .find(|s| ui::contains(s.frame(), probe))
        .or_else(|| NSScreen::mainScreen(mtm))
        .expect("a screen");
    let vf = screen.visibleFrame();
    let work = GRect { x: vf.origin.x, y: primary_h - (vf.origin.y + vf.size.height), w: vf.size.width, h: vf.size.height };
    let p = place::history_window(anchor, GSize { w: W, h: H }, work);
    CGPoint { x: p.x, y: primary_h - p.y - H }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementCopyAttributeValue(el: *const c_void, attr: *const c_void, value: *mut *const c_void) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        el: *const c_void,
        attr: *const c_void,
        param: *const c_void,
        result: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(el: *const c_void, seconds: f32) -> i32;
    fn AXValueGetValue(value: *const c_void, kind: u32, out: *mut c_void) -> bool;
    fn CFRelease(cf: *const c_void);
}

const AX_VALUE_CGRECT: u32 = 3;

/// The text caret of the focused element of app `pid`, in y-down global coordinates
/// (needs Accessibility; answers within 100 ms or not at all).
fn caret_rect(pid: i32) -> Option<CGRect> {
    if !crate::perms::status().post_events {
        return None;
    }
    let s = |v: &str| -> CFRetained<CFString> { CFString::from_str(v) };
    let (focused_attr, range_attr, bounds_attr) = (s("AXFocusedUIElement"), s("AXSelectedTextRange"), s("AXBoundsForRange"));
    let ptr = |c: &CFString| c as *const CFString as *const c_void;
    // SAFETY: AX calls with valid CF objects; every returned +1 object is released below.
    unsafe {
        let app_el = AXUIElementCreateApplication(pid);
        if app_el.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(app_el, 0.1);
        let mut focused = std::ptr::null();
        let ok = AXUIElementCopyAttributeValue(app_el, ptr(&focused_attr), &mut focused) == 0 && !focused.is_null();
        CFRelease(app_el);
        if !ok {
            return None;
        }
        let mut range = std::ptr::null();
        let ok = AXUIElementCopyAttributeValue(focused, ptr(&range_attr), &mut range) == 0 && !range.is_null();
        if !ok {
            CFRelease(focused);
            return None;
        }
        let mut bounds = std::ptr::null();
        let ok = AXUIElementCopyParameterizedAttributeValue(focused, ptr(&bounds_attr), range, &mut bounds) == 0
            && !bounds.is_null();
        CFRelease(range);
        CFRelease(focused);
        if !ok {
            return None;
        }
        let mut r = CGRect::default();
        let got = AXValueGetValue(bounds, AX_VALUE_CGRECT, (&mut r as *mut CGRect).cast());
        CFRelease(bounds);
        (got && r.size.height > 0.0 && r.size.height < 400.0).then_some(r)
    }
}

// ---- drawing helpers -----------------------------------------------------------------------

fn fill(r: CGRect, radius: f64, color: &NSColor) {
    color.setFill();
    ui::rounded(r, radius).fill();
}

fn stroke(r: CGRect, radius: f64, color: &NSColor) {
    color.setStroke();
    let inset = rect(r.origin.x + 0.5, r.origin.y + 0.5, r.size.width - 1.0, r.size.height - 1.0);
    let p = ui::rounded(inset, radius - 0.5);
    p.setLineWidth(1.0);
    p.stroke();
}

fn attrs(font: &NSFont, color: &NSColor, wrap: bool) -> Retained<NSDictionary<NSString, AnyObject>> {
    let para = NSMutableParagraphStyle::new();
    para.setLineBreakMode(if wrap { NSLineBreakMode::ByWordWrapping } else { NSLineBreakMode::ByTruncatingTail });
    if wrap {
        para.setMinimumLineHeight(LINE_H);
        para.setMaximumLineHeight(LINE_H);
    }
    // SAFETY: reading immutable AppKit attribute-name constants.
    let keys: [&NSString; 3] =
        unsafe { [NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName] };
    let values: [&AnyObject; 3] = [font.as_ref(), color.as_ref(), para.as_ref()];
    NSDictionary::from_slices(&keys, &values)
}

fn text_width(s: &str, font: &NSFont) -> f64 {
    let a = attrs(font, &NSColor::whiteColor(), false);
    // SAFETY: drawing-attribute dictionary built above.
    unsafe { ns(s).sizeWithAttributes(Some(&a)) }.width.ceil()
}

fn measure(s: &str, width: f64, font: &NSFont) -> f64 {
    let a = attrs(font, &NSColor::whiteColor(), true);
    // SAFETY: drawing-attribute dictionary built above.
    let r = unsafe {
        ns(s).boundingRectWithSize_options_attributes_context(
            CGSize { width, height: 10_000.0 },
            NSStringDrawingOptions::UsesLineFragmentOrigin,
            Some(&a),
            None,
        )
    };
    r.size.height.ceil()
}

fn draw_line(s: &str, r: CGRect, font: &NSFont, color: &NSColor) {
    let a = attrs(font, color, false);
    // SAFETY: drawing-attribute dictionary built above; called inside drawRect.
    unsafe {
        ns(s).drawWithRect_options_attributes_context(
            r,
            NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::TruncatesLastVisibleLine,
            Some(&a),
            None,
        )
    };
}

fn draw_wrapped(s: &str, r: CGRect, font: &NSFont, color: &NSColor) {
    let a = attrs(font, color, true);
    // SAFETY: as in draw_line.
    unsafe {
        ns(s).drawWithRect_options_attributes_context(
            r,
            NSStringDrawingOptions::UsesLineFragmentOrigin | NSStringDrawingOptions::TruncatesLastVisibleLine,
            Some(&a),
            None,
        )
    };
}

/// Draw `img` aspect-fit into `r` (flipped view).
fn draw_image(img: &NSImage, r: CGRect) {
    let s = img.size();
    let k = if s.width > 0.0 && s.height > 0.0 { (r.size.width / s.width).min(r.size.height / s.height) } else { 1.0 };
    let (w, h) = (s.width * k, s.height * k);
    let dst = rect(r.origin.x, r.origin.y + (r.size.height - h) / 2.0, w, h);
    // SAFETY: drawing inside drawRect with no hints.
    unsafe {
        img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            dst,
            CGRect::default(),
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        )
    };
}

/// A symbol in one colour, cached.
fn tinted(name: &str, size: f64, weight: Weight, color: &NSColor) -> Option<Retained<NSImage>> {
    let key = (name.to_string(), (size * 10.0) as u32, color_key(color));
    SYMBOLS.with_borrow_mut(|cache| {
        cache
            .entry(key)
            .or_insert_with(|| {
                let palette = NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[
                    color.copy(),
                ]));
                let cfg = ui::symbol_config(size, weight).configurationByApplyingConfiguration(&palette);
                crate::util::symbol(name)?.imageWithSymbolConfiguration(&cfg)
            })
            .clone()
    })
}

fn color_key(c: &NSColor) -> u32 {
    let Some(rgb) = c.colorUsingColorSpace(&objc2_app_kit::NSColorSpace::sRGBColorSpace()) else { return 0 };
    let b = |v: f64| (v.clamp(0.0, 1.0) * 255.0) as u32;
    b(rgb.alphaComponent()) << 24 | b(rgb.redComponent()) << 16 | b(rgb.greenComponent()) << 8 | b(rgb.blueComponent())
}

fn draw_symbol(name: &str, size: f64, color: &NSColor, r: CGRect) {
    let Some(img) = tinted(name, size, Weight::Regular, color) else { return };
    let s = img.size();
    let dst = rect(r.origin.x + (r.size.width - s.width) / 2.0, r.origin.y + (r.size.height - s.height) / 2.0, s.width, s.height);
    // SAFETY: drawing inside drawRect with no hints.
    unsafe {
        img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            dst,
            CGRect::default(),
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        )
    };
}
