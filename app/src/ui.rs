//! Theme (SPEC §6) and small view helpers shared by every window: Apple's adaptive colours, the
//! accessibility display settings, continuous corners and the glass surfaces.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityCustomAction, NSAccessibilityElement, NSAccessibilityRole,
    NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification, NSAccessibilityPostNotificationWithUserInfo,
    NSAccessibilityPriorityKey, NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBezierPath, NSBox, NSBoxType, NSColor, NSFont, NSFontWeight,
    NSFontWeightBold, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSGlassEffectView, NSImage,
    NSImageSymbolConfiguration, NSLineBreakMode, NSPanel, NSScreen, NSTextField, NSTitlePosition, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSString};
use objc2_quartz_core::{CALayer, kCACornerCurveCircular, kCACornerCurveContinuous};
use stash_geom::corner::{self, Seg};
use stash_geom::types::Rect as GRect;

use crate::util::{argb, ns, rect, symbol};

// Fixed colours (0xAARRGGBB) for the surfaces that are always dark: the capture overlay and the
// recording pill. Everything that follows the system appearance uses the adaptive colours below.
pub const TEXT_PRIMARY: u32 = 0xFFFF_FFFF;
pub const HOVER_FILL: u32 = 0x17FF_FFFF;
pub const RECORD_RED: u32 = 0xFFFF_453A;

// ---- adaptive colours ----------------------------------------------------------------------
// Apple's semantic colours: they follow light and dark mode and get stronger with Increase
// Contrast. In a forced-dark window they resolve to their dark values.

pub fn text() -> Retained<NSColor> {
    NSColor::labelColor()
}

pub fn text_secondary() -> Retained<NSColor> {
    NSColor::secondaryLabelColor()
}

/// Hover backgrounds, key caps, empty-state circles.
pub fn fill() -> Retained<NSColor> {
    NSColor::quaternarySystemFillColor()
}

/// Pressed backgrounds, thumbnail placeholders: one step stronger than [`fill`].
pub fn fill_strong() -> Retained<NSColor> {
    NSColor::tertiarySystemFillColor()
}

pub fn separator() -> Retained<NSColor> {
    NSColor::separatorColor()
}

/// Selected rows (the accent, dimmed when the window is not key).
pub fn selection() -> Retained<NSColor> {
    NSColor::selectedContentBackgroundColor()
}

/// Text and symbols on [`selection`].
pub fn on_selection() -> Retained<NSColor> {
    NSColor::alternateSelectedControlTextColor()
}

pub fn destructive() -> Retained<NSColor> {
    NSColor::systemRedColor()
}

pub fn link() -> Retained<NSColor> {
    NSColor::linkColor()
}

// ---- accessibility display settings --------------------------------------------------------

/// The accessibility display settings that change how Stash draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct A11y {
    /// Glass and blur become solid.
    pub reduce_transparency: bool,
    /// Surfaces get a visible border.
    pub increase_contrast: bool,
    /// Windows fade instead of sliding; the recording dot stops pulsing.
    pub reduce_motion: bool,
}

thread_local! {
    static A11Y_OVERRIDE: Cell<Option<A11y>> = const { Cell::new(None) };
}

pub fn a11y() -> A11y {
    if let Some(a) = A11Y_OVERRIDE.get() {
        return a;
    }
    let ws = NSWorkspace::sharedWorkspace();
    A11y {
        reduce_transparency: ws.accessibilityDisplayShouldReduceTransparency(),
        increase_contrast: ws.accessibilityDisplayShouldIncreaseContrast(),
        reduce_motion: ws.accessibilityDisplayShouldReduceMotion(),
    }
}

/// Pretend these settings are on (the snapshot tool renders every variant).
#[cfg(feature = "snapshot")]
pub fn override_a11y(a: Option<A11y>) {
    A11Y_OVERRIDE.set(a);
}

/// Ask VoiceOver to read `text` (e.g. "Copied"), without moving its cursor.
pub fn announce(text: &str) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    let high = NSNumber::new_isize(90); // NSAccessibilityPriorityHigh
    // SAFETY: reading immutable AppKit constants; the user info maps the documented keys to an
    // NSString and an NSNumber.
    unsafe {
        let keys: [&NSString; 2] = [NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey];
        let text = ns(text);
        let values: [&AnyObject; 2] = [&text, &high];
        let info = NSDictionary::from_slices(&keys, &values);
        NSAccessibilityPostNotificationWithUserInfo(&app, NSAccessibilityAnnouncementRequestedNotification, Some(&info));
    }
}

// ---- accessibility elements for drawn controls ---------------------------------------------

/// A named action and what it does.
pub type AxAction<'a> = (&'a str, Box<dyn Fn()>);

pub struct AxIvars {
    press: RefCell<Option<Box<dyn Fn()>>>,
}

define_class!(
    /// A control that is drawn rather than a view (a history row, a toolbar tool), so VoiceOver
    /// can find, read and press it.
    #[unsafe(super(NSAccessibilityElement, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashAxItem"]
    #[ivars = AxIvars]
    pub struct AxItem;

    impl AxItem {
        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            if let Some(f) = self.ivars().press.borrow().as_ref() {
                f();
            }
            true
        }
    }
);

impl AxItem {
    /// An element at `frame` (in `parent`'s coordinates) with a role and a label; pressing it
    /// (VoiceOver's VO-Space) runs `press`.
    pub fn new(
        mtm: MainThreadMarker,
        parent: &NSView,
        frame: CGRect,
        role: &NSAccessibilityRole,
        label: &str,
        press: impl Fn() + 'static,
    ) -> Retained<AxItem> {
        let this = AxItem::alloc(mtm).set_ivars(AxIvars { press: RefCell::new(Some(Box::new(press))) });
        // SAFETY: NSObject's designated initializer.
        let item: Retained<AxItem> = unsafe { msg_send![super(this), init] };
        item.setAccessibilityElement(true);
        item.setAccessibilityRole(Some(role));
        item.setAccessibilityLabel(Some(&ns(label)));
        item.setAccessibilityFrameInParentSpace(frame);
        let parent: &AnyObject = parent;
        // SAFETY: the parent is the view that lists this element among its children.
        unsafe { item.setAccessibilityParent(Some(parent)) };
        item
    }

    /// Extra named actions (VoiceOver's actions rotor), e.g. "Pin" on a history row.
    pub fn set_actions(&self, actions: Vec<AxAction<'_>>) {
        let list: Vec<Retained<NSAccessibilityCustomAction>> = actions
            .into_iter()
            .map(|(name, f)| {
                let block = RcBlock::new(move || -> Bool {
                    f();
                    Bool::YES
                });
                NSAccessibilityCustomAction::initWithName_handler(
                    NSAccessibilityCustomAction::alloc(),
                    &ns(name),
                    Some(&block),
                )
            })
            .collect();
        self.setAccessibilityCustomActions(Some(&NSArray::from_retained_slice(&list)));
    }

    /// For toggles and choices: 1 or 0.
    pub fn set_on(&self, on: bool) {
        let v = NSNumber::new_isize(on as isize);
        // SAFETY: an NSNumber is a valid accessibility value.
        unsafe { self.setAccessibilityValue(Some(&v)) };
        self.setAccessibilitySelected(on);
    }
}

/// Make `children` (elements, views) the accessibility children of `view`, as a named group
/// with `role`.
pub fn set_ax_children(view: &NSView, role: &NSAccessibilityRole, label: &str, children: &[&AnyObject]) {
    view.setAccessibilityElement(true);
    view.setAccessibilityRole(Some(role));
    view.setAccessibilityLabel(Some(&ns(label)));
    let arr = NSArray::from_slice(children);
    // SAFETY: an array of accessibility elements whose parent is `view`.
    unsafe { view.setAccessibilityChildren(Some(&arr)) };
}

// ---- corners -------------------------------------------------------------------------------

/// A rounded rectangle with Apple's continuous corners (capsules when `radius` is half the short
/// side). In a flipped view `r` is y-down, as everywhere in the drawn views.
pub fn rounded(r: CGRect, radius: f64) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    let pt = |p: stash_geom::Point| CGPoint { x: p.x, y: p.y };
    let g = GRect::new(r.origin.x, r.origin.y, r.size.width, r.size.height);
    for seg in corner::continuous_rect(g, radius) {
        match seg {
            Seg::Move(p) => path.moveToPoint(pt(p)),
            Seg::Line(p) => path.lineToPoint(pt(p)),
            Seg::Curve { c1, c2, to } => path.curveToPoint_controlPoint1_controlPoint2(pt(to), pt(c1), pt(c2)),
            Seg::Close => path.closePath(),
        }
    }
    path
}

/// Give a layer Apple's continuous corners, except for capsules, which stay exact semicircles so
/// they line up with the glass drawn over them.
pub fn continuous_corners(layer: &CALayer) {
    let b = layer.bounds();
    let capsule = layer.cornerRadius() * 2.0 >= b.size.width.min(b.size.height) - 0.5;
    // SAFETY: reading immutable QuartzCore constants.
    layer.setCornerCurve(unsafe { if capsule { kCACornerCurveCircular } else { kCACornerCurveContinuous } });
}
/// How much of the blur under Liquid Glass shows: just short of full, so what is behind stays
/// a faint shape instead of melting into colour.
pub const FROST: f64 = 0.85;

pub fn accent() -> Retained<NSColor> {
    NSColor::controlAccentColor()
}

/// The lighter accent step the Windows UI uses for glyphs on dark backgrounds.
pub fn accent_light() -> Retained<NSColor> {
    let white = NSColor::whiteColor();
    accent().blendedColorWithFraction_ofColor(0.45, &white).unwrap_or_else(accent)
}

/// Accent at alpha 0x38: selected tool backgrounds, the toast's check circle.
pub fn accent_soft() -> Retained<NSColor> {
    accent().colorWithAlphaComponent(0x38 as CGFloat / 255.0)
}

pub fn font(size: f64, weight: Weight) -> Retained<NSFont> {
    // SAFETY: reading immutable AppKit constants.
    let w: NSFontWeight = unsafe {
        match weight {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
            Weight::Bold => NSFontWeightBold,
        }
    };
    NSFont::systemFontOfSize_weight(size, w)
}

#[derive(Clone, Copy)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// An SF Symbol at a point size and weight, as a template image.
pub fn sf(name: &str, size: f64, weight: Weight) -> Option<Retained<NSImage>> {
    symbol(name)?.imageWithSymbolConfiguration(&symbol_config(size, weight))
}

/// The configuration [`sf`] uses; combine others with `configurationByApplyingConfiguration`
/// (applying one to an image replaces the last).
pub fn symbol_config(size: f64, weight: Weight) -> Retained<NSImageSymbolConfiguration> {
    // SAFETY: reading immutable AppKit constants.
    let w = unsafe {
        match weight {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
            Weight::Bold => NSFontWeightBold,
        }
    };
    NSImageSymbolConfiguration::configurationWithPointSize_weight(size, w)
}

pub fn label(mtm: MainThreadMarker, text: &str, size: f64, weight: Weight, color: &NSColor) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm);
    l.setFont(Some(&font(size, weight)));
    l.setTextColor(Some(color));
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    l
}

/// Layer-backed view with a fill, corner radius and optional 1 px border.
pub fn rounded_view(mtm: MainThreadMarker, frame: CGRect, fill: u32, radius: f64, border: Option<u32>) -> Retained<NSView> {
    let v = NSView::initWithFrame(NSView::alloc(mtm), frame);
    style_layer(&v, fill, radius, border);
    v
}

pub fn style_layer(v: &NSView, fill: u32, radius: f64, border: Option<u32>) {
    v.setWantsLayer(true);
    if let Some(layer) = v.layer() {
        layer.setBackgroundColor(Some(&argb(fill).CGColor()));
        layer.setCornerRadius(radius);
        continuous_corners(&layer);
        if let Some(b) = border {
            layer.setBorderWidth(1.0);
            layer.setBorderColor(Some(&argb(b).CGColor()));
        }
    }
}

/// Whether this macOS has Liquid Glass (`NSGlassEffectView`, macOS 26 and later).
pub fn has_liquid_glass() -> bool {
    objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some()
}

/// What a glass surface sits on: what its blur takes in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Backdrop {
    /// Content of the same window (the frozen screen under the capture overlay).
    Window,
    /// Whatever is behind the window (the recording pill, the history window, the toast).
    Desktop,
}

/// Which appearance a glass surface is made for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Always dark, with white controls (the capture overlay, the recording pill).
    Dark,
    /// Follows light and dark mode (the history window, the toast).
    System,
}

/// Room around a glass surface in its window for the shadow Liquid Glass draws (a window clips
/// what is drawn outside it).
pub const GLASS_MARGIN: f64 = 20.0;

/// A frosted Liquid Glass surface: `NSGlassEffectView` (macOS 26 and later) over a blur, so what
/// is behind turns into soft colour and the controls stay readable over bright content. Before
/// macOS 26 the blur alone. With Reduce Transparency a solid surface; with Increase Contrast a
/// visible border. Controls go into `content`, which always fills it; `view` goes into the
/// hierarchy.
pub struct Glass {
    pub view: Retained<NSView>,
    pub content: Retained<NSView>,
    liquid: Option<Retained<NSGlassEffectView>>,
    frost: Option<Retained<NSVisualEffectView>>,
    solid: Option<Retained<NSBox>>,
    border: Option<Retained<PassBox>>,
}

define_class!(
    /// An NSBox the mouse passes through: the contrast border drawn over a glass surface's controls.
    #[unsafe(super(NSBox, NSView, objc2_app_kit::NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashPassBox"]
    pub struct PassBox;

    impl PassBox {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _p: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl Glass {
    pub fn new(mtm: MainThreadMarker, frame: CGRect, radius: f64, backdrop: Backdrop, tone: Tone) -> Glass {
        let fill = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
        let bounds = rect(0.0, 0.0, frame.size.width, frame.size.height);
        let content = NSView::initWithFrame(NSView::alloc(mtm), bounds);
        content.setAutoresizingMask(fill);
        let a = a11y();
        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        let mut glass = Glass { view, content, liquid: None, frost: None, solid: None, border: None };
        if a.reduce_transparency {
            // Solid: the window background colour, with a hairline.
            let b = plain_box(mtm, bounds);
            b.setFillColor(&NSColor::windowBackgroundColor());
            b.setBorderColor(&separator());
            b.setBorderWidth(1.0);
            b.setAutoresizingMask(fill);
            glass.view.addSubview(&b);
            glass.view.addSubview(&glass.content);
            glass.solid = Some(b);
        } else {
            let f = frost(mtm, bounds, backdrop, tone);
            f.setAutoresizingMask(fill);
            glass.view.addSubview(&f);
            if has_liquid_glass() {
                f.setAlphaValue(FROST);
                let g = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), bounds);
                g.setAutoresizingMask(fill);
                g.setContentView(Some(&glass.content));
                glass.view.addSubview(&g);
                glass.liquid = Some(g);
            } else {
                if tone == Tone::Dark {
                    let tint = rounded_view(mtm, bounds, 0xC21F_1F1F, 0.0, None);
                    tint.setAutoresizingMask(fill);
                    f.addSubview(&tint);
                }
                f.addSubview(&glass.content);
                glass.content.setFrame(bounds);
            }
            glass.frost = Some(f);
            if a.increase_contrast || !has_liquid_glass() {
                let b = {
                    let this = PassBox::alloc(mtm).set_ivars(());
                    // SAFETY: NSView's designated initializer.
                    let b: Retained<PassBox> = unsafe { msg_send![super(this), initWithFrame: bounds] };
                    b.setBoxType(NSBoxType::Custom);
                    b.setTitlePosition(NSTitlePosition::NoTitle);
                    b
                };
                b.setFillColor(&NSColor::clearColor());
                b.setBorderColor(&*if a.increase_contrast { text_secondary() } else { separator() });
                b.setBorderWidth(1.0);
                b.setAutoresizingMask(fill);
                glass.view.addSubview(&b);
                glass.border = Some(b);
            }
        }
        glass.set_radius(radius);
        glass
    }

    /// As [`Glass::new`], filling `host` (and following its size), e.g. a click-through box.
    pub fn fill(mtm: MainThreadMarker, host: &NSView, radius: f64, backdrop: Backdrop, tone: Tone) -> Glass {
        let f = host.frame();
        let glass = Glass::new(mtm, rect(0.0, 0.0, f.size.width, f.size.height), radius, backdrop, tone);
        glass
            .view
            .setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        host.addSubview(&glass.view);
        glass
    }

    /// Real Liquid Glass, which draws its own shadow (the stand-ins need one added).
    pub fn is_liquid(&self) -> bool {
        self.liquid.is_some()
    }

    pub fn set_radius(&self, radius: f64) {
        if let Some(g) = &self.liquid {
            g.setCornerRadius(radius);
        }
        if let Some(f) = &self.frost
            && let Some(l) = f.layer()
        {
            l.setCornerRadius(radius);
            continuous_corners(&l);
        }
        if let Some(b) = &self.solid {
            b.setCornerRadius(radius);
        }
        if let Some(b) = &self.border {
            b.setCornerRadius(radius);
        }
    }
}

/// A content-less custom box: a fill, a border and a corner radius that follow the appearance.
fn plain_box(mtm: MainThreadMarker, frame: CGRect) -> Retained<NSBox> {
    let b = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    b.setContentViewMargins(objc2_core_foundation::CGSize { width: 0.0, height: 0.0 });
    b
}

/// The blur under the glass (or standing in for it), clipped to its rounded corners. Dark
/// surfaces use the always-dark HUD material; the others a material that follows the appearance.
fn frost(mtm: MainThreadMarker, frame: CGRect, backdrop: Backdrop, tone: Tone) -> Retained<NSVisualEffectView> {
    let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    v.setMaterial(match tone {
        Tone::Dark => NSVisualEffectMaterial::HUDWindow,
        Tone::System => NSVisualEffectMaterial::Popover,
    });
    v.setBlendingMode(match backdrop {
        Backdrop::Window => NSVisualEffectBlendingMode::WithinWindow,
        Backdrop::Desktop => NSVisualEffectBlendingMode::BehindWindow,
    });
    v.setState(NSVisualEffectState::Active);
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setMasksToBounds(true);
    }
    v
}

/// Give a window the dark appearance (white text and dark glass in light mode too).
pub fn dark(window: &NSWindow) {
    // SAFETY: reading an immutable AppKit constant.
    if let Some(a) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        window.setAppearance(Some(&a));
    }
}

/// Borderless, non-activating, transparent panel that floats above normal windows on every
/// Space. `click_through` panels never receive the mouse.
pub fn floating_panel(mtm: MainThreadMarker, frame: CGRect, click_through: bool) -> Retained<NSPanel> {
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        frame,
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: we own the panel through `Retained`; AppKit must not release it on close.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setIgnoresMouseEvents(click_through);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel
}

/// The screen under the mouse (falls back to the main screen).
pub fn screen_under_mouse(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let p = objc2_app_kit::NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    screens.iter().find(|s| contains(s.frame(), p)).or_else(|| NSScreen::mainScreen(mtm))
}

pub fn contains(r: CGRect, p: CGPoint) -> bool {
    p.x >= r.origin.x && p.x < r.origin.x + r.size.width && p.y >= r.origin.y && p.y < r.origin.y + r.size.height
}

/// Convert a top-left-origin rectangle inside `screen` (AppKit frame) to AppKit's bottom-left
/// global coordinates.
pub fn from_top(screen: CGRect, x: f64, y: f64, w: f64, h: f64) -> CGRect {
    rect(screen.origin.x + x, screen.origin.y + screen.size.height - y - h, w, h)
}
