// =============================================================================
// File: tentaflow-view/src/scene.rs
// Purpose: What moves all the time and is drawn anew for every frame. A scene is
//          painted straight on the surface, so nothing around it is looked at; it
//          knows only lines, which every surface can draw.
// =============================================================================

use std::rc::Rc;

/// The place a scene has, in the units of the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sight {
    pub wide: f64,
    pub high: f64,
}

pub trait Pen {
    /// Lines of one colour, each from its first two numbers to the other two.
    fn lines(&mut self, rgb: [u8; 3], alpha: f64, wide: f64, all: &[[f32; 4]]);
}

pub trait Scene {
    /// `now` is in seconds from anywhere. A person who asked for calm gets a
    /// picture that stands still.
    fn paint(&self, now: f64, calm: bool, sight: Sight, pen: &mut dyn Pen);
}

/// A scene as a node carries it (`Place::Scene`); the same one stays itself.
#[derive(Clone)]
pub struct Shown(pub Rc<dyn Scene>);

impl PartialEq for Shown {
    fn eq(&self, other: &Shown) -> bool {
        std::ptr::addr_eq(Rc::as_ptr(&self.0), Rc::as_ptr(&other.0))
    }
}

impl std::fmt::Debug for Shown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shown({:p})", Rc::as_ptr(&self.0))
    }
}
