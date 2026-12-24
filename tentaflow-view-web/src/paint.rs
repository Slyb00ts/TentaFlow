// =============================================================================
// File: tentaflow-view-web/src/paint.rs
// Purpose: Paints the scenes of a screen on canvases, one frame after another, as
//          long as somebody can see them.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use tentaflow_view::scene::{Pen, Shown, Sight};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{CanvasRenderingContext2d, Element, HtmlCanvasElement};

/// How often what stands still is painted: it may have got another colour.
const CALM_MS: f64 = 400.0;
/// More points on a screen than this nobody sees in lines so soft.
const SHARP: f64 = 2.0;

struct Sheet {
    canvas: HtmlCanvasElement,
    pen: CanvasRenderingContext2d,
}

impl Sheet {
    fn new(into: &Element, class: &str) -> Option<Sheet> {
        let canvas: HtmlCanvasElement = into.owner_document()?.create_element("canvas").ok()?.dyn_into().ok()?;
        canvas.set_class_name(class);
        into.append_child(&canvas).ok()?;
        let pen = canvas.get_context("2d").ok()??.dyn_into().ok()?;
        Some(Sheet { canvas, pen })
    }

    /// Clean, and so large.
    fn begins(&self, wide: f64, high: f64) {
        let (wide, high) = ((wide.round() as u32).max(1), (high.round() as u32).max(1));
        if self.canvas.width() != wide || self.canvas.height() != high {
            self.canvas.set_width(wide);
            self.canvas.set_height(high);
        }
        let _ = self.pen.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        self.pen.clear_rect(0.0, 0.0, f64::from(wide), f64::from(high));
    }
}

impl Pen for Sheet {
    fn lines(&mut self, [red, green, blue]: [u8; 3], alpha: f64, wide: f64, all: &[[f32; 4]]) {
        self.pen.set_stroke_style_str(&format!("rgba({red},{green},{blue},{alpha:.3})"));
        self.pen.set_line_width(wide);
        // Bars of a wave are round; a hair would only cost time.
        self.pen.set_line_cap(if wide >= 3.0 { "round" } else { "butt" });
        self.pen.begin_path();
        for [x, y, to_x, to_y] in all {
            self.pen.move_to(f64::from(*x), f64::from(*y));
            self.pen.line_to(f64::from(*to_x), f64::from(*to_y));
        }
        self.pen.stroke();
    }
}

struct Own {
    id: u32,
    element: Element,
    scene: Shown,
    lines: Sheet,
    glow: Sheet,
    painted: f64,
}

#[derive(Default)]
struct Inner {
    all: Vec<Own>,
    calm: bool,
    frame: Option<Closure<dyn FnMut(f64)>>,
    asked: bool,
}

#[derive(Default, Clone)]
pub struct Scenes(Rc<RefCell<Inner>>);

impl Scenes {
    pub fn new(calm: bool) -> Scenes {
        let own = Scenes(Rc::new(RefCell::new(Inner { calm, ..Inner::default() })));
        let weak = Rc::downgrade(&own.0);
        own.0.borrow_mut().frame = Some(Closure::new(move |now: f64| {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().paint(now);
            }
        }));
        own
    }

    pub fn show(&self, id: u32, element: &Element, scene: &Shown) {
        let mut inner = self.0.borrow_mut();
        if let Some(own) = inner.all.iter_mut().find(|own| own.id == id) {
            own.scene = scene.clone();
            own.painted = f64::MIN;
        } else if let (Some(glow), Some(lines)) = (Sheet::new(element, "tv-scene__glow"), Sheet::new(element, "tv-scene__lines")) {
            inner.all.push(Own { id, element: element.clone(), scene: scene.clone(), lines, glow, painted: f64::MIN });
        }
        inner.ask();
    }

    pub fn free(&self, id: u32) {
        self.0.borrow_mut().all.retain(|own| own.id != id);
    }
}

impl Inner {
    fn ask(&mut self) {
        if self.asked || self.all.is_empty() {
            return;
        }
        if let (Some(window), Some(frame)) = (web_sys::window(), &self.frame) {
            self.asked = window.request_animation_frame(frame.as_ref().unchecked_ref()).is_ok();
        }
    }

    fn paint(&mut self, now: f64) {
        self.asked = false;
        let Some(window) = web_sys::window() else { return };
        let size = |own: Result<JsValue, JsValue>| own.ok().and_then(|own| own.as_f64()).unwrap_or(0.0);
        let (wide, high) = (size(window.inner_width()), size(window.inner_height()));
        for own in &mut self.all {
            if self.calm && now - own.painted < CALM_MS {
                continue;
            }
            let place = own.element.get_bounding_client_rect();
            let in_sight = place.width() > 0.0 && place.height() > 0.0 && place.right() > 0.0 && place.bottom() > 0.0 && place.left() < wide && place.top() < high;
            if !in_sight {
                continue;
            }
            own.painted = now;
            let sight = Sight { wide: place.width(), high: place.height() };
            let sharp = window.device_pixel_ratio().clamp(1.0, SHARP);
            own.lines.begins(sight.wide * sharp, sight.high * sharp);
            let _ = own.lines.pen.set_transform(sharp, 0.0, 0.0, sharp, 0.0, 0.0);
            own.scene.0.paint(now / 1000.0, self.calm, sight, &mut own.lines);
            // The glow is the same picture, small and soft (the stylesheet blurs it).
            own.glow.begins(sight.wide / 2.0, sight.high / 2.0);
            let _ = own.glow.pen.draw_image_with_html_canvas_element_and_dw_and_dh(&own.lines.canvas, 0.0, 0.0, (sight.wide / 2.0).round(), (sight.high / 2.0).round());
        }
        self.ask();
    }
}
