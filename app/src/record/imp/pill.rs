//! The recording pill (SPEC §4 "Pill"): dot, timer, pointer stick and microphone toggles, Stop
//! and Cancel; after Stop a spinner with "Saving GIF…" / "Saving video…". A Liquid Glass
//! capsule in a non-activating panel, left out of the capture.

use std::cell::Cell;
use std::f64::consts::PI;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAccessibilityCheckBoxRole, NSAccessibilityToggleSubrole,
    NSBezierPath, NSColor, NSCompositingOperation, NSEvent, NSFont, NSFontAttributeName, NSFontWeightRegular,
    NSFontWeightSemibold, NSForegroundColorAttributeName, NSImageSymbolConfiguration, NSPanel, NSResponder,
    NSStatusWindowLevel, NSStringDrawing, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGMutablePath;
use objc2_foundation::{NSArray, NSCopying, NSDictionary, NSNumber, NSObject, NSString};
use objc2_quartz_core::{CABasicAnimation, CAMediaTiming, CAShapeLayer, kCALineCapRound};
use stash_geom::place;
use stash_geom::types::Size as GSize;

use super::{Geometry, naming};
use crate::record::Kind;
use crate::ui::{self, Weight};
use crate::util::{argb, ns, on_main, rect, symbol};

/// Room for the shadow around the visible pill (the C# window margin, see `place::pill`).
const MARGIN: f64 = place::PILL_SHADOW_MARGIN;
/// 7 padding + 32 controls + 7: the capsule's radius (23) is the buttons' (16) plus the padding,
/// so their round ends are concentric.
const H: f64 = 46.0;
/// Padding: where the controls start.
const INNER: f64 = 7.0;
const BTN: f64 = 32.0;
const STOP_PAD_L: f64 = 13.0;
const STOP_PAD_R: f64 = 15.0;
const PRESSED_FILL: u32 = 0x0DFF_FFFF;
const POINTER_TIP: &str =
    "Pointer stick: click to tap (with sound), drag to draw a fading line, right-click to put it away";

/// The frame and the pill float above the pointer stick (which is at the status level).
pub fn level() -> isize {
    NSStatusWindowLevel + 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Pointer,
    Mic,
    Stop,
    Cancel,
}

pub struct BtnState {
    kind: Btn,
    hover: Cell<bool>,
    down: Cell<bool>,
    on: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashRecordPillButton"]
    #[ivars = BtnState]
    pub struct PillButton;

    impl PillButton {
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

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.ivars().hover.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.ivars().hover.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _e: &NSEvent) {
            self.ivars().down.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let inside = self.hit(e);
            self.ivars().down.set(inside);
            self.ivars().hover.set(inside);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            let clicked = self.ivars().down.replace(false) && self.hit(e);
            self.setNeedsDisplay(true);
            if clicked {
                // After this event: the click may close the window it happened in.
                let kind = self.ivars().kind;
                on_main(move || super::clicked(kind));
            }
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_press(&self) -> bool {
            let kind = self.ivars().kind;
            on_main(move || super::clicked(kind));
            true
        }
    }
);

impl PillButton {
    fn new(mtm: MainThreadMarker, kind: Btn, tip: &str) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(BtnState {
            kind,
            hover: Cell::new(false),
            down: Cell::new(false),
            on: Cell::new(false),
        });
        // SAFETY: NSView's designated initializer.
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, BTN, BTN)] };
        v.setToolTip(Some(&ns(tip)));
        // VoiceOver: the pointer stick and the microphone are toggles.
        v.setAccessibilityElement(true);
        // SAFETY: reading immutable AppKit constants.
        unsafe {
            match kind {
                Btn::Pointer | Btn::Mic => {
                    v.setAccessibilityRole(Some(NSAccessibilityCheckBoxRole));
                    v.setAccessibilitySubrole(Some(NSAccessibilityToggleSubrole));
                }
                Btn::Stop | Btn::Cancel => v.setAccessibilityRole(Some(NSAccessibilityButtonRole)),
            }
        }
        v.setAccessibilityLabel(Some(&ns(match kind {
            Btn::Pointer => "Pointer Stick",
            Btn::Mic => "Microphone",
            Btn::Stop => "Stop Recording",
            Btn::Cancel => "Discard Recording",
        })));
        v.setAccessibilityHelp(Some(&ns(tip)));
        v.set_on(false);
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is the view the area is added to.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                v.bounds(),
                opts,
                Some(&v),
                None,
            )
        };
        v.addTrackingArea(&area);
        v
    }

    fn hit(&self, e: &NSEvent) -> bool {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        ui::contains(self.bounds(), p)
    }

    fn set_on(&self, on: bool) {
        self.ivars().on.set(on);
        if matches!(self.ivars().kind, Btn::Pointer | Btn::Mic) {
            let v = NSNumber::new_isize(on as isize);
            // SAFETY: an NSNumber is a valid accessibility value for a toggle.
            unsafe { self.setAccessibilityValue(Some(&v)) };
        }
        self.setNeedsDisplay(true);
    }

    fn draw(&self) {
        let b = self.bounds();
        let st = self.ivars();
        let (hover, down, on) = (st.hover.get(), st.down.get(), st.on.get());
        if st.kind == Btn::Stop {
            let fill = if down {
                0xFFC9_3C34
            } else if hover {
                0xFFF0_5A51
            } else {
                0xFFE8_483F
            };
            argb(fill).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 16.0, 16.0).fill();
            let white = NSColor::whiteColor();
            white.setFill();
            let square = rect(STOP_PAD_L, (b.size.height - 10.0) / 2.0, 10.0, 10.0);
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(square, 2.5, 2.5).fill();
            let attrs = text_attrs(&stop_font(), &white);
            let text = ns("Stop");
            // SAFETY: drawing inside drawRect with valid attributes.
            unsafe {
                let s = text.sizeWithAttributes(Some(&attrs));
                let at = CGPoint { x: STOP_PAD_L + 18.0, y: (b.size.height - s.height) / 2.0 - 0.5 };
                text.drawAtPoint_withAttributes(at, Some(&attrs));
            }
            return;
        }
        // The pointer toggle has no pressed look; the icon buttons do.
        let pressable = st.kind != Btn::Pointer;
        let checked = on && st.kind == Btn::Pointer;
        let fill = if checked {
            Some(ui::accent_soft())
        } else if down && pressable {
            Some(argb(PRESSED_FILL))
        } else if hover {
            Some(argb(ui::HOVER_FILL))
        } else {
            None
        };
        if let Some(c) = fill {
            c.setFill();
            NSBezierPath::bezierPathWithOvalInRect(b).fill();
        }
        let (name, size) = match st.kind {
            Btn::Pointer => ("hand.point.up.left.fill", 15.0),
            Btn::Mic if on => ("mic.fill", 14.0),
            Btn::Mic => ("mic.slash", 14.0),
            _ => ("xmark", 12.0),
        };
        let color = if checked {
            ui::accent_light()
        } else if down && pressable {
            argb(0xA6FF_FFFF)
        } else {
            argb(0xE6FF_FFFF)
        };
        draw_symbol(name, size, &color, b);
    }
}

fn stop_font() -> Retained<NSFont> {
    ui::font(13.0, Weight::Semibold)
}

fn text_attrs(font: &NSFont, color: &NSColor) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: reading immutable AppKit constants.
    let keys: [&NSString; 2] = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [font, color];
    NSDictionary::from_slices(&keys, &values)
}

/// An SF Symbol in one colour, centred in `r` (flipped view).
fn draw_symbol(name: &str, size: f64, color: &NSColor, r: CGRect) {
    let Some(base) = symbol(name) else { return };
    // SAFETY: reading an immutable AppKit constant.
    let weight = unsafe { NSFontWeightRegular };
    let palette =
        NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[color.copy()]));
    let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, weight)
        .configurationByApplyingConfiguration(&palette);
    let Some(img) = base.imageWithSymbolConfiguration(&cfg) else { return };
    let s = img.size();
    let dst = rect(
        r.origin.x + ((r.size.width - s.width) / 2.0).round(),
        r.origin.y + ((r.size.height - s.height) / 2.0).round(),
        s.width,
        s.height,
    );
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

pub struct Pill {
    panel: Retained<NSPanel>,
    shell: Retained<NSView>,
    live: Retained<NSView>,
    saving: Retained<NSView>,
    saving_label: Retained<NSTextField>,
    spinner: Retained<CAShapeLayer>,
    dot: Retained<NSView>,
    time: Retained<NSTextField>,
    pointer: Retained<PillButton>,
    mic: Option<Retained<PillButton>>,
    stop: Retained<PillButton>,
    cancel: Retained<PillButton>,
    pulsing: Cell<bool>,
    time_w: Cell<f64>,
    width: Cell<f64>,
    geo: Geometry,
}

fn mic_tip(on: bool) -> &'static str {
    if on { "Microphone on (click to mute)" } else { "Microphone off (click to record your mic)" }
}

impl Pill {
    pub fn new(mtm: MainThreadMarker, kind: Kind, mic_on: bool, hotkey: &str, geo: &Geometry) -> Pill {
        let content = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 200.0, H + 2.0 * MARGIN));
        // The shell carries the frame; the glass fills it.
        let shell = NSView::initWithFrame(NSView::alloc(mtm), rect(MARGIN, MARGIN, 200.0, H));
        let glass = ui::Glass::fill(mtm, &shell, H / 2.0, ui::Backdrop::Desktop, ui::Tone::Dark);
        if !glass.is_liquid() {
            // Liquid Glass brings its own shadow; the blur that stands in for it needs one (on the
            // shell: the blur clips to its rounded corners).
            shell.setWantsLayer(true);
            if let Some(l) = shell.layer() {
                l.setShadowColor(Some(&NSColor::blackColor().CGColor()));
                l.setShadowOpacity(0.5);
                l.setShadowRadius(12.0);
                l.setShadowOffset(CGSize { width: 0.0, height: -6.0 });
            }
        }
        content.addSubview(&shell);
        let container = &glass.content;

        let live = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 200.0, H));
        container.addSubview(&live);
        let dot = ui::rounded_view(mtm, rect(INNER + 11.0, (H - 10.0) / 2.0, 10.0, 10.0), ui::RECORD_RED, 5.0, None);
        dot.setAlphaValue(0.3);
        live.addSubview(&dot);
        let time = NSTextField::labelWithString(&ns("0:00"), mtm);
        // SAFETY: reading an immutable AppKit constant.
        let semibold = unsafe { NSFontWeightSemibold };
        time.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(13.5, semibold)));
        time.setTextColor(Some(&argb(ui::TEXT_PRIMARY)));
        live.addSubview(&time);
        let pointer = PillButton::new(mtm, Btn::Pointer, POINTER_TIP);
        live.addSubview(&pointer);
        let mic = (kind == Kind::Video).then(|| {
            let m = PillButton::new(mtm, Btn::Mic, mic_tip(mic_on));
            live.addSubview(&m);
            m
        });
        let what = if kind == Kind::Gif { "GIF" } else { "video" };
        let stop = PillButton::new(mtm, Btn::Stop, &format!("Stop and copy the {what} ({hotkey})"));
        live.addSubview(&stop);
        let cancel = PillButton::new(mtm, Btn::Cancel, "Discard recording");
        live.addSubview(&cancel);

        let saving = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 200.0, H));
        saving.setWantsLayer(true);
        saving.setHidden(true);
        let saving_label = ui::label(
            mtm,
            if kind == Kind::Gif { "Saving GIF…" } else { "Saving video…" },
            13.0,
            Weight::Regular,
            &ui::text(),
        );
        saving.addSubview(&saving_label);
        let spinner = spinner_layer(geo.scale);
        if let Some(l) = saving.layer() {
            l.addSublayer(&spinner);
        }
        container.addSubview(&saving);

        let panel = ui::floating_panel(mtm, rect(0.0, 0.0, 200.0, H + 2.0 * MARGIN), false);
        panel.setHasShadow(false);
        // White controls: keep the glass dark in light mode too.
        ui::dark(&panel);
        panel.setLevel(level());
        panel.setContentView(Some(&content));

        let pill = Pill {
            panel,
            shell,
            live,
            saving,
            saving_label,
            spinner,
            dot,
            time,
            pointer,
            mic,
            stop,
            cancel,
            pulsing: Cell::new(false),
            time_w: Cell::new(0.0),
            width: Cell::new(0.0),
            geo: *geo,
        };
        pill.set_mic(mic_on);
        pill.layout_live();
        pill
    }

    pub fn show(&self) {
        self.panel.orderFrontRegardless();
    }

    /// Keep the pill clickable above the pointer stick.
    pub fn bring_to_front(&self) {
        self.panel.orderFrontRegardless();
    }

    pub fn window_number(&self) -> u32 {
        self.panel.windowNumber() as u32
    }

    pub fn close(&self) {
        if let Some(l) = self.dot.layer() {
            l.removeAllAnimations();
        }
        self.spinner.removeAllAnimations();
        self.panel.orderOut(None);
    }

    /// The timer text; the dot starts to pulse once recording time runs (`Some`).
    pub fn set_elapsed(&self, secs: Option<f64>) {
        let text = naming::clock(secs.unwrap_or(0.0));
        if self.time.stringValue().to_string() != text {
            self.time.setStringValue(&ns(&text));
            if self.time.fittingSize().width.ceil() > self.time_w.get() {
                self.layout_live();
            }
        }
        if secs.is_some() && !self.pulsing.replace(true) {
            self.dot.setAlphaValue(1.0);
            // Reduce Motion: a steady dot.
            if let Some(l) = self.dot.layer().filter(|_| !ui::a11y().reduce_motion) {
                let pulse = CABasicAnimation::animationWithKeyPath(Some(&ns("opacity")));
                // SAFETY: NSNumber values for a scalar key path.
                unsafe {
                    pulse.setFromValue(Some(&NSNumber::new_f64(1.0)));
                    pulse.setToValue(Some(&NSNumber::new_f64(0.25)));
                }
                pulse.setDuration(0.7);
                pulse.setAutoreverses(true);
                pulse.setRepeatCount(f32::INFINITY);
                l.addAnimation_forKey(&pulse, Some(&ns("pulse")));
            }
        }
    }

    pub fn set_pointer(&self, on: bool) {
        self.pointer.set_on(on);
    }

    pub fn set_mic(&self, on: bool) {
        if let Some(m) = &self.mic {
            m.set_on(on);
            m.setAlphaValue(if on { 1.0 } else { 0.55 });
            m.setToolTip(Some(&ns(mic_tip(on))));
            m.setAccessibilityHelp(Some(&ns(mic_tip(on))));
        }
    }

    /// Replace the controls by the spinner and "Saving …".
    pub fn show_saving(&self) {
        self.live.setHidden(true);
        self.saving.setHidden(false);
        let s = self.saving_label.fittingSize();
        let x = INNER + 12.0;
        self.spinner.setPosition(CGPoint { x: x + 8.0, y: H / 2.0 });
        self.saving_label.setFrame(rect(x + 16.0 + 10.0, (H - s.height) / 2.0 + 0.5, s.width.ceil(), s.height));
        let spin = CABasicAnimation::animationWithKeyPath(Some(&ns("transform.rotation.z")));
        // SAFETY: NSNumber values for a scalar key path.
        unsafe {
            spin.setFromValue(Some(&NSNumber::new_f64(0.0)));
            spin.setToValue(Some(&NSNumber::new_f64(-2.0 * PI)));
        }
        spin.setDuration(0.8);
        spin.setRepeatCount(f32::INFINITY);
        self.spinner.addAnimation_forKey(&spin, Some(&ns("spin")));
        self.resize(x + 16.0 + 10.0 + s.width.ceil() + 16.0 + INNER);
    }

    fn layout_live(&self) {
        let mut x = INNER + 11.0 + 10.0 + 10.0;
        let ts = self.time.fittingSize();
        let tw = ts.width.ceil().max(38.0);
        self.time_w.set(tw);
        self.time.setFrame(rect(x, (H - ts.height) / 2.0, tw, ts.height));
        x += tw + 4.0;
        self.pointer.setFrame(rect(x, INNER, BTN, BTN));
        x += BTN;
        if let Some(m) = &self.mic {
            x += 4.0;
            m.setFrame(rect(x, INNER, BTN, BTN));
            x += BTN;
        }
        x += 6.0;
        let attrs = text_attrs(&stop_font(), &NSColor::whiteColor());
        // SAFETY: measuring with valid attributes.
        let text_w = unsafe { ns("Stop").sizeWithAttributes(Some(&attrs)) }.width.ceil();
        let stop_w = STOP_PAD_L + 10.0 + 8.0 + text_w + STOP_PAD_R;
        self.stop.setFrame(rect(x, INNER, stop_w, BTN));
        x += stop_w + 2.0;
        self.cancel.setFrame(rect(x, INNER, BTN, BTN));
        x += BTN;
        self.resize(x + INNER);
    }

    fn resize(&self, w: f64) {
        self.width.set(w);
        self.shell.setFrame(rect(MARGIN, MARGIN, w, H));
        self.live.setFrame(rect(0.0, 0.0, w, H));
        self.saving.setFrame(rect(0.0, 0.0, w, H));
        self.place();
    }

    /// Centred under the region; above it, or inside its bottom edge, when there is no room.
    fn place(&self) {
        let w = self.width.get();
        let p = place::pill(self.geo.region_local, GSize::new(w, H), self.geo.work_local);
        let frame = ui::from_top(self.geo.screen, p.x - MARGIN, p.y - MARGIN, w + 2.0 * MARGIN, H + 2.0 * MARGIN);
        self.panel.setFrame_display(frame, true);
    }
}

/// A 16 pt accent arc (270°, round caps) that turns around its centre.
fn spinner_layer(scale: f64) -> Retained<CAShapeLayer> {
    let layer = CAShapeLayer::new();
    layer.setBounds(rect(0.0, 0.0, 16.0, 16.0));
    layer.setContentsScale(scale);
    let path = CGMutablePath::new();
    // From the top, clockwise to the left (y-up layer coordinates): like the WPF "M8,1 A7,7 0 1 1 1,8".
    // SAFETY: no transform.
    unsafe { CGMutablePath::add_arc(Some(&path), std::ptr::null(), 8.0, 8.0, 7.0, PI / 2.0, PI, true) };
    layer.setPath(Some(&path));
    layer.setFillColor(None);
    layer.setStrokeColor(Some(&ui::accent().CGColor()));
    layer.setLineWidth(2.0);
    // SAFETY: reading an immutable QuartzCore constant.
    layer.setLineCap(unsafe { kCALineCapRound });
    layer
}
