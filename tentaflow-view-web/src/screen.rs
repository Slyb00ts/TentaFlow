// =============================================================================
// File: tentaflow-view-web/src/screen.rs
// Purpose: `Surface` made of HTML elements. Looks come from the stylesheet, so
//          there is no style here but places worked out by a control.
// =============================================================================

use std::cell::Cell;
use std::rc::Rc;

use js_sys::{Array, Function, Reflect};
use tentaflow_view::{icons, Key, Kind, On, Place, Surface};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{AddEventListenerOptions, Document, Element, HtmlElement, HtmlInputElement, HtmlTextAreaElement, ResizeObserver};

use crate::settle::{self, Settles};
use crate::{shape, tip};

const SVG: &str = "http://www.w3.org/2000/svg";
/// Property of an element with the number of its node.
const NUMBER: &str = "__tv";
const EDGE: f64 = 8.0;
/// The longest way that is shown when a node goes to its end.
const WAY_MOST: f64 = 260.0;
/// So little below still counts as the end.
const END: f64 = 24.0;
/// The same width at which the stylesheet turns an overlay into a sheet.
pub const PHONE: f64 = 640.0;

struct Spot {
    element: Element,
    kind: Kind,
    x: f64,
    y: f64,
    /// Which node an overlay stands next to, as written in its attributes.
    anchor: Option<String>,
    at: Option<(f64, f64)>,
    side_end: bool,
    /// At least as wide as its anchor.
    fits: bool,
    /// It takes files.
    takes: bool,
    /// It can be carried away.
    lifts: bool,
}

/// A node whose end stays in sight while it grows, unless the person went up;
/// then what they read stays where it is.
struct Follow {
    id: u32,
    at_end: bool,
    /// How far it was scrolled the last time anybody looked.
    top: f64,
    /// What is in it, watched for growing by itself: a picture that came.
    inside: Option<Element>,
    /// The first thing in sight, and where it was.
    holds: Option<(Element, f64)>,
}

pub struct Screen {
    document: Document,
    root: Element,
    spots: Vec<Option<Spot>>,
    sizes: ResizeObserver,
    /// Overlays that just appeared, and what had the keyboard before.
    pub opened: Vec<u32>,
    pub back: Vec<(u32, Option<HtmlElement>)>,
    /// Places for the owner: called with the element when a host node appears or
    /// gets another row.
    pub filler: Option<Function>,
    pub hosts: Vec<u32>,
    /// Just made; they come above the screen when they are on it.
    pub floats: Vec<u32>,
    /// Nodes that lie on another child of their parent, and on which.
    pub over: Vec<(u32, Key)>,
    follows: Vec<Follow>,
    settles: Settles,
    /// Something is carried by a finger, so the page under it stands still.
    pub lifted: Rc<Cell<bool>>,
    stills: Closure<dyn FnMut(web_sys::Event)>,
    /// The person asked the computer for less movement.
    calm: bool,
}

fn asks_for_calm() -> Option<bool> {
    let window = web_sys::window()?;
    let ask = Reflect::get(&window, &"matchMedia".into()).ok()?.dyn_into::<Function>().ok()?;
    Reflect::get(&ask.call1(&window, &"(prefers-reduced-motion: reduce)".into()).ok()?, &"matches".into()).ok()?.as_bool()
}

/// What is inside a node that follows its end: a frame that does not let the
/// movement count as height, and in it the thing that moves.
fn moved(element: &Element) -> Option<Element> {
    element.first_element_child()?.first_element_child()
}

/// The first thing in a scrolled node that can be seen, and how far it is from
/// the top.
fn first_in_sight(element: &Element) -> Option<(Element, f64)> {
    let top = element.get_bounding_client_rect().top();
    let mut at = moved(element)?.first_element_child();
    while let Some(own) = at {
        let rect = own.get_bounding_client_rect();
        if rect.bottom() > top {
            return Some((own, rect.top() - top));
        }
        at = own.next_element_sibling();
    }
    None
}

pub fn number_of(element: &Element) -> Option<u32> {
    let mut at = Some(element.clone());
    while let Some(element) = at {
        if let Some(number) = Reflect::get(&element, &NUMBER.into()).ok().and_then(|number| number.as_f64()) {
            return Some(number as u32);
        }
        at = element.parent_element();
    }
    None
}

impl Screen {
    pub fn new(document: Document, root: Element, sizes: ResizeObserver) -> Screen {
        let lifted = Rc::new(Cell::new(false));
        let carried = lifted.clone();
        let stills = Closure::new(move |event: web_sys::Event| {
            if carried.get() && event.cancelable() {
                event.prevent_default();
            }
        });
        Screen { document, root, spots: Vec::new(), sizes, opened: Vec::new(), back: Vec::new(), filler: None, hosts: Vec::new(), floats: Vec::new(), over: Vec::new(), follows: Vec::new(), settles: Settles::default(), lifted, stills, calm: asks_for_calm().unwrap_or(false) }
    }

    pub fn element(&self, id: u32) -> Option<&Element> {
        self.spots.get(id as usize)?.as_ref().map(|spot| &spot.element)
    }

    fn spot(&mut self, id: u32) -> &mut Spot {
        self.spots[id as usize].as_mut().expect("a drawn node")
    }

    fn style(&self, id: u32, name: &str, value: &str) {
        if let Some(element) = self.element(id).and_then(|element| element.dyn_ref::<HtmlElement>()) {
            let _ = element.style().set_property(name, value);
        }
    }

    pub fn overlays(&self) -> Vec<u32> {
        (0..self.spots.len() as u32).filter(|id| self.spots[*id as usize].as_ref().is_some_and(|spot| spot.kind == Kind::Overlay)).collect()
    }

    pub fn lifts(&self, id: u32) -> bool {
        self.spots.get(id as usize).and_then(Option::as_ref).is_some_and(|spot| spot.lifts && spot.element.has_attribute("lifts"))
    }

    pub fn takes_files(&self) -> bool {
        self.spots.iter().flatten().any(|spot| spot.takes)
    }

    pub fn anchor(&self, id: u32) -> Option<&str> {
        self.spots.get(id as usize)?.as_ref()?.anchor.as_deref()
    }

    /// Whether what opens is a sheet from the bottom, with everything else in
    /// the shade.
    pub fn sheets(&self) -> bool {
        web_sys::window().and_then(|window| window.inner_width().ok()?.as_f64()).is_some_and(|wide| wide <= PHONE)
    }

    /// Hangs on something, unlike a window that stands over everything.
    pub fn hangs(&self, id: u32) -> bool {
        self.spots.get(id as usize).and_then(Option::as_ref).is_some_and(|spot| spot.anchor.is_some() || spot.at.is_some())
    }

    /// Puts an overlay next to its anchor and inside the window. On a phone the
    /// stylesheet makes a sheet of it. With `stay` an overlay that has grown or
    /// shrunk does not jump to the other side of its anchor.
    pub fn stand(&self, id: u32, anchor: Option<&Element>, stay: bool) {
        let Some(window) = web_sys::window() else { return };
        let size = |value: Result<JsValue, JsValue>| value.ok().and_then(|value| value.as_f64()).unwrap_or(0.0);
        let (wide, high) = (size(window.inner_width()), size(window.inner_height()));
        let Some(spot) = self.spots.get(id as usize).and_then(Option::as_ref) else { return };
        if wide <= PHONE || (spot.anchor.is_none() && spot.at.is_none()) {
            return;
        }
        let anchor = anchor.map(Element::get_bounding_client_rect);
        if let (true, Some(rect)) = (spot.fits, &anchor) {
            self.style(id, "min-width", &format!("{}px", rect.width()));
        }
        // Its size when it is open; now it may still be growing.
        let Some((own_wide, own_high)) = spot.element.dyn_ref::<HtmlElement>().map(|own| (f64::from(own.offset_width()), f64::from(own.offset_height()))) else { return };
        let (left, top, bottom) = match (spot.at, anchor) {
            (Some((x, y)), _) => (x, y, y),
            (None, Some(rect)) => (if spot.side_end { rect.right() - own_wide } else { rect.left() }, rect.top() - 6.0, rect.bottom() + 6.0),
            _ => return,
        };
        let below = match spot.element.get_attribute("data-stands").filter(|_| stay) {
            Some(side) => side == "below",
            None => bottom + own_high + EDGE <= high || top < high - bottom,
        };
        let y = if below { bottom } else { top - own_high };
        self.style(id, "left", &format!("{}px", left.min(wide - own_wide - EDGE).max(EDGE).round()));
        self.style(id, "top", &format!("{}px", y.min(high - own_high - EDGE).max(EDGE).round()));
        let room = if below { high - bottom - EDGE } else { top - EDGE };
        self.style(id, "max-height", &format!("{}px", room.max(160.0).round()));
        let _ = spot.element.set_attribute("data-stands", if below { "below" } else { "above" });
    }
}

pub fn call(element: &Element, name: &str) {
    if let Some(function) = Reflect::get(element, &name.into()).ok().and_then(|own| own.dyn_into::<Function>().ok()) {
        let _ = function.apply(element, &Array::new());
    }
}

impl Surface for Screen {
    fn create(&mut self, id: u32, kind: Kind) {
        let tag = match kind {
            Kind::Box | Kind::Overlay | Kind::Float | Kind::Host => "div",
            Kind::Text => "span",
            Kind::Button => "button",
            Kind::Field => "input",
            Kind::Area => "textarea",
            Kind::Icon(_) => "svg",
            Kind::Picture => "img",
            Kind::Link => "a",
            Kind::Drawing => "svg",
            Kind::Path => "path",
        };
        let made = if matches!(tag, "svg" | "path") { self.document.create_element_ns(Some(SVG), tag) } else { self.document.create_element(tag) };
        let element = made.expect("a known tag");
        match kind {
            Kind::Icon(name) => {
                let _ = element.set_attribute("viewBox", "0 0 24 24");
                let _ = element.set_attribute("aria-hidden", "true");
                element.set_inner_html(icons::drawing(name).unwrap_or(""));
            }
            Kind::Button => {
                let _ = element.set_attribute("type", "button");
            }
            Kind::Field => {
                for (name, value) in [("type", "text"), ("autocomplete", "off"), ("spellcheck", "false")] {
                    let _ = element.set_attribute(name, value);
                }
            }
            Kind::Overlay => {
                let _ = element.set_attribute("popover", "manual");
                let _ = element.set_attribute("tabindex", "-1");
                self.opened.push(id);
            }
            Kind::Float => {
                let _ = element.set_attribute("popover", "manual");
                self.floats.push(id);
            }
            Kind::Link => {
                for (name, value) in [("target", "_blank"), ("rel", "noopener noreferrer")] {
                    let _ = element.set_attribute(name, value);
                }
            }
            Kind::Host => self.hosts.push(id),
            Kind::Drawing => {
                let _ = element.set_attribute("aria-hidden", "true");
            }
            Kind::Picture => {
                let _ = element.set_attribute("draggable", "false");
            }
            _ => {}
        }
        let _ = Reflect::set(&element, &NUMBER.into(), &JsValue::from_f64(f64::from(id)));
        if self.spots.len() <= id as usize {
            self.spots.resize_with(id as usize + 1, || None);
        }
        self.spots[id as usize] = Some(Spot { element, kind, x: 0.0, y: 0.0, anchor: None, at: None, side_end: false, fits: false, takes: false, lifts: false });
    }

    fn text(&mut self, id: u32, text: &str) {
        self.spot(id).element.set_text_content(Some(text));
    }

    fn class(&mut self, id: u32, class: &str) {
        let _ = self.spot(id).element.set_attribute("class", class);
    }

    fn attr(&mut self, id: u32, name: &'static str, value: Option<&str>) {
        let spot = self.spot(id);
        match name {
            // What stands in a field is a property; writing the same text again
            // would throw the cursor to its end.
            "value" => {
                let value = value.unwrap_or("");
                if let Some(field) = spot.element.dyn_ref::<HtmlInputElement>() {
                    if field.value() != value {
                        field.set_value(value);
                    }
                } else if let Some(field) = spot.element.dyn_ref::<HtmlTextAreaElement>() {
                    let had = field.value();
                    if had != value {
                        // Something was added at the end while the person writes
                        // in the middle: the cursor stays where it was.
                        let at = field.selection_start().ok().flatten().filter(|at| (*at as usize) < had.encode_utf16().count());
                        let to = field.selection_end().ok().flatten();
                        field.set_value(value);
                        if let (Some(at), Some(to), true) = (at, to, value.starts_with(&had)) {
                            let _ = field.set_selection_range(at, to);
                        }
                    }
                }
            }
            "anchor" => spot.anchor = value.filter(|value| !value.is_empty()).map(str::to_owned),
            "at" => spot.at = value.and_then(|value| value.split_once(',')).and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))),
            "side" => spot.side_end = value == Some("end"),
            "follows" => {
                self.follows.retain(|own| own.id != id);
                if value == Some("end") {
                    self.follows.push(Follow { id, at_end: true, top: 0.0, inside: None, holds: None });
                }
            }
            "fit" => spot.fits = value == Some("anchor"),
            "lifts" => {
                let (element, had) = (spot.element.clone(), std::mem::replace(&mut spot.lifts, true));
                let _ = if value.is_some() { element.set_attribute(name, "") } else { element.remove_attribute(name) };
                if !had {
                    // Has to be there before the finger is, or the page scrolls.
                    let options = AddEventListenerOptions::new();
                    options.set_passive(false);
                    let _ = element.add_event_listener_with_callback_and_add_event_listener_options("touchmove", self.stills.as_ref().unchecked_ref(), &options);
                }
            }
            "settles" => {
                let element = spot.element.clone();
                self.settles.named(id, &element, value);
            }
            _ => {
                let name = match name {
                    "slot" => "data-slot",
                    "title" => tip::WORDS,
                    name => name,
                };
                let _ = match value {
                    Some(value) => spot.element.set_attribute(name, value),
                    None => spot.element.remove_attribute(name),
                };
                if spot.kind == Kind::Host && name == "data-row" && !self.hosts.contains(&id) {
                    self.hosts.push(id);
                }
            }
        }
    }

    fn place(&mut self, id: u32, place: &Place) {
        match place {
            Place::X(x) => {
                self.spot(id).x = *x;
                self.shift(id);
            }
            Place::Y(y) => {
                self.spot(id).y = *y;
                self.shift(id);
            }
            Place::W(wide) => self.style(id, "width", &format!("{wide}px")),
            Place::H(high) => self.style(id, "height", &format!("{high}px")),
            Place::Var(name, value) => self.style(id, name, value),
            Place::Slide { by, .. } => self.play(id, "translate", &format!("0 {by}px"), "0 0", "add"),
            Place::Grow { from, to, .. } => self.play(id, "height", &format!("{from}px"), &format!("{to}px"), "replace"),
            Place::Over(key) => {
                self.over.retain(|(own, _)| *own != id);
                self.over.push((id, key.clone()));
            }
            Place::Shape { path, seen } => {
                if let Some(element) = self.element(id) {
                    shape::change(element, path, *seen && !self.calm);
                }
            }
        }
    }

    fn unplace(&mut self, id: u32, slot: &'static str) {
        match slot {
            "x" | "y" => {
                let spot = self.spot(id);
                if slot == "x" {
                    spot.x = 0.0;
                } else {
                    spot.y = 0.0;
                }
                self.shift(id);
            }
            "w" => self.style(id, "width", ""),
            "h" => self.style(id, "height", ""),
            // What has begun comes to its end by itself.
            "slide" | "grow" | "shape" => {}
            "over" => self.over.retain(|(own, _)| *own != id),
            name => self.style(id, name, ""),
        }
    }

    fn listen(&mut self, id: u32, on: On) {
        // Every other event is caught once, on the root.
        if on == On::Resize {
            let element = self.spot(id).element.clone();
            self.sizes.observe(&element);
        }
        self.spot(id).takes |= on == On::Files;
    }

    fn insert(&mut self, parent: Option<u32>, id: u32, before: Option<u32>) {
        let parent = match parent {
            Some(parent) => self.spot(parent).element.clone(),
            None => self.root.clone(),
        };
        let before = before.and_then(|before| self.element(before).cloned());
        let _ = parent.insert_before(&self.spot(id).element.clone(), before.as_ref().map(AsRef::as_ref));
    }

    fn remove(&mut self, id: u32, leave_ms: u16) {
        let element = self.spot(id).element.clone();
        self.settles.leaves(id);
        self.sizes.unobserve(&element);
        if leave_ms == 0 {
            element.remove();
            return;
        }
        let _ = element.class_list_add("is-leaving");
        let _ = Reflect::delete_property(&element, &NUMBER.into());
        let gone = Closure::once_into_js(move || element.remove());
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(gone.unchecked_ref(), i32::from(leave_ms));
        }
    }

    fn free(&mut self, id: u32) {
        if let Some(spot) = self.spots[id as usize].take() {
            let _ = Reflect::delete_property(&spot.element, &NUMBER.into());
        }
        self.opened.retain(|own| *own != id);
        self.hosts.retain(|own| *own != id);
        self.over.retain(|(own, _)| *own != id);
        self.floats.retain(|own| *own != id);
        self.follows.retain(|own| own.id != id);
        self.settles.free(id);
    }
}

impl Screen {
    /// A place between two points of the screen would blur the letters.
    fn shift(&self, id: u32) {
        if let Some(spot) = self.spots.get(id as usize).and_then(Option::as_ref) {
            let points = web_sys::window().map_or(1.0, |window| window.device_pixel_ratio());
            let whole = |at: f64| (at * points).round() / points;
            self.style(id, "transform", &format!("translate({}px, {}px)", whole(spot.x), whole(spot.y)));
        }
    }

    fn play(&self, id: u32, what: &str, from: &str, to: &str, composite: &str) {
        if let Some(element) = self.element(id) {
            self.animate(element, what, from, to, composite);
        }
    }

    fn animate(&self, element: &Element, what: &str, from: &str, to: &str, composite: &str) {
        if !self.calm {
            settle::animate(element, &[(what, from, to)], composite);
        }
    }

    pub fn open(&self, id: u32) {
        if let Some(element) = self.element(id) {
            call(element, "showPopover");
        }
        // What opened last is on top; news belongs above it.
        for float in self.spots.iter().flatten().filter(|spot| spot.kind == Kind::Float) {
            call(&float.element, "hidePopover");
            call(&float.element, "showPopover");
        }
    }

    /// Lets everything that has another place now go to it.
    pub fn settle(&mut self) {
        self.settles.go(&self.root, self.calm);
    }

    pub fn float(&mut self) {
        for id in std::mem::take(&mut self.floats) {
            if let Some(element) = self.element(id) {
                call(element, "showPopover");
            }
        }
    }

    /// Puts the node on the other one. The first time it is simply there; later
    /// the stylesheet makes it go.
    pub fn lie(&self, id: u32, on: &Element) {
        let (Some(own), Some(on)) = (self.element(id).and_then(|own| own.dyn_ref::<HtmlElement>()), on.dyn_ref::<HtmlElement>()) else { return };
        let at = format!("{} {} {} {}", on.offset_left(), on.offset_top(), on.offset_width(), on.offset_height());
        let had = own.get_attribute("data-over");
        if had.as_deref() == Some(&at) || on.offset_width() == 0 {
            return;
        }
        if had.is_some() {
            let _ = own.set_attribute("data-goes", "");
        }
        let _ = own.set_attribute("data-over", &at);
        for (name, value) in [("left", on.offset_left()), ("top", on.offset_top()), ("width", on.offset_width()), ("height", on.offset_height())] {
            let _ = own.style().set_property(name, &format!("{value}px"));
        }
    }

    /// Remembers where things are, and what the person sees in a node they
    /// scrolled up, before the tree changes.
    pub fn hold(&mut self) {
        self.settles.hold();
        for at in 0..self.follows.len() {
            let own = &self.follows[at];
            let holds = if own.at_end { None } else { self.element(own.id).and_then(first_in_sight) };
            self.follows[at].holds = holds;
        }
    }

    /// Puts every such node where it belongs after something in it changed.
    pub fn follow(&mut self) {
        for at in 0..self.follows.len() {
            let Some(element) = self.element(self.follows[at].id).cloned() else { continue };
            let inside = moved(&element);
            if self.follows[at].inside != inside {
                if let Some(inside) = &inside {
                    self.sizes.observe(inside);
                }
                self.follows[at].inside = inside.clone();
            }
            let own = &mut self.follows[at];
            let now = f64::from(element.scroll_top());
            if own.at_end {
                let end = f64::from(element.scroll_height() - element.client_height());
                if end - now > 1.0 {
                    element.set_scroll_top(end as i32);
                    let begins = own.top == 0.0;
                    own.top = end;
                    // A new line pushes the others up; it does not throw them.
                    if let Some(inside) = inside.filter(|_| !begins) {
                        self.slide(&inside, (end - now).min(WAY_MOST));
                    }
                }
            } else if let Some((held, was)) = own.holds.take() {
                let moved = held.get_bounding_client_rect().top() - element.get_bounding_client_rect().top() - was;
                if moved.abs() > 0.5 && held.is_connected() {
                    element.set_scroll_top((now + moved).round() as i32);
                    own.top = now + moved;
                }
            }
        }
    }

    /// The node was scrolled. Says how much of it is still below.
    pub fn scrolled(&mut self, id: u32, element: &Element) -> f64 {
        let top = f64::from(element.scroll_top());
        let left = (f64::from(element.scroll_height() - element.client_height()) - top).max(0.0);
        let Some(own) = self.follows.iter_mut().find(|own| own.id == id) else { return left };
        if left <= END {
            own.at_end = true;
        } else if top < own.top - 1.0 {
            own.at_end = false;
        }
        own.top = top;
        // It has grown since; the end comes back in a moment.
        if own.at_end { 0.0 } else { left }
    }

    pub fn to_end(&mut self, id: u32) {
        if let Some(own) = self.follows.iter_mut().find(|own| own.id == id) {
            own.at_end = true;
        }
        self.follow();
    }

    /// Seen to come from `by` pixels lower.
    fn slide(&self, element: &Element, by: f64) {
        self.animate(element, "translate", &format!("0 {by}px"), "0 0", "add");
    }

    /// Follows the size of the node something lies on.
    pub fn watch(&self, element: &Element) {
        self.sizes.observe(element);
    }
}

/// `class_list` without the feature it would need.
trait AddClass {
    fn class_list_add(&self, name: &str) -> Result<(), JsValue>;
}

impl AddClass for Element {
    fn class_list_add(&self, name: &str) -> Result<(), JsValue> {
        let had = self.get_attribute("class").unwrap_or_default();
        self.set_attribute("class", &format!("{had} {name}"))
    }
}
