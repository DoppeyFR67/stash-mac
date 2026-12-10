//! Capture overlay maths: per-size tool constants, the arrow polygon, pixelation, and selection editing (normalise,
//! clamp, handles, hit-testing, resize with flipping, move, cursor choice).
//!
//! The C# keeps the selection in integer physical pixels of the monitor and hit-tests handles in DIPs. Here every
//! function works in whatever single coordinate space you pass in (`sel`, points and `bounds` must agree): pass
//! physical pixels for `normalize`, `resize*`, `move_clamped`; pass view points for `handle_points`, `hit_handle` and
//! `cursor_kind`, as the C# does (handle radius 9 is in the unit of the space you use).

use crate::types::{Point, Rect, Size, clamp, round_half_even};

/// Thin / Medium (default) / Thick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SizeLevel {
    Thin,
    #[default]
    Medium,
    Thick,
}

impl SizeLevel {
    pub const ALL: [SizeLevel; 3] = [SizeLevel::Thin, SizeLevel::Medium, SizeLevel::Thick];

    pub fn index(self) -> usize {
        self as usize
    }

    /// Pen width, points.
    pub fn pen_width(self) -> f64 {
        [2.5, 4.0, 7.0][self.index()]
    }

    /// Highlighter tip height, points.
    pub fn highlighter_height(self) -> f64 {
        [12.0, 20.0, 30.0][self.index()]
    }

    /// Highlighter tip width: 0.4 x the height.
    pub fn highlighter_width(self) -> f64 {
        self.highlighter_height() * 0.4
    }

    /// Rectangle stroke width: pen width + 0.5 (3 / 4.5 / 7.5).
    pub fn rect_stroke(self) -> f64 {
        self.pen_width() + 0.5
    }

    /// Arrow thickness `t`: pen width + 1 (3.5 / 5 / 8).
    pub fn arrow_t(self) -> f64 {
        self.pen_width() + 1.0
    }

    /// Text font size, points.
    pub fn text_font(self) -> f64 {
        [18.0, 26.0, 38.0][self.index()]
    }

    /// Pixelate block edge in physical pixels.
    pub fn pixelate_block(self) -> usize {
        [8, 14, 22][self.index()]
    }

    /// Diameter of the dot shown on the toolbar button, points.
    pub fn toolbar_dot(self) -> f64 {
        [4.0, 7.0, 11.0][self.index()]
    }
}

/// Corner radius of the Rect tool.
pub const RECT_RADIUS: f64 = 3.0;
/// Drop shadow of Arrow, Rect and Text: blur, y offset (down), opacity.
pub const SHAPE_SHADOW_BLUR: f64 = 6.0;
pub const SHAPE_SHADOW_OFFSET_Y: f64 = 1.5;
pub const SHAPE_SHADOW_OPACITY: f64 = 0.35;
/// A shape whose drag is shorter than this (points) is discarded.
pub const MIN_SHAPE_LEN: f64 = 4.0;
/// A finished selection smaller than this in either direction (physical px) is discarded.
pub const MIN_SELECTION_PX: f64 = 3.0;
/// Pointer movement that turns a click into a drag, points.
pub const DRAG_THRESHOLD: f64 = 4.0;
/// Handle hit radius and drawn diameter.
pub const HANDLE_HIT_RADIUS: f64 = 9.0;
pub const HANDLE_DIAMETER: f64 = 10.0;
/// Text editor origin: `(click.x, click.y - TEXT_TOP_FACTOR * font)`.
pub const TEXT_TOP_FACTOR: f64 = 0.7;

/// The seven tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Select,
    Pen,
    Highlighter,
    Arrow,
    Rect,
    Text,
    Pixelate,
}

/// Which mouse cursor to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Crosshair,
    Arrow,
    IBeam,
    /// Move the selection (open hand / SizeAll).
    Move,
    /// North-west / south-east diagonal.
    ResizeNwse,
    /// North-east / south-west diagonal.
    ResizeNesw,
    /// Up-down.
    ResizeNs,
    /// Left-right.
    ResizeEw,
}

/// `v * k` rounded half to even (the C# `ToPx`: DIPs to physical px with `Math.Round`).
pub fn to_px(v: f64, k: f64) -> f64 {
    round_half_even(v * k)
}

// ---- selection --------------------------------------------------------------------------------------------------

/// The 8 selection handles, in the C# index order: clockwise from the top-left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::TopLeft,
        Handle::Top,
        Handle::TopRight,
        Handle::Right,
        Handle::BottomRight,
        Handle::Bottom,
        Handle::BottomLeft,
        Handle::Left,
    ];

    /// The C# handle index 0..=7.
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Option<Handle> {
        Handle::ALL.get(i).copied()
    }

    fn moves_left(self) -> bool {
        matches!(self, Handle::TopLeft | Handle::BottomLeft | Handle::Left)
    }
    fn moves_right(self) -> bool {
        matches!(self, Handle::TopRight | Handle::Right | Handle::BottomRight)
    }
    fn moves_top(self) -> bool {
        matches!(self, Handle::TopLeft | Handle::Top | Handle::TopRight)
    }
    fn moves_bottom(self) -> bool {
        matches!(self, Handle::BottomRight | Handle::Bottom | Handle::BottomLeft)
    }
}

/// The rectangle spanned by two corners, each clamped to `0..=bounds`, at least 1 x 1 (the C# `Normalize`).
/// As in the C#, the minimum size is applied after clamping, so a rectangle at the far edge can overhang by 1.
pub fn normalize(a: Point, b: Point, bounds: Size) -> Rect {
    let l = clamp(a.x.min(b.x), 0.0, bounds.w);
    let r = clamp(a.x.max(b.x), 0.0, bounds.w);
    let t = clamp(a.y.min(b.y), 0.0, bounds.h);
    let bt = clamp(a.y.max(b.y), 0.0, bounds.h);
    Rect::new(l, t, (r - l).max(1.0), (bt - t).max(1.0))
}

/// Moves the edges of `sel` inside `bounds` (see [`Rect::clamp_to`]).
pub fn clamp_to(sel: Rect, bounds: Rect) -> Rect {
    sel.clamp_to(bounds)
}

/// Handle centres: corners and edge midpoints, in [`Handle::ALL`] order.
pub fn handle_points(sel: Rect) -> [Point; 8] {
    let (l, t, r, b) = (sel.left(), sel.top(), sel.right(), sel.bottom());
    let (cx, cy) = (l + sel.w / 2.0, t + sel.h / 2.0);
    [
        Point::new(l, t),
        Point::new(cx, t),
        Point::new(r, t),
        Point::new(r, cy),
        Point::new(r, b),
        Point::new(cx, b),
        Point::new(l, b),
        Point::new(l, cy),
    ]
}

/// The first handle (in index order) within `radius` of `p` (distance `<= radius`).
/// The caller decides whether handles are active (a selection exists and the Select tool is on).
pub fn hit_handle(sel: Rect, p: Point, radius: f64) -> Option<Handle> {
    handle_points(sel).iter().position(|h| h.distance(p) <= radius).and_then(Handle::from_index)
}

/// Drags `handle` of `sel_at_down` by `delta` (pointer position minus pointer position at mouse-down; rounded to whole
/// units like the C#) and normalises against `bounds`. Dragging an edge past the opposite edge flips the rectangle.
pub fn resize_by(sel_at_down: Rect, handle: Handle, delta: Point, bounds: Size) -> Rect {
    let dx = round_half_even(delta.x);
    let dy = round_half_even(delta.y);
    let (mut l, mut t, mut r, mut b) =
        (sel_at_down.left(), sel_at_down.top(), sel_at_down.right(), sel_at_down.bottom());
    if handle.moves_left() {
        l += dx;
    }
    if handle.moves_right() {
        r += dx;
    }
    if handle.moves_top() {
        t += dy;
    }
    if handle.moves_bottom() {
        b += dy;
    }
    normalize(Point::new(l, t), Point::new(r, b), bounds)
}

/// Like [`resize_by`], but with the pointer position `p` instead of a delta: the dragged edge(s) go to `p`
/// (as if the handle had been grabbed exactly at its centre).
pub fn resize(sel: Rect, handle: Handle, p: Point, bounds: Size) -> Rect {
    let h = handle_points(sel)[handle.index()];
    resize_by(sel, handle, p - h, bounds)
}

/// Moves `sel_at_down` by `delta` (rounded), keeping it fully inside `0..bounds`.
pub fn move_clamped(sel_at_down: Rect, delta: Point, bounds: Size) -> Rect {
    let x = clamp(sel_at_down.x + round_half_even(delta.x), 0.0, bounds.w - sel_at_down.w);
    let y = clamp(sel_at_down.y + round_half_even(delta.y), 0.0, bounds.h - sel_at_down.h);
    Rect::new(x, y, sel_at_down.w, sel_at_down.h)
}

/// Which cursor to show at `p` with an existing selection `sel` (in the same space as `p`).
/// Select tool: handles give resize cursors, inside gives Move, outside Crosshair. Text tool: IBeam inside, Arrow
/// outside. Every other tool: Crosshair.
pub fn cursor_kind(sel: Rect, p: Point, tool: Tool) -> CursorKind {
    match tool {
        Tool::Select => match hit_handle(sel, p, HANDLE_HIT_RADIUS) {
            Some(Handle::TopLeft | Handle::BottomRight) => CursorKind::ResizeNwse,
            Some(Handle::TopRight | Handle::BottomLeft) => CursorKind::ResizeNesw,
            Some(Handle::Top | Handle::Bottom) => CursorKind::ResizeNs,
            Some(Handle::Left | Handle::Right) => CursorKind::ResizeEw,
            None if sel.contains(p) => CursorKind::Move,
            None => CursorKind::Crosshair,
        },
        Tool::Text => {
            if sel.contains(p) {
                CursorKind::IBeam
            } else {
                CursorKind::Arrow
            }
        }
        _ => CursorKind::Crosshair,
    }
}

// ---- arrow ------------------------------------------------------------------------------------------------------

/// The tapered arrow polygon from tail `a` to tip `b` for a pen of `pen_size` (thickness `t = pen_size + 1`), 7 points
/// in order: tail+, neck+, base+, tip, base-, neck-, tail- (where `+` is along the normal `(-v.y, v.x)`).
/// Fill it and stroke it 1 wide with round joins in the same colour. `None` if the drag is shorter than
/// [`MIN_SHAPE_LEN`] (the shape would be discarded on release).
pub fn arrow_polygon(a: Point, b: Point, pen_size: f64) -> Option<[Point; 7]> {
    if (b - a).length() < MIN_SHAPE_LEN {
        return None;
    }
    arrow_preview(a, b, pen_size)
}

/// Same as [`arrow_polygon`] but for the live preview while dragging: only a degenerate (< 1 long) drag gives `None`.
pub fn arrow_preview(a: Point, b: Point, pen_size: f64) -> Option<[Point; 7]> {
    let t = pen_size + 1.0;
    let v = b - a;
    let len = v.length();
    if len < 1.0 {
        return None;
    }
    let v = v / len;
    let n = Point::new(-v.y, v.x);
    let head = (len * 0.6).min((t * 4.2).max(15.0));
    let half_head = head * 0.6;
    let tail = t * 0.3;
    let neck = t * 0.7;
    let neck_point = b - v * (head * 0.85);
    let head_base = b - v * head;
    Some([
        a + n * tail,
        neck_point + n * neck,
        head_base + n * half_head,
        b,
        head_base - n * half_head,
        neck_point - n * neck,
        a - n * tail,
    ])
}

// ---- pixelate ---------------------------------------------------------------------------------------------------

/// One pixelated block: its rectangle in image physical pixels and its average colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelBlock {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    /// Average colour in **B, G, R** order (the order of the BGRA source), integer-truncated like the C#.
    pub bgr: [u8; 3],
}

impl PixelBlock {
    /// The same colour as `[r, g, b]`.
    pub fn rgb(&self) -> [u8; 3] {
        [self.bgr[2], self.bgr[1], self.bgr[0]]
    }
}

/// Converts a rectangle in points to the physical-pixel rectangle `(x, y, w, h)` the pixelation covers: floor of the
/// top-left, ceil of the bottom-right, clamped to the image. `None` if smaller than 2 px in either direction.
pub fn pixelate_rect_px(r: Rect, k: f64, img_w: usize, img_h: usize) -> Option<(usize, usize, usize, usize)> {
    let cl = |v: f64, max: usize| clamp(v, 0.0, max as f64) as usize;
    let x0 = cl((r.x * k).floor(), img_w);
    let y0 = cl((r.y * k).floor(), img_h);
    let x1 = cl((r.right() * k).ceil(), img_w);
    let y1 = cl((r.bottom() * k).ceil(), img_h);
    if x1 < x0 + 2 || y1 < y0 + 2 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// Pixelates `rect_px = (x, y, w, h)` (physical px) of the **original** BGRA image (`stride` bytes per row): blocks of
/// `block` x `block` aligned to the rectangle's top-left, each the average B, G, R of its pixels; partial blocks at the
/// right and bottom edge average only the pixels they cover and keep their partial size. Blocks come in row-major order
/// with absolute image coordinates. The rectangle is clamped to the image; if it ends up under 2 px in either
/// direction (or `block` is 0) the result is empty, like the C# which ignores such selections.
pub fn pixelate_blocks(
    bgra: &[u8],
    stride: usize,
    img_w: usize,
    img_h: usize,
    rect_px: (usize, usize, usize, usize),
    block: usize,
) -> Vec<PixelBlock> {
    let (rx, ry, rw, rh) = rect_px;
    let x0 = rx.min(img_w);
    let y0 = ry.min(img_h);
    let x1 = rx.saturating_add(rw).min(img_w);
    let y1 = ry.saturating_add(rh).min(img_h);
    if block == 0 || x1 < x0 + 2 || y1 < y0 + 2 {
        return Vec::new();
    }
    let (pw, ph) = (x1 - x0, y1 - y0);
    let mut out = Vec::with_capacity(pw.div_ceil(block) * ph.div_ceil(block));
    for cy in 0..ph.div_ceil(block) {
        let sy0 = y0 + cy * block;
        let sy1 = (sy0 + block).min(y1);
        for cx in 0..pw.div_ceil(block) {
            let sx0 = x0 + cx * block;
            let sx1 = (sx0 + block).min(x1);
            let (mut sb, mut sg, mut sr) = (0u64, 0u64, 0u64);
            let mut n = 0u64;
            for y in sy0..sy1 {
                let row = y * stride;
                for x in sx0..sx1 {
                    let o = row + x * 4;
                    if let Some(px) = bgra.get(o..o + 3) {
                        sb += u64::from(px[0]);
                        sg += u64::from(px[1]);
                        sr += u64::from(px[2]);
                        n += 1;
                    }
                }
            }
            let n = n.max(1);
            out.push(PixelBlock {
                x: sx0,
                y: sy0,
                w: sx1 - sx0,
                h: sy1 - sy0,
                bgr: [(sb / n) as u8, (sg / n) as u8, (sr / n) as u8],
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn size_tables() {
        use SizeLevel::*;
        assert_eq!([Thin, Medium, Thick].map(|s| s.pen_width()), [2.5, 4.0, 7.0]);
        assert_eq!([Thin, Medium, Thick].map(|s| s.highlighter_height()), [12.0, 20.0, 30.0]);
        assert!(approx(Thin.highlighter_width(), 4.8) && approx(Thick.highlighter_width(), 12.0));
        assert_eq!([Thin, Medium, Thick].map(|s| s.rect_stroke()), [3.0, 4.5, 7.5]);
        assert_eq!([Thin, Medium, Thick].map(|s| s.arrow_t()), [3.5, 5.0, 8.0]);
        assert_eq!([Thin, Medium, Thick].map(|s| s.text_font()), [18.0, 26.0, 38.0]);
        assert_eq!([Thin, Medium, Thick].map(|s| s.pixelate_block()), [8, 14, 22]);
        assert_eq!([Thin, Medium, Thick].map(|s| s.toolbar_dot()), [4.0, 7.0, 11.0]);
        assert_eq!(SizeLevel::default(), Medium);
        assert_eq!(RECT_RADIUS, 3.0);
    }

    // ---- selection ----

    const B: Size = Size::new(1000.0, 800.0);

    #[test]
    fn normalize_orders_and_clamps() {
        let r = normalize(Point::new(300.0, 400.0), Point::new(100.0, 50.0), B);
        assert_eq!(r, Rect::new(100.0, 50.0, 200.0, 350.0));
        let r = normalize(Point::new(-50.0, 700.0), Point::new(1200.0, 900.0), B);
        assert_eq!(r, Rect::new(0.0, 700.0, 1000.0, 100.0));
        // a click without drag still has size 1
        let r = normalize(Point::new(10.0, 10.0), Point::new(10.0, 10.0), B);
        assert_eq!(r, Rect::new(10.0, 10.0, 1.0, 1.0));
    }

    #[test]
    fn handle_points_order() {
        let p = handle_points(Rect::new(10.0, 20.0, 100.0, 60.0));
        assert_eq!(
            p,
            [
                Point::new(10.0, 20.0),
                Point::new(60.0, 20.0),
                Point::new(110.0, 20.0),
                Point::new(110.0, 50.0),
                Point::new(110.0, 80.0),
                Point::new(60.0, 80.0),
                Point::new(10.0, 80.0),
                Point::new(10.0, 50.0),
            ]
        );
        assert_eq!(Handle::BottomRight.index(), 4);
        assert_eq!(Handle::from_index(7), Some(Handle::Left));
        assert_eq!(Handle::from_index(8), None);
    }

    #[test]
    fn hit_handle_radius_and_order() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        assert_eq!(hit_handle(sel, Point::new(100.0, 100.0), 9.0), Some(Handle::TopLeft));
        assert_eq!(hit_handle(sel, Point::new(108.0, 100.0), 9.0), Some(Handle::TopLeft));
        assert_eq!(hit_handle(sel, Point::new(109.0, 100.0), 9.0), Some(Handle::TopLeft), "<= radius");
        assert_eq!(hit_handle(sel, Point::new(109.1, 100.0), 9.0), None);
        assert_eq!(hit_handle(sel, Point::new(200.0, 100.0), 9.0), Some(Handle::Top));
        assert_eq!(hit_handle(sel, Point::new(300.0, 150.0), 9.0), Some(Handle::Right));
        assert_eq!(hit_handle(sel, Point::new(200.0, 200.0), 9.0), Some(Handle::Bottom));
        assert_eq!(hit_handle(sel, Point::new(100.0, 150.0), 9.0), Some(Handle::Left));
        assert_eq!(hit_handle(sel, Point::new(200.0, 150.0), 9.0), None, "the middle is not a handle");
        // tiny selection: overlapping handles resolve to the lowest index
        let tiny = Rect::new(50.0, 50.0, 4.0, 4.0);
        assert_eq!(hit_handle(tiny, Point::new(52.0, 52.0), 9.0), Some(Handle::TopLeft));
    }

    #[test]
    fn resize_edges_and_corners() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        let d = Point::new(10.0, -20.0);
        assert_eq!(resize_by(sel, Handle::Right, d, B), Rect::new(100.0, 100.0, 210.0, 100.0));
        assert_eq!(resize_by(sel, Handle::Left, d, B), Rect::new(110.0, 100.0, 190.0, 100.0));
        assert_eq!(resize_by(sel, Handle::Top, d, B), Rect::new(100.0, 80.0, 200.0, 120.0));
        assert_eq!(resize_by(sel, Handle::Bottom, d, B), Rect::new(100.0, 100.0, 200.0, 80.0));
        assert_eq!(resize_by(sel, Handle::TopLeft, d, B), Rect::new(110.0, 80.0, 190.0, 120.0));
        assert_eq!(resize_by(sel, Handle::BottomRight, d, B), Rect::new(100.0, 100.0, 210.0, 80.0));
        assert_eq!(resize_by(sel, Handle::TopRight, d, B), Rect::new(100.0, 80.0, 210.0, 120.0));
        assert_eq!(resize_by(sel, Handle::BottomLeft, d, B), Rect::new(110.0, 100.0, 190.0, 80.0));
    }

    #[test]
    fn resize_flips_when_dragged_past_the_opposite_edge() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        // drag the right edge 250 left of its start: x = 50 < left 100 -> flips
        let r = resize_by(sel, Handle::Right, Point::new(-250.0, 0.0), B);
        assert_eq!(r, Rect::new(50.0, 100.0, 50.0, 100.0));
        // drag the top-left corner past the bottom-right
        let r = resize_by(sel, Handle::TopLeft, Point::new(250.0, 150.0), B);
        assert_eq!(r, Rect::new(300.0, 200.0, 50.0, 50.0));
        // drag the bottom edge above the top
        let r = resize_by(sel, Handle::Bottom, Point::new(0.0, -130.0), B);
        assert_eq!(r, Rect::new(100.0, 70.0, 200.0, 30.0));
        // collapsing exactly onto the opposite edge keeps a 1 px sliver
        let r = resize_by(sel, Handle::Right, Point::new(-200.0, 0.0), B);
        assert_eq!(r, Rect::new(100.0, 100.0, 1.0, 100.0));
    }

    #[test]
    fn resize_clamps_to_bounds() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        let r = resize_by(sel, Handle::BottomRight, Point::new(5000.0, 5000.0), B);
        assert_eq!(r, Rect::new(100.0, 100.0, 900.0, 700.0));
        let r = resize_by(sel, Handle::TopLeft, Point::new(-5000.0, -5000.0), B);
        assert_eq!(r, Rect::new(0.0, 0.0, 300.0, 200.0));
    }

    #[test]
    fn resize_with_absolute_pointer() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        // edge handle ignores the other axis
        assert_eq!(resize(sel, Handle::Right, Point::new(400.0, 999.0), B), Rect::new(100.0, 100.0, 300.0, 100.0));
        assert_eq!(resize(sel, Handle::TopLeft, Point::new(50.0, 40.0), B), Rect::new(50.0, 40.0, 250.0, 160.0));
        assert_eq!(resize(sel, Handle::Left, Point::new(350.0, 0.0), B), Rect::new(300.0, 100.0, 50.0, 100.0));
    }

    #[test]
    fn move_is_clamped_to_bounds() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        assert_eq!(move_clamped(sel, Point::new(30.0, -20.0), B), Rect::new(130.0, 80.0, 200.0, 100.0));
        assert_eq!(move_clamped(sel, Point::new(-500.0, -500.0), B), Rect::new(0.0, 0.0, 200.0, 100.0));
        assert_eq!(move_clamped(sel, Point::new(5000.0, 5000.0), B), Rect::new(800.0, 700.0, 200.0, 100.0));
        // deltas are rounded half to even
        assert_eq!(move_clamped(sel, Point::new(2.5, 3.5), B).origin(), Point::new(102.0, 104.0));
    }

    #[test]
    fn cursor_kinds() {
        let sel = Rect::new(100.0, 100.0, 200.0, 100.0);
        let k = |x, y, t| cursor_kind(sel, Point::new(x, y), t);
        assert_eq!(k(100.0, 100.0, Tool::Select), CursorKind::ResizeNwse);
        assert_eq!(k(300.0, 200.0, Tool::Select), CursorKind::ResizeNwse);
        assert_eq!(k(300.0, 100.0, Tool::Select), CursorKind::ResizeNesw);
        assert_eq!(k(100.0, 200.0, Tool::Select), CursorKind::ResizeNesw);
        assert_eq!(k(200.0, 100.0, Tool::Select), CursorKind::ResizeNs);
        assert_eq!(k(200.0, 200.0, Tool::Select), CursorKind::ResizeNs);
        assert_eq!(k(100.0, 150.0, Tool::Select), CursorKind::ResizeEw);
        assert_eq!(k(300.0, 150.0, Tool::Select), CursorKind::ResizeEw);
        assert_eq!(k(200.0, 150.0, Tool::Select), CursorKind::Move);
        assert_eq!(k(500.0, 500.0, Tool::Select), CursorKind::Crosshair);
        assert_eq!(k(200.0, 150.0, Tool::Text), CursorKind::IBeam);
        assert_eq!(k(500.0, 500.0, Tool::Text), CursorKind::Arrow);
        for t in [Tool::Pen, Tool::Highlighter, Tool::Arrow, Tool::Rect, Tool::Pixelate] {
            assert_eq!(k(200.0, 150.0, t), CursorKind::Crosshair);
            assert_eq!(k(100.0, 100.0, t), CursorKind::Crosshair, "no handles with other tools");
        }
        // inside is half-open: the right/bottom edge exactly is outside (away from handles)
        let wide = Rect::new(0.0, 0.0, 100.0, 100.0);
        assert_eq!(cursor_kind(wide, Point::new(50.0, 100.0), Tool::Text), CursorKind::Arrow);
    }

    #[test]
    fn to_px_rounds_half_even() {
        assert_eq!(to_px(1.25, 2.0), 2.0); // 2.5 -> 2
        assert_eq!(to_px(1.75, 2.0), 4.0); // 3.5 -> 4
        assert_eq!(to_px(10.2, 2.0), 20.0);
    }

    // ---- arrow ----

    #[test]
    fn arrow_known_case() {
        // horizontal arrow, length 100, pen 4 -> t = 5
        let a = Point::new(10.0, 20.0);
        let b = Point::new(110.0, 20.0);
        let p = arrow_polygon(a, b, 4.0).unwrap();
        // v = (1, 0), n = (0, 1); head = min(60, max(15, 21)) = 21; halfHead = 12.6; tail = 1.5; neck = 3.5
        // neck point = b - v*21*0.85 = 110 - 17.85 = 92.15; base = 110 - 21 = 89
        let want = [
            Point::new(10.0, 21.5),
            Point::new(92.15, 23.5),
            Point::new(89.0, 32.6),
            Point::new(110.0, 20.0),
            Point::new(89.0, 7.4),
            Point::new(92.15, 16.5),
            Point::new(10.0, 18.5),
        ];
        for (g, w) in p.iter().zip(want.iter()) {
            assert!(approx(g.x, w.x) && approx(g.y, w.y), "{g:?} vs {w:?}");
        }
    }

    #[test]
    fn arrow_vertical_normal_direction() {
        // downward arrow: v = (0, 1), n = (-1, 0): the first point is to the LEFT of the tail
        let p = arrow_polygon(Point::new(50.0, 0.0), Point::new(50.0, 100.0), 4.0).unwrap();
        assert!(approx(p[0].x, 50.0 - 1.5) && approx(p[0].y, 0.0));
        assert!(approx(p[6].x, 50.0 + 1.5));
        assert_eq!(p[3], Point::new(50.0, 100.0));
    }

    #[test]
    fn arrow_head_shrinks_on_short_arrows_and_is_none_when_tiny() {
        // length 10 -> head = min(6, 21) = 6
        let p = arrow_polygon(Point::new(0.0, 0.0), Point::new(10.0, 0.0), 4.0).unwrap();
        assert!(approx(p[2].x, 4.0)); // base at 10 - 6
        assert!(approx(p[2].y, 6.0 * 0.6));
        assert!(arrow_polygon(Point::new(0.0, 0.0), Point::new(3.9, 0.0), 4.0).is_none());
        assert!(arrow_polygon(Point::new(0.0, 0.0), Point::new(4.0, 0.0), 4.0).is_some());
        // the live preview draws down to 1
        assert!(arrow_preview(Point::new(0.0, 0.0), Point::new(2.0, 0.0), 4.0).is_some());
        assert!(arrow_preview(Point::new(0.0, 0.0), Point::new(0.5, 0.0), 4.0).is_none());
        assert!(arrow_polygon(Point::new(5.0, 5.0), Point::new(5.0, 5.0), 4.0).is_none());
    }

    #[test]
    fn arrow_is_symmetric_about_its_axis() {
        let a = Point::new(5.0, 9.0);
        let b = Point::new(80.0, 61.0);
        let p = arrow_polygon(a, b, 7.0).unwrap();
        let mid = |i: usize, j: usize| p[i].midpoint(p[j]);
        // each +/- pair has its midpoint on the axis a->b
        let axis = (b - a) / (b - a).length();
        for (i, j) in [(0, 6), (1, 5), (2, 4)] {
            let m = mid(i, j) - a;
            let cross = m.x * axis.y - m.y * axis.x;
            assert!(cross.abs() < 1e-9);
        }
    }

    // ---- pixelate ----

    /// A w x h BGRA image where pixel (x, y) = (b: x, g: y, r: 100 + x + y).
    fn gradient(w: usize, h: usize, stride_pad: usize) -> (Vec<u8>, usize) {
        let stride = w * 4 + stride_pad;
        let mut v = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let o = y * stride + x * 4;
                v[o] = x as u8;
                v[o + 1] = y as u8;
                v[o + 2] = (100 + x + y) as u8;
                v[o + 3] = 255;
            }
        }
        (v, stride)
    }

    #[test]
    fn pixelate_averages_full_blocks() {
        let (img, stride) = gradient(20, 20, 0);
        let blocks = pixelate_blocks(&img, stride, 20, 20, (0, 0, 16, 16), 8);
        assert_eq!(blocks.len(), 4);
        // block (0,0): x 0..8, y 0..8: avg b = 3.5 -> 3, g = 3.5 -> 3, r = 100 + 7 = 107
        assert_eq!(blocks[0], PixelBlock { x: 0, y: 0, w: 8, h: 8, bgr: [3, 3, 107] });
        // block (1,0): x 8..16: b = 11.5 -> 11
        assert_eq!(blocks[1], PixelBlock { x: 8, y: 0, w: 8, h: 8, bgr: [11, 3, 115] });
        assert_eq!(blocks[2].bgr, [3, 11, 115]);
        assert_eq!(blocks[3].bgr, [11, 11, 123]);
        assert_eq!(blocks[0].rgb(), [107, 3, 3]);
    }

    #[test]
    fn pixelate_partial_edge_blocks_average_their_area_only() {
        let (img, stride) = gradient(20, 20, 8);
        // 10 x 5 rectangle at (5, 3), block 8 -> columns: 5..13 (8 wide) and 13..15 (2 wide); rows: 3..8 (5 high)
        let blocks = pixelate_blocks(&img, stride, 20, 20, (5, 3, 10, 5), 8);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], PixelBlock { x: 5, y: 3, w: 8, h: 5, bgr: [8, 5, 100 + 8 + 5] });
        // partial: x 13,14 -> b avg 13.5 -> 13; y 3..8 -> g avg 5; r = 100 + 13.5 + 5 = 118.5 -> 118
        assert_eq!(blocks[1], PixelBlock { x: 13, y: 3, w: 2, h: 5, bgr: [13, 5, 118] });
    }

    #[test]
    fn pixelate_is_aligned_to_the_rect_origin_and_uses_stride() {
        // a flat image with one bright pixel: only the block containing it changes
        let (w, h) = (16usize, 16usize);
        let stride = w * 4 + 12;
        let mut img = vec![10u8; stride * h];
        let o = 9 * stride + 9 * 4;
        img[o..o + 3].copy_from_slice(&[255, 255, 255]);
        let blocks = pixelate_blocks(&img, stride, w, h, (1, 1, 14, 14), 7);
        assert_eq!(blocks.len(), 4);
        // origin at 1: blocks at 1..8 and 8..15; pixel (9, 9) is in block (1, 1)
        assert_eq!((blocks[3].x, blocks[3].y, blocks[3].w, blocks[3].h), (8, 8, 7, 7));
        let expect = ((255u64 + 48 * 10) / 49) as u8;
        assert_eq!(blocks[3].bgr, [expect; 3]);
        assert_eq!(blocks[0].bgr, [10; 3]);
    }

    #[test]
    fn pixelate_clamps_and_rejects_tiny_rects() {
        let (img, stride) = gradient(10, 10, 0);
        assert!(pixelate_blocks(&img, stride, 10, 10, (0, 0, 1, 10), 4).is_empty());
        assert!(pixelate_blocks(&img, stride, 10, 10, (0, 9, 10, 5), 4).is_empty(), "clamped to 1 px high");
        assert!(pixelate_blocks(&img, stride, 10, 10, (0, 0, 10, 10), 0).is_empty());
        let blocks = pixelate_blocks(&img, stride, 10, 10, (6, 6, 100, 100), 4);
        assert_eq!(blocks.len(), 1);
        assert_eq!((blocks[0].w, blocks[0].h), (4, 4));
        // a one-block rect bigger than the block count
        let single = pixelate_blocks(&img, stride, 10, 10, (0, 0, 10, 10), 22);
        assert_eq!(single.len(), 1);
        assert_eq!((single[0].w, single[0].h), (10, 10));
    }

    #[test]
    fn pixelate_rect_px_conversion() {
        // 2x scale: floor the origin, ceil the far corner, clamp to the image
        assert_eq!(pixelate_rect_px(Rect::new(10.3, 5.2, 20.0, 10.0), 2.0, 200, 100), Some((20, 10, 41, 21)));
        assert_eq!(pixelate_rect_px(Rect::new(90.0, 40.0, 50.0, 50.0), 2.0, 200, 100), Some((180, 80, 20, 20)));
        assert_eq!(pixelate_rect_px(Rect::new(0.0, 0.0, 0.5, 20.0), 1.0, 200, 100), None);
        assert_eq!(pixelate_rect_px(Rect::new(500.0, 500.0, 20.0, 20.0), 1.0, 200, 100), None);
    }
}
