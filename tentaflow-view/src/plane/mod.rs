// =============================================================================
// File: tentaflow-view/src/plane/mod.rs
// Purpose: A place larger than the window it is seen through: it is moved by a
//          hand, made larger with two fingers or a wheel, and brought back so
//          that all of it is seen. What lies there belongs to somebody else.
// =============================================================================

mod view;

use crate::node::Phase;

/// Free place around what is fitted into the window, in pixels.
const EDGE: f64 = 28.0;
/// One press of a button makes it this many times larger.
const STEP: f64 = 1.3;
/// Drawn beyond the window, so that a quick hand does not come to an empty place.
const OVER: f64 = 240.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Area {
    pub const NONE: Area = Area { x0: f64::INFINITY, y0: f64::INFINITY, x1: f64::NEG_INFINITY, y1: f64::NEG_INFINITY };

    pub fn new(x: f64, y: f64, wide: f64, high: f64) -> Area {
        Area { x0: x, y0: y, x1: x + wide, y1: y + high }
    }

    pub fn is_none(&self) -> bool {
        self.x0 > self.x1 || self.y0 > self.y1
    }

    pub fn wide(&self) -> f64 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn high(&self) -> f64 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn join(self, other: Area) -> Area {
        Area { x0: self.x0.min(other.x0), y0: self.y0.min(other.y0), x1: self.x1.max(other.x1), y1: self.y1.max(other.y1) }
    }

    pub fn grown(self, by: f64) -> Area {
        Area { x0: self.x0 - by, y0: self.y0 - by, x1: self.x1 + by, y1: self.y1 + by }
    }

    pub fn meets(&self, other: &Area) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    pub fn middle(&self) -> (f64, f64) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }
}

#[derive(Clone, Debug)]
pub enum PlaneMsg {
    Sized(f64, f64),
    Drag { phase: Phase, dx: f64, dy: f64 },
    Turn { grow: f64, dx: f64, dy: f64, x: f64, y: f64 },
    /// Larger, or smaller, around the middle.
    Nearer(bool),
    /// As large as it is meant to be.
    Whole,
    Fit,
    /// To a place of the small map, `0..1` of all there is.
    Mini { x: f64, y: f64, glides: bool },
}

pub struct Plane {
    wide: f64,
    high: f64,
    /// Where the beginning of the place lies in the window.
    x: f64,
    y: f64,
    zoom: f64,
    all: Area,
    /// Never larger than this when it is fitted, and never smaller: below it
    /// nothing can be read, and the rest is found by moving.
    fits: (f64, f64),
    /// What is seen when not all of it fits.
    start: Option<(f64, f64)>,
    /// Somebody has moved it and does not want it moved for them.
    own: bool,
    /// The last way is to be seen.
    glides: bool,
    held: Option<(f64, f64)>,
    /// Seen before the way that is still going on.
    was: Option<Area>,
    /// Part of the window something else lies on: on the right, and at the bottom.
    covered: (f64, f64),
}

impl Plane {
    /// `least` and `most` are the limits of what is fitted by itself.
    pub fn new(least: f64, most: f64) -> Plane {
        Plane { wide: 0.0, high: 0.0, x: 0.0, y: 0.0, zoom: 1.0, all: Area::NONE, fits: (least, most), start: None, own: false, glides: false, held: None, was: None, covered: (0.0, 0.0) }
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    pub fn size(&self) -> (f64, f64) {
        (self.wide, self.high)
    }

    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// The place under a point of the window.
    pub fn under(&self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.x) / self.zoom, (y - self.y) / self.zoom)
    }

    /// The point of the window over a place.
    pub fn over(&self, x: f64, y: f64) -> (f64, f64) {
        (x * self.zoom + self.x, y * self.zoom + self.y)
    }

    fn window(&self) -> Area {
        let ((x0, y0), (x1, y1)) = (self.under(0.0, 0.0), self.under(self.wide, self.high));
        Area { x0, y0, x1, y1 }
    }

    /// What the small map shows.
    fn charted(&self) -> Area {
        self.all.grown(12.0)
    }

    /// The part that has to be drawn.
    pub fn seen(&self) -> Area {
        if self.wide == 0.0 {
            return Area { x0: -1e4, y0: -1e4, x1: 1e4, y1: 1e4 };
        }
        let now = self.window().grown(OVER / self.zoom);
        self.was.map_or(now, |was| was.join(now))
    }

    pub fn is_whole(&self) -> bool {
        let window = self.window();
        window.x0 <= self.all.x0 && window.y0 <= self.all.y0 && window.x1 >= self.all.x1 && window.y1 >= self.all.y1
    }

    /// What lies there changed. It is fitted again, unless somebody looks at a
    /// place of their own.
    pub fn lay(&mut self, all: Area, start: Option<(f64, f64)>) {
        let first = self.all.is_none();
        (self.all, self.start) = (all, start);
        if !self.own {
            self.go(!first, Plane::fit);
        }
    }

    /// From now on it is not moved for them.
    pub fn stay(&mut self) {
        self.own = true;
    }

    /// Something lies on that much of the window now.
    pub fn cover(&mut self, right: f64, below: f64) {
        self.covered = (right, below);
    }

    fn go(&mut self, glides: bool, way: impl FnOnce(&mut Plane)) {
        let was = self.window();
        let had = (self.x, self.y, self.zoom);
        way(self);
        self.glides = glides && self.wide > 0.0;
        self.was = (self.glides && had != (self.x, self.y, self.zoom)).then_some(was);
    }

    fn fit(&mut self) {
        if self.all.is_none() || self.wide == 0.0 {
            return;
        }
        let (wide, high) = (self.wide - self.covered.0, self.high - self.covered.1);
        let (least, most) = self.fits;
        let fits = ((wide - 2.0 * EDGE) / self.all.wide().max(1.0)).min((high - 2.0 * EDGE) / self.all.high().max(1.0));
        self.zoom = fits.clamp(least, most);
        let (x, y) = self.all.middle();
        (self.x, self.y) = (wide / 2.0 - x * self.zoom, high / 2.0 - y * self.zoom);
        if let Some((x, y)) = self.start.filter(|_| fits < least) {
            // The first of it is at the top; what is narrow enough stays in the middle.
            if self.all.wide() * self.zoom > wide - 2.0 * EDGE {
                self.x = wide / 2.0 - x * self.zoom;
            }
            if self.all.high() * self.zoom > high - 2.0 * EDGE {
                self.y = EDGE - y * self.zoom;
            }
        }
    }

    fn grow(&mut self, by: f64, x: f64, y: f64) {
        let (least, _) = self.fits;
        let whole = ((self.wide - 2.0 * EDGE) / self.all.wide().max(1.0)).min((self.high - 2.0 * EDGE) / self.all.high().max(1.0));
        let zoom = (self.zoom * by).clamp(whole.min(least).min(0.5).max(0.02), 4.0);
        let by = zoom / self.zoom;
        (self.x, self.y, self.zoom) = (x - (x - self.x) * by, y - (y - self.y) * by, zoom);
    }

    /// Something of what lies there never leaves the window.
    fn hold(&mut self) {
        if self.all.is_none() {
            return;
        }
        let left = |at: f64, from: f64, to: f64, window: f64| at.clamp((60.0 - to * self.zoom).min(window - 60.0 - from * self.zoom), (window - 60.0 - from * self.zoom).max(60.0 - to * self.zoom));
        (self.x, self.y) = (left(self.x, self.all.x0, self.all.x1, self.wide), left(self.y, self.all.y0, self.all.y1, self.high));
    }

    /// Brings a part of it into the window, no further than needed; larger, when it
    /// is too small to be read.
    pub fn bring(&mut self, part: Area, least: f64) {
        self.own = true;
        self.go(true, |own| {
            let (wide, high) = (own.wide - own.covered.0, own.high - own.covered.1);
            if own.zoom < least {
                let (x, y) = part.middle();
                (own.zoom, own.x, own.y) = (least, wide / 2.0 - x * least, high / 2.0 - y * least);
                return;
            }
            let near = |at: f64, from: f64, to: f64, window: f64| {
                let (from, to) = (from * own.zoom + at, to * own.zoom + at);
                let edge = EDGE.min((window - (to - from)).max(0.0) / 2.0);
                if from < edge {
                    at + edge - from
                } else if to > window - edge {
                    at + window - edge - to
                } else {
                    at
                }
            };
            (own.x, own.y) = (near(own.x, part.x0, part.x1, wide), near(own.y, part.y0, part.y1, high));
        });
    }

    /// `true` when it is to be drawn again.
    pub fn update(&mut self, message: PlaneMsg) -> bool {
        match message {
            PlaneMsg::Sized(wide, high) => {
                if (wide, high) == (self.wide, self.high) || wide == 0.0 {
                    return false;
                }
                let first = self.wide == 0.0;
                (self.wide, self.high) = (wide, high);
                if !self.own || first {
                    self.go(false, Plane::fit);
                }
            }
            PlaneMsg::Drag { phase, dx, dy } => match phase {
                Phase::Start => self.held = Some((self.x, self.y)),
                Phase::Move => {
                    let Some((x, y)) = self.held else { return false };
                    self.own = true;
                    self.go(false, |own| {
                        (own.x, own.y) = (x + dx, y + dy);
                        own.hold();
                    });
                }
                // It stays where it is; there is nothing to take back.
                Phase::End | Phase::Cancel => self.held = None,
            },
            PlaneMsg::Turn { grow, dx, dy, x, y } => {
                self.own = true;
                self.go(false, |own| {
                    own.grow(grow, x, y);
                    (own.x, own.y) = (own.x + dx, own.y + dy);
                    own.hold();
                });
            }
            PlaneMsg::Nearer(larger) => {
                self.own = true;
                self.go(true, |own| {
                    let (x, y) = ((own.wide - own.covered.0) / 2.0, (own.high - own.covered.1) / 2.0);
                    own.grow(if larger { STEP } else { 1.0 / STEP }, x, y);
                    own.hold();
                });
            }
            PlaneMsg::Whole => {
                self.own = true;
                self.go(true, |own| {
                    let (x, y) = ((own.wide - own.covered.0) / 2.0, (own.high - own.covered.1) / 2.0);
                    own.grow(1.0 / own.zoom, x, y);
                    own.hold();
                });
            }
            PlaneMsg::Fit => {
                self.own = false;
                self.go(true, Plane::fit);
            }
            PlaneMsg::Mini { x, y, glides } => {
                self.own = true;
                self.go(glides, |own| {
                    let all = own.charted();
                    let (x, y) = (all.x0 + x * all.wide(), all.y0 + y * all.high());
                    (own.x, own.y) = ((own.wide - own.covered.0) / 2.0 - x * own.zoom, (own.high - own.covered.1) / 2.0 - y * own.zoom);
                    own.hold();
                });
            }
        }
        true
    }
}
