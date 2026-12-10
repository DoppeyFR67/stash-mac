//! Continuous ("squircle") rounded rectangles, the corner shape Apple uses: the curvature eases in
//! along each edge instead of jumping from straight to a circular arc. This follows Figma's corner
//! smoothing construction (smoothing 0.6 matches Apple's continuous corners): per corner a cubic
//! eases off the edge, a short circular arc turns the corner, and a mirrored cubic eases onto the
//! next edge. When there is not enough room for the easing the smoothing shrinks, down to a plain
//! circular corner; a radius of half the shorter side gives a capsule.

use crate::types::{Point, Rect};

/// Apple's continuous corners in Figma's terms.
pub const SMOOTHING: f64 = 0.6;

/// One piece of the outline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(Point),
    Line(Point),
    Curve { c1: Point, c2: Point, to: Point },
    Close,
}

/// The outline of `r` with continuous corners of `radius`, clockwise in y-down coordinates,
/// starting on the top edge. A radius of zero (or an empty rectangle) gives the plain rectangle.
pub fn continuous_rect(r: Rect, radius: f64) -> Vec<Seg> {
    let budget = (r.w.min(r.h) / 2.0).max(0.0);
    let radius = radius.min(budget).max(0.0);
    if radius <= 0.0 {
        return vec![
            Seg::Move(Point::new(r.x, r.y)),
            Seg::Line(Point::new(r.x + r.w, r.y)),
            Seg::Line(Point::new(r.x + r.w, r.y + r.h)),
            Seg::Line(Point::new(r.x, r.y + r.h)),
            Seg::Close,
        ];
    }
    let s = SMOOTHING.min(budget / radius - 1.0).max(0.0);
    let p = ((1.0 + s) * radius).min(budget);
    let arc_measure = (90.0 * (1.0 - s)).to_radians();
    let arc_len = (arc_measure / 2.0).sin() * radius * std::f64::consts::SQRT_2;
    let alpha = (90f64.to_radians() - arc_measure) / 2.0;
    let p3_p4 = radius * (alpha / 2.0).tan();
    let beta = (45.0 * s).to_radians();
    let c = p3_p4 * beta.cos();
    let d = c * beta.tan();
    let b = (p - arc_len - c - d) / 3.0;
    let a = 2.0 * b;

    // Each corner in local axes: `u` runs along the edge into the corner, `v` along the edge out
    // of it; `k` is the corner point. Clockwise (y-down): top-right, bottom-right, bottom-left,
    // top-left.
    let corners = [
        (Point::new(r.x + r.w, r.y), Point::new(1.0, 0.0), Point::new(0.0, 1.0)),
        (Point::new(r.x + r.w, r.y + r.h), Point::new(0.0, 1.0), Point::new(-1.0, 0.0)),
        (Point::new(r.x, r.y + r.h), Point::new(-1.0, 0.0), Point::new(0.0, -1.0)),
        (Point::new(r.x, r.y), Point::new(0.0, -1.0), Point::new(1.0, 0.0)),
    ];
    let at = |k: Point, u: Point, v: Point, x: f64, y: f64| Point::new(k.x + u.x * x + v.x * y, k.y + u.y * x + v.y * y);
    // The arc's control distance: a cubic approximation of a circular arc of `arc_measure`.
    let kappa = 4.0 / 3.0 * (arc_measure / 4.0).tan() * radius;

    let mut out = Vec::with_capacity(4 * 4 + 2);
    for (i, &(k, u, v)) in corners.iter().enumerate() {
        let start = at(k, u, v, -p, 0.0);
        if i == 0 {
            out.push(Seg::Move(start));
        } else {
            out.push(Seg::Line(start));
        }
        // Ease off the edge.
        let e1 = at(k, u, v, -p + a + b + c, d);
        out.push(Seg::Curve { c1: at(k, u, v, -p + a, 0.0), c2: at(k, u, v, -p + a + b, 0.0), to: e1 });
        // The arc, on the circle of `radius` tucked into the corner.
        let e2 = at(k, u, v, -p + a + b + c + arc_len, d + arc_len);
        let centre = at(k, u, v, -radius, radius);
        let (r0, r1) = (sub(e1, centre), sub(e2, centre));
        let t0 = toward(perp(r0), sub(e2, e1));
        let t1 = toward(perp(r1), sub(e1, e2));
        out.push(Seg::Curve { c1: add(e1, scale(t0, kappa)), c2: add(e2, scale(t1, kappa)), to: e2 });
        // Ease onto the next edge.
        out.push(Seg::Curve {
            c1: at(k, u, v, -p + a + b + c + arc_len + d, d + arc_len + c),
            c2: at(k, u, v, -p + a + b + c + arc_len + d, d + arc_len + b + c),
            to: at(k, u, v, 0.0, p),
        });
    }
    out.push(Seg::Close);
    out
}

fn add(a: Point, b: Point) -> Point {
    Point::new(a.x + b.x, a.y + b.y)
}

fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn scale(a: Point, k: f64) -> Point {
    Point::new(a.x * k, a.y * k)
}

/// The unit vector perpendicular to `a`.
fn perp(a: Point) -> Point {
    let len = a.x.hypot(a.y).max(f64::EPSILON);
    Point::new(-a.y / len, a.x / len)
}

/// `t` or its reverse, whichever points along `dir`.
fn toward(t: Point, dir: Point) -> Point {
    if t.x * dir.x + t.y * dir.y >= 0.0 { t } else { scale(t, -1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(segs: &[Seg]) -> Vec<Point> {
        segs.iter()
            .flat_map(|s| match *s {
                Seg::Move(p) | Seg::Line(p) => vec![p],
                Seg::Curve { c1, c2, to } => vec![c1, c2, to],
                Seg::Close => vec![],
            })
            .collect()
    }

    fn ends(segs: &[Seg]) -> Vec<Point> {
        segs.iter()
            .filter_map(|s| match *s {
                Seg::Move(p) | Seg::Line(p) | Seg::Curve { to: p, .. } => Some(p),
                Seg::Close => None,
            })
            .collect()
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn stays_inside_and_touches_every_edge() {
        let r = Rect::new(10.0, 20.0, 200.0, 80.0);
        for radius in [0.0, 4.0, 12.0, 30.0, 40.0, 100.0] {
            let pts = points(&continuous_rect(r, radius));
            assert!(pts.iter().all(|p| p.x >= r.x - 1e-9 && p.x <= r.x + r.w + 1e-9), "radius {radius}");
            assert!(pts.iter().all(|p| p.y >= r.y - 1e-9 && p.y <= r.y + r.h + 1e-9), "radius {radius}");
            let e = ends(&continuous_rect(r, radius));
            assert!(e.iter().any(|p| near(p.y, r.y)) && e.iter().any(|p| near(p.y, r.y + r.h)));
            assert!(e.iter().any(|p| near(p.x, r.x)) && e.iter().any(|p| near(p.x, r.x + r.w)));
        }
    }

    #[test]
    fn corners_are_symmetric_and_the_arc_is_on_the_circle() {
        let r = Rect::new(0.0, 0.0, 100.0, 100.0);
        let segs = continuous_rect(r, 20.0);
        // Top-right: the arc ends lie on the circle of radius 20 around (80, 20), mirrored about
        // the diagonal.
        let Seg::Curve { to: e1, .. } = segs[1] else { panic!() };
        let Seg::Curve { to: e2, .. } = segs[2] else { panic!() };
        let d = |p: Point| (p.x - 80.0).hypot(p.y - 20.0);
        assert!(near(d(e1), 20.0) && near(d(e2), 20.0));
        assert!(near(100.0 - e1.y, e2.x) || near(e1.y, 100.0 - e2.x));
        assert!(near(e1.y, 100.0 - e2.x));
        // The edge eases in over 1.6 × the radius.
        let Seg::Move(start) = segs[0] else { panic!() };
        assert!(near(start.x, 100.0 - 32.0) && near(start.y, 0.0));
        let Seg::Curve { to: end, .. } = segs[3] else { panic!() };
        assert!(near(end.x, 100.0) && near(end.y, 32.0));
    }

    #[test]
    fn half_the_short_side_is_a_capsule() {
        let r = Rect::new(0.0, 0.0, 120.0, 40.0);
        let segs = continuous_rect(r, 20.0);
        // No room to ease: the corner is a plain quarter circle meeting the edge at x = 100.
        let Seg::Move(start) = segs[0] else { panic!() };
        assert!(near(start.x, 100.0));
        let pts = points(&segs);
        assert!(pts.iter().all(|p| p.y >= -1e-9 && p.y <= 40.0 + 1e-9));
    }

    #[test]
    fn zero_radius_is_the_rectangle() {
        let r = Rect::new(1.0, 2.0, 3.0, 4.0);
        assert_eq!(ends(&continuous_rect(r, 0.0)).len(), 4);
    }
}
