// =============================================================================
// File: tentaflow-view-web/src/settle.rs
// Purpose: What has a name (attribute `settles`) is seen to go from where it was
//          to where it is now: within its list, into another one, or from under
//          the hand that carried it.
// =============================================================================

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use js_sys::{Array, Function, Object, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};

use crate::screen::call;

/// `--tf-calm` and `--tf-spring-smooth` of the stylesheet.
pub const WAY_MS: f64 = 240.0;
pub const WAY: &str = "cubic-bezier(0.32, 0.72, 0, 1)";
/// Says that somebody else is seen in its place for a moment.
const COMES: &str = "data-comes";

struct Own {
    id: u32,
    name: String,
    element: Element,
    way: Option<JsValue>,
}

struct Was {
    id: u32,
    x: f64,
    y: f64,
    wide: f64,
    high: f64,
    /// Its place in the page, which does not change while it is on its way.
    at: (i32, i32),
}

/// Pictures in flight over everything, by the name of what they show.
type Flights = Rc<RefCell<HashMap<String, Element>>>;

#[derive(Default)]
pub struct Settles {
    all: Vec<Own>,
    was: HashMap<String, Was>,
    /// Taken off the screen since the last drawing.
    gone: HashMap<String, Element>,
    flights: Flights,
}

fn at(element: &Element) -> (i32, i32) {
    element.dyn_ref::<HtmlElement>().map_or((0, 0), |own| (own.offset_left(), own.offset_top()))
}

pub fn now() -> f64 {
    web_sys::window().and_then(|window| window.performance()).map_or(0.0, |clock| clock.now())
}

pub fn next_frame(step: impl FnOnce() + 'static) {
    if let Some(window) = web_sys::window() {
        let _ = window.request_animation_frame(Closure::once_into_js(step).unchecked_ref());
    }
}

impl Settles {
    pub fn named(&mut self, id: u32, element: &Element, name: Option<&str>) {
        self.all.retain(|own| own.id != id);
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            self.all.push(Own { id, name: name.to_owned(), element: element.clone(), way: None });
        }
    }

    pub fn free(&mut self, id: u32) {
        self.all.retain(|own| own.id != id);
    }

    /// The node leaves the screen; what it looked like may still be needed.
    pub fn leaves(&mut self, id: u32) {
        if let Some(own) = self.all.iter().find(|own| own.id == id) {
            self.gone.insert(own.name.clone(), own.element.clone());
        }
    }

    /// Where everything is, before the tree changes.
    pub fn hold(&mut self) {
        let flights = self.flights.borrow();
        self.was = self
            .all
            .iter()
            .filter_map(|own| {
                let rect = flights.get(&own.name).unwrap_or(&own.element).get_bounding_client_rect();
                (rect.width() > 0.0).then(|| (own.name.clone(), Was { id: own.id, x: rect.left(), y: rect.top(), wide: rect.width(), high: rect.height(), at: at(&own.element) }))
            })
            .collect();
    }

    /// Everything that got another place is seen to go there.
    pub fn go(&mut self, root: &Element, calm: bool) {
        let was = std::mem::take(&mut self.was);
        let mut gone = std::mem::take(&mut self.gone);
        if calm {
            return;
        }
        let moved: Vec<(usize, &Was)> = self.all.iter().enumerate().filter_map(|(nth, own)| Some((nth, was.get(&own.name)?))).filter(|(nth, was)| self.all[*nth].id != was.id || at(&self.all[*nth].element) != was.at).collect();
        for (nth, _) in &moved {
            if let Some(way) = self.all[*nth].way.take() {
                stop(&way);
            }
        }
        let ways: Vec<(usize, f64, f64)> = moved
            .iter()
            .map(|(nth, was)| {
                let rect = self.all[*nth].element.get_bounding_client_rect();
                (*nth, was.x - rect.left(), was.y - rect.top())
            })
            .collect();
        for ((nth, dx, dy), (_, was)) in ways.into_iter().zip(&moved) {
            let own = &mut self.all[nth];
            if let Some(old) = gone.remove(&own.name).filter(|_| own.id != was.id) {
                fly(root, &self.flights, &own.name, old, &own.element, was);
            } else if dx.abs() > 0.5 || dy.abs() > 0.5 {
                own.way = animate(&own.element, &[("translate", &format!("{dx}px {dy}px"), "0 0")], "replace");
            }
        }
    }
}

fn stop(way: &JsValue) {
    if let Some(cancel) = Reflect::get(way, &"cancel".into()).ok().and_then(|own| own.dyn_into::<Function>().ok()) {
        let _ = cancel.call0(way);
    }
}

/// Every change is a property, its first and its last value.
pub fn animate(element: &Element, changes: &[(&str, &str, &str)], composite: &str) -> Option<JsValue> {
    let (options, steps) = (Object::new(), Object::new());
    for (what, from, to) in changes {
        let _ = Reflect::set(&steps, &(*what).into(), &Array::of2(&(*from).into(), &(*to).into()));
    }
    for (name, value) in [("duration", JsValue::from_f64(WAY_MS)), ("easing", WAY.into()), ("composite", composite.into())] {
        let _ = Reflect::set(&options, &name.into(), &value);
    }
    Reflect::get(element, &"animate".into()).ok()?.dyn_into::<Function>().ok()?.call2(element, &steps, &options).ok()
}

/// The old picture goes over everything to the place of the new one, wherever
/// that is by then, and only then the new one is seen. A list cuts off what
/// leaves it, so the new one could not go that way itself.
fn fly(root: &Element, flights: &Flights, name: &str, old: Element, to: &Element, was: &Was) {
    let Some(page) = root.owner_document() else { return };
    let Some(sheet) = page.create_element("div").ok().and_then(|made| made.dyn_into::<HtmlElement>().ok()) else { return };
    let _ = sheet.set_attribute("class", "tv-flight");
    let _ = sheet.set_attribute("popover", "manual");
    let _ = sheet.set_attribute("aria-hidden", "true");
    for (name, value) in [("left", was.x), ("top", was.y), ("width", was.wide), ("height", was.high)] {
        let _ = sheet.style().set_property(name, &format!("{value}px"));
    }
    for name in ["popover", COMES, "style"] {
        let _ = old.remove_attribute(name);
    }
    let _ = sheet.append_child(&old);
    let _ = root.append_child(&sheet);
    call(&sheet, "showPopover");
    let _ = to.set_attribute(COMES, "");
    if let Some(before) = flights.borrow_mut().insert(name.to_owned(), sheet.clone().into()) {
        before.remove();
    }
    step(Flight { sheet, to: to.clone(), from: (was.x, was.y), size: (was.wide, was.high), began: now(), name: name.to_owned(), flights: flights.clone() });
}

struct Flight {
    sheet: HtmlElement,
    to: Element,
    from: (f64, f64),
    size: (f64, f64),
    began: f64,
    name: String,
    flights: Flights,
}

fn step(own: Flight) {
    next_frame(move || {
        // Another flight of the same thing took over.
        if !own.sheet.is_connected() {
            return;
        }
        let share = ((now() - own.began) / WAY_MS).clamp(0.0, 1.0);
        if share >= 1.0 || !own.to.is_connected() {
            let _ = own.to.remove_attribute(COMES);
            own.sheet.remove();
            own.flights.borrow_mut().remove(&own.name);
            return;
        }
        let rect = own.to.get_bounding_client_rect();
        // Fast at first, then slower and slower, like everything that goes by `WAY`.
        let gone = 1.0 - (1.0 - share).powi(4);
        let style = own.sheet.style();
        let _ = style.set_property("transform", &format!("translate({}px, {}px)", (rect.left() - own.from.0) * gone, (rect.top() - own.from.1) * gone));
        for (name, from, to) in [("width", own.size.0, rect.width()), ("height", own.size.1, rect.height())] {
            let _ = style.set_property(name, &format!("{}px", from + (to - from) * gone));
        }
        step(own);
    });
}
