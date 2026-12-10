//! The pointer stick (SPEC §5): a window exactly over the recorded region, recorded like any
//! other window. While it is out it owns the mouse there: pressing slams the finger down (with a
//! tap sound), dragging draws a fading line, right-click puts it away. Motion and the draw plan
//! come from `stash_geom::stick`; this draws them with CoreGraphics at about 80 Hz.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSCursor, NSEvent, NSGraphicsContext, NSPanel, NSResponder, NSSound, NSStatusWindowLevel, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow,
};
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopTimer, CGAffineTransform, CGRect, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{CGContext, CGImage, CGInterpolationQuality, CGLineCap, CGLineJoin};
use objc2_foundation::{NSCopying, NSObject};
use stash_geom::stick::{self, ImpactLines, Motion, PathSeg, RingDraw, SlicePart, StickDraw, StickPlan, TrailRun};
use stash_geom::types::{Point, Rect as GRect, Rgba, Size as GSize};

use crate::util::{argb, ns, on_main, rect};

/// Update interval: about 80 Hz is plenty for 30 fps recordings.
const INTERVAL: f64 = 0.012;

thread_local! {
    static STICK: RefCell<Option<Rc<Inner>>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&Inner) -> R) -> Option<R> {
    let inner = STICK.with_borrow(|s| s.clone())?;
    Some(f(&inner))
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashPointerStickView"]
    struct StickView;

    impl StickView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            false
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: CGRect) {
            let Some(ctx) = NSGraphicsContext::currentContext() else { return };
            let cg = ctx.CGContext();
            with(|s| s.draw(&cg));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _e: &NSEvent) {
            with(|s| s.press());
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _e: &NSEvent) {}

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            with(|s| s.release());
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _e: &NSEvent) {}

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, _e: &NSEvent) {
            on_main(|| super::set_pointer(false));
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            with(|s| s.cursor_inside(true));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            with(|s| s.cursor_inside(false));
        }
    }
);

/// The five slices of one sprite, in `SlicePart` order.
struct Sprite {
    parts: Vec<CFRetained<CGImage>>,
}

fn part_index(p: SlicePart) -> usize {
    match p {
        SlicePart::Hand => 0,
        SlicePart::Rod => 1,
        SlicePart::Collar => 2,
        SlicePart::Tube => 3,
        SlicePart::Grip => 4,
    }
}

impl Sprite {
    fn load(path: &Path) -> Option<Sprite> {
        let bytes = std::fs::read(path).map_err(|e| tracing::warn!("{}: {e}", path.display())).ok()?;
        let image = crate::img::decode(&bytes)?;
        let mut parts: Vec<Option<CFRetained<CGImage>>> = vec![None, None, None, None, None];
        for s in stick::slices(stick::SCALE, 0.0) {
            let r = rect(s.src.x, s.src.y, s.src.w, s.src.h);
            parts[part_index(s.part)] = CGImage::with_image_in_rect(Some(&image), r);
        }
        Some(Sprite { parts: parts.into_iter().collect::<Option<Vec<_>>>()? })
    }
}

/// The app bundle's `Contents/Resources` (next to `Contents/MacOS/stash`).
fn resources() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?.join("Resources");
    dir.is_dir().then_some(dir)
}

/// The five recorded taps; overlapping taps play on copies. Each sound's samples are kept as
/// well: the video mixes them in itself, because ScreenCaptureKit does not reliably hear Stash.
struct Taps {
    sounds: Vec<Retained<NSSound>>,
    /// Per sound: interleaved stereo at 48 kHz (empty if the file could not be decoded).
    samples: Vec<Vec<f32>>,
    playing: Vec<Retained<NSSound>>,
    seed: u64,
}

impl Taps {
    fn load(dir: &Path) -> Option<Taps> {
        let (sounds, samples): (Vec<Retained<NSSound>>, Vec<Vec<f32>>) = (1..=5)
            .filter_map(|i| {
                let p = dir.join(format!("tap{i}.wav"));
                let sound =
                    NSSound::initWithContentsOfFile_byReference(NSSound::alloc(), &ns(&p.to_string_lossy()), true)?;
                let samples = std::fs::read(&p)
                    .map_err(|e| e.to_string())
                    .and_then(|b| super::audio::decode_wav(&b))
                    .unwrap_or_else(|e| {
                        tracing::warn!("pointer stick: {} will not be in videos: {e}", p.display());
                        Vec::new()
                    });
                Some((sound, samples))
            })
            .unzip();
        if sounds.is_empty() {
            tracing::warn!("pointer stick: no tap sounds in {}", dir.display());
            return None;
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            | 1;
        Some(Taps { sounds, samples, playing: Vec::new(), seed })
    }

    /// Play a random tap; returns its samples.
    fn play(&mut self) -> &[f32] {
        self.playing.retain(|s| s.isPlaying());
        let i = pick(&mut self.seed, self.sounds.len());
        let sound = &self.sounds[i];
        if sound.isPlaying() {
            let copy = sound.copy();
            copy.play();
            self.playing.push(copy);
        } else {
            sound.play();
        }
        &self.samples[i]
    }

    fn stop(&self) {
        for s in self.sounds.iter().chain(&self.playing) {
            s.stop();
        }
    }
}

/// xorshift64: an index in `0..n` (`n` > 0).
fn pick(seed: &mut u64, n: usize) -> usize {
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *seed = x;
    (x % n as u64) as usize
}

struct Inner {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
    view: Retained<StickView>,
    /// The window (= the region) in AppKit global coordinates.
    frame: CGRect,
    size: GSize,
    motion: RefCell<Motion>,
    plan: RefCell<StickPlan>,
    /// Bounds of what is on screen, to repaint only that.
    drawn: Cell<Option<GRect>>,
    sprite: Option<Sprite>,
    shadow: Option<Sprite>,
    taps: RefCell<Option<Taps>>,
    timer: RefCell<Option<CFRetained<CFRunLoopTimer>>>,
    last: Cell<Option<Instant>>,
    clock: Cell<f64>,
    pressed: Cell<bool>,
    heard: Cell<u32>,
    cursor_hidden: Cell<bool>,
}

/// The pointer stick of one recording. Hidden until shown; closing it releases everything.
pub struct Stick {
    inner: Rc<Inner>,
}

impl Stick {
    /// A stick over `frame` (the region, AppKit global coordinates).
    pub fn new(mtm: MainThreadMarker, frame: CGRect) -> Stick {
        let panel = crate::ui::floating_panel(mtm, frame, false);
        panel.setHasShadow(false);
        panel.setLevel(NSStatusWindowLevel);
        // Fully transparent pixels would let clicks fall through; 1/255 keeps them and is invisible.
        panel.setBackgroundColor(Some(&argb(0x0100_0000)));
        let this = StickView::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initializer.
        let view: Retained<StickView> =
            unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, frame.size.width, frame.size.height)] };
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is the view the area is added to.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                view.bounds(),
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        panel.setContentView(Some(&view));
        let dir = resources();
        let sprite = dir.as_ref().and_then(|d| Sprite::load(&d.join("pointer-stick.png")));
        let shadow = dir.as_ref().and_then(|d| Sprite::load(&d.join("pointer-stick-shadow.png")));
        if sprite.is_none() {
            tracing::warn!("pointer stick: sprite not found (resources {:?})", dir);
        }
        let inner = Rc::new(Inner {
            mtm,
            panel,
            view,
            frame,
            size: GSize::new(frame.size.width, frame.size.height),
            motion: RefCell::new(Motion::new()),
            plan: RefCell::new(StickPlan::default()),
            drawn: Cell::new(None),
            sprite,
            shadow,
            taps: RefCell::new(None),
            timer: RefCell::new(None),
            last: Cell::new(None),
            clock: Cell::new(0.0),
            pressed: Cell::new(false),
            heard: Cell::new(0),
            cursor_hidden: Cell::new(false),
        });
        STICK.set(Some(inner.clone()));
        Stick { inner }
    }

    pub fn show(&self) {
        let s = &self.inner;
        if s.timer.borrow().is_some() {
            return;
        }
        s.motion.borrow_mut().reset();
        s.heard.set(s.motion.borrow().taps);
        s.last.set(None);
        s.clock.set(0.0);
        s.pressed.set(false);
        *s.taps.borrow_mut() = resources().and_then(|d| Taps::load(&d));
        s.panel.orderFrontRegardless();
        // SAFETY: a repeating timer with a callout of the right type and no context.
        let timer = unsafe {
            CFRunLoopTimer::new(
                None,
                CFAbsoluteTimeGetCurrent() + INTERVAL,
                INTERVAL,
                0,
                0,
                Some(tick),
                std::ptr::null_mut(),
            )
        };
        if let (Some(rl), Some(t)) = (CFRunLoop::current(), timer.as_deref()) {
            // SAFETY: reading an immutable CoreFoundation constant; common modes include tracking.
            rl.add_timer(Some(t), unsafe { kCFRunLoopCommonModes });
        }
        *s.timer.borrow_mut() = timer;
        tracing::info!("pointer stick out");
    }

    pub fn hide(&self) {
        let s = &self.inner;
        let Some(timer) = s.timer.borrow_mut().take() else { return };
        timer.invalidate();
        if let Some(t) = s.taps.borrow_mut().take() {
            t.stop();
        }
        s.motion.borrow_mut().reset();
        *s.plan.borrow_mut() = StickPlan::default();
        s.drawn.set(None);
        s.view.setNeedsDisplay(true);
        s.cursor_inside(false);
        s.panel.orderOut(None);
        tracing::info!("pointer stick away");
    }

    pub fn close(self) {
        self.hide();
        STICK.with_borrow_mut(|s| {
            if s.as_ref().is_some_and(|i| Rc::ptr_eq(i, &self.inner)) {
                *s = None;
            }
        });
    }
}

unsafe extern "C-unwind" fn tick(_t: *mut CFRunLoopTimer, _info: *mut c_void) {
    with(|s| s.tick());
}

impl Inner {
    fn press(&self) {
        self.pressed.set(true);
        self.motion.borrow_mut().press();
    }

    fn release(&self) {
        self.pressed.set(false);
        self.motion.borrow_mut().release();
    }

    /// The hand replaces the cursor inside the stick (live; the recording hides it separately).
    fn cursor_inside(&self, inside: bool) {
        if inside && !self.cursor_hidden.replace(true) {
            NSCursor::hide();
        } else if !inside && self.cursor_hidden.replace(false) {
            NSCursor::unhide();
        }
    }

    fn tick(&self) {
        let now = Instant::now();
        let dt = match self.last.get() {
            Some(l) => (now - l).as_secs_f64().min(0.1),
            None => 1.0 / 60.0,
        };
        self.last.set(Some(now));
        let clock = self.clock.get() + dt;
        self.clock.set(clock);
        // A release we never saw (the mouse went elsewhere) still lifts the finger.
        if self.pressed.get() && NSEvent::pressedMouseButtons() & 1 == 0 {
            self.release();
        }
        let p = NSEvent::mouseLocation();
        let f = self.frame;
        let cursor = Point::new(p.x - f.origin.x, f.origin.y + f.size.height - p.y);
        let in_bounds = cursor.x >= 0.0 && cursor.y >= 0.0 && cursor.x < self.size.w && cursor.y < self.size.h;
        let over = in_bounds
            && NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(p, 0, self.mtm) == self.panel.windowNumber();
        let pressed = self.pressed.get();
        let changed = self.motion.borrow_mut().step(dt, clock, cursor, self.size, pressed || over, pressed);
        if changed {
            let plan = stick::plan(&self.motion.borrow(), clock);
            let bounds = plan_bounds(&plan);
            let dirty = union(self.drawn.replace(bounds), bounds);
            *self.plan.borrow_mut() = plan;
            if let Some(d) = dirty {
                self.view.setNeedsDisplayInRect(rect(d.x, d.y, d.w, d.h));
            }
        }
        let taps = self.motion.borrow().taps;
        if taps != self.heard.replace(taps)
            && let Some(t) = self.taps.borrow_mut().as_mut()
        {
            super::tap_played(t.play());
        }
    }

    fn draw(&self, c: &CGContext) {
        let plan = self.plan.borrow();
        let c = Some(c);
        CGContext::set_interpolation_quality(c, CGInterpolationQuality::High);
        for run in &plan.trails {
            stroke_trail(c, run);
        }
        if let (Some(sh), Some(sprite)) = (&plan.shadow, &self.shadow) {
            CGContext::save_g_state(c);
            CGContext::set_alpha(c, sh.opacity);
            // One transparency layer: the overlapping slice seams must not darken.
            // SAFETY: no auxiliary info.
            unsafe { CGContext::begin_transparency_layer(c, None) };
            draw_sprite(c, &sh.draw, sprite);
            CGContext::end_transparency_layer(c);
            CGContext::restore_g_state(c);
        }
        if let Some(r) = &plan.ring {
            draw_ring(c, r);
        }
        if let (Some(st), Some(sprite)) = (&plan.stick, &self.sprite) {
            draw_sprite(c, st, sprite);
        }
        if let Some(l) = &plan.impact {
            draw_impact(c, l);
        }
    }
}

fn set_stroke(c: Option<&CGContext>, color: Rgba, alpha: f64, width: f64) {
    let ch = |v: u8| f64::from(v) / 255.0;
    CGContext::set_rgb_stroke_color(c, ch(color.r), ch(color.g), ch(color.b), alpha);
    CGContext::set_line_width(c, width);
    CGContext::set_line_cap(c, CGLineCap::Round);
    CGContext::set_line_join(c, CGLineJoin::Round);
}

fn stroke_trail(c: Option<&CGContext>, run: &TrailRun) {
    set_stroke(c, run.color, run.alpha, run.width);
    CGContext::begin_path(c);
    for seg in &run.path {
        match *seg {
            PathSeg::MoveTo(p) => CGContext::move_to_point(c, p.x, p.y),
            PathSeg::QuadTo { ctrl, to } => CGContext::add_quad_curve_to_point(c, ctrl.x, ctrl.y, to.x, to.y),
            PathSeg::LineTo(p) => CGContext::add_line_to_point(c, p.x, p.y),
        }
    }
    CGContext::stroke_path(c);
}

fn draw_sprite(c: Option<&CGContext>, d: &StickDraw, sprite: &Sprite) {
    let [a, b, cc, dd, tx, ty] = d.transform.to_array();
    CGContext::save_g_state(c);
    CGContext::concat_ctm(c, CGAffineTransform { a, b, c: cc, d: dd, tx, ty });
    for s in &d.slices {
        let Some(img) = sprite.parts.get(part_index(s.part)) else { continue };
        // CoreGraphics draws images bottom-up; the view is flipped.
        CGContext::save_g_state(c);
        CGContext::translate_ctm(c, s.dst.x, s.dst.y + s.dst.h);
        CGContext::scale_ctm(c, 1.0, -1.0);
        CGContext::draw_image(c, rect(0.0, 0.0, s.dst.w, s.dst.h), Some(img));
        CGContext::restore_g_state(c);
    }
    CGContext::restore_g_state(c);
}

fn draw_ring(c: Option<&CGContext>, r: &RingDraw) {
    let circle = rect(r.center.x - r.radius, r.center.y - r.radius, 2.0 * r.radius, 2.0 * r.radius);
    set_stroke(c, r.white, r.opacity, r.white_width);
    CGContext::stroke_ellipse_in_rect(c, circle);
    set_stroke(c, r.ink, r.opacity, r.ink_width);
    CGContext::stroke_ellipse_in_rect(c, circle);
}

fn draw_impact(c: Option<&CGContext>, l: &ImpactLines) {
    for s in &l.segments {
        for (color, width) in [(l.halo, l.halo_width), (l.ink, l.ink_width)] {
            set_stroke(c, color, l.opacity, width);
            CGContext::begin_path(c);
            CGContext::move_to_point(c, s.from.x, s.from.y);
            CGContext::add_line_to_point(c, s.to.x, s.to.y);
            CGContext::stroke_path(c);
        }
    }
}

fn union(a: Option<GRect>, b: Option<GRect>) -> Option<GRect> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Some(GRect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y))
        }
        (a, b) => a.or(b),
    }
}

fn around(points: impl IntoIterator<Item = Point>, pad: f64) -> Option<GRect> {
    let mut it = points.into_iter();
    let first = it.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x, first.y);
    for p in it {
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    Some(GRect::new(x0 - pad, y0 - pad, x1 - x0 + 2.0 * pad, y1 - y0 + 2.0 * pad))
}

fn sprite_bounds(d: &StickDraw) -> Option<GRect> {
    let t = d.transform;
    let corners = d.slices.iter().flat_map(|s| {
        let r = s.dst;
        [
            Point::new(r.x, r.y),
            Point::new(r.right(), r.y),
            Point::new(r.x, r.bottom()),
            Point::new(r.right(), r.bottom()),
        ]
        .map(|p| t.apply(p))
    });
    around(corners, 2.0)
}

/// Everything the plan paints, with room for line caps and antialiasing.
pub fn plan_bounds(p: &StickPlan) -> Option<GRect> {
    let mut b = None;
    for run in &p.trails {
        b = union(b, around(run.points.iter().copied(), run.width / 2.0 + 2.0));
    }
    if let Some(s) = &p.shadow {
        b = union(b, sprite_bounds(&s.draw));
    }
    if let Some(r) = &p.ring {
        b = union(b, around([r.center], r.radius + r.white_width.max(r.ink_width) / 2.0 + 2.0));
    }
    if let Some(s) = &p.stick {
        b = union(b, sprite_bounds(s));
    }
    if let Some(l) = &p.impact {
        b = union(b, around(l.segments.iter().flat_map(|s| [s.from, s.to]), l.halo_width / 2.0 + 2.0));
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(outer: GRect, inner: GRect) -> bool {
        outer.x <= inner.x && outer.y <= inner.y && outer.right() >= inner.right() && outer.bottom() >= inner.bottom()
    }

    #[test]
    fn bounds_cover_the_stick_the_ring_and_the_lines() {
        let area = GSize::new(800.0, 600.0);
        let mut m = Motion::new();
        let mut clock = 0.0;
        let mut step = |m: &mut Motion, pressed: bool, cursor: Point| {
            clock += 0.012;
            m.step(0.012, clock, cursor, area, true, pressed);
            clock
        };
        for _ in 0..60 {
            step(&mut m, false, Point::new(400.0, 300.0));
        }
        let now = step(&mut m, true, Point::new(400.0, 300.0));
        for _ in 0..8 {
            step(&mut m, true, Point::new(400.0, 300.0));
        }
        let p = stick::plan(&m, now);
        let b = plan_bounds(&p).expect("something to draw");
        let ring = p.ring.expect("impact ring");
        assert!(contains(
            b,
            GRect::new(ring.center.x - ring.radius, ring.center.y - ring.radius, 2.0 * ring.radius, 2.0 * ring.radius)
        ));
        // The stick reaches from the finger to the holder below the area.
        assert!(b.y < 300.0 && b.bottom() > 600.0);
        for s in p.impact.expect("impact lines").segments {
            assert!(b.x <= s.from.x.min(s.to.x) && b.right() >= s.from.x.max(s.to.x));
        }
        // Put away: nothing.
        assert_eq!(plan_bounds(&StickPlan::default()), None);
    }

    #[test]
    fn union_and_pick() {
        let a = GRect::new(0.0, 0.0, 10.0, 10.0);
        let b = GRect::new(5.0, -5.0, 10.0, 10.0);
        assert_eq!(union(Some(a), Some(b)), Some(GRect::new(0.0, -5.0, 15.0, 15.0)));
        assert_eq!(union(None, Some(b)), Some(b));
        assert_eq!(union(None, None), None);
        let mut seed = 12345;
        let mut seen = [false; 5];
        for _ in 0..200 {
            seen[pick(&mut seed, 5)] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }
}
