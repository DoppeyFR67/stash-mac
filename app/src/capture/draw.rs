//! Annotations (SPEC §3 "Tools"): the model and its drawing. The same code draws on screen (in
//! the overlay's flipped view, points) and into the exported image (physical pixels), so the
//! copy always matches what was on screen.

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext, NSLineCapStyle,
    NSLineJoinStyle, NSShadow, NSShadowAttributeName, NSStringDrawing,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
};
use objc2_foundation::{NSDictionary, NSString};
use stash_geom::annot::{self, SizeLevel};
use stash_geom::types::{Point, Rect};

use crate::img;
use crate::ui::{self, Weight};
use crate::util::{ns, rect};

/// Colour swatches: (0xAARRGGBB, name). Red is the default.
pub const COLORS: [(u32, &str); 7] = [
    (0xFFFF_453A, "Red"),
    (0xFFFF_D60A, "Yellow"),
    (0xFF30_D158, "Green"),
    (0xFF0A_84FF, "Blue"),
    (0xFFBF_5AF2, "Purple"),
    (0xFFFF_FFFF, "White"),
    (0xFF14_1414, "Black"),
];

/// Highlighter opacity (WPF's built-in highlighter has no explicit value; the spec picks 0.45).
const HIGHLIGHTER_ALPHA: f64 = 0.45;

#[derive(Clone, Debug)]
pub enum Annot {
    Pen { points: Vec<Point>, color: u32, width: f64 },
    Highlighter { points: Vec<Point>, color: u32, tip_w: f64, tip_h: f64 },
    Arrow { a: Point, b: Point, color: u32, size: SizeLevel },
    Rect { r: Rect, color: u32, size: SizeLevel },
    Text { origin: Point, text: String, color: u32, font: f64 },
    /// Blocks in points with their average colour (RGB) of the original screenshot.
    Pixelate { blocks: Vec<(Rect, [u8; 3])> },
}

pub fn ns_color(c: u32) -> Retained<NSColor> {
    crate::util::argb(c)
}

fn pt(p: Point) -> CGPoint {
    CGPoint { x: p.x, y: p.y }
}

/// Draw `annots` (+ the one being drawn) clipped to `clip`, in the current (flipped, y-down)
/// graphics context. Order like WPF: pixelation, shapes and text, then ink (highlighter under pen).
pub fn draw_all(annots: &[Annot], live: Option<&Annot>, clip: Rect) {
    let all: Vec<&Annot> = annots.iter().chain(live).collect();
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::clipRect(rect(clip.x, clip.y, clip.w, clip.h));
    for a in &all {
        if let Annot::Pixelate { blocks } = a {
            draw_blocks(blocks);
        }
    }
    for a in &all {
        match a {
            Annot::Arrow { a, b, color, size } => draw_arrow(*a, *b, *color, *size),
            Annot::Rect { r, color, size } => draw_rect(*r, *color, *size),
            Annot::Text { origin, text, color, font } => draw_text(*origin, text, *color, *font),
            _ => {}
        }
    }
    let highlights: Vec<&&Annot> = all.iter().filter(|a| matches!(a, Annot::Highlighter { .. })).collect();
    if !highlights.is_empty() {
        with_cg(|cg| {
            CGContext::set_alpha(Some(cg), HIGHLIGHTER_ALPHA);
            // SAFETY: no auxiliary dictionary.
            unsafe { CGContext::begin_transparency_layer(Some(cg), None) };
        });
        for a in highlights {
            if let Annot::Highlighter { points, color, tip_w, tip_h } = a {
                draw_highlighter(points, *color, *tip_w, *tip_h);
            }
        }
        with_cg(|cg| {
            CGContext::end_transparency_layer(Some(cg));
            CGContext::set_alpha(Some(cg), 1.0);
        });
    }
    for a in &all {
        if let Annot::Pen { points, color, width } = a {
            draw_pen(points, *color, *width);
        }
    }
    NSGraphicsContext::restoreGraphicsState_class();
}

fn with_cg(f: impl FnOnce(&CGContext)) {
    if let Some(ctx) = NSGraphicsContext::currentContext() {
        f(&ctx.CGContext());
    }
}

fn shadow() -> Retained<NSShadow> {
    let s = NSShadow::new();
    // Offsets are in the base (unflipped) space: negative is down.
    s.setShadowOffset(CGSize { width: 0.0, height: -annot::SHAPE_SHADOW_OFFSET_Y });
    s.setShadowBlurRadius(annot::SHAPE_SHADOW_BLUR / 2.0);
    s.setShadowColor(Some(&NSColor::blackColor().colorWithAlphaComponent(annot::SHAPE_SHADOW_OPACITY)));
    s
}

/// A smooth path through `points`: quadratic Béziers through the midpoints.
fn smooth_path(points: &[Point]) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    let Some(first) = points.first() else { return path };
    path.moveToPoint(pt(*first));
    if points.len() == 1 {
        path.lineToPoint(pt(Point { x: first.x + 0.01, y: first.y }));
        return path;
    }
    let mut cur = *first;
    for i in 1..points.len() - 1 {
        let ctrl = points[i];
        let end = ctrl.midpoint(points[i + 1]);
        quad_to(&path, cur, ctrl, end);
        cur = end;
    }
    path.lineToPoint(pt(points[points.len() - 1]));
    path
}

fn quad_to(path: &NSBezierPath, from: Point, ctrl: Point, to: Point) {
    let c1 = Point { x: from.x + 2.0 / 3.0 * (ctrl.x - from.x), y: from.y + 2.0 / 3.0 * (ctrl.y - from.y) };
    let c2 = Point { x: to.x + 2.0 / 3.0 * (ctrl.x - to.x), y: to.y + 2.0 / 3.0 * (ctrl.y - to.y) };
    path.curveToPoint_controlPoint1_controlPoint2(pt(to), pt(c1), pt(c2));
}

fn draw_pen(points: &[Point], color: u32, width: f64) {
    let path = smooth_path(points);
    path.setLineWidth(width);
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    ns_color(color).setStroke();
    path.stroke();
}

/// The area a `tip_w`×`tip_h` rectangular tip sweeps along `points` (each segment's convex hull).
fn draw_highlighter(points: &[Point], color: u32, tip_w: f64, tip_h: f64) {
    ns_color(color | 0xFF00_0000).setFill();
    let (hw, hh) = (tip_w / 2.0, tip_h / 2.0);
    let corners = |p: Point| {
        [
            Point { x: p.x - hw, y: p.y - hh },
            Point { x: p.x + hw, y: p.y - hh },
            Point { x: p.x + hw, y: p.y + hh },
            Point { x: p.x - hw, y: p.y + hh },
        ]
    };
    let mut segs: Vec<(Point, Point)> = points.windows(2).map(|w| (w[0], w[1])).collect();
    if let [only] = points {
        segs.push((*only, *only));
    }
    let path = NSBezierPath::bezierPath();
    for (a, b) in segs {
        let mut pts: Vec<Point> = corners(a).into_iter().chain(corners(b)).collect();
        let hull = convex_hull(&mut pts);
        if let Some(first) = hull.first() {
            path.moveToPoint(pt(*first));
            for p in &hull[1..] {
                path.lineToPoint(pt(*p));
            }
            path.closePath();
        }
    }
    // Non-zero winding: overlapping hulls fill once.
    path.fill();
}

/// Monotone chain convex hull (counter-clockwise).
fn convex_hull(pts: &mut [Point]) -> Vec<Point> {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let cross = |o: Point, a: Point, b: Point| (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
    let mut hull: Vec<Point> = Vec::with_capacity(pts.len() * 2);
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &Point>> = if pass == 0 { Box::new(pts.iter()) } else { Box::new(pts.iter().rev()) };
        for &p in iter {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

fn draw_arrow(a: Point, b: Point, color: u32, size: SizeLevel) {
    let Some(poly) = annot::arrow_preview(a, b, size.pen_width()) else { return };
    NSGraphicsContext::saveGraphicsState_class();
    shadow().set();
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(pt(poly[0]));
    for p in &poly[1..] {
        path.lineToPoint(pt(*p));
    }
    path.closePath();
    path.setLineWidth(1.0);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    let c = ns_color(color);
    c.setFill();
    c.setStroke();
    path.fill();
    path.stroke();
    NSGraphicsContext::restoreGraphicsState_class();
}

fn draw_rect(r: Rect, color: u32, size: SizeLevel) {
    NSGraphicsContext::saveGraphicsState_class();
    shadow().set();
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        rect(r.x, r.y, r.w, r.h),
        annot::RECT_RADIUS,
        annot::RECT_RADIUS,
    );
    path.setLineWidth(size.rect_stroke());
    ns_color(color).setStroke();
    path.stroke();
    NSGraphicsContext::restoreGraphicsState_class();
}

pub fn text_attributes(color: u32, font: f64, with_shadow: bool) -> Retained<NSDictionary<NSString, AnyObject>> {
    let f = ui::font(font, Weight::Semibold);
    let c = ns_color(color);
    let s = shadow();
    // SAFETY: reading immutable AppKit attribute-name constants.
    let (kf, kc, ks) = unsafe { (NSFontAttributeName, NSForegroundColorAttributeName, NSShadowAttributeName) };
    if with_shadow {
        NSDictionary::from_slices(&[kf, kc, ks], &[f.as_ref() as &AnyObject, c.as_ref(), s.as_ref()])
    } else {
        NSDictionary::from_slices(&[kf, kc], &[f.as_ref() as &AnyObject, c.as_ref()])
    }
}

fn draw_text(origin: Point, text: &str, color: u32, font: f64) {
    let attrs = text_attributes(color, font, true);
    // SAFETY: drawing with a valid attribute dictionary in the current context.
    unsafe { ns(text).drawAtPoint_withAttributes(pt(origin), Some(&attrs)) };
}

fn draw_blocks(blocks: &[(Rect, [u8; 3])]) {
    with_cg(|cg| CGContext::set_should_antialias(Some(cg), false));
    for (r, [red, g, b]) in blocks {
        NSColor::colorWithSRGBRed_green_blue_alpha(*red as f64 / 255.0, *g as f64 / 255.0, *b as f64 / 255.0, 1.0)
            .setFill();
        NSBezierPath::fillRect(rect(r.x, r.y, r.w, r.h));
    }
    with_cg(|cg| CGContext::set_should_antialias(Some(cg), true));
}

/// Pixelation of `r` (points) from the original screenshot: blocks in points (`k` px per pt).
pub fn pixelate(image: &CGImage, r: Rect, k: f64, size: SizeLevel) -> Option<Annot> {
    let (iw, ih) = img::size(image);
    let (x, y, w, h) = annot::pixelate_rect_px(r, k, iw, ih)?;
    let crop = CGImage::with_image_in_rect(Some(image), rect(x as f64, y as f64, w as f64, h as f64))?;
    let (bgra, cw, ch) = img::bgra(&crop)?;
    let blocks = annot::pixelate_blocks(&bgra, cw * 4, cw, ch, (0, 0, cw, ch), size.pixelate_block());
    let to_pt = |v: usize| v as f64 / k;
    Some(Annot::Pixelate {
        blocks: blocks
            .iter()
            .map(|b| {
                let r = Rect::new(to_pt(x + b.x), to_pt(y + b.y), to_pt(b.w), to_pt(b.h));
                (r, b.rgb())
            })
            .collect(),
    })
}

/// The colour of the pixel at `(px, py)` of `image` (for the magnifier label).
pub fn pixel(image: &CGImage, px: usize, py: usize) -> Option<[u8; 3]> {
    let one = CGImage::with_image_in_rect(Some(image), rect(px as f64, py as f64, 1.0, 1.0))?;
    let (bgra, _, _) = img::bgra(&one)?;
    Some([bgra[2], bgra[1], bgra[0]])
}

/// The final image: the selection's pixels with the annotations drawn at physical resolution.
pub fn render(image: &CGImage, sel: Rect, k: f64, annots: &[Annot]) -> Option<CFRetained<CGImage>> {
    let (iw, ih) = img::size(image);
    let x0 = (sel.x * k).round().clamp(0.0, iw as f64);
    let y0 = (sel.y * k).round().clamp(0.0, ih as f64);
    let x1 = (sel.right() * k).round().clamp(0.0, iw as f64);
    let y1 = (sel.bottom() * k).round().clamp(0.0, ih as f64);
    let crop = CGImage::with_image_in_rect(Some(image), rect(x0, y0, x1 - x0, y1 - y0))?;
    if annots.is_empty() {
        return Some(crop);
    }
    let (w, h) = img::size(&crop);
    let space = CGColorSpace::new_device_rgb()?;
    let mut buf = vec![0u8; w * h * 4];
    // SAFETY: `buf` holds w·h·4 bytes and outlives the context.
    let cg = unsafe {
        CGBitmapContextCreate(buf.as_mut_ptr().cast::<c_void>(), w, h, 8, w * 4, Some(&space), img::bgra_info())
    }?;
    CGContext::draw_image(Some(&cg), rect(0.0, 0.0, w as f64, h as f64), Some(&crop));
    // y-down points with the selection's top-left at the origin.
    CGContext::translate_ctm(Some(&cg), 0.0, h as f64);
    CGContext::scale_ctm(Some(&cg), 1.0, -1.0);
    CGContext::scale_ctm(Some(&cg), w as f64 / sel.w, h as f64 / sel.h);
    CGContext::translate_ctm(Some(&cg), -sel.x, -sel.y);
    // Flipped, so text draws upright.
    let ns_ctx = NSGraphicsContext::graphicsContextWithCGContext_flipped(&cg, true);
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ns_ctx));
    draw_all(annots, None, sel);
    NSGraphicsContext::restoreGraphicsState_class();
    let out = CGBitmapContextCreateImage(Some(&cg));
    drop(cg);
    drop(buf);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hull_of_a_moving_square() {
        let mut pts = vec![
            Point { x: 0.0, y: 0.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 1.0, y: 1.0 },
            Point { x: 0.0, y: 1.0 },
            Point { x: 5.0, y: 0.0 },
            Point { x: 6.0, y: 0.0 },
            Point { x: 6.0, y: 1.0 },
            Point { x: 5.0, y: 1.0 },
        ];
        let hull = convex_hull(&mut pts);
        assert_eq!(hull.len(), 4);
        for c in [(0.0, 0.0), (6.0, 0.0), (6.0, 1.0), (0.0, 1.0)] {
            assert!(hull.iter().any(|p| (p.x, p.y) == c), "{c:?} in {hull:?}");
        }
    }
}
