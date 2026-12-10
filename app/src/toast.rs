//! Toast (SPEC §6): a small glass card above the bottom of the screen under the mouse. One at a
//! time; fades in, holds 2.1 s, fades out. Click-through and never takes focus; VoiceOver reads it.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSImage, NSImageScaling, NSImageView, NSPanel, NSStatusWindowLevel, NSView,
};
use objc2_core_foundation::CGRect;
use objc2_quartz_core::CAMediaTimingFunction;

use crate::ui::{self, Weight};
use crate::util::{after_main, rect};

const HOLD: Duration = Duration::from_millis(2100);
const PAD_L: f64 = 10.0;
const PAD_R: f64 = 20.0;
const PAD_V: f64 = 10.0;
const GAP: f64 = 13.0;
const MIN_W: f64 = 250.0;
const MAX_TEXT_W: f64 = 320.0;
/// Room for the glass's shadow around the card.
const M: f64 = ui::GLASS_MARGIN;

thread_local! {
    static CURRENT: RefCell<Option<(u64, Retained<NSPanel>)>> = const { RefCell::new(None) };
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

pub fn ease_out() -> Retained<CAMediaTimingFunction> {
    // Cubic ease-out.
    CAMediaTimingFunction::functionWithControlPoints(0.33, 1.0, 0.68, 1.0)
}

/// Animate window properties: `f` runs inside an NSAnimationContext group.
pub fn animate(duration: f64, f: impl Fn(&NSAnimationContext) + 'static) {
    let block = RcBlock::new(move |ctx: std::ptr::NonNull<NSAnimationContext>| {
        // SAFETY: AppKit passes a valid context for the duration of the block.
        let ctx = unsafe { ctx.as_ref() };
        ctx.setDuration(duration);
        ctx.setTimingFunction(Some(&ease_out()));
        f(ctx);
    });
    NSAnimationContext::runAnimationGroup(&block);
}

/// Show a toast; replaces the one on screen. Main thread only.
pub fn show(title: &str, subtitle: &str, image: Option<&NSImage>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    close_current();
    let Some(screen) = ui::screen_under_mouse(mtm) else { return };
    let (panel, w, h) = build(mtm, title, subtitle, image);
    let vf = screen.visibleFrame();
    let x = vf.origin.x + (vf.size.width - w) / 2.0 - M;
    let y = vf.origin.y + 36.0 - M;
    let (fw, fh) = (w + 2.0 * M, h + 2.0 * M);
    let end = rect(x, y, fw, fh);
    // Reduce Motion: fade only.
    let slide = !ui::a11y().reduce_motion;
    panel.setFrame_display(if slide { rect(x, y - 14.0, fw, fh) } else { end }, false);
    panel.setAlphaValue(0.0);
    panel.orderFrontRegardless();
    ui::announce(&if subtitle.is_empty() { title.to_string() } else { format!("{title}, {subtitle}") });

    let id = NEXT_ID.get();
    NEXT_ID.set(id + 1);
    let p1 = panel.clone();
    animate(0.16, move |_| p1.animator().setAlphaValue(1.0));
    if slide {
        let p2 = panel.clone();
        animate(0.26, move |_| p2.animator().setFrame_display(end, true));
    }
    CURRENT.set(Some((id, panel)));
    after_main(HOLD, move || fade_out(id));
}

/// A toast at `origin` that stays, for the snapshot tool.
#[cfg(feature = "snapshot")]
pub fn snapshot(title: &str, subtitle: &str, image: Option<&NSImage>, origin: objc2_core_foundation::CGPoint) -> Option<Retained<NSPanel>> {
    let mtm = MainThreadMarker::new()?;
    let (panel, w, h) = build(mtm, title, subtitle, image);
    panel.setFrame_display(rect(origin.x - M, origin.y - M, w + 2.0 * M, h + 2.0 * M), true);
    panel.orderFrontRegardless();
    Some(panel)
}

/// The toast's panel (not yet on screen, [`M`] larger than the card on every side) and the
/// card's size: a glass card, concentric with what it leads with, so a check mark makes it a
/// capsule.
fn build(mtm: MainThreadMarker, title: &str, subtitle: &str, image: Option<&NSImage>) -> (Retained<NSPanel>, f64, f64) {
    let title_l = ui::label(mtm, title, 13.5, Weight::Semibold, &ui::text());
    let sub_l = ui::label(mtm, subtitle, 12.0, Weight::Regular, &ui::text_secondary());
    let tw = title_l.fittingSize().width.min(MAX_TEXT_W);
    let sw = if subtitle.is_empty() { 0.0 } else { sub_l.fittingSize().width.min(MAX_TEXT_W) };
    let (lead_w, lead_h, lead_r): (f64, f64, f64) = if image.is_some() { (64.0, 44.0, 8.0) } else { (36.0, 36.0, 18.0) };
    let text_h = if subtitle.is_empty() { 18.0 } else { 18.0 + 2.0 + 16.0 };
    let w = (PAD_L + lead_w + GAP + tw.max(sw) + PAD_R).max(MIN_W);
    let h = lead_h.max(text_h) + 2.0 * PAD_V;
    let radius = (lead_r + PAD_V).min(h / 2.0);

    let glass = ui::Glass::new(mtm, rect(M, M, w, h), radius, ui::Backdrop::Desktop, ui::Tone::System);
    let card = &glass.content;
    let lead_y = (h - lead_h) / 2.0;
    match image {
        Some(img) => {
            let clip = ui::rounded_view(mtm, rect(PAD_L, lead_y, lead_w, lead_h), 0, lead_r, None);
            if let Some(l) = clip.layer() {
                l.setBackgroundColor(Some(&ui::fill_strong().CGColor()));
                l.setMasksToBounds(true);
            }
            let iv = NSImageView::imageViewWithImage(img, mtm);
            iv.setImageScaling(NSImageScaling::ScaleAxesIndependently);
            iv.setFrame(fill_rect(img, rect(0.0, 0.0, lead_w, lead_h)));
            clip.addSubview(&iv);
            card.addSubview(&clip);
        }
        None => {
            let circle = ui::rounded_view(mtm, rect(PAD_L, lead_y, 36.0, 36.0), 0, 18.0, None);
            if let Some(l) = circle.layer() {
                l.setBackgroundColor(Some(&ui::accent().CGColor()));
            }
            if let Some(check) = ui::sf("checkmark", 15.0, Weight::Bold) {
                let iv = NSImageView::imageViewWithImage(&check, mtm);
                iv.setContentTintColor(Some(&objc2_app_kit::NSColor::whiteColor()));
                iv.setFrame(rect(0.0, 0.0, 36.0, 36.0));
                circle.addSubview(&iv);
            }
            card.addSubview(&circle);
        }
    }
    let tx = PAD_L + lead_w + GAP;
    let text_top = (h - text_h) / 2.0; // from the top
    title_l.setFrame(rect(tx, h - text_top - 18.0, tw, 18.0));
    card.addSubview(&title_l);
    if !subtitle.is_empty() {
        sub_l.setFrame(rect(tx, h - text_top - 36.0, sw, 16.0));
        card.addSubview(&sub_l);
    }

    let panel = ui::floating_panel(mtm, rect(0.0, 0.0, w + 2.0 * M, h + 2.0 * M), true);
    panel.setLevel(NSStatusWindowLevel);
    let container = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, w + 2.0 * M, h + 2.0 * M));
    container.addSubview(&glass.view);
    panel.setContentView(Some(&container));
    // Liquid Glass draws its own shadow.
    panel.setHasShadow(!glass.is_liquid());
    (panel, w, h)
}

/// Aspect-fill `img` into `frame` (the overflow is clipped by the parent).
fn fill_rect(img: &NSImage, frame: CGRect) -> CGRect {
    let s = img.size();
    if s.width <= 0.0 || s.height <= 0.0 {
        return frame;
    }
    let k = (frame.size.width / s.width).max(frame.size.height / s.height);
    let (w, h) = (s.width * k, s.height * k);
    rect(frame.origin.x + (frame.size.width - w) / 2.0, frame.origin.y + (frame.size.height - h) / 2.0, w, h)
}

fn fade_out(id: u64) {
    let panel = CURRENT.with_borrow(|c| c.as_ref().filter(|(cid, _)| *cid == id).map(|(_, p)| p.clone()));
    let Some(panel) = panel else { return };
    let p = panel.clone();
    animate(0.26, move |_| p.animator().setAlphaValue(0.0));
    after_main(Duration::from_millis(280), move || {
        let current = CURRENT.with_borrow(|c| c.as_ref().map(|(cid, _)| *cid));
        if current == Some(id) {
            close_current();
        }
    });
}

fn close_current() {
    if let Some((_, panel)) = CURRENT.take() {
        panel.orderOut(None);
    }
}
