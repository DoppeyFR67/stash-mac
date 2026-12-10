//! Basic value types: [`Point`], [`Size`], [`Rect`], [`Rgba`] and the 2D [`Affine`] transform.
//!
//! All coordinates are `f64` points, y-down, origin top-left (like WPF).

use std::ops::{Add, Div, Mul, Neg, Sub};

/// A point (or a vector: the same type is used for both).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Point = Point { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Point { x, y }
    }

    /// Euclidean length of the vector from the origin.
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    pub fn distance(self, other: Point) -> f64 {
        (self - other).length()
    }

    /// Linear interpolation: `t = 0` gives `self`, `t = 1` gives `other`.
    pub fn lerp(self, other: Point, t: f64) -> Point {
        self + (other - self) * t
    }

    pub fn midpoint(self, other: Point) -> Point {
        Point::new((self.x + other.x) / 2.0, (self.y + other.y) / 2.0)
    }

    /// The vector rotated by `radians` (WPF convention: positive = clockwise on a y-down screen).
    pub fn rotated(self, radians: f64) -> Point {
        let (s, c) = radians.sin_cos();
        Point::new(self.x * c - self.y * s, self.x * s + self.y * c)
    }
}

impl Add for Point {
    type Output = Point;
    fn add(self, o: Point) -> Point {
        Point::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for Point {
    type Output = Point;
    fn sub(self, o: Point) -> Point {
        Point::new(self.x - o.x, self.y - o.y)
    }
}

impl Mul<f64> for Point {
    type Output = Point;
    fn mul(self, k: f64) -> Point {
        Point::new(self.x * k, self.y * k)
    }
}

impl Div<f64> for Point {
    type Output = Point;
    fn div(self, k: f64) -> Point {
        Point::new(self.x / k, self.y / k)
    }
}

impl Neg for Point {
    type Output = Point;
    fn neg(self) -> Point {
        Point::new(-self.x, -self.y)
    }
}

/// A width and a height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f64,
    pub h: f64,
}

impl Size {
    pub const fn new(w: f64, h: f64) -> Self {
        Size { w, h }
    }
}

/// An axis-aligned rectangle: top-left origin plus size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }

    /// The rectangle spanning two corner points, in any order (like WPF `new Rect(p1, p2)`).
    pub fn from_points(a: Point, b: Point) -> Self {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        Rect::new(x, y, (a.x - b.x).abs(), (a.y - b.y).abs())
    }

    pub fn from_origin_size(origin: Point, size: Size) -> Self {
        Rect::new(origin.x, origin.y, size.w, size.h)
    }

    pub fn left(&self) -> f64 {
        self.x
    }
    pub fn top(&self) -> f64 {
        self.y
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn origin(&self) -> Point {
        Point::new(self.x, self.y)
    }
    pub fn size(&self) -> Size {
        Size::new(self.w, self.h)
    }
    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// Half-open containment: `x <= px < x + w` (the C# `Inside` test).
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.right() && p.y < self.bottom()
    }

    pub fn translated(&self, d: Point) -> Rect {
        Rect::new(self.x + d.x, self.y + d.y, self.w, self.h)
    }

    /// Grows (or shrinks, if negative) every side by `d`.
    pub fn inflated(&self, d: f64) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }

    /// Moves every edge inside `bounds` (each edge clamped separately), so the result may shrink.
    pub fn clamp_to(&self, bounds: Rect) -> Rect {
        let l = clamp(self.left(), bounds.left(), bounds.right());
        let r = clamp(self.right(), bounds.left(), bounds.right());
        let t = clamp(self.top(), bounds.top(), bounds.bottom());
        let b = clamp(self.bottom(), bounds.top(), bounds.bottom());
        Rect::new(l, t, (r - l).max(0.0), (b - t).max(0.0))
    }
}

/// A colour with 8-bit straight (non-premultiplied) channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Rgba { r, g, b, a: 255 }
    }
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Rgba { r, g, b, a }
    }
    pub const fn with_alpha(self, a: u8) -> Self {
        Rgba { a, ..self }
    }
}

/// `v` clamped to `[lo, hi]`. Unlike `f64::clamp` it never panics: if `hi < lo`, `lo` wins for values below it
/// and `hi` for the rest (the C# code guards with `Math.Max` before calling `Math.Clamp`).
pub fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Rounds half to even, like C# `Math.Round` (Rust's `f64::round` rounds half away from zero).
pub fn round_half_even(v: f64) -> f64 {
    let r = v.round();
    if (v - v.trunc()).abs() == 0.5 && r % 2.0 != 0.0 { r - v.signum() } else { r }
}

/// A 2D affine transform. A point maps as `x' = a·x + c·y + tx`, `y' = b·x + d·y + ty`
/// (the same layout as `CGAffineTransform`; `[a, b, c, d, tx, ty]` can be passed to CoreGraphics as is).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Default for Affine {
    fn default() -> Self {
        Affine::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 };

    pub fn translate(x: f64, y: f64) -> Affine {
        Affine { tx: x, ty: y, ..Affine::IDENTITY }
    }

    pub fn scale(sx: f64, sy: f64) -> Affine {
        Affine { a: sx, d: sy, ..Affine::IDENTITY }
    }

    pub fn uniform_scale(s: f64) -> Affine {
        Affine::scale(s, s)
    }

    /// Rotation by `radians` (WPF convention: positive = clockwise on a y-down screen).
    pub fn rotate(radians: f64) -> Affine {
        let (s, c) = radians.sin_cos();
        Affine { a: c, b: s, c: -s, d: c, tx: 0.0, ty: 0.0 }
    }

    pub fn rotate_degrees(deg: f64) -> Affine {
        Affine::rotate(deg.to_radians())
    }

    /// `self ∘ inner`: points are transformed by `inner` first, then by `self`. This reads like WPF's
    /// `PushTransform` nesting, outermost first: `translate.compose(rotate).compose(scale)`.
    pub fn compose(self, inner: Affine) -> Affine {
        Affine {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            tx: self.a * inner.tx + self.c * inner.ty + self.tx,
            ty: self.b * inner.tx + self.d * inner.ty + self.ty,
        }
    }

    /// `next ∘ self`: apply `self` first, then `next`.
    pub fn then(self, next: Affine) -> Affine {
        next.compose(self)
    }

    pub fn apply(&self, p: Point) -> Point {
        Point::new(self.a * p.x + self.c * p.y + self.tx, self.b * p.x + self.d * p.y + self.ty)
    }

    /// Applies only the linear part (no translation): for directions rather than positions.
    pub fn apply_vector(&self, v: Point) -> Point {
        Point::new(self.a * v.x + self.c * v.y, self.b * v.x + self.d * v.y)
    }

    pub fn determinant(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    pub fn inverse(&self) -> Option<Affine> {
        let det = self.determinant();
        if det.abs() < 1e-12 {
            return None;
        }
        let a = self.d / det;
        let b = -self.b / det;
        let c = -self.c / det;
        let d = self.a / det;
        Some(Affine { a, b, c, d, tx: -(a * self.tx + c * self.ty), ty: -(b * self.tx + d * self.ty) })
    }

    /// `[a, b, c, d, tx, ty]`, the `CGAffineTransform` field order.
    pub fn to_array(&self) -> [f64; 6] {
        [self.a, self.b, self.c, self.d, self.tx, self.ty]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9
    }

    #[test]
    fn compose_applies_inner_first() {
        let t = Affine::translate(10.0, 20.0).compose(Affine::uniform_scale(2.0));
        assert!(close(t.apply(Point::new(1.0, 1.0)), Point::new(12.0, 22.0)));
        let t2 = Affine::uniform_scale(2.0).then(Affine::translate(10.0, 20.0));
        assert_eq!(t, t2);
    }

    #[test]
    fn rotate_is_clockwise_on_y_down() {
        let r = Affine::rotate_degrees(90.0);
        assert!(close(r.apply(Point::new(1.0, 0.0)), Point::new(0.0, 1.0)));
        assert!(close(r.apply(Point::new(0.0, 1.0)), Point::new(-1.0, 0.0)));
    }

    #[test]
    fn inverse_round_trips() {
        let t = Affine::translate(5.0, -3.0).compose(Affine::rotate_degrees(33.0)).compose(Affine::scale(2.0, 0.5));
        let p = Point::new(7.0, 11.0);
        assert!(close(t.inverse().unwrap().apply(t.apply(p)), p));
        assert!(Affine::scale(0.0, 1.0).inverse().is_none());
    }

    #[test]
    fn rect_helpers() {
        let r = Rect::from_points(Point::new(10.0, 8.0), Point::new(4.0, 20.0));
        assert_eq!(r, Rect::new(4.0, 8.0, 6.0, 12.0));
        assert!(r.contains(Point::new(4.0, 8.0)));
        assert!(!r.contains(Point::new(10.0, 8.0)));
        assert_eq!(r.clamp_to(Rect::new(0.0, 0.0, 8.0, 10.0)), Rect::new(4.0, 8.0, 4.0, 2.0));
        assert_eq!(r.center(), Point::new(7.0, 14.0));
    }

    #[test]
    fn rounds_half_even() {
        assert_eq!(round_half_even(0.5), 0.0);
        assert_eq!(round_half_even(1.5), 2.0);
        assert_eq!(round_half_even(2.5), 2.0);
        assert_eq!(round_half_even(-2.5), -2.0);
        assert_eq!(round_half_even(-1.5), -2.0);
        assert_eq!(round_half_even(76.5), 76.0);
        assert_eq!(round_half_even(2.4), 2.0);
        assert_eq!(round_half_even(2.6), 3.0);
    }

    #[test]
    fn clamp_never_panics() {
        assert_eq!(clamp(5.0, 10.0, 3.0), 10.0);
        assert_eq!(clamp(15.0, 10.0, 3.0), 3.0);
        assert_eq!(clamp(5.0, 0.0, 9.0), 5.0);
    }
}
