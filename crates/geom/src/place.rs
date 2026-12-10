//! Window and widget placement: history window, capture toolbar, size label, magnifier, recording pill, toast.
//!
//! Everything is in points (y-down). The C# multiplies several offsets by the monitor scale `s` because WPF windows are
//! positioned in physical pixels; on the Mac everything is already in points, so `s` is dropped here.
//! Work areas / screens are given in the same y-down space as the result (convert from AppKit's y-up before calling).

use crate::types::{Point, Rect, Size, clamp};

// ---- history window ---------------------------------------------------------------------------------------------

/// Where the history window attaches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// The text caret of the paste target: `x` of its left edge, `top` and `bottom` of its rectangle.
    /// (The window goes below `bottom`; if it has to flip above, it goes above `top`, as the C# does.)
    Caret { x: f64, top: f64, bottom: f64 },
    /// The mouse position.
    Mouse { x: f64, y: f64 },
}

pub const HISTORY_MARGIN: f64 = 10.0;
pub const HISTORY_CARET_DX: f64 = 18.0;
pub const HISTORY_CARET_DY: f64 = 6.0;
pub const HISTORY_MOUSE_DY: f64 = 14.0;
pub const HISTORY_FLIP_GAP: f64 = 10.0;

/// Top-left of the history window of `size` next to `anchor`, inside `work_area` (the visible frame of the anchor's
/// screen).
///
/// Caret: `x = caret.x - 18`, `y = caret.bottom + 6`. Mouse: `x = mouse.x - w/2`, `y = mouse.y + 14`.
/// If the bottom would pass `work_area.bottom - 10`, the window goes above the anchor: `y = anchor_y - h - 10`
/// (`anchor_y` = caret top, or the mouse y). Finally clamped with a 10 margin; if the window doesn't fit, the top-left
/// margin wins.
pub fn history_window(anchor: Anchor, size: Size, work_area: Rect) -> Point {
    let m = HISTORY_MARGIN;
    let (mut x, mut y, anchor_y) = match anchor {
        Anchor::Caret { x, top, bottom } => (x - HISTORY_CARET_DX, bottom + HISTORY_CARET_DY, top),
        Anchor::Mouse { x, y } => (x - size.w / 2.0, y + HISTORY_MOUSE_DY, y),
    };
    if y + size.h > work_area.bottom() - m {
        y = anchor_y - size.h - HISTORY_FLIP_GAP;
    }
    x = clamp(x, work_area.x + m, (work_area.x + m).max(work_area.right() - size.w - m));
    y = clamp(y, work_area.y + m, (work_area.y + m).max(work_area.bottom() - size.h - m));
    Point::new(x, y)
}

// ---- capture toolbar, size label, magnifier ---------------------------------------------------------------------

pub const TOOLBAR_GAP: f64 = 14.0;
pub const TOOLBAR_MARGIN: f64 = 10.0;

/// Top-left of the toolbar `bar` for the selection `sel`, on a screen of size `screen` (origin 0,0).
///
/// Centred under the selection with a 14 gap; if it doesn't fit above the 10 bottom margin, above the selection with a
/// 14 gap; if that would be above 10, inside the bottom of the selection (`sel.bottom - bar.h - 14`). Then clamped
/// 10 from the screen edges.
pub fn toolbar(sel: Rect, bar: Size, screen: Size) -> Point {
    let m = TOOLBAR_MARGIN;
    let x = sel.x + sel.w / 2.0 - bar.w / 2.0;
    let mut y = sel.bottom() + TOOLBAR_GAP;
    if y + bar.h > screen.h - m {
        y = sel.y - TOOLBAR_GAP - bar.h;
        if y < m {
            y = sel.bottom() - bar.h - TOOLBAR_GAP;
        }
    }
    Point::new(clamp(x, m, m.max(screen.w - bar.w - m)), clamp(y, m, m.max(screen.h - bar.h - m)))
}

pub const SIZE_LABEL_GAP: f64 = 8.0;
pub const SIZE_LABEL_MARGIN: f64 = 6.0;

/// Top-left of the "W × H" size label of `label` size for the selection `sel` (in screen points, drawn rect), on a
/// screen of size `screen`: 8 above the top-left corner; inside at `top + 8` if there is no room (`y < 6`); x clamped
/// 6 from the screen edges.
pub fn size_label(sel: Rect, label: Size, screen: Size) -> Point {
    let m = SIZE_LABEL_MARGIN;
    let mut y = sel.y - label.h - SIZE_LABEL_GAP;
    if y < m {
        y = sel.y + SIZE_LABEL_GAP;
    }
    Point::new(clamp(sel.x, m, m.max(screen.w - label.w - m)), y)
}

pub const LOUPE_OFFSET: f64 = 26.0;
pub const LOUPE_EDGE: f64 = 4.0;

/// Top-left of the magnifier of size `loupe` (128 wide; tall enough to include its label) for the pointer `cursor` on
/// a screen of size `screen`: cursor + (26, 26); flips to the left and/or above the cursor (`cursor - 26 - size`) if it
/// would come within 4 of the right/bottom edge. Not clamped further (as in the C#).
pub fn magnifier(cursor: Point, loupe: Size, screen: Size) -> Point {
    let mut x = cursor.x + LOUPE_OFFSET;
    let mut y = cursor.y + LOUPE_OFFSET;
    if x + loupe.w > screen.w - LOUPE_EDGE {
        x = cursor.x - LOUPE_OFFSET - loupe.w;
    }
    if y + loupe.h > screen.h - LOUPE_EDGE {
        y = cursor.y - LOUPE_OFFSET - loupe.h;
    }
    Point::new(x, y)
}

// ---- recording pill ---------------------------------------------------------------------------------------------

/// The C# pill window has an 18-DIP transparent margin around the visible pill (room for its shadow); all of its
/// position logic is applied to that padded window box.
pub const PILL_SHADOW_MARGIN: f64 = 18.0;

/// Top-left of the **visible** pill (without the shadow margin) of size `pill` for the recorded `region`, inside
/// `work_area`. Uses the C# 18 shadow margin; see [`pill_with_margin`].
pub fn pill(region: Rect, pill: Size, work_area: Rect) -> Point {
    pill_with_margin(region, pill, work_area, PILL_SHADOW_MARGIN)
}

/// Like [`pill`] with an explicit transparent `margin` around the visible pill (0 if your pill window is exactly the
/// pill). Logic of the C# `RecordingBar.Place`, on the padded box `(pill.w + 2m) x (pill.h + 2m)`:
/// centred under the region with the box 8 inside the region's bottom (so the visible pill is `8 + margin` below... i.e.
/// 10 below the region with the default margin of 18); if the box would pass `work_area.bottom`, above the region
/// (box bottom 8 inside the region's top); if that is above `work_area.top`, inside the region's bottom edge
/// (box bottom = region bottom); x clamped so the box stays inside the work area. Returns the visible pill's origin
/// (box origin + margin).
pub fn pill_with_margin(region: Rect, pill: Size, work_area: Rect, margin: f64) -> Point {
    let w = pill.w + 2.0 * margin;
    let h = pill.h + 2.0 * margin;
    let mut x = region.x + region.w / 2.0 - w / 2.0;
    let mut y = region.bottom() - 8.0;
    if y + h > work_area.bottom() {
        y = region.y - h + 8.0;
        if y < work_area.y {
            y = region.bottom() - h;
        }
    }
    x = clamp(x, work_area.x, work_area.x.max(work_area.right() - w));
    Point::new(x + margin, y + margin)
}

// ---- toast ------------------------------------------------------------------------------------------------------

/// The C# toast window has a 24-DIP transparent margin around the card (shadow room).
pub const TOAST_SHADOW_MARGIN: f64 = 24.0;
/// Gap between the toast window's bottom and the work area's bottom.
pub const TOAST_BOTTOM_GAP: f64 = 12.0;
/// Resulting gap between the visible card and the bottom of the work area (12 + 24 = 36).
pub const TOAST_VISIBLE_BOTTOM_GAP: f64 = TOAST_BOTTOM_GAP + TOAST_SHADOW_MARGIN;

/// Top-left of the **visible** toast card of size `size`: horizontally centred in `work_area` (the visible frame of the
/// screen under the cursor), 36 above its bottom (12 + the C#'s 24 shadow margin). If your toast window carries its own
/// shadow margin `m`, subtract it from the result and add `2m` to the size.
pub fn toast(work_area: Rect, size: Size) -> Point {
    Point::new(work_area.x + (work_area.w - size.w) / 2.0, work_area.bottom() - TOAST_VISIBLE_BOTTOM_GAP - size.h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WA: Rect = Rect::new(0.0, 0.0, 1440.0, 900.0);
    const HIST: Size = Size::new(384.0, 560.0);

    #[test]
    fn history_at_caret() {
        let p = history_window(Anchor::Caret { x: 500.0, top: 200.0, bottom: 220.0 }, HIST, WA);
        assert_eq!(p, Point::new(482.0, 226.0));
    }

    #[test]
    fn history_at_mouse() {
        let p = history_window(Anchor::Mouse { x: 700.0, y: 100.0 }, HIST, WA);
        assert_eq!(p, Point::new(700.0 - 192.0, 114.0));
    }

    #[test]
    fn history_flips_above_the_caret_top() {
        // 226 + 560 > 890 -> flip: y = top - h - 10
        let p = history_window(Anchor::Caret { x: 500.0, top: 480.0, bottom: 500.0 }, HIST, WA);
        // (480 - 570 = -90 is then clamped to the 10 margin)
        assert_eq!(p, Point::new(482.0, 10.0));
        // top 700: bottom + 6 = 726 -> 726 + 560 > 890 -> y = 700 - 570 = 130
        let p = history_window(Anchor::Caret { x: 500.0, top: 700.0, bottom: 720.0 }, HIST, WA);
        assert_eq!(p, Point::new(482.0, 130.0));
    }

    #[test]
    fn history_flips_above_the_mouse() {
        let p = history_window(Anchor::Mouse { x: 700.0, y: 800.0 }, HIST, WA);
        assert_eq!(p, Point::new(508.0, 800.0 - 560.0 - 10.0));
    }

    #[test]
    fn history_exact_flip_boundary() {
        // a tall work area so the flipped position isn't clamped: y + h == bottom - margin does not flip
        let tall = Rect::new(0.0, 0.0, 1440.0, 1400.0);
        let p = history_window(Anchor::Mouse { x: 700.0, y: 816.0 }, HIST, tall);
        assert_eq!(p.y, 830.0);
        let p = history_window(Anchor::Mouse { x: 700.0, y: 817.0 }, HIST, tall);
        assert_eq!(p.y, 817.0 - 560.0 - 10.0);
    }

    #[test]
    fn history_clamps_to_the_work_area() {
        // far left: x clamped to margin
        let p = history_window(Anchor::Caret { x: 5.0, top: 100.0, bottom: 120.0 }, HIST, WA);
        assert_eq!(p.x, 10.0);
        // far right: x = W - w - 10
        let p = history_window(Anchor::Mouse { x: 1430.0, y: 100.0 }, HIST, WA);
        assert_eq!(p.x, 1440.0 - 384.0 - 10.0);
        // flip that would leave the top: clamped to 10
        let p = history_window(
            Anchor::Mouse { x: 700.0, y: 400.0 },
            Size::new(384.0, 560.0),
            Rect::new(0.0, 0.0, 1440.0, 700.0),
        );
        assert_eq!(p.y, 10.0);
        // work area with an offset origin (menu bar at the top)
        let wa = Rect::new(1440.0, 25.0, 1920.0, 1055.0);
        let p = history_window(Anchor::Mouse { x: 1450.0, y: 30.0 }, HIST, wa);
        assert_eq!(p.x, 1450.0);
        assert_eq!(p.y, 44.0);
        let p = history_window(Anchor::Mouse { x: 1440.0, y: 26.0 }, HIST, wa);
        assert_eq!(p.x, 1450.0, "clamped to origin + 10");
        // work area too small: margin wins
        let tiny = Rect::new(0.0, 0.0, 300.0, 400.0);
        let p = history_window(Anchor::Mouse { x: 100.0, y: 100.0 }, HIST, tiny);
        assert_eq!(p, Point::new(10.0, 10.0));
    }

    // ---- toolbar ----

    const SCREEN: Size = Size::new(1440.0, 900.0);
    const BAR: Size = Size::new(600.0, 48.0);

    #[test]
    fn toolbar_below_centred() {
        let p = toolbar(Rect::new(400.0, 200.0, 300.0, 200.0), BAR, SCREEN);
        assert_eq!(p, Point::new(550.0 - 300.0, 414.0));
    }

    #[test]
    fn toolbar_goes_above_when_no_room_below() {
        // bottom 850 + 14 + 48 = 912 > 890
        let p = toolbar(Rect::new(400.0, 500.0, 300.0, 350.0), BAR, SCREEN);
        assert_eq!(p, Point::new(250.0, 500.0 - 14.0 - 48.0));
        // exact fit stays below: y + h == h_screen - 10
        let p = toolbar(Rect::new(400.0, 500.0, 300.0, 328.0), BAR, SCREEN);
        assert_eq!(p.y, 842.0);
        let p = toolbar(Rect::new(400.0, 500.0, 300.0, 329.0), BAR, SCREEN);
        assert_eq!(p.y, 438.0);
    }

    #[test]
    fn toolbar_inside_the_bottom_when_neither_fits() {
        // full-screen selection
        let p = toolbar(Rect::new(0.0, 0.0, 1440.0, 900.0), BAR, SCREEN);
        assert_eq!(p, Point::new(420.0, 900.0 - 48.0 - 14.0));
        // tall selection with small top gap: above would be y = 30 - 14 - 48 < 10
        let p = toolbar(Rect::new(100.0, 30.0, 300.0, 850.0), BAR, SCREEN);
        assert_eq!(p.y, 880.0 - 48.0 - 14.0);
    }

    #[test]
    fn toolbar_clamps_x() {
        let p = toolbar(Rect::new(0.0, 100.0, 50.0, 50.0), BAR, SCREEN);
        assert_eq!(p.x, 10.0);
        let p = toolbar(Rect::new(1400.0, 100.0, 40.0, 50.0), BAR, SCREEN);
        assert_eq!(p.x, 1440.0 - 600.0 - 10.0);
        // bar wider than the screen: left margin wins
        let p = toolbar(Rect::new(100.0, 100.0, 50.0, 50.0), Size::new(2000.0, 48.0), SCREEN);
        assert_eq!(p.x, 10.0);
    }

    // ---- size label ----

    #[test]
    fn size_label_above_the_corner() {
        let label = Size::new(80.0, 22.0);
        let p = size_label(Rect::new(300.0, 200.0, 100.0, 100.0), label, SCREEN);
        assert_eq!(p, Point::new(300.0, 200.0 - 22.0 - 8.0));
    }

    #[test]
    fn size_label_inside_when_no_room_above() {
        let label = Size::new(80.0, 22.0);
        // 30 - 22 - 8 = 0 < 6
        let p = size_label(Rect::new(300.0, 30.0, 100.0, 100.0), label, SCREEN);
        assert_eq!(p.y, 38.0);
        // exactly 6 stays above: y = 36 - 22 - 8 = 6
        let p = size_label(Rect::new(300.0, 36.0, 100.0, 100.0), label, SCREEN);
        assert_eq!(p.y, 6.0);
    }

    #[test]
    fn size_label_clamps_x() {
        let label = Size::new(80.0, 22.0);
        assert_eq!(size_label(Rect::new(0.0, 200.0, 100.0, 100.0), label, SCREEN).x, 6.0);
        assert_eq!(size_label(Rect::new(1430.0, 200.0, 10.0, 100.0), label, SCREEN).x, 1440.0 - 80.0 - 6.0);
    }

    // ---- magnifier ----

    #[test]
    fn magnifier_follows_cursor() {
        let loupe = Size::new(128.0, 160.0);
        assert_eq!(magnifier(Point::new(300.0, 300.0), loupe, SCREEN), Point::new(326.0, 326.0));
    }

    #[test]
    fn magnifier_flips_near_edges() {
        let loupe = Size::new(128.0, 160.0);
        // right: 1300 + 26 + 128 = 1454 > 1436 -> left of the cursor
        let p = magnifier(Point::new(1300.0, 300.0), loupe, SCREEN);
        assert_eq!(p, Point::new(1300.0 - 26.0 - 128.0, 326.0));
        // bottom: 800 + 26 + 160 = 986 > 896 -> above
        let p = magnifier(Point::new(300.0, 800.0), loupe, SCREEN);
        assert_eq!(p, Point::new(326.0, 800.0 - 26.0 - 160.0));
        // both
        let p = magnifier(Point::new(1400.0, 880.0), loupe, SCREEN);
        assert_eq!(p, Point::new(1400.0 - 154.0, 880.0 - 186.0));
        // exact fit within 4 of the edge does not flip: x + 128 == 1436
        let p = magnifier(Point::new(1436.0 - 128.0 - 26.0, 100.0), loupe, SCREEN);
        assert_eq!(p.x, 1436.0 - 128.0);
    }

    // ---- pill ----

    const PILL: Size = Size::new(280.0, 44.0);

    #[test]
    fn pill_below_the_region() {
        let region = Rect::new(400.0, 200.0, 600.0, 300.0);
        let p = pill(region, PILL, WA);
        // visible pill 10 below the region, centred
        assert_eq!(p, Point::new(700.0 - 140.0, 510.0));
    }

    #[test]
    fn pill_above_when_the_bottom_does_not_fit() {
        let region = Rect::new(400.0, 400.0, 600.0, 440.0);
        // window box: h = 80, y = 840 - 8 = 832, 832 + 80 = 912 > 900 -> above: y = 400 - 80 + 8 = 328; visible 346
        let p = pill(region, PILL, WA);
        assert_eq!(p, Point::new(560.0, 346.0));
        // visible pill sits 10 above the region top
        assert_eq!(p.y + PILL.h, region.y - 10.0);
    }

    #[test]
    fn pill_inside_the_bottom_edge_when_neither_fits() {
        let region = Rect::new(100.0, 5.0, 600.0, 890.0);
        let p = pill(region, PILL, WA);
        // box y = region.bottom - h = 895 - 80 = 815 -> visible 833
        assert_eq!(p.y, 833.0);
        assert_eq!(p.y + PILL.h + PILL_SHADOW_MARGIN, region.bottom());
    }

    #[test]
    fn pill_x_clamps_the_padded_box_to_the_work_area() {
        // region at the far left: box x clamps to 0 -> visible x = 18
        let p = pill(Rect::new(0.0, 100.0, 100.0, 100.0), PILL, WA);
        assert_eq!(p.x, 18.0);
        // far right
        let p = pill(Rect::new(1380.0, 100.0, 60.0, 100.0), PILL, WA);
        assert_eq!(p.x, 1440.0 - (280.0 + 36.0) + 18.0);
        // without a margin the pill can touch the edge
        let p = pill_with_margin(Rect::new(0.0, 100.0, 100.0, 100.0), PILL, WA, 0.0);
        assert_eq!(p.x, 0.0);
        assert_eq!(p.y, 100.0 + 100.0 - 8.0);
    }

    #[test]
    fn pill_respects_work_area_origin() {
        let wa = Rect::new(1440.0, 25.0, 1920.0, 1055.0);
        let p = pill(Rect::new(1500.0, 100.0, 400.0, 300.0), PILL, wa);
        assert_eq!(p.x, 1700.0 - 140.0);
        assert_eq!(p.y, 410.0);
        // above fails because of the work area top (menu bar): falls back inside
        let p = pill(Rect::new(1500.0, 40.0, 400.0, 1030.0), PILL, wa);
        assert_eq!(p.y, 1070.0 - 80.0 + 18.0);
    }

    // ---- toast ----

    #[test]
    fn toast_bottom_centre() {
        let p = toast(WA, Size::new(300.0, 64.0));
        assert_eq!(p, Point::new(570.0, 900.0 - 36.0 - 64.0));
        let wa = Rect::new(1440.0, 25.0, 1920.0, 1055.0);
        let p = toast(wa, Size::new(250.0, 64.0));
        assert_eq!(p, Point::new(1440.0 + 835.0, 1080.0 - 36.0 - 64.0));
    }
}
