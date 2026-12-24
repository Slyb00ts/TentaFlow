// =============================================================================
// File: tentaflow-view-web/src/host.rs
// Purpose: Runs one control on the page: catches the events of its root, gives
//          them to the control, draws again and does what the control asks for.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{Array, Function, Object, Reflect};
use tentaflow_view::data::Value;
use tentaflow_view::{Control, Cx, Effect, Event, Key, Kind, Live, On, Phase};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{AddEventListenerOptions, Element, HtmlElement, HtmlInputElement, HtmlTextAreaElement, KeyboardEvent, MouseEvent, PointerEvent, ResizeObserver, ResizeObserverEntry};

use crate::screen::{number_of, Screen};

/// Movement after which a press is a drag, not a click.
const DRAG: f64 = 4.0;

struct Pointer {
    node: u32,
    id: i32,
    x: f64,
    y: f64,
    moved: bool,
    touch: bool,
}

struct Inside<C: Control> {
    control: C,
    live: Live<C::Msg>,
    screen: Screen,
}

struct Running<C: Control> {
    inside: RefCell<Inside<C>>,
    root: Element,
    tell: RefCell<Option<Function>>,
    pointer: RefCell<Option<Pointer>>,
    /// A press that closed a sheet does nothing else, wherever it was.
    spent: Cell<bool>,
    /// Where the last press began.
    began: Cell<Option<u32>>,
    /// The click that ends a drag, or closes a sheet, is not a click.
    swallow: Cell<bool>,
    listeners: RefCell<Vec<Listener>>,
    ended: Cell<bool>,
}

struct Listener {
    target: web_sys::EventTarget,
    name: &'static str,
    capture: bool,
    closure: Closure<dyn FnMut(web_sys::Event)>,
}

/// A control on the page. Dropping it does nothing; `end` takes it away.
pub struct Mounted<C: Control> {
    running: Rc<Running<C>>,
}

impl<C: Control> Clone for Mounted<C> {
    fn clone(&self) -> Self {
        Mounted { running: self.running.clone() }
    }
}

/// Puts the control into `root`, which has to be empty.
pub fn mount<C: Control + 'static>(control: C, root: Element) -> Mounted<C> {
    let document = root.owner_document().expect("an element of a page");
    let holder: Rc<RefCell<Option<std::rc::Weak<Running<C>>>>> = Rc::new(RefCell::new(None));
    let for_sizes = holder.clone();
    let sized = Closure::<dyn FnMut(Array)>::new(move |entries: Array| {
        let Some(running) = for_sizes.borrow().as_ref().and_then(std::rc::Weak::upgrade) else { return };
        for entry in entries.iter() {
            running.sized(&entry.unchecked_into::<ResizeObserverEntry>().target());
        }
    });
    let sizes = ResizeObserver::new(sized.as_ref().unchecked_ref()).expect("a browser with ResizeObserver");
    // Lives as long as the page keeps the observer.
    sized.forget();
    let running = Rc::new(Running {
        inside: RefCell::new(Inside { control, live: Live::default(), screen: Screen::new(document.clone(), root.clone(), sizes) }),
        root,
        tell: RefCell::new(None),
        pointer: RefCell::new(None),
        spent: Cell::new(false),
        began: Cell::new(None),
        swallow: Cell::new(false),
        listeners: RefCell::new(Vec::new()),
        ended: Cell::new(false),
    });
    *holder.borrow_mut() = Some(Rc::downgrade(&running));
    running.listen(document);
    running.draw();
    Mounted { running }
}

impl<C: Control + 'static> Mounted<C> {
    /// Called with the name and the data of everything the control tells.
    pub fn on_tell(&self, tell: Option<Function>) {
        *self.running.tell.borrow_mut() = tell;
    }

    /// Called with an element the owner fills, and what belongs in it.
    pub fn on_host(&self, fill: Option<Function>) {
        self.running.inside.borrow_mut().screen.filler = fill;
        self.running.fill();
    }

    pub fn send(&self, message: C::Msg) {
        self.running.send(message);
    }

    pub fn with<T>(&self, look: impl FnOnce(&mut C) -> T) -> T {
        look(&mut self.running.inside.borrow_mut().control)
    }

    pub fn end(&self) {
        self.running.ended.set(true);
        for listener in self.running.listeners.borrow_mut().drain(..) {
            let _ = listener.target.remove_event_listener_with_callback_and_bool(listener.name, listener.closure.as_ref().unchecked_ref(), listener.capture);
        }
        let mut inside = self.running.inside.borrow_mut();
        let Inside { live, screen, .. } = &mut *inside;
        live.clear(screen);
    }
}

impl<C: Control + 'static> Running<C> {
    fn listen(self: &Rc<Self>, document: web_sys::Document) {
        let root: web_sys::EventTarget = self.root.clone().into();
        for (name, capture) in [
            ("click", false),
            ("dblclick", false),
            ("contextmenu", false),
            ("keydown", false),
            ("input", false),
            ("focusin", false),
            ("focusout", false),
            ("pointerdown", false),
            ("pointermove", false),
            ("pointerup", false),
            ("pointercancel", false),
            ("scroll", true),
        ] {
            self.catch(root.clone(), name, capture);
        }
        let document: web_sys::EventTarget = document.into();
        self.catch(document.clone(), "pointerdown", true);
        self.catch(document.clone(), "click", true);
        self.catch(document, "keydown", false);
        if let Some(window) = web_sys::window() {
            self.catch(window.into(), "resize", false);
        }
    }

    fn catch(self: &Rc<Self>, target: web_sys::EventTarget, name: &'static str, capture: bool) {
        let running = Rc::downgrade(self);
        let outside = !target.is_instance_of::<Element>();
        let closure = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            if let Some(running) = running.upgrade() {
                match (name, outside) {
                    ("pointerdown", true) => running.pressed_outside(&event),
                    ("keydown", true) => running.typed_anywhere(&event),
                    ("click", true) => {
                        if running.spent.take() {
                            event.prevent_default();
                            event.stop_propagation();
                        }
                    }
                    ("resize", _) => running.stand(false),
                    _ => running.caught(name, &event),
                }
            }
        });
        let options = AddEventListenerOptions::new();
        options.set_capture(capture);
        if name == "scroll" {
            options.set_passive(true);
        }
        let _ = target.add_event_listener_with_callback_and_add_event_listener_options(name, closure.as_ref().unchecked_ref(), &options);
        self.listeners.borrow_mut().push(Listener { target, name, capture, closure });
    }

    /// Changes made while the tree is drawn send events of their own (a field
    /// that is taken away loses the keyboard); nobody waits for those.
    fn busy(&self) -> bool {
        self.inside.try_borrow_mut().is_err()
    }

    fn target(event: &web_sys::Event) -> Option<Element> {
        // Through a shadow root the target is the host; the path has the real one.
        event.composed_path().get(0).dyn_into::<Element>().ok()
    }

    fn caught(self: &Rc<Self>, name: &str, event: &web_sys::Event) {
        if self.busy() || self.ended.get() {
            return;
        }
        let Some(element) = Self::target(event) else { return };
        let Some(node) = number_of(&element) else { return };
        match name {
            "click" => {
                if self.swallow.replace(false) {
                    event.prevent_default();
                    return;
                }
                // Text marked in a window until past its edge ends as a click on
                // the shade; it did not begin there.
                let shade = self.inside.borrow().live.kind(node) == Some(Kind::Overlay);
                if shade && self.began.take() != Some(node) {
                    return;
                }
                self.answer(node, On::Press, mouse(event, &element));
            }
            "dblclick" => {
                self.answer(node, On::Double, mouse(event, &element));
            }
            "contextmenu" => {
                if self.answer(node, On::Menu, mouse(event, &element)) {
                    event.prevent_default();
                }
            }
            "input" => {
                let text = text_of(&element);
                self.answer(node, On::Input, Event { text, ..Event::default() });
            }
            "focusin" => {
                self.answer(node, On::Focus, Event::default());
            }
            "focusout" => {
                self.answer(node, On::Blur, Event { text: text_of(&element), ..Event::default() });
            }
            "scroll" => {
                let at = Event { x: f64::from(element.scroll_left()), y: f64::from(element.scroll_top()), ..Event::default() };
                self.answer(node, On::Scroll, at);
            }
            "keydown" => self.key(node, event),
            _ => self.pointed(name, node, event),
        }
    }

    fn key(self: &Rc<Self>, node: u32, event: &web_sys::Event) {
        let Some(key) = event.dyn_ref::<KeyboardEvent>() else { return };
        if key.is_composing() {
            return;
        }
        let pressed = Event { text: key.key(), shift: key.shift_key(), command: key.ctrl_key() || key.meta_key(), alt: key.alt_key(), ..Event::default() };
        let kind = self.inside.borrow().live.kind(node);
        if let Some(own) = Self::target(event).filter(|own| own.get_attribute("role").as_deref() == Some("radio")) {
            let step = match pressed.text.as_str() {
                "ArrowDown" | "ArrowRight" => 1,
                "ArrowUp" | "ArrowLeft" => -1,
                _ => 0,
            };
            if step != 0 {
                choose_beside(&own, step);
                event.prevent_default();
                event.stop_propagation();
                return;
            }
            // Space chooses; Enter is for the window, when it wants it.
            if pressed.text == "Enter" {
                if self.answer(node, On::Key, pressed) {
                    event.prevent_default();
                    event.stop_propagation();
                }
                return;
            }
        }
        // A pressed button answers Enter and space itself; Enter in a long text
        // is a new line, with the command key it is what the window is for.
        match (kind, pressed.text.as_str()) {
            (Some(Kind::Button), "Enter" | " ") => return,
            (Some(Kind::Area), "Enter") if !pressed.command => return,
            _ => {}
        }
        if self.answer(node, On::Key, pressed.clone()) {
            event.prevent_default();
            event.stop_propagation();
            return;
        }
        let Some(overlay) = self.inside.borrow().live.overlay(node) else { return };
        match pressed.text.as_str() {
            "Escape" => {
                self.answer(overlay, On::Dismiss, Event::default());
            }
            "Tab" => self.walk(overlay, pressed.shift),
            // Only what hangs on something is walked with arrows; in a window
            // they belong to its fields.
            "ArrowDown" | "ArrowUp" if self.inside.borrow().screen.hangs(overlay) => {
                let up = pressed.text == "ArrowUp";
                if !(up && kind == Some(Kind::Field)) {
                    self.walk(overlay, up);
                }
            }
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    }

    /// The next thing in an overlay that takes the keyboard.
    fn walk(&self, overlay: u32, up: bool) {
        let Some(element) = self.inside.borrow().screen.element(overlay).cloned() else { return };
        let Ok(list) = element.query_selector_all("button:not([disabled]):not([tabindex='-1']), input, textarea") else { return };
        let all: Vec<HtmlElement> = (0..list.length()).filter_map(|at| list.get(at)?.dyn_into().ok()).collect();
        if all.is_empty() {
            return;
        }
        let now = all.iter().position(|own| own.matches(":focus").unwrap_or(false));
        let next = match (now, up) {
            (None, _) => 0,
            (Some(0), true) => all.len() - 1,
            (Some(at), true) => at - 1,
            (Some(at), false) => (at + 1) % all.len(),
        };
        let _ = all[next].focus();
    }

    fn pointed(self: &Rc<Self>, name: &str, node: u32, event: &web_sys::Event) {
        let Some(pointer) = event.dyn_ref::<PointerEvent>() else { return };
        let (x, y) = (f64::from(pointer.client_x()), f64::from(pointer.client_y()));
        if name == "pointerdown" {
            self.swallow.set(false);
            self.began.set(Some(node));
            if pointer.button() != 0 {
                return;
            }
            if let Some(node) = self.inside.borrow().live.dragged(node) {
                *self.pointer.borrow_mut() = Some(Pointer { node, id: pointer.pointer_id(), x, y, moved: false, touch: pointer.pointer_type() == "touch" });
            }
            return;
        }
        let mut held = self.pointer.borrow_mut();
        let Some(own) = held.as_mut().filter(|own| own.id == pointer.pointer_id()) else { return };
        let (dx, dy) = (x - own.x, y - own.y);
        let Some(element) = self.inside.borrow().screen.element(own.node).cloned() else {
            *held = None;
            return;
        };
        let rect = element.get_bounding_client_rect();
        let mut drag = Event { x, y, dx, dy, in_x: x - rect.left(), width: rect.width(), height: rect.height(), touch: own.touch, ..Event::default() };
        let node = own.node;
        let starts = !own.moved && dx.hypot(dy) >= DRAG && name == "pointermove";
        if starts {
            own.moved = true;
            let _ = element.set_pointer_capture(own.id);
        }
        let moved = own.moved;
        if name != "pointermove" {
            *held = None;
        }
        drop(held);
        if starts {
            self.answer(node, On::Drag, Event { phase: Phase::Start, ..drag.clone() });
        }
        if !moved && name == "pointermove" {
            return;
        }
        drag.phase = match name {
            "pointermove" => Phase::Move,
            "pointerup" => Phase::End,
            _ => Phase::Cancel,
        };
        if moved && name == "pointerup" {
            self.swallow.set(true);
        }
        if self.answer(node, On::Drag, drag) {
            event.prevent_default();
        }
    }

    fn pressed_outside(self: &Rc<Self>, event: &web_sys::Event) {
        self.spent.set(false);
        if self.busy() || self.ended.get() {
            return;
        }
        let path = event.composed_path();
        let within = |element: &Element| (0..path.length()).any(|at| js_sys::Object::is(&path.get(at), element));
        let shut: Vec<u32> = {
            let inside = self.inside.borrow();
            inside
                .screen
                .overlays()
                .into_iter()
                .filter(|id| inside.screen.element(*id).is_some_and(|element| !within(element)))
                // A press on the thing it hangs on turns it off by itself.
                .filter(|id| {
                    let anchor = inside.screen.anchor(*id).and_then(|key| inside.live.find(&Key::from(key)));
                    !anchor.and_then(|anchor| inside.screen.element(anchor)).is_some_and(&within)
                })
                .collect()
        };
        self.spent.set(!shut.is_empty() && self.inside.borrow().screen.sheets());
        for id in shut {
            self.answer(id, On::Dismiss, Event::default());
        }
    }

    /// A key that belongs to one place of the screen, such as `/` for searching,
    /// brings the keyboard there when nothing is being written.
    fn typed_anywhere(&self, event: &web_sys::Event) {
        let Some(event) = event.dyn_ref::<KeyboardEvent>() else { return };
        let writes = event.composed_path().get(0).dyn_ref::<HtmlElement>().is_some_and(|element| matches!(&*element.tag_name(), "INPUT" | "TEXTAREA" | "SELECT") || element.is_content_editable());
        if event.default_prevented() || writes || event.ctrl_key() || event.meta_key() || event.alt_key() || event.key().chars().count() != 1 {
            return;
        }
        if self.ended.get() || self.busy() || !self.inside.borrow().screen.overlays().is_empty() {
            return;
        }
        let place = self.root.query_selector(&format!("[aria-keyshortcuts={:?}]", event.key())).ok().flatten();
        if let Some(place) = place.and_then(|place| place.dyn_into::<HtmlElement>().ok()) {
            event.prevent_default();
            let _ = place.focus();
        }
    }

    fn sized(self: &Rc<Self>, element: &Element) {
        if self.busy() || self.ended.get() {
            return;
        }
        if let Some(node) = number_of(element) {
            let size = Event { width: f64::from(element.client_width()), height: f64::from(element.client_height()), ..Event::default() };
            self.answer(node, On::Resize, size);
        }
    }

    /// `true` when somebody answered.
    fn answer(self: &Rc<Self>, node: u32, on: On, event: Event) -> bool {
        let message = self.inside.borrow().live.answer(node, on, event);
        match message {
            Some(message) => {
                self.send(message);
                true
            }
            None => false,
        }
    }

    fn send(self: &Rc<Self>, message: C::Msg) {
        let mut cx = Cx::default();
        self.inside.borrow_mut().control.update(message, &mut cx);
        if cx.draw {
            self.draw();
        }
        for effect in cx.effects {
            self.carry_out(effect);
        }
    }

    fn draw(self: &Rc<Self>) {
        let opened = {
            let mut inside = self.inside.borrow_mut();
            let Inside { control, live, screen } = &mut *inside;
            live.show(control.view(), screen);
            std::mem::take(&mut screen.opened)
        };
        if opened.is_empty() {
            self.stand(true);
        }
        for id in opened {
            let had = self.focused();
            {
                let mut inside = self.inside.borrow_mut();
                inside.screen.open(id);
                inside.screen.back.push((id, had));
            }
            self.stand(true);
            let _guard = self.inside.borrow_mut();
            if let Some(first) = _guard.screen.element(id).and_then(first_focus) {
                let _ = first.focus();
            }
        }
        self.give_back();
        self.fill();
    }

    fn focused(&self) -> Option<HtmlElement> {
        let node = self.root.get_root_node();
        Reflect::get(&node, &"activeElement".into()).ok()?.dyn_into().ok()
    }

    /// An overlay that is gone gives the keyboard back to what had it.
    fn give_back(&self) {
        let gone: Vec<Option<HtmlElement>> = {
            let mut inside = self.inside.borrow_mut();
            let Inside { live, screen, .. } = &mut *inside;
            let (stay, gone) = std::mem::take(&mut screen.back).into_iter().partition(|(id, _)| live.kind(*id) == Some(Kind::Overlay));
            screen.back = stay;
            gone.into_iter().map(|(_, had): (u32, Option<HtmlElement>)| had).collect()
        };
        for had in gone.into_iter().flatten() {
            let lost = self.focused().is_none_or(|now| now.tag_name() == "BODY" || now.closest("[popover]").ok().flatten().is_some());
            if lost && had.is_connected() {
                let _guard = self.inside.borrow_mut();
                let _ = had.focus();
            }
        }
    }

    fn stand(&self, stay: bool) {
        let Ok(inside) = self.inside.try_borrow() else { return };
        for id in inside.screen.overlays() {
            let anchor = inside.screen.anchor(id).and_then(|key| inside.live.find(&Key::from(key)));
            inside.screen.stand(id, anchor.and_then(|anchor| inside.screen.element(anchor)), stay);
        }
    }

    fn fill(&self) {
        let (filler, hosts) = {
            let mut inside = self.inside.borrow_mut();
            let Some(filler) = inside.screen.filler.clone() else { return };
            let hosts: Vec<Element> = std::mem::take(&mut inside.screen.hosts).into_iter().filter_map(|id| inside.screen.element(id).cloned()).collect();
            (filler, hosts)
        };
        for host in hosts {
            let part = |name: &str| host.get_attribute(name).map_or(JsValue::NULL, JsValue::from);
            let _ = filler.call3(&JsValue::NULL, &host, &part("data-slot"), &part("data-row"));
        }
    }

    fn carry_out(self: &Rc<Self>, effect: Effect<C::Msg>) {
        let element = |key: &Key| {
            let inside = self.inside.borrow();
            inside.live.find(key).and_then(|id| inside.screen.element(id).cloned())
        };
        match effect {
            Effect::Focus { key, select } => {
                if let Some(element) = element(&key).and_then(|element| element.dyn_into::<HtmlElement>().ok()) {
                    if !element.matches(":focus").unwrap_or(false) {
                        let options = Object::new();
                        let _ = Reflect::set(&options, &"preventScroll".into(), &JsValue::TRUE);
                        if let Some(focus) = Reflect::get(&element, &"focus".into()).ok().and_then(|own| own.dyn_into::<Function>().ok()) {
                            let _ = focus.call1(&element, &options);
                        }
                    }
                    if let (true, Some(field)) = (select, element.dyn_ref::<HtmlInputElement>()) {
                        field.select();
                    }
                }
            }
            Effect::Scroll { key, x, y } => {
                if let Some(element) = element(&key) {
                    if let Some(x) = x {
                        element.set_scroll_left(x as i32);
                    }
                    if let Some(y) = y {
                        element.set_scroll_top(y as i32);
                    }
                }
            }
            Effect::Emit { name, data } => {
                let tell = self.tell.borrow().clone();
                if let Some(tell) = tell {
                    let object = Object::new();
                    for (name, value) in data {
                        let _ = Reflect::set(&object, &JsValue::from_str(&name), &to_js(&value));
                    }
                    let _ = tell.call2(&JsValue::NULL, &name.into(), &object);
                }
            }
            Effect::After { ms, message } => {
                let running = Rc::downgrade(self);
                let late = Closure::once_into_js(move || {
                    if let Some(running) = running.upgrade().filter(|running| !running.ended.get()) {
                        running.send(message);
                    }
                });
                if let Some(window) = web_sys::window() {
                    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(late.unchecked_ref(), ms as i32);
                }
            }
            Effect::Copy(text) => {
                if let Some(window) = web_sys::window() {
                    let _ = window.navigator().clipboard().write_text(&text);
                }
            }
        }
    }
}

/// The next choice of a group, or the one before it, chosen right away.
fn choose_beside(own: &Element, step: i32) {
    let Some(group) = own.closest("[role=radiogroup]").ok().flatten() else { return };
    let Ok(list) = group.query_selector_all("[role=radio]:not([disabled])") else { return };
    let all: Vec<HtmlElement> = (0..list.length()).filter_map(|at| list.get(at)?.dyn_into().ok()).collect();
    if let Some(at) = all.iter().position(|one| one.is_same_node(Some(own))) {
        let next = &all[(at as i32 + step).rem_euclid(all.len() as i32) as usize];
        let _ = next.focus();
        next.click();
    }
}

/// A finger opening a menu does not want the keyboard of the phone.
fn first_focus(overlay: &Element) -> Option<HtmlElement> {
    let coarse = web_sys::window()?.match_media("(pointer: coarse)").ok().flatten().is_some_and(|query| query.matches());
    let find = |selector: &str| overlay.query_selector(selector).ok().flatten().and_then(|element| element.dyn_into::<HtmlElement>().ok());
    let first = if coarse { None } else { find("input, textarea").or_else(|| find("button.is-on")).or_else(|| find("button.tv-item, button:not([disabled])")) };
    first.or_else(|| overlay.clone().dyn_into().ok())
}

fn mouse(event: &web_sys::Event, element: &Element) -> Event {
    let rect = element.get_bounding_client_rect();
    match event.dyn_ref::<MouseEvent>() {
        Some(mouse) => Event {
            x: f64::from(mouse.client_x()),
            y: f64::from(mouse.client_y()),
            in_x: f64::from(mouse.client_x()) - rect.left(),
            width: rect.width(),
            height: rect.height(),
            shift: mouse.shift_key(),
            command: mouse.ctrl_key() || mouse.meta_key(),
            alt: mouse.alt_key(),
            ..Event::default()
        },
        None => Event::default(),
    }
}

fn text_of(element: &Element) -> String {
    element
        .dyn_ref::<HtmlInputElement>()
        .map(HtmlInputElement::value)
        .or_else(|| element.dyn_ref::<HtmlTextAreaElement>().map(HtmlTextAreaElement::value))
        .unwrap_or_default()
}

pub fn to_js(value: &Value) -> JsValue {
    match value.real() {
        Value::Missing | Value::Inherited { .. } => JsValue::NULL,
        Value::Bool(yes) => (*yes).into(),
        Value::Number(number) => (*number).into(),
        Value::Time(ms) => JsValue::from_f64(*ms as f64),
        Value::Text(text) => JsValue::from_str(text),
        Value::Many(texts) => texts.iter().map(|text| JsValue::from_str(text)).collect::<Array>().into(),
    }
}
