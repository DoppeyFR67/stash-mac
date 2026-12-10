//! The capture toolbar (SPEC §3 "Toolbar"): one hand-drawn view (tools, colours, sizes, undo,
//! record, save, copy, close) on a Liquid Glass capsule. Hover and selection are capsules too,
//! concentric with the bar's ends (bar radius 24 = padding 6 + button radius 18). Copy is AppKit's
//! own glass button, tinted with a see-through accent; before macOS 26 it is drawn.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use dispatch2::MainThreadBound;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAccessibilityRadioButtonRole, NSAccessibilityToolbarRole, NSBezelStyle, NSBezierPath, NSButton, NSCellImagePosition, NSColor, NSCompositingOperation, NSControlBorderShape,
    NSControlSize, NSEvent, NSImage, NSImageSymbolConfiguration, NSResponder, NSStringDrawing, NSTintProminence,
    NSTrackingArea, NSTrackingAreaOptions, NSView, NSViewToolTipOwner,
};
use objc2::AnyThread;
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_foundation::{NSArray, NSCopying, NSObject, NSObjectProtocol, NSString};
use stash_geom::annot::{SizeLevel, Tool};

use super::draw::COLORS;
use crate::ui::{self, Weight};
use crate::util::{argb, ns, rect};

pub const HEIGHT: f64 = 48.0;
const PAD: f64 = 6.0;
const BTN: f64 = 36.0;
/// How much accent the Copy button's glass takes on: blue, with the bar showing through.
const COPY_TINT: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Tool(Tool),
    Color(usize),
    Size(SizeLevel),
    Undo,
    RecordGif,
    RecordVideo,
    Save,
    Copy,
    Close,
    Sep,
}

/// Tool, symbol, name, shortcut.
const TOOLS: [(Tool, &str, &str, &str); 7] = [
    (Tool::Select, "cursorarrow", "Adjust Selection", "V"),
    (Tool::Pen, "pencil.tip", "Pen", "P"),
    (Tool::Highlighter, "highlighter", "Highlighter", "H"),
    (Tool::Arrow, "arrow.up.right", "Arrow", "A"),
    (Tool::Rect, "rectangle", "Rectangle", "R"),
    (Tool::Text, "textformat", "Text", "T"),
    (Tool::Pixelate, "checkerboard.rectangle", "Pixelate", "B"),
];

/// What the toolbar shows as selected.
#[derive(Clone, Copy)]
pub struct Selection {
    pub tool: Tool,
    pub color: usize,
    pub size: SizeLevel,
    pub can_undo: bool,
}

type OnClick = Box<dyn Fn(Item)>;

pub struct Ivars {
    items: RefCell<Vec<(Item, CGRect)>>,
    hover: Cell<Option<usize>>,
    sel: Cell<Selection>,
    on_click: RefCell<Option<OnClick>>,
    /// Copy is a real glass button (macOS 26+), so `draw` leaves its place empty.
    native_copy: bool,
    /// VoiceOver's elements for the drawn items.
    ax: RefCell<Vec<(Item, Retained<ui::AxItem>)>>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashCaptureToolbar"]
    #[ivars = Ivars]
    pub struct ToolbarView;

    impl ToolbarView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            self.draw();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            let p = self.convertPoint_fromView(e.locationInWindow(), None);
            self.set_hover(self.hit(p));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.set_hover(None);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _e: &NSEvent) {}

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            let p = self.convertPoint_fromView(e.locationInWindow(), None);
            if let Some(i) = self.hit(p) {
                let item = self.ivars().items.borrow()[i].0;
                if item == Item::Undo && !self.ivars().sel.get().can_undo {
                    return;
                }
                if let Some(cb) = self.ivars().on_click.borrow().as_ref() {
                    cb(item);
                }
            }
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _e: &NSEvent) {}

        #[unsafe(method(copyPressed:))]
        fn copy_pressed(&self, _sender: Option<&AnyObject>) {
            // After this event: copying closes the overlay, and with it the button that is still
            // inside its click.
            let me = MainThreadBound::new(self.retain(), MainThreadMarker::from(self));
            crate::util::on_main(move || {
                let mtm = MainThreadMarker::new().expect("main queue");
                let me = me.into_inner(mtm);
                if let Some(cb) = me.ivars().on_click.borrow().as_ref() {
                    cb(Item::Copy);
                }
            });
        }
    }

    unsafe impl NSObjectProtocol for ToolbarView {}

    unsafe impl NSViewToolTipOwner for ToolbarView {
        #[unsafe(method_id(view:stringForToolTip:point:userData:))]
        fn tooltip(&self, _view: &NSView, _tag: isize, _p: CGPoint, data: *mut c_void) -> Retained<NSString> {
            let i = data as usize;
            let item = self.ivars().items.borrow().get(i).map(|x| x.0);
            ns(&item.map(tip).unwrap_or_default())
        }
    }
);

fn tip(item: Item) -> String {
    match item {
        Item::Tool(t) => TOOLS.iter().find(|x| x.0 == t).map(|x| format!("{} ({})", x.2, x.3)).unwrap_or_default(),
        Item::Color(i) => COLORS[i].1.into(),
        Item::Size(s) => ["Thin", "Medium", "Thick"][s.index()].into(),
        Item::Undo => "Undo (⌘Z)".into(),
        Item::RecordGif => "Record this area as a GIF (G)".into(),
        Item::RecordVideo => "Record this area as an MP4 video with sound (M)".into(),
        Item::Save => "Save as… (⌘S)".into(),
        Item::Copy => "Copy to clipboard (⌘C)".into(),
        Item::Close => "Close (Esc)".into(),
        Item::Sep => String::new(),
    }
}

/// What VoiceOver calls an item.
fn ax_label(item: Item) -> String {
    match item {
        Item::Tool(t) => TOOLS.iter().find(|x| x.0 == t).map(|x| x.2).unwrap_or("").into(),
        Item::Color(i) => COLORS[i].1.into(),
        Item::Size(s) => format!("{} Line", ["Thin", "Medium", "Thick"][s.index()]),
        Item::Undo => "Undo".into(),
        Item::RecordGif => "Record GIF".into(),
        Item::RecordVideo => "Record Video".into(),
        Item::Save => "Save As…".into(),
        Item::Copy => "Copy".into(),
        Item::Close => "Close".into(),
        Item::Sep => String::new(),
    }
}

impl ToolbarView {
    pub fn new(mtm: MainThreadMarker, on_click: impl Fn(Item) + 'static) -> Retained<Self> {
        let copy = ui::has_liquid_glass().then(|| copy_button(mtm)).flatten();
        let copy_w = match &copy {
            Some(b) => b.frame().size.width.ceil(),
            None => 33.0 + text_width("Copy", 13.0, Weight::Semibold) + 15.0,
        };
        let items = layout(copy_w);
        let w = items.last().map(|(_, r)| r.origin.x + r.size.width).unwrap_or(0.0) + PAD;
        let copy_rect = items.iter().find(|(item, _)| *item == Item::Copy).map(|(_, r)| *r);
        let this = Self::alloc(mtm).set_ivars(Ivars {
            items: RefCell::new(items),
            hover: Cell::new(None),
            sel: Cell::new(Selection { tool: Tool::Select, color: 0, size: SizeLevel::Medium, can_undo: false }),
            on_click: RefCell::new(Some(Box::new(on_click))),
            native_copy: copy.is_some(),
            ax: RefCell::new(Vec::new()),
        });
        // SAFETY: NSView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, w, HEIGHT)] };
        let opts = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is the view the area is added to.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), view.bounds(), opts, Some(&view), None)
        };
        view.addTrackingArea(&area);
        if let (Some(b), Some(r)) = (&copy, copy_rect) {
            let s = b.frame().size;
            b.setFrame(rect(r.origin.x + (r.size.width - s.width) / 2.0, (HEIGHT - s.height) / 2.0, s.width, s.height));
            let target: &AnyObject = &view;
            // SAFETY: the view answers copyPressed: and outlives the button, its subview.
            unsafe {
                b.setTarget(Some(target));
                b.setAction(Some(sel!(copyPressed:)));
            }
            b.setToolTip(Some(&ns(&tip(Item::Copy))));
            view.addSubview(b);
        }
        for (i, (item, r)) in view.ivars().items.borrow().iter().enumerate() {
            if *item != Item::Sep && !(*item == Item::Copy && copy.is_some()) {
                let owner: &objc2::runtime::AnyObject = &view;
                // SAFETY: the owner (the view itself) answers view:stringForToolTip:point:userData:.
                unsafe { view.addToolTipRect_owner_userData(*r, owner, i as *mut c_void) };
            }
        }
        view.make_ax(mtm, copy.as_deref());
        view
    }

    /// One VoiceOver element per drawn item, in order with the Copy button: tools, colours and
    /// sizes are radio buttons, the rest buttons.
    fn make_ax(&self, mtm: MainThreadMarker, copy: Option<&NSButton>) {
        let weak = Weak::from(self);
        let mut ax = Vec::new();
        for (item, r) in self.ivars().items.borrow().iter() {
            if *item == Item::Sep || (*item == Item::Copy && copy.is_some()) {
                continue;
            }
            // SAFETY: reading immutable AppKit constants.
            let role = unsafe {
                match item {
                    Item::Tool(_) | Item::Color(_) | Item::Size(_) => NSAccessibilityRadioButtonRole,
                    _ => NSAccessibilityButtonRole,
                }
            };
            let (w, it) = (weak.clone(), *item);
            let el = ui::AxItem::new(mtm, self, *r, role, &ax_label(*item), move || {
                // After this call, like a click.
                let w = MainThreadBound::new(w.clone(), mtm);
                crate::util::on_main(move || {
                    let mtm = MainThreadMarker::new().expect("main queue");
                    if let Some(me) = w.into_inner(mtm).load()
                        && let Some(cb) = me.ivars().on_click.borrow().as_ref()
                    {
                        cb(it);
                    }
                });
            });
            el.setAccessibilityHelp(Some(&ns(&tip(*item))));
            ax.push((*item, el));
        }
        let mut children: Vec<&AnyObject> = Vec::new();
        for (item, _) in self.ivars().items.borrow().iter() {
            match (item, copy) {
                (Item::Sep, _) => {}
                (Item::Copy, Some(b)) => children.push(b),
                _ => {
                    if let Some((_, el)) = ax.iter().find(|(i, _)| i == item) {
                        children.push(el);
                    }
                }
            }
        }
        // SAFETY: reading an immutable AppKit constant.
        ui::set_ax_children(self, unsafe { NSAccessibilityToolbarRole }, "Capture Tools", &children);
        drop(children);
        *self.ivars().ax.borrow_mut() = ax;
        self.update_ax();
    }

    /// Mark the selected tool, colour and size, and whether Undo can be used.
    fn update_ax(&self) {
        let sel = self.ivars().sel.get();
        for (item, el) in self.ivars().ax.borrow().iter() {
            match *item {
                Item::Tool(t) => el.set_on(t == sel.tool),
                Item::Color(i) => el.set_on(i == sel.color),
                Item::Size(s) => el.set_on(s == sel.size),
                Item::Undo => el.setAccessibilityEnabled(sel.can_undo),
                _ => {}
            }
        }
    }

    pub fn width(&self) -> f64 {
        self.frame().size.width
    }

    pub fn set_selection(&self, sel: Selection) {
        self.ivars().sel.set(sel);
        self.update_ax();
        self.setNeedsDisplay(true);
    }

    fn hit(&self, p: CGPoint) -> Option<usize> {
        self.ivars().items.borrow().iter().position(|(item, r)| *item != Item::Sep && ui::contains(*r, p))
    }

    fn set_hover(&self, h: Option<usize>) {
        if self.ivars().hover.replace(h) != h {
            self.setNeedsDisplay(true);
        }
    }

    fn draw(&self) {
        let sel = self.ivars().sel.get();
        let hover = self.ivars().hover.get();
        for (i, (item, r)) in self.ivars().items.borrow().iter().enumerate() {
            let hovered = hover == Some(i);
            match *item {
                Item::Sep => {
                    argb(0x24FF_FFFF).setFill();
                    NSBezierPath::fillRect(rect(r.origin.x + 6.0, r.origin.y + (r.size.height - 20.0) / 2.0, 1.0, 20.0));
                }
                Item::Tool(t) => {
                    let selected = sel.tool == t;
                    button_bg(*r, selected, hovered);
                    let name = TOOLS.iter().find(|x| x.0 == t).map(|x| x.1).unwrap_or("questionmark");
                    let color = if selected { ui::accent_light() } else { argb(0xE6FF_FFFF) };
                    symbol(name, 17.0, &color, *r, 1.0);
                }
                Item::Color(c) => {
                    let center = CGPoint { x: r.origin.x + r.size.width / 2.0, y: r.origin.y + r.size.height / 2.0 };
                    let dot = circle(center, 8.0);
                    argb(COLORS[c].0).setFill();
                    dot.fill();
                    argb(0x33FF_FFFF).setStroke();
                    dot.setLineWidth(1.0);
                    dot.stroke();
                    if sel.color == c || hovered {
                        let ring = circle(center, 11.5);
                        ring.setLineWidth(2.0);
                        let a = if sel.color == c { 1.0 } else { 0.35 };
                        NSColor::whiteColor().colorWithAlphaComponent(a).setStroke();
                        ring.stroke();
                    }
                }
                Item::Size(s) => {
                    let selected = sel.size == s;
                    button_bg(*r, selected, hovered);
                    let center = CGPoint { x: r.origin.x + r.size.width / 2.0, y: r.origin.y + r.size.height / 2.0 };
                    let color = if selected { ui::accent_light() } else { argb(0xE6FF_FFFF) };
                    color.setFill();
                    circle(center, s.toolbar_dot() / 2.0).fill();
                }
                Item::Undo => {
                    button_bg(*r, false, hovered && sel.can_undo);
                    let alpha = if sel.can_undo { 1.0 } else { 0.35 };
                    symbol("arrow.uturn.backward", 15.0, &argb(0xE6FF_FFFF), *r, alpha);
                }
                Item::RecordGif | Item::RecordVideo => {
                    button_bg(*r, false, hovered);
                    let red = argb(ui::RECORD_RED);
                    let icon = rect(r.origin.x + 11.0, r.origin.y + (r.size.height - 16.0) / 2.0, 16.0, 16.0);
                    if *item == Item::RecordGif {
                        let c = CGPoint { x: icon.origin.x + 8.0, y: icon.origin.y + 8.0 };
                        let ring = circle(c, 6.5);
                        ring.setLineWidth(1.5);
                        red.setStroke();
                        ring.stroke();
                        red.setFill();
                        circle(c, 3.5).fill();
                    } else {
                        symbol("video.fill", 13.0, &red, icon, 1.0);
                    }
                    let label = if *item == Item::RecordGif { "Record GIF" } else { "Record video" };
                    text(label, r.origin.x + 33.0, r, 13.0, Weight::Regular, &argb(0xF2FF_FFFF));
                }
                Item::Save => {
                    button_bg(*r, false, hovered);
                    symbol("square.and.arrow.down", 15.0, &argb(0xE6FF_FFFF), *r, 1.0);
                }
                Item::Close => {
                    button_bg(*r, false, hovered);
                    symbol("xmark", 15.0, &argb(0xE6FF_FFFF), *r, 1.0);
                }
                Item::Copy if self.ivars().native_copy => {}
                Item::Copy => {
                    // Before macOS 26: a see-through accent capsule with a white label.
                    let b = *r;
                    let alpha = if hovered { COPY_TINT + 0.15 } else { COPY_TINT };
                    ui::accent().colorWithAlphaComponent(alpha).setFill();
                    capsule(b).fill();
                    let ink = NSColor::whiteColor();
                    symbol("doc.on.doc", 13.0, &ink, rect(b.origin.x + 11.0, b.origin.y, 18.0, b.size.height), 1.0);
                    text("Copy", b.origin.x + 33.0, &b, 13.0, Weight::Semibold, &ink);
                }
            }
        }
    }
}

/// The Copy button: AppKit's glass button (macOS 26+), as tall as the other buttons, tinted with
/// a see-through accent.
fn copy_button(mtm: MainThreadMarker) -> Option<Retained<NSButton>> {
    let img = crate::util::symbol("doc.on.doc")?;
    // SAFETY: no target or action yet; `ToolbarView::new` sets both.
    let b = unsafe { NSButton::buttonWithTitle_image_target_action(&ns("Copy"), &img, None, None, mtm) };
    b.setBezelStyle(NSBezelStyle::Glass);
    b.setControlSize(NSControlSize::ExtraLarge);
    b.setBorderShape(NSControlBorderShape::Capsule);
    b.setImagePosition(NSCellImagePosition::ImageLeading);
    b.setFont(Some(&ui::font(13.0, Weight::Semibold)));
    b.setBezelColor(Some(&ui::accent().colorWithAlphaComponent(COPY_TINT)));
    b.setTintProminence(NSTintProminence::Primary);
    // Keys stay with the overlay (Esc, ⌘C, the text tool).
    b.setRefusesFirstResponder(true);
    b.sizeToFit();
    Some(b)
}

/// Item rectangles, left to right (y-down, inside the 6 pt padding).
fn layout(copy_w: f64) -> Vec<(Item, CGRect)> {
    let mut x = PAD;
    let mut out = Vec::new();
    let mut push = |item: Item, w: f64| {
        out.push((item, rect(x, PAD, w, BTN)));
        x += w;
    };
    for (t, _, _, _) in TOOLS {
        push(Item::Tool(t), BTN);
    }
    push(Item::Sep, 13.0);
    for i in 0..COLORS.len() {
        push(Item::Color(i), 26.0);
    }
    push(Item::Sep, 13.0);
    for s in SizeLevel::ALL {
        push(Item::Size(s), 30.0);
    }
    push(Item::Sep, 13.0);
    push(Item::Undo, 34.0);
    push(Item::Sep, 13.0);
    push(Item::RecordGif, 33.0 + text_width("Record GIF", 13.0, Weight::Regular) + 11.0);
    push(Item::RecordVideo, 33.0 + text_width("Record video", 13.0, Weight::Regular) + 11.0);
    push(Item::Save, 34.0);
    push(Item::Copy, copy_w);
    push(Item::Close, 34.0);
    out
}

fn button_bg(r: CGRect, selected: bool, hovered: bool) {
    let color = if selected {
        ui::accent_soft()
    } else if hovered {
        argb(ui::HOVER_FILL)
    } else {
        return;
    };
    color.setFill();
    capsule(r).fill();
}

/// A rounded rectangle with fully round ends (a circle for a square).
fn capsule(r: CGRect) -> Retained<NSBezierPath> {
    let radius = r.size.width.min(r.size.height) / 2.0;
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius)
}

fn circle(c: CGPoint, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithOvalInRect(rect(c.x - radius, c.y - radius, radius * 2.0, radius * 2.0))
}

fn attrs(size: f64, weight: Weight, color: &NSColor) -> Retained<objc2_foundation::NSDictionary<NSString, objc2::runtime::AnyObject>> {
    let f = ui::font(size, weight);
    // SAFETY: reading immutable AppKit attribute-name constants.
    let keys = unsafe { [objc2_app_kit::NSFontAttributeName, objc2_app_kit::NSForegroundColorAttributeName] };
    objc2_foundation::NSDictionary::from_slices(&keys, &[f.as_ref() as &objc2::runtime::AnyObject, color.as_ref()])
}

fn text_width(s: &str, size: f64, weight: Weight) -> f64 {
    let a = attrs(size, weight, &NSColor::whiteColor());
    // SAFETY: valid attribute dictionary.
    unsafe { ns(s).sizeWithAttributes(Some(&a)) }.width.ceil()
}

fn text(s: &str, x: f64, r: &CGRect, size: f64, weight: Weight, color: &NSColor) {
    let a = attrs(size, weight, color);
    // SAFETY: valid attribute dictionary; inside drawRect.
    let h = unsafe { ns(s).sizeWithAttributes(Some(&a)) }.height;
    // SAFETY: as above.
    unsafe { ns(s).drawAtPoint_withAttributes(CGPoint { x, y: r.origin.y + (r.size.height - h) / 2.0 }, Some(&a)) };
}

fn symbol(name: &str, size: f64, color: &NSColor, r: CGRect, alpha: f64) {
    let Some(base) = ui::sf(name, size, Weight::Regular) else { return };
    let palette = NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[color.copy()]));
    let Some(img): Option<Retained<NSImage>> = base.imageWithSymbolConfiguration(&palette) else { return };
    let s = img.size();
    let dst = rect(r.origin.x + (r.size.width - s.width) / 2.0, r.origin.y + (r.size.height - s.height) / 2.0, s.width, s.height);
    // SAFETY: drawing inside drawRect with no hints.
    unsafe {
        img.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            dst,
            CGRect::default(),
            NSCompositingOperation::SourceOver,
            alpha,
            true,
            None,
        )
    };
}
