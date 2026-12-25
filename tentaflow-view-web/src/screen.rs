// =============================================================================
// File: tentaflow-view-web/src/screen.rs
// Purpose: `Surface` made of HTML elements. Looks come from the stylesheet, so
//          there is no style here but places worked out by a control.
// =============================================================================

use std::cell::Cell;
use std::rc::Rc;

use js_sys::{Array, Function, Reflect};
use tentaflow_view::{icons, Caret, Key, Kind, On, Place, Surface};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{AddEventListenerOptions, Document, Element, HtmlElement, HtmlInputElement, HtmlTextAreaElement, ResizeObserver, SvgElement};

use crate::paint::Scenes;
use crate::settle::{self, Settles};
use crate::{shape, tip, writing};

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
    /// It has a size of its own (`Place::Scale`).
    scaled: bool,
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
    /// Stands next to the place where somebody writes, over it when it can.
    by_caret: bool,
    above: bool,
    /// To the right of its anchor, from its top edge.
    beside: bool,
}

/// Where marking began, and where the cursor is.
pub type Marks = (Caret, Caret);

fn marks_of(written: &str) -> Option<Marks> {
    let place = |own: &str| {
        let (line, at) = own.split_once(':')?;
        Some(Caret { line: line.parse().ok()?, at: at.parse().ok()? })
    };
    let (from, to) = written.split_once(',')?;
    Some((place(from)?, place(to)?))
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
    /// Texts somebody writes in, and where their cursors are.
    pub writings: Vec<(u32, Marks)>,
    /// The cursor of one of them was put somewhere else.
    pub marked: bool,
    settles: Settles,
    /// Something is carried by a finger, so the page under it stands still.
    pub lifted: Rc<Cell<bool>>,
    stills: Closure<dyn FnMut(web_sys::Event)>,
    /// The person asked the computer for less movement.
    calm: bool,
    scenes: Scenes,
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
        let calm = asks_for_calm().unwrap_or(false);
        Screen { document, root, spots: Vec::new(), sizes, opened: Vec::new(), back: Vec::new(), filler: None, hosts: Vec::new(), floats: Vec::new(), over: Vec::new(), follows: Vec::new(), writings: Vec::new(), marked: false, settles: Settles::default(), lifted, stills, calm, scenes: Scenes::new(calm) }
    }

    pub fn element(&self, id: u32) -> Option<&Element> {
        self.spots.get(id as usize)?.as_ref().map(|spot| &spot.element)
    }

    fn spot(&mut self, id: u32) -> &mut Spot {
        self.spots[id as usize].as_mut().expect("a drawn node")
    }

    fn style(&self, id: u32, name: &str, value: &str) {
        let Some(element) = self.element(id) else { return };
        // What is drawn is another family of elements, with looks of the same kind.
        let looks = element.dyn_ref::<HtmlElement>().map(HtmlElement::style).or_else(|| element.dyn_ref::<SvgElement>().map(SvgElement::style));
        if let Some(looks) = looks {
            let _ = looks.set_property(name, value);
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
        if (wide <= PHONE && spot.kind == Kind::Overlay) || (spot.anchor.is_none() && spot.at.is_none() && !spot.by_caret) {
            return;
        }
        let (high, anchor) = if spot.by_caret { (visible_bottom().unwrap_or(high), self.caret_rect()) } else { (high, anchor.map(Element::get_bounding_client_rect)) };
        if let (true, Some(rect)) = (spot.fits, &anchor) {
            self.style(id, "min-width", &format!("{}px", rect.width()));
        }
        // Its size when it is open; now it may still be growing.
        let Some((own_wide, own_high)) = spot.element.dyn_ref::<HtmlElement>().map(|own| (f64::from(own.offset_width()), f64::from(own.offset_height()))) else { return };
        let (left, top, bottom) = match (spot.at, anchor) {
            (Some((x, y)), _) => (x, y, y),
            (None, Some(rect)) => (if spot.side_end { rect.right() - own_wide } else if spot.beside { rect.right() + 14.0 } else if spot.above { rect.left() + (rect.width() - own_wide) / 2.0 } else { rect.left() }, if spot.beside { rect.bottom() } else { rect.top() - 6.0 }, if spot.beside { rect.top() } else { rect.bottom() + 6.0 }),
            _ => return,
        };
        let below = match spot.element.get_attribute("data-stands").filter(|_| stay) {
            Some(side) => side == "below",
            None if spot.above => top - own_high < EDGE,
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

/// Where the part of the page that is not under a keyboard ends.
fn visible_bottom() -> Option<f64> {
    let view = Reflect::get(web_sys::window()?.as_ref(), &"visualViewport".into()).ok()?;
    let part = |name: &str| Reflect::get(&view, &name.into()).ok()?.as_f64();
    Some(part("offsetTop")? + part("height")?)
}

pub fn call(element: &Element, name: &str) {
    if let Some(function) = Reflect::get(element, &name.into()).ok().and_then(|own| own.dyn_into::<Function>().ok()) {
        let _ = function.apply(element, &Array::new());
    }
}

impl Surface for Screen {
    fn create(&mut self, id: u32, kind: Kind) {
        let tag = match kind {
            Kind::Box | Kind::Overlay | Kind::Float | Kind::Host | Kind::Writing | Kind::Scene => "div",
            Kind::Break => "br",
            Kind::Text => "span",
            Kind::Button => "button",
            Kind::Field => "input",
            Kind::Area => "textarea",
            Kind::Icon(_) => "svg",
            Kind::Picture => "img",
            Kind::Link => "a",
            Kind::Drawing => "svg",
            Kind::Path => "path",
            Kind::Form => "form",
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
            // Empty fields are the business of the control, in the language of the person. A form is sent by the
            // control alone: outside a dialog this method sends nothing, so with the code gone a password stays out of the address.
            Kind::Form => {
                for (name, value) in [("novalidate", ""), ("method", "dialog")] {
                    let _ = element.set_attribute(name, value);
                }
            }
            Kind::Host => self.hosts.push(id),
            Kind::Writing => {
                for (name, value) in [("contenteditable", "true"), ("spellcheck", "true"), ("autocapitalize", "sentences")] {
                    let _ = element.set_attribute(name, value);
                }
                self.writings.push((id, Marks::default()));
            }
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
        self.spots[id as usize] = Some(Spot { element, kind, scaled: false, x: 0.0, y: 0.0, anchor: None, at: None, side_end: false, beside: false, fits: false, takes: false, lifts: false, by_caret: false, above: false });
    }

    fn text(&mut self, id: u32, text: &str) {
        // Somebody may have written it there themselves; their cursor stays then.
        let element = &self.spot(id).element;
        if element.text_content().as_deref() != Some(text) {
            element.set_text_content(Some(text));
        }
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
            "marks" => {
                let marks = value.and_then(marks_of).unwrap_or_default();
                if let Some(own) = self.writings.iter_mut().find(|(own, _)| *own == id) {
                    own.1 = marks;
                    self.marked = true;
                }
            }
            "at" if value == Some("caret") => spot.by_caret = true,
            "at" => spot.at = value.and_then(|value| value.split_once(',')).and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))),
            "side" => {
                spot.side_end = value == Some("end");
                spot.above = value == Some("above");
                spot.beside = value == Some("beside");
            }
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
            Place::Scale(scale) => {
                if !std::mem::replace(&mut self.spot(id).scaled, true) {
                    self.style(id, "transform", "");
                    self.shift(id);
                }
                self.style(id, "scale", &format!("{scale:.4}"));
            }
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
            Place::Scene(own) => {
                if let Some(element) = self.element(id).cloned() {
                    self.scenes.show(id, &element, own);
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
            "scene" => self.scenes.free(id),
            "over" => {
                self.over.retain(|(own, _)| *own != id);
                if let Some(element) = self.element(id) {
                    let _ = (element.remove_attribute("data-over"), element.remove_attribute("data-goes"));
                }
                for name in ["left", "top", "width", "height"] {
                    self.style(id, name, "");
                }
            }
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

    fn whole(&mut self, id: u32, text: Option<&str>, children: &[u32]) {
        let Some(element) = self.element(id).cloned() else { return };
        if children.is_empty() {
            let text = text.unwrap_or("");
            if element.text_content().as_deref() != Some(text) {
                element.set_text_content(Some(text));
            }
            return;
        }
        if text.is_some() {
            return;
        }
        let own: Vec<&Element> = children.iter().filter_map(|child| self.element(*child)).collect();
        let there = element.child_nodes();
        let same = there.length() as usize == own.len() && own.iter().zip(0..).all(|(own, at)| there.get(at).is_some_and(|there| own.is_same_node(Some(&there))));
        if !same {
            element.set_text_content(None);
            for own in own {
                let _ = element.append_child(own);
            }
        }
    }

    fn free(&mut self, id: u32) {
        self.writings.retain(|(own, _)| *own != id);
        if let Some(spot) = self.spots[id as usize].take() {
            let _ = Reflect::delete_property(&spot.element, &NUMBER.into());
        }
        self.opened.retain(|own| *own != id);
        self.hosts.retain(|own| *own != id);
        self.over.retain(|(own, _)| *own != id);
        self.floats.retain(|own| *own != id);
        self.follows.retain(|own| own.id != id);
        self.settles.free(id);
        self.scenes.free(id);
    }
}

impl Screen {
    /// A place between two points of the screen would blur the letters.
    fn shift(&self, id: u32) {
        if let Some(spot) = self.spots.get(id as usize).and_then(Option::as_ref) {
            let points = web_sys::window().map_or(1.0, |window| window.device_pixel_ratio());
            let whole = |at: f64| (at * points).round() / points;
            if spot.scaled {
                // First to its place, then larger; a transform would do it the other way.
                self.style(id, "translate", &format!("{}px {}px", whole(spot.x), whole(spot.y)));
            } else {
                self.style(id, "transform", &format!("translate({}px, {}px)", whole(spot.x), whole(spot.y)));
            }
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

    // ---- writing ---------------------------------------------------------------

    /// Asked of the root: `:focus` says no while another window is in front.
    fn has_keyboard(&self, element: &Element) -> bool {
        let root = element.get_root_node();
        let active = match root.dyn_ref::<web_sys::ShadowRoot>() {
            Some(root) => root.active_element(),
            None => self.document.active_element(),
        };
        active.as_ref() == Some(element)
    }

    /// The text that has the keyboard, and its cursor.
    pub fn writes(&self) -> Option<(&Element, Marks)> {
        self.writings.iter().find_map(|(id, marks)| self.element(*id).filter(|own| self.has_keyboard(own)).map(|own| (own, *marks)))
    }

    /// Puts the cursor where the control says it is, and shows it.
    pub fn mark(&self, writing: &Element) {
        if let Some((_, (from, to))) = self.writings.iter().find(|(id, _)| self.element(*id) == Some(writing)) {
            if writing::mark(writing, *from, *to) {
                writing::show(writing, *to);
            }
        }
    }

    fn caret_rect(&self) -> Option<web_sys::DomRect> {
        let (id, (from, to)) = self.writings.first()?;
        writing::rect(self.element(*id)?, *from, *to)
    }

    pub fn hangs_by_caret(&self) -> bool {
        self.spots.iter().flatten().any(|spot| spot.by_caret)
    }

    /// Everything that stands next to something else.
    pub fn hanging(&self) -> Vec<u32> {
        (0..self.spots.len() as u32).filter(|id| self.spots[*id as usize].as_ref().is_some_and(|spot| spot.kind == Kind::Overlay || spot.by_caret)).collect()
    }

    /// Tells everything that keeps off the keyboard of a phone how much of it is
    /// covered now.
    pub fn uncover(&self) {
        let Some(bottom) = visible_bottom() else { return };
        for own in self.spots.iter().flatten().filter(|own| own.element.has_attribute("avoids")) {
            let under = (own.element.get_bounding_client_rect().bottom() - bottom).max(0.0).round();
            if let Some(element) = own.element.dyn_ref::<HtmlElement>() {
                // Only a keyboard covers so much; an edge of the page is no reason to move.
                let _ = element.style().set_property("--tv-covered", &format!("{}px", if under > 90.0 { under } else { 0.0 }));
            }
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
    /// the stylesheet makes it go. Says whether it was somewhere else before.
    pub fn lie(&self, id: u32, on: &Element) -> bool {
        let (Some(own), Some(on)) = (self.element(id).and_then(|own| own.dyn_ref::<HtmlElement>()), on.dyn_ref::<HtmlElement>()) else { return false };
        let at = format!("{} {} {} {}", on.offset_left(), on.offset_top(), on.offset_width(), on.offset_height());
        let had = own.get_attribute("data-over");
        if had.as_deref() == Some(&at) || on.offset_width() == 0 {
            return false;
        }
        if had.is_some() {
            let _ = own.set_attribute("data-goes", "");
        }
        let _ = own.set_attribute("data-over", &at);
        for (name, value) in [("left", on.offset_left()), ("top", on.offset_top()), ("width", on.offset_width()), ("height", on.offset_height())] {
            let _ = own.style().set_property(name, &format!("{value}px"));
        }
        // On a phone the row goes on past the edge; the chosen one is seen, with a bit of the next.
        if let Some(row) = on.parent_element().filter(|row| row.scroll_width() > row.client_width()) {
            let (from, to) = (on.offset_left() - 28, on.offset_left() + on.offset_width() + 28 - row.client_width());
            row.set_scroll_left(row.scroll_left().clamp(to.min(from), from));
        }
        true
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
