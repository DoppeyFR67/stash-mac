//! The pointer stick: motion model (`PointerStickMotion`) and draw plan (`PointerStickVisual`).
//!
//! [`Motion`] is stepped once per frame; [`plan`] turns the state into renderer-agnostic drawing data in the order
//! trails, shadow, ring, stick, impact lines. Coordinates are points relative to the recorded area, y-down.
//!
//! Time: `step` takes `now` (seconds on any monotonic clock that starts at 0 after [`Motion::reset`]); trail points are
//! stamped with it and [`plan`] computes their age from the `now` passed to it, so use the same clock for both.
//! (The C# kept an internal `Clock += dt`; passing the same accumulated clock gives identical behaviour.)

use crate::types::{Affine, Point, Rect, Rgba, Size, round_half_even};

// ---- motion constants -------------------------------------------------------------------------------------------

/// Full hover height to contact, seconds.
pub const SLAM_TIME: f64 = 0.045;
/// Even a quick click stays down this long, seconds.
pub const MIN_CONTACT: f64 = 0.045;
pub const IMPACT_LIFE: f64 = 0.3;
pub const TRAIL_HOLD: f64 = 1.0;
pub const TRAIL_FADE: f64 = 2.0;
pub const LIFT_TAU: f64 = 0.045;
/// A trail starts once the cursor is this far (points) from the impact.
pub const DRAW_AFTER: f64 = 3.0;
/// Minimum distance between trail points.
pub const POINT_SPACING: f64 = 1.5;
pub const PRESENCE_TAU: f64 = 0.07;
pub const ANCHOR_X_TAU: f64 = 0.22;

// ---- visual constants -------------------------------------------------------------------------------------------

/// Sprite file `pointer-stick.png` (and `pointer-stick-shadow.png`), in pixels.
pub const SPRITE_W: f64 = 164.0;
pub const SPRITE_H: f64 = 1012.0;
/// The finger pad (hotspot) in sprite pixels.
pub const PAD_X: f64 = 58.0;
pub const PAD_Y: f64 = 40.0;
/// Row boundaries: hand | rod | collar | tube | grip.
pub const HAND_END: f64 = 214.0;
pub const ROD_END: f64 = 316.0;
pub const TUBE_START: f64 = 394.0;
pub const TUBE_END: f64 = 580.0;
pub const GRIP_MIDDLE: f64 = 796.0;
/// Points per sprite pixel.
pub const SCALE: f64 = 0.7;
/// How much bigger the hand looks at full hover height.
pub const LIFT_GROWTH: f64 = 0.2;
/// Shadow offset at full lift.
pub const LIFT_SHADOW: Point = Point::new(14.0, 22.0);
/// Constant extra shadow offset.
pub const SHADOW_BASE_OFFSET: Point = Point::new(2.0, 3.0);
/// Each slice is drawn this much taller than nominal so no seam shows.
pub const SEAM: f64 = 1.0;

pub const TRAIL_LEVELS: u32 = 24;
pub const TRAIL_EDGE_WIDTH: f64 = 9.0;
pub const TRAIL_EDGE_MAX_ALPHA: f64 = 0.9;
pub const TRAIL_INK_WIDTH: f64 = 5.0;
pub const TRAIL_INK_MAX_ALPHA: f64 = 1.0;
pub const TRAIL_EDGE_COLOR: Rgba = Rgba::rgb(0xFF, 0xFF, 0xFF);
/// Red marker `#FF3B30`.
pub const TRAIL_INK_COLOR: Rgba = Rgba::rgb(0xFF, 0x3B, 0x30);

/// Ink `#16161A`, used for the ring and impact lines.
pub const INK: Rgba = Rgba::rgb(0x16, 0x16, 0x1A);
pub const WHITE: Rgba = Rgba::rgb(0xFF, 0xFF, 0xFF);
pub const MARK_HALO_WIDTH: f64 = 7.0;
pub const MARK_INK_WIDTH: f64 = 3.4;

// ---- motion -----------------------------------------------------------------------------------------------------

/// One recorded point of a drawn line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrailPoint {
    pub pos: Point,
    /// The `now` passed to [`Motion::step`] when the point was added.
    pub time: f64,
}

/// Opacity of a bit of line drawn `age` seconds ago.
pub fn trail_alpha(age: f64) -> f64 {
    if age < TRAIL_HOLD { 1.0 } else { (1.0 - (age - TRAIL_HOLD) / TRAIL_FADE).max(0.0) }
}

/// Quantised alpha level `0..=24` of a bit of line `age` seconds old.
pub fn trail_level(age: f64) -> u32 {
    (trail_alpha(age) * TRAIL_LEVELS as f64).ceil() as u32
}

/// The holder stands off the bottom edge, leaning in from the right and drifting toward the target.
pub fn anchor_for(cursor: Point, area: Size) -> Point {
    let y = area.h + 150.0;
    let x = cursor.x * 0.6 + area.w * 0.2 + 0.45 * (y - cursor.y);
    Point::new(x, y)
}

fn approach(from: f64, to: f64, dt: f64, tau: f64) -> f64 {
    to + (from - to) * (-dt / tau).exp()
}

fn ease_in(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

fn close(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01
}

/// Where the pointer stick is and what it is doing.
#[derive(Clone, Debug)]
pub struct Motion {
    /// The finger pad; tracks the cursor exactly.
    pub tip: Point,
    /// The holder's hand, off the bottom edge.
    pub anchor: Point,
    /// Where the pad last hit.
    pub impact_at: Point,
    /// 1 = hovering above the page, 0 = pressed onto it.
    pub lift: f64,
    /// 0 = put away below the area, 1 = fully out.
    pub presence: f64,
    /// Seconds since the pad last hit (`INFINITY` = never).
    pub impact_age: f64,
    /// The `now` of the last step.
    pub clock: f64,
    /// Number of taps so far (a higher number than last frame means: play the tap sound).
    pub taps: u32,
    /// Drawn lines, each in time order. While a line is being drawn it is the last one.
    pub trails: Vec<Vec<TrailPoint>>,

    pressed: bool,
    slamming: bool,
    down: bool,
    placed: bool,
    slam_from: f64,
    slam_time: f64,
    contact_time: f64,
    /// True while the last trail is the one being drawn.
    drawing: bool,
}

impl Default for Motion {
    fn default() -> Self {
        Motion::new()
    }
}

impl Motion {
    pub fn new() -> Self {
        Motion {
            tip: Point::ZERO,
            anchor: Point::ZERO,
            impact_at: Point::ZERO,
            lift: 1.0,
            presence: 0.0,
            impact_age: f64::INFINITY,
            clock: 0.0,
            taps: 0,
            trails: Vec::new(),
            pressed: false,
            slamming: false,
            down: false,
            placed: false,
            slam_from: 0.0,
            slam_time: 0.0,
            contact_time: 0.0,
            drawing: false,
        }
    }

    /// Back to the initial state (everything put away). `taps` is kept: callers compare it with the count they
    /// already heard (the C# `Reset` doesn't clear it either).
    pub fn reset(&mut self) {
        self.presence = 0.0;
        self.lift = 1.0;
        self.pressed = false;
        self.slamming = false;
        self.down = false;
        self.placed = false;
        self.impact_age = f64::INFINITY;
        self.clock = 0.0;
        self.trails.clear();
        self.drawing = false;
    }

    /// True while the pad is on the page (after the slam, until the release has lasted `MIN_CONTACT`).
    pub fn is_down(&self) -> bool {
        self.down
    }

    /// True while the button is considered held.
    pub fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// Button went down. Starts the slam unless one is running or the pad is already down.
    /// (`step` calls this on the rising edge of its `pressed` argument; call it yourself to catch clicks that start
    /// and end between two frames.)
    pub fn press(&mut self) {
        self.pressed = true;
        if self.slamming || self.down {
            return;
        }
        self.slamming = true;
        self.slam_from = self.lift;
        self.slam_time = 0.0;
    }

    /// Button went up (also called on a falling edge of `step`'s `pressed`).
    pub fn release(&mut self) {
        self.pressed = false;
    }

    /// Advances by `dt` seconds at time `now`. `pressed` is the current level of the button; edges call
    /// [`press`](Self::press)/[`release`](Self::release). Returns true when the picture changed and needs a redraw.
    pub fn step(&mut self, dt: f64, now: f64, cursor: Point, area: Size, inside: bool, pressed: bool) -> bool {
        if pressed && !self.pressed {
            self.press();
        } else if !pressed && self.pressed {
            self.release();
        }

        let impact_of = |age: f64| if age < IMPACT_LIFE { age } else { -1.0 };
        let (b_tip, b_anchor, b_lift, b_presence, b_impact) =
            (self.tip, self.anchor, self.lift, self.presence, impact_of(self.impact_age));
        let had_trails = !self.trails.is_empty();

        self.clock = now;
        self.tip = cursor;
        let home = anchor_for(cursor, area);
        if !self.placed || self.presence < 0.01 {
            self.anchor = home;
            self.placed = true;
        } else {
            self.anchor = Point::new(approach(self.anchor.x, home.x, dt, ANCHOR_X_TAU), home.y);
        }

        let target = if inside { 1.0 } else { 0.0 };
        self.presence = approach(self.presence, target, dt, PRESENCE_TAU);
        if (self.presence - target).abs() < 0.002 {
            self.presence = target;
        }

        if self.impact_age < IMPACT_LIFE {
            self.impact_age += dt;
        }
        if self.slamming {
            self.slam_time += dt;
            let duration = SLAM_TIME * self.slam_from.max(0.3);
            self.lift = self.slam_from * (1.0 - ease_in(self.slam_time / duration));
            if self.slam_time >= duration {
                self.slamming = false;
                self.down = true;
                self.contact_time = 0.0;
                self.lift = 0.0;
                self.impact_age = self.slam_time - duration;
                self.impact_at = cursor;
                self.taps += 1;
            }
        } else if self.down {
            self.contact_time += dt;
            if !self.pressed && self.contact_time >= MIN_CONTACT {
                self.down = false;
            }
        } else if self.lift < 1.0 {
            self.lift = approach(self.lift, 1.0, dt, LIFT_TAU);
            if self.lift > 0.998 {
                self.lift = 1.0;
            }
        }
        self.update_trails(cursor);

        let a_impact = impact_of(self.impact_age);
        if had_trails || !self.trails.is_empty() {
            return true; // fading lines change every frame
        }
        if b_presence == 0.0 && self.presence == 0.0 {
            return false; // put away: nothing on screen to update
        }
        !close(b_tip, self.tip)
            || !close(b_anchor, self.anchor)
            || b_lift != self.lift
            || b_presence != self.presence
            || b_impact != a_impact
    }

    fn update_trails(&mut self, cursor: Point) {
        if self.down && self.pressed {
            if !self.drawing && cursor.distance(self.impact_at) > DRAW_AFTER {
                self.trails.push(vec![TrailPoint { pos: self.impact_at, time: self.clock }]);
                self.drawing = true;
            }
            // (The line being drawn can be empty: holding still past the fade time expires all of it.)
            if self.drawing
                && let Some(trail) = self.trails.last_mut()
                && trail.last().is_none_or(|l| cursor.distance(l.pos) >= POINT_SPACING)
            {
                trail.push(TrailPoint { pos: cursor, time: self.clock });
            }
        } else {
            self.drawing = false;
        }

        // Points are in time order, so expired ones are always at the start of a line.
        let clock = self.clock;
        for trail in &mut self.trails {
            let gone = trail.iter().take_while(|p| clock - p.time >= TRAIL_HOLD + TRAIL_FADE).count();
            if gone > 0 {
                trail.drain(..gone);
            }
        }
        let last = self.trails.len().wrapping_sub(1);
        let drawing = self.drawing;
        let mut i = 0;
        self.trails.retain(|t| {
            let keep = t.len() >= 2 || (drawing && i == last);
            i += 1;
            keep
        });
    }
}

// ---- plan -------------------------------------------------------------------------------------------------------

/// Which trail pass a run belongs to. All `Edge` runs are drawn before any `Ink` run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrailPass {
    /// White edge, width 9, max alpha 0.9.
    Edge,
    /// Red marker, width 5, max alpha 1.
    Ink,
}

/// One path command. The path of a run is `MoveTo`, then per interior point a `QuadTo` whose control is the point and
/// whose end is the midpoint to the next, then a final `LineTo` the run's last point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathSeg {
    MoveTo(Point),
    QuadTo { ctrl: Point, to: Point },
    LineTo(Point),
}

/// A stretch of trail at one alpha level. Stroke it with round caps and joins, no fill.
#[derive(Clone, Debug, PartialEq)]
pub struct TrailRun {
    pub pass: TrailPass,
    /// Alpha level `1..=24` (24 = fully opaque).
    pub level: u32,
    pub width: f64,
    /// Colour with the quantised alpha already applied.
    pub color: Rgba,
    /// `max_alpha · level / 24` as a float, if you prefer to set the alpha yourself.
    pub alpha: f64,
    /// The trail points of the run (`from..=to`).
    pub points: Vec<Point>,
    /// Quadratic-Bézier-through-midpoints path built from `points`.
    pub path: Vec<PathSeg>,
}

/// Which part of the sprite a slice is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlicePart {
    Hand,
    Rod,
    Collar,
    Tube,
    Grip,
}

/// One sprite slice: draw `src` (sprite pixels) into `dst` (sprite-local coordinates, i.e. after the stick transform).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slice {
    pub part: SlicePart,
    pub src: Rect,
    pub dst: Rect,
}

/// The stick (or its shadow): draw every slice of `slices` under `transform`.
#[derive(Clone, Debug, PartialEq)]
pub struct StickDraw {
    pub transform: Affine,
    pub slices: Vec<Slice>,
    /// Rotation of the transform in degrees, including the rattle.
    pub angle_deg: f64,
    /// Uniform scale of the transform.
    pub scale: f64,
}

/// The shadow: the same slicing of the shadow sprite, drawn at `opacity` (applies to each slice).
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowDraw {
    pub draw: StickDraw,
    pub opacity: f64,
}

/// Expanding ring at the impact. Stroke a white circle of `white_width`, then an ink circle of `ink_width`, both at
/// `opacity`, no fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingDraw {
    pub center: Point,
    pub radius: f64,
    pub white_width: f64,
    pub ink_width: f64,
    pub opacity: f64,
    pub white: Rgba,
    pub ink: Rgba,
}

/// One impact line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub from: Point,
    pub to: Point,
}

/// The burst of 7 impact lines. Stroke each with the halo first, then the ink, round caps, at `opacity`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpactLines {
    pub segments: [Segment; 7],
    pub halo_width: f64,
    pub ink_width: f64,
    pub opacity: f64,
    pub halo: Rgba,
    pub ink: Rgba,
}

/// Everything to draw, in drawing order: `trails` (already ordered: all edge runs, then all ink runs), `shadow`, `ring`,
/// `stick`, `impact`. Each part is `None`/empty when nothing is to be drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StickPlan {
    pub trails: Vec<TrailRun>,
    pub shadow: Option<ShadowDraw>,
    pub ring: Option<RingDraw>,
    pub stick: Option<StickDraw>,
    pub impact: Option<ImpactLines>,
}

/// The sprite slices for one scale and reach: the telescoping `extend` is added to Rod and Tube, and every slice is
/// [`SEAM`] taller than nominal. Slices are laid out from `(-PAD_X, -PAD_Y)` downward in sprite-local coordinates.
pub fn slices(scale: f64, reach: f64) -> Vec<Slice> {
    let extend = (reach / scale - (GRIP_MIDDLE - PAD_Y)).max(0.0) / 2.0;
    let x = -PAD_X;
    let mut y = -PAD_Y;
    let mut out = Vec::with_capacity(5);
    let mut push = |part: SlicePart, src_top: f64, src_bottom: f64, height: f64| {
        out.push(Slice {
            part,
            src: Rect::new(0.0, src_top, SPRITE_W, src_bottom - src_top),
            dst: Rect::new(x, y, SPRITE_W, height + SEAM),
        });
        y += height;
    };
    push(SlicePart::Hand, 0.0, HAND_END, HAND_END);
    push(SlicePart::Rod, HAND_END, ROD_END, ROD_END - HAND_END + extend);
    push(SlicePart::Collar, ROD_END, TUBE_START, TUBE_START - ROD_END);
    push(SlicePart::Tube, TUBE_START, TUBE_END, TUBE_END - TUBE_START + extend);
    push(SlicePart::Grip, TUBE_END, SPRITE_H, SPRITE_H - TUBE_END);
    out
}

/// The transform of a stick drawn with its pad at `pad`: translate to pad, rotate by `angle_deg`, translate
/// `(0, back)`, scale.
pub fn stick_transform(pad: Point, angle_deg: f64, back: f64, scale: f64) -> Affine {
    Affine::translate(pad.x, pad.y)
        .compose(Affine::rotate_degrees(angle_deg))
        .compose(Affine::translate(0.0, back))
        .compose(Affine::uniform_scale(scale))
}

fn stick_draw(pad: Point, angle_deg: f64, back: f64, reach: f64, scale: f64) -> StickDraw {
    StickDraw {
        transform: stick_transform(pad, angle_deg, back, scale),
        slices: slices(scale, reach),
        angle_deg,
        scale,
    }
}

fn trail_path(points: &[Point]) -> Vec<PathSeg> {
    let mut path = vec![PathSeg::MoveTo(points[0])];
    for k in 1..points.len() - 1 {
        path.push(PathSeg::QuadTo { ctrl: points[k], to: points[k].midpoint(points[k + 1]) });
    }
    path.push(PathSeg::LineTo(points[points.len() - 1]));
    path
}

/// The runs of one pass: consecutive segments at the same alpha level are merged into one path.
fn trail_runs(m: &Motion, now: f64, pass: TrailPass, out: &mut Vec<TrailRun>) {
    let (color, width, max_alpha) = match pass {
        TrailPass::Edge => (TRAIL_EDGE_COLOR, TRAIL_EDGE_WIDTH, TRAIL_EDGE_MAX_ALPHA),
        TrailPass::Ink => (TRAIL_INK_COLOR, TRAIL_INK_WIDTH, TRAIL_INK_MAX_ALPHA),
    };
    for trail in &m.trails {
        let mut i = 0;
        while i + 1 < trail.len() {
            let level = trail_level(now - trail[i].time);
            let mut j = i + 1;
            while j + 1 < trail.len() && trail_level(now - trail[j].time) == level {
                j += 1;
            }
            if level > 0 {
                let points: Vec<Point> = trail[i..=j].iter().map(|p| p.pos).collect();
                // Same operation order and rounding as the C# `Color.FromArgb((byte)Math.Round(255 * maxAlpha * i / 24))`.
                let alpha8 = round_half_even(255.0 * max_alpha * level as f64 / TRAIL_LEVELS as f64);
                out.push(TrailRun {
                    pass,
                    level,
                    width,
                    color: color.with_alpha(alpha8 as u8),
                    alpha: max_alpha * level as f64 / TRAIL_LEVELS as f64,
                    path: trail_path(&points),
                    points,
                });
            }
            i = j;
        }
    }
}

/// Builds the draw plan for the current state. `now` must be on the same clock as the `now` given to
/// [`Motion::step`].
pub fn plan(m: &Motion, now: f64) -> StickPlan {
    let mut plan = StickPlan::default();
    trail_runs(m, now, TrailPass::Edge, &mut plan.trails);
    trail_runs(m, now, TrailPass::Ink, &mut plan.trails);
    if m.presence <= 0.0 {
        return plan;
    }
    let to_holder = m.anchor - m.tip;
    let reach = to_holder.length();
    if reach < 1.0 {
        return plan;
    }
    let hidden = 1.0 - m.presence;
    let back = hidden * hidden * (reach + 160.0); // slides back out along its own axis
    let age = m.impact_age;
    let hit = age < IMPACT_LIFE && m.presence > 0.9;
    // On impact the stick rattles around the pinned finger and the hand squashes for a moment.
    let rattle = if hit { 2.4 * (age * 2.0 * std::f64::consts::PI * 24.0).sin() * (-age / 0.07).exp() } else { 0.0 };
    let squash = if hit { 0.07 * (-age / 0.035).exp() } else { 0.0 };
    let angle = (-to_holder.x).atan2(to_holder.y).to_degrees();
    let grown = SCALE * (1.0 + LIFT_GROWTH * m.lift) * (1.0 - squash);

    plan.shadow = Some(ShadowDraw {
        draw: stick_draw(m.tip + LIFT_SHADOW * m.lift + SHADOW_BASE_OFFSET, angle, back, reach, SCALE),
        opacity: 0.42 - 0.1 * m.lift,
    });
    if hit {
        plan.ring = Some(ring(m.impact_at, age / IMPACT_LIFE));
    }
    plan.stick = Some(stick_draw(m.tip, angle + rattle, back, reach, grown));
    if hit {
        plan.impact = Some(impact_lines(m.impact_at, -to_holder / reach, age / IMPACT_LIFE));
    }
    plan
}

fn ring(pad: Point, t: f64) -> RingDraw {
    let grow = 1.0 - (1.0 - t) * (1.0 - t);
    RingDraw {
        center: pad,
        radius: 18.0 + 46.0 * grow,
        white_width: 6.0 * (1.0 - t) + 1.0,
        ink_width: 3.0 * (1.0 - t) + 0.5,
        opacity: (1.0 - t) * 0.9,
        white: WHITE,
        ink: INK,
    }
}

/// Comic impact lines bursting out around the finger; `pointing` is the unit vector from the holder toward the tip.
fn impact_lines(pad: Point, pointing: Point, t: f64) -> ImpactLines {
    let grow = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t);
    let mut segments = [Segment { from: Point::ZERO, to: Point::ZERO }; 7];
    for (slot, i) in segments.iter_mut().zip(-3..=3) {
        let a = (i as f64 * 36.0).to_radians();
        let dir = pointing.rotated(a);
        let r0 = 30.0 + 22.0 * grow;
        let r1 = r0 + 20.0 * (1.0 - 0.6 * grow);
        *slot = Segment { from: pad + dir * r0, to: pad + dir * r1 };
    }
    ImpactLines {
        segments,
        halo_width: MARK_HALO_WIDTH,
        ink_width: MARK_INK_WIDTH,
        opacity: 1.0 - t * t,
        halo: WHITE,
        ink: INK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Size = Size::new(800.0, 600.0);
    const C: Point = Point::new(300.0, 200.0);

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// Drives a motion with a fixed dt, tracking the clock.
    struct Rig {
        m: Motion,
        now: f64,
        cursor: Point,
        inside: bool,
        pressed: bool,
    }

    impl Rig {
        fn new() -> Self {
            Rig { m: Motion::new(), now: 0.0, cursor: C, inside: true, pressed: false }
        }
        fn step(&mut self, dt: f64) -> bool {
            self.now += dt;
            self.m.step(dt, self.now, self.cursor, AREA, self.inside, self.pressed)
        }
        fn run(&mut self, dt: f64, n: usize) {
            for _ in 0..n {
                self.step(dt);
            }
        }
        /// Out and idle (presence 1, lift 1).
        fn out() -> Self {
            let mut r = Rig::new();
            r.run(0.01, 100);
            assert_eq!(r.m.presence, 1.0);
            r
        }
    }

    #[test]
    fn new_state() {
        let m = Motion::new();
        assert_eq!(m.lift, 1.0);
        assert_eq!(m.presence, 0.0);
        assert!(m.impact_age.is_infinite());
        assert_eq!(m.taps, 0);
        assert!(m.trails.is_empty());
        assert!(!m.is_down());
    }

    #[test]
    fn anchor_formula() {
        let a = anchor_for(Point::new(100.0, 50.0), Size::new(400.0, 300.0));
        assert!(approx(a.y, 450.0));
        assert!(approx(a.x, 100.0 * 0.6 + 400.0 * 0.2 + 0.45 * 400.0));
    }

    #[test]
    fn anchor_snaps_first_then_smooths_x_only() {
        let mut r = Rig::new();
        r.step(0.01);
        assert_eq!(r.m.anchor, anchor_for(C, AREA));
        // move the cursor: y follows at once, x with tau 0.22
        let old = r.m.anchor;
        r.cursor = Point::new(500.0, 200.0);
        r.step(0.022);
        let home = anchor_for(r.cursor, AREA);
        assert!(approx(r.m.anchor.y, home.y));
        let expected = home.x + (old.x - home.x) * (-0.022f64 / 0.22).exp();
        assert!(approx(r.m.anchor.x, expected));
        assert!(r.m.anchor.x > old.x && r.m.anchor.x < home.x);
    }

    #[test]
    fn presence_smoothing_and_snap() {
        let mut r = Rig::new();
        r.step(0.07);
        // presence = 1 - e^-1
        assert!(approx(r.m.presence, 1.0 - (-1.0f64).exp()));
        r.run(0.01, 100);
        assert_eq!(r.m.presence, 1.0);
        r.inside = false;
        r.step(0.07);
        assert!(approx(r.m.presence, (-1.0f64).exp()));
        r.run(0.01, 100);
        assert_eq!(r.m.presence, 0.0);
    }

    #[test]
    fn anchor_resnaps_when_put_away() {
        let mut r = Rig::out();
        r.inside = false;
        r.run(0.01, 100);
        assert_eq!(r.m.presence, 0.0);
        r.cursor = Point::new(700.0, 100.0);
        r.step(0.01);
        assert_eq!(r.m.anchor, anchor_for(r.cursor, AREA));
    }

    #[test]
    fn press_reaches_contact_after_slam_time_and_counts_one_tap() {
        let mut r = Rig::out();
        r.pressed = true;
        // 8 steps of 5 ms = 40 ms: still sliding
        r.run(0.005, 8);
        assert!(!r.m.is_down());
        assert_eq!(r.m.taps, 0);
        assert!(r.m.lift > 0.0 && r.m.lift < 1.0);
        // expected lift after 40 ms: 1 - (40/45)^2
        assert!((r.m.lift - (1.0 - (0.04f64 / 0.045).powi(2))).abs() < 1e-9);
        r.run(0.005, 2);
        assert!(r.m.is_down());
        assert_eq!(r.m.taps, 1);
        assert_eq!(r.m.lift, 0.0);
        assert_eq!(r.m.impact_at, C);
        // overshoot past the duration is the impact age (50 ms - 45 ms)
        assert!((r.m.impact_age - 0.005).abs() < 1e-9);
        // holding does not tap again
        r.run(0.01, 50);
        assert_eq!(r.m.taps, 1);
        assert!(r.m.is_down());
    }

    #[test]
    fn slam_from_partial_lift_is_faster() {
        let mut r = Rig::out();
        r.m.lift = 0.5;
        r.pressed = true;
        // duration = 0.045 * 0.5 = 22.5 ms
        r.run(0.005, 4);
        assert_eq!(r.m.taps, 0);
        r.step(0.005);
        assert_eq!(r.m.taps, 1);
        // very low lift is floored at 0.3
        let mut r = Rig::out();
        r.m.lift = 0.1;
        r.pressed = true;
        r.run(0.003, 4); // 12 ms < 13.5 ms
        assert_eq!(r.m.taps, 0);
        r.step(0.003); // 15 ms
        assert_eq!(r.m.taps, 1);
    }

    #[test]
    fn stays_down_at_least_min_contact_then_lifts() {
        let mut r = Rig::out();
        r.pressed = true;
        while !r.m.is_down() {
            r.step(0.005);
        }
        // contact just happened (contact time 0); release right away
        r.pressed = false;
        for _ in 0..4 {
            r.step(0.01); // 10, 20, 30, 40 ms of contact
            assert!(r.m.is_down());
        }
        r.step(0.01); // 50 ms >= 45 ms
        assert!(!r.m.is_down());
        assert_eq!(r.m.lift, 0.0);
        // now the lift approaches 1 with tau 0.045
        r.step(0.045);
        assert!(approx(r.m.lift, 1.0 - (-1.0f64).exp()));
        r.run(0.01, 100);
        assert_eq!(r.m.lift, 1.0);
    }

    #[test]
    fn press_and_release_between_frames_still_taps() {
        let mut r = Rig::out();
        r.m.press();
        r.m.release();
        r.run(0.01, 6);
        assert_eq!(r.m.taps, 1);
    }

    #[test]
    fn press_while_down_does_not_restart() {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10);
        r.pressed = false;
        r.step(0.005);
        r.pressed = true; // pressed again during the minimum contact
        r.run(0.01, 20);
        assert_eq!(r.m.taps, 1);
        assert!(r.m.is_down());
    }

    #[test]
    fn step_reports_changes() {
        let mut r = Rig::new();
        r.inside = false;
        assert!(!r.step(0.016), "put away: nothing to redraw");
        r.inside = true;
        assert!(r.step(0.016));
        r.run(0.01, 200);
        assert!(!r.step(0.01), "idle at rest: nothing changed");
        r.cursor.x += 5.0;
        assert!(r.step(0.01));
        r.pressed = true;
        assert!(r.step(0.01));
    }

    #[test]
    fn impact_age_stops_counting_at_life() {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10);
        r.run(0.1, 5);
        assert!(r.m.impact_age >= IMPACT_LIFE);
        let a = r.m.impact_age;
        r.run(0.1, 3);
        assert_eq!(r.m.impact_age, a);
    }

    #[test]
    fn trail_alpha_curve() {
        assert_eq!(trail_alpha(0.0), 1.0);
        assert_eq!(trail_alpha(0.999), 1.0);
        assert_eq!(trail_alpha(1.0), 1.0);
        assert!(approx(trail_alpha(2.0), 0.5));
        assert_eq!(trail_alpha(3.0), 0.0);
        assert_eq!(trail_alpha(10.0), 0.0);
        assert_eq!(trail_level(0.5), 24);
        assert_eq!(trail_level(2.0), 12);
        assert_eq!(trail_level(3.0), 0);
    }

    fn down_rig() -> Rig {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10);
        assert!(r.m.is_down());
        r
    }

    #[test]
    fn trails_start_only_after_moving_beyond_draw_after() {
        let mut r = down_rig();
        r.cursor = Point::new(C.x + 3.0, C.y); // exactly 3: not more than 3
        r.step(0.01);
        assert!(r.m.trails.is_empty());
        r.cursor = Point::new(C.x + 3.5, C.y);
        r.step(0.01);
        assert_eq!(r.m.trails.len(), 1);
        let t = &r.m.trails[0];
        assert_eq!(t[0].pos, C, "first point is the impact point");
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].pos, r.cursor);
        assert!(approx(t[0].time, r.now) && approx(t[1].time, r.now));
    }

    #[test]
    fn trail_points_keep_spacing() {
        let mut r = down_rig();
        r.cursor = Point::new(C.x + 10.0, C.y);
        r.step(0.01);
        let n = r.m.trails[0].len();
        // sub-spacing moves add nothing
        r.cursor.x += 1.0;
        r.step(0.01);
        assert_eq!(r.m.trails[0].len(), n);
        r.cursor.x += 0.4; // now 1.4 from the last point
        r.step(0.01);
        assert_eq!(r.m.trails[0].len(), n);
        r.cursor.x += 0.2; // 1.6 >= 1.5
        r.step(0.01);
        assert_eq!(r.m.trails[0].len(), n + 1);
        for t in &r.m.trails {
            for w in t.windows(2) {
                assert!(w[1].pos.distance(w[0].pos) >= POINT_SPACING - 1e-9);
            }
        }
    }

    #[test]
    fn releasing_ends_the_line_and_a_new_press_starts_another() {
        let mut r = down_rig();
        for k in 1..=5 {
            r.cursor = Point::new(C.x + 10.0 * k as f64, C.y);
            r.step(0.01);
        }
        assert_eq!(r.m.trails.len(), 1);
        r.pressed = false;
        r.run(0.01, 10); // lifts
        assert!(!r.m.is_down());
        assert_eq!(r.m.trails.len(), 1, "the finished line stays and fades");
        r.pressed = true;
        r.run(0.005, 10); // tap again, here
        let here = r.cursor;
        r.cursor = Point::new(here.x, here.y + 20.0);
        r.step(0.01);
        assert_eq!(r.m.trails.len(), 2);
        assert_eq!(r.m.trails[1][0].pos, here);
    }

    #[test]
    fn plain_tap_leaves_no_trail() {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10);
        r.cursor.x += 2.0;
        r.run(0.01, 5);
        r.pressed = false;
        r.run(0.01, 20);
        assert!(r.m.trails.is_empty());
    }

    #[test]
    fn trail_points_expire_after_three_seconds() {
        let mut r = down_rig();
        for k in 1..=5 {
            r.cursor = Point::new(C.x + 10.0 * k as f64, C.y);
            r.step(0.01);
        }
        r.pressed = false;
        r.step(0.01);
        let first_time = r.m.trails[0][0].time;
        // just under 3 s after the last point: all but possibly the oldest are still there
        while r.now - first_time < 2.95 {
            r.step(0.05);
        }
        assert!(!r.m.trails.is_empty());
        while r.now - first_time < 3.2 {
            r.step(0.05);
        }
        assert!(r.m.trails.is_empty(), "everything is gone after 3 s: {:?}", r.m.trails);
        // and the redraw flag goes quiet afterwards
        r.run(0.05, 5);
        assert!(!r.step(0.05));
    }

    #[test]
    fn holding_still_while_drawing_expires_but_keeps_the_open_line() {
        let mut r = down_rig();
        r.cursor = Point::new(C.x + 10.0, C.y);
        r.step(0.01);
        assert_eq!(r.m.trails.len(), 1);
        // hold still for longer than the fade time: points vanish, the open line stays (and may be empty)
        r.run(0.1, 40);
        assert_eq!(r.m.trails.len(), 1);
        assert!(r.m.trails[0].len() <= 1);
        // moving again continues the same line
        r.cursor.x += 20.0;
        r.step(0.01);
        assert_eq!(r.m.trails.len(), 1);
        assert_eq!(r.m.trails[0].last().unwrap().pos, r.cursor);
    }

    #[test]
    fn reset_clears_everything_but_the_tap_count() {
        let mut r = down_rig();
        r.cursor.x += 30.0;
        r.step(0.01);
        r.m.reset();
        assert!(r.m.trails.is_empty());
        assert_eq!(r.m.presence, 0.0);
        assert_eq!(r.m.lift, 1.0);
        assert!(!r.m.is_down());
        assert!(r.m.impact_age.is_infinite());
        assert_eq!(r.m.taps, 1);
    }

    // ---- plan -------------------------------------------------------------------------------------------------

    #[test]
    fn plan_nothing_when_put_away() {
        let m = Motion::new();
        let p = plan(&m, 0.0);
        assert_eq!(p, StickPlan::default());
    }

    #[test]
    fn plan_slice_geometry_without_extension() {
        // a short reach: no telescoping
        let s = slices(SCALE, 100.0);
        assert_eq!(s.len(), 5);
        let heights: Vec<f64> = s.iter().map(|s| s.dst.h).collect();
        assert_eq!(heights, vec![215.0, 103.0, 79.0, 187.0, 433.0]);
        assert_eq!(s[0].dst.x, -58.0);
        assert_eq!(s[0].dst.y, -40.0);
        assert_eq!(s[0].dst.w, 164.0);
        // slices stack, each starting where the nominal previous one ended
        assert_eq!(s[1].dst.y, -40.0 + 214.0);
        assert_eq!(s[2].dst.y, -40.0 + 316.0);
        assert_eq!(s[3].dst.y, -40.0 + 394.0);
        assert_eq!(s[4].dst.y, -40.0 + 580.0);
        // source rows
        assert_eq!(s[0].src, Rect::new(0.0, 0.0, 164.0, 214.0));
        assert_eq!(s[1].src, Rect::new(0.0, 214.0, 164.0, 102.0));
        assert_eq!(s[2].src, Rect::new(0.0, 316.0, 164.0, 78.0));
        assert_eq!(s[3].src, Rect::new(0.0, 394.0, 164.0, 186.0));
        assert_eq!(s[4].src, Rect::new(0.0, 580.0, 164.0, 432.0));
    }

    #[test]
    fn plan_slice_geometry_with_extension() {
        let reach = 1000.0;
        let scale = 0.7;
        let extend = (reach / scale - (796.0 - 40.0)) / 2.0;
        assert!(extend > 0.0);
        let s = slices(scale, reach);
        assert!(approx(s[1].dst.h, 102.0 + extend + 1.0));
        assert!(approx(s[3].dst.h, 186.0 + extend + 1.0));
        assert!(approx(s[0].dst.h, 215.0));
        assert!(approx(s[2].dst.h, 79.0));
        // the grip starts lower by 2 * extend
        assert!(approx(s[4].dst.y, -40.0 + 580.0 + 2.0 * extend));
        // the middle of the grip then sits exactly `reach` from the pad in scaled units
        let grip_mid_y = s[4].dst.y + (796.0 - 580.0);
        assert!(approx(grip_mid_y * scale, reach));
    }

    fn out_plan() -> (Motion, StickPlan) {
        let mut r = Rig::out();
        r.cursor = Point::new(250.0, 180.0);
        r.run(0.01, 100);
        let p = plan(&r.m, r.now);
        (r.m, p)
    }

    #[test]
    fn plan_hotspot_maps_to_tip_when_out_and_not_rattling() {
        let (m, p) = out_plan();
        let stick = p.stick.as_ref().unwrap();
        // idle: no impact, no rattle; back = 0 because presence = 1
        assert!(p.ring.is_none() && p.impact.is_none());
        let hot = stick.transform.apply(Point::new(0.0, 0.0));
        assert!((hot.x - m.tip.x).abs() < 1e-9 && (hot.y - m.tip.y).abs() < 1e-9);
        // sprite pixel (58, 40) lands at the first slice origin -> (0,0) local -> the tip
        let s0 = stick.slices[0].dst;
        let p0 = stick.transform.apply(Point::new(s0.x + PAD_X, s0.y + PAD_Y));
        assert!((p0.x - m.tip.x).abs() < 1e-9 && (p0.y - m.tip.y).abs() < 1e-9);
        // lift = 1 -> scale 0.7 * 1.2
        assert!(approx(stick.scale, 0.7 * 1.2));
        assert!(approx(stick.transform.determinant(), stick.scale * stick.scale));
    }

    #[test]
    fn plan_stick_points_toward_the_holder() {
        let (m, p) = out_plan();
        let stick = p.stick.unwrap();
        // the local +y axis (down the stick) must map onto the tip -> anchor direction
        let dir = stick.transform.apply_vector(Point::new(0.0, 1.0));
        let want = (m.anchor - m.tip) / (m.anchor - m.tip).length();
        let got = dir / dir.length();
        assert!(approx(got.x, want.x) && approx(got.y, want.y));
        // and the angle matches atan2(-dx, dy)
        let d = m.anchor - m.tip;
        assert!(approx(stick.angle_deg, (-d.x).atan2(d.y).to_degrees()));
    }

    #[test]
    fn plan_grip_reaches_the_holder() {
        let (m, p) = out_plan();
        let stick = p.stick.unwrap();
        // The shadow is drawn with scale 0.7; the stick uses the grown scale. In both the middle of the grip is at
        // `reach` along the axis from the pad when the stick is extended.
        let reach = (m.anchor - m.tip).length();
        assert!(reach / stick.scale > GRIP_MIDDLE - PAD_Y, "test setup must telescope");
        let grip = stick.slices[4];
        let mid = stick.transform.apply(Point::new(0.0, grip.dst.y + (GRIP_MIDDLE - TUBE_END)));
        assert!(((mid - m.tip).length() - reach).abs() < 1e-6);
    }

    #[test]
    fn plan_shadow_follows_lift() {
        let (m, p) = out_plan();
        let sh = p.shadow.unwrap();
        assert!(approx(sh.opacity, 0.42 - 0.1));
        assert!(approx(sh.draw.scale, 0.7));
        let at = sh.draw.transform.apply(Point::ZERO);
        let want = m.tip + Point::new(14.0, 22.0) + Point::new(2.0, 3.0);
        assert!(approx(at.x, want.x) && approx(at.y, want.y));
        // on the page the shadow sits just under the finger and is darker
        let mut m2 = m.clone();
        m2.lift = 0.0;
        let sh2 = plan(&m2, 1.0).shadow.unwrap();
        assert!(approx(sh2.opacity, 0.42));
        let at2 = sh2.draw.transform.apply(Point::ZERO);
        assert!(approx(at2.x, m.tip.x + 2.0) && approx(at2.y, m.tip.y + 3.0));
    }

    #[test]
    fn plan_hiding_slides_back_along_the_axis() {
        let (mut m, _) = out_plan();
        m.presence = 0.5;
        let p = plan(&m, 1.0);
        let stick = p.stick.unwrap();
        let reach = (m.anchor - m.tip).length();
        let back = 0.25 * (reach + 160.0);
        let moved = stick.transform.apply(Point::ZERO) - m.tip;
        assert!(approx(moved.length(), back));
        // gone entirely at presence 0
        m.presence = 0.0;
        assert!(plan(&m, 1.0).stick.is_none());
    }

    #[test]
    fn plan_degenerate_reach_draws_no_stick() {
        let mut m = Motion::new();
        m.presence = 1.0;
        m.tip = Point::new(10.0, 10.0);
        m.anchor = Point::new(10.0, 10.5);
        assert!(plan(&m, 0.0).stick.is_none());
    }

    #[test]
    fn plan_impact_effects_at_contact() {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10); // impact_age 5 ms
        let p = plan(&r.m, r.now);
        let age = r.m.impact_age;
        let t = age / 0.3;
        let ring = p.ring.unwrap();
        assert_eq!(ring.center, C);
        assert!(approx(ring.radius, 18.0 + 46.0 * (1.0 - (1.0 - t) * (1.0 - t))));
        assert!(approx(ring.white_width, 6.0 * (1.0 - t) + 1.0));
        assert!(approx(ring.ink_width, 3.0 * (1.0 - t) + 0.5));
        assert!(approx(ring.opacity, (1.0 - t) * 0.9));
        assert_eq!(ring.ink, Rgba::rgb(0x16, 0x16, 0x1A));

        let lines = p.impact.unwrap();
        assert_eq!(lines.segments.len(), 7);
        assert_eq!(lines.halo_width, 7.0);
        assert_eq!(lines.ink_width, 3.4);
        assert!(approx(lines.opacity, 1.0 - t * t));
        let grow = 1.0 - (1.0 - t).powi(3);
        let r0 = 30.0 + 22.0 * grow;
        let r1 = r0 + 20.0 * (1.0 - 0.6 * grow);
        for s in &lines.segments {
            assert!(approx((s.from - C).length(), r0));
            assert!(approx((s.to - C).length(), r1));
        }
        // the middle line (i = 0) points away from the holder
        let pointing = -(r.m.anchor - r.m.tip) / (r.m.anchor - r.m.tip).length();
        let mid = (lines.segments[3].from - C) / r0;
        assert!(approx(mid.x, pointing.x) && approx(mid.y, pointing.y));
        // neighbours are 36 degrees apart
        let a = (lines.segments[3].from - C).rotated(36f64.to_radians());
        let b = lines.segments[4].from - C;
        assert!(approx(a.x, b.x) && approx(a.y, b.y));

        // rattle: angle differs from the plain angle by 2.4 * sin(...) * exp(...)
        let stick = p.stick.unwrap();
        let d = r.m.anchor - r.m.tip;
        let plain = (-d.x).atan2(d.y).to_degrees();
        let rattle = 2.4 * (age * 2.0 * std::f64::consts::PI * 24.0).sin() * (-age / 0.07).exp();
        assert!(approx(stick.angle_deg, plain + rattle));
        // squash shrinks the grown scale; lift is 0 here
        let squash = 0.07 * (-age / 0.035).exp();
        assert!(approx(stick.scale, 0.7 * (1.0 - squash)));
        // the shadow has no rattle
        assert!(approx(p.shadow.unwrap().draw.angle_deg, plain));
    }

    #[test]
    fn plan_impact_effects_end_after_impact_life() {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10);
        r.run(0.05, 10);
        let p = plan(&r.m, r.now);
        assert!(p.ring.is_none() && p.impact.is_none());
        assert!(p.stick.is_some());
    }

    #[test]
    fn plan_no_impact_effects_while_mostly_hidden() {
        let mut r = Rig::out();
        r.pressed = true;
        r.run(0.005, 10);
        r.m.presence = 0.5;
        let p = plan(&r.m, r.now);
        assert!(p.ring.is_none() && p.impact.is_none());
    }

    fn trail_motion(ages: &[f64]) -> (Motion, f64) {
        // points along x with the given ages, drawn at now = 10
        let now = 10.0;
        let mut m = Motion::new();
        let pts: Vec<TrailPoint> = ages
            .iter()
            .enumerate()
            .map(|(i, a)| TrailPoint { pos: Point::new(i as f64 * 10.0, 5.0), time: now - a })
            .collect();
        m.trails.push(pts);
        (m, now)
    }

    #[test]
    fn plan_trails_passes_and_styles() {
        let (m, now) = trail_motion(&[0.5, 0.4, 0.3, 0.2, 0.1]);
        let p = plan(&m, now);
        assert_eq!(p.trails.len(), 2, "one run per pass, all points in one level");
        let (edge, ink) = (&p.trails[0], &p.trails[1]);
        assert_eq!(edge.pass, TrailPass::Edge);
        assert_eq!(ink.pass, TrailPass::Ink);
        assert_eq!(edge.width, 9.0);
        assert_eq!(ink.width, 5.0);
        assert_eq!(edge.level, 24);
        assert_eq!(ink.level, 24);
        assert!(approx(edge.alpha, 0.9));
        assert!(approx(ink.alpha, 1.0));
        assert_eq!(edge.color, Rgba::new(255, 255, 255, 230)); // round(255 * 0.9)
        assert_eq!(ink.color, Rgba::new(0xFF, 0x3B, 0x30, 255));
        assert_eq!(edge.points.len(), 5);
        // path: move, 3 quads through midpoints, final line
        assert_eq!(edge.path.len(), 5);
        assert_eq!(edge.path[0], PathSeg::MoveTo(Point::new(0.0, 5.0)));
        assert_eq!(edge.path[1], PathSeg::QuadTo { ctrl: Point::new(10.0, 5.0), to: Point::new(15.0, 5.0) });
        assert_eq!(edge.path[3], PathSeg::QuadTo { ctrl: Point::new(30.0, 5.0), to: Point::new(35.0, 5.0) });
        assert_eq!(edge.path[4], PathSeg::LineTo(Point::new(40.0, 5.0)));
    }

    #[test]
    fn plan_trails_alpha_level_at_age() {
        let (m, now) = trail_motion(&[2.0, 2.0, 2.0]);
        let p = plan(&m, now);
        assert_eq!(p.trails.len(), 2);
        assert_eq!(p.trails[1].level, 12);
        assert!(approx(p.trails[1].alpha, 0.5));
        assert!(approx(p.trails[0].alpha, 0.45));
    }

    #[test]
    fn plan_trails_split_runs_by_level() {
        // oldest first: ages 2.0 (level 12), 1.5 (level 18), 1.5, 0.2 (level 24), 0.1
        let (m, now) = trail_motion(&[2.0, 1.5, 1.4, 0.2, 0.1]);
        let p = plan(&m, now);
        // levels: 12, 18, 19?, ... compute: alpha(1.4) = 1-0.2 = 0.8 -> ceil(19.2) = 20
        let ink: Vec<&TrailRun> = p.trails.iter().filter(|r| r.pass == TrailPass::Ink).collect();
        let levels: Vec<u32> = ink.iter().map(|r| r.level).collect();
        assert_eq!(levels, vec![12, 18, 20, 24]);
        // runs share their end points so there are no gaps
        assert_eq!(ink[0].points.last(), ink[1].points.first());
        assert_eq!(ink[1].points.last(), ink[2].points.first());
        // the last segment (point 3 -> 4) is drawn at the level of point 3
        assert_eq!(ink[3].points.len(), 2);
        // all edge runs come before all ink runs
        let first_ink = p.trails.iter().position(|r| r.pass == TrailPass::Ink).unwrap();
        assert!(p.trails[..first_ink].iter().all(|r| r.pass == TrailPass::Edge));
        assert!(p.trails[first_ink..].iter().all(|r| r.pass == TrailPass::Ink));
    }

    #[test]
    fn plan_trails_skip_fully_faded_and_short() {
        let (m, now) = trail_motion(&[3.5, 3.2, 3.1]);
        assert!(plan(&m, now).trails.is_empty());
        let (m, now) = trail_motion(&[0.1]);
        assert!(plan(&m, now).trails.is_empty());
    }

    #[test]
    fn plan_draws_trails_even_when_the_stick_is_put_away() {
        let (m, now) = trail_motion(&[0.5, 0.4]);
        assert_eq!(m.presence, 0.0);
        let p = plan(&m, now);
        assert_eq!(p.trails.len(), 2);
        assert!(p.stick.is_none() && p.shadow.is_none());
    }
}
