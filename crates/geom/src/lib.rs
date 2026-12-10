//! Pure, platform-independent geometry and motion maths for Stash on macOS.
//!
//! Renderer-agnostic: the app draws with CoreGraphics from the data computed here. Coordinates are `f64` points,
//! y-down, origin top-left of the relevant area (like WPF). Nothing here is platform specific.
//!
//! # API overview
//!
//! * [`types`]: [`Point`], [`Size`], [`Rect`] (`new`, `from_points`, `left/top/right/bottom`, `center`, half-open
//!   `contains`, `translated`, `inflated`, `clamp_to`), [`Rgba`], [`Affine`] (`translate`, `rotate`,
//!   `rotate_degrees`, `scale`, `compose` = outer∘inner like nested WPF `PushTransform`, `then`, `apply`,
//!   `apply_vector`, `inverse`, `to_array` in `CGAffineTransform` order), `clamp` (non-panicking), `round_half_even`.
//! * [`stick`]: the pointer stick.
//!   * `Motion::new()`, `reset()`, `step(dt, now, cursor, area, inside, pressed) -> bool` (true = redraw), plus
//!     `press()` / `release()` for clicks that start and end between two frames, `is_down()`.
//!   * `plan(&Motion, now) -> StickPlan { trails, shadow, ring, stick, impact }`, drawn in that order.
//!     Trails are [`stick::TrailRun`]s (all white edge runs first, then all red ink runs; quantised alpha level out of
//!     24 with the colour alpha applied; points and a quadratic-Bézier-through-midpoints [`stick::PathSeg`] path).
//!     The shadow and the stick are a [`stick::StickDraw`] (an [`Affine`] plus [`stick::Slice`]s: source rect in sprite
//!     pixels of the 164×1012 `pointer-stick.png`, destination rect in sprite-local coordinates, already extended and
//!     1 px taller). The ring and the 7 impact lines carry widths, colours and opacity.
//!   * constants: `SLAM_TIME`, `MIN_CONTACT`, `IMPACT_LIFE`, `TRAIL_HOLD`, `TRAIL_FADE`, `LIFT_TAU`, `DRAW_AFTER`,
//!     `POINT_SPACING`, colours `INK`, `TRAIL_INK_COLOR`, sprite measurements (`PAD_X`, `PAD_Y`, `HAND_END`, ...).
//! * [`annot`]: capture overlay maths.
//!   * [`annot::SizeLevel`] (`pen_width`, `highlighter_height/width`, `rect_stroke`, `arrow_t`, `text_font`,
//!     `pixelate_block`, `toolbar_dot`), [`annot::Tool`], [`annot::CursorKind`].
//!   * `arrow_polygon(a, b, pen_size) -> Option<[Point; 7]>` (None under 4 long), `arrow_preview` (None under 1).
//!   * `pixelate_blocks(bgra, stride, img_w, img_h, (x, y, w, h) px, block) -> Vec<PixelBlock>` (average colour in
//!     **BGR** order, partial edge blocks kept; `PixelBlock::rgb()` swaps), `pixelate_rect_px` (points to px rect).
//!   * selection: `normalize`, `clamp_to`, [`annot::Handle`] (8), `handle_points`, `hit_handle(sel, p, radius)`,
//!     `resize_by(sel_at_down, handle, delta, bounds)` (the exact C# drag), `resize(sel, handle, p, bounds)`
//!     (absolute pointer), `move_clamped`, `cursor_kind(sel, p, tool)`, `to_px`.
//! * [`place`]: `history_window(Anchor, size, work_area)`, `toolbar(sel, bar, screen)`, `size_label(sel, label,
//!   screen)`, `magnifier(cursor, loupe, screen)`, `pill(region, pill, work_area)` (returns the VISIBLE pill origin; the
//!   C# window's 18 shadow margin is accounted for) and `toast(work_area, size)` (returns the VISIBLE card origin; the
//!   C# 24 shadow margin + 12 gap = 36 above the bottom). The monitor scale `s` of the C# is dropped: the Mac works in
//!   points throughout.
//! * [`corner`]: `continuous_rect(rect, radius) -> Vec<Seg>`, Apple's continuous ("squircle") rounded rectangle.

pub mod annot;
pub mod corner;
pub mod place;
pub mod stick;
pub mod types;

pub use types::{Affine, Point, Rect, Rgba, Size};
