// =============================================================================
// File: tentaflow-view-web/src/host.rs
// Purpose: Runs one control on the page: catches the events of its root, gives
//          them to the control, draws again and does what the control asks for.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use js_sys::{Array, Function, Object, Reflect};
use tentaflow_view::data::Value;
use tentaflow_view::{Control, Cx, Does, Effect, Event, Key, Kind, Live, On, Phase, Written};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{AddEventListenerOptions, DataTransfer, DragEvent, Element, HtmlElement, HtmlInputElement, HtmlTextAreaElement, InputEvent, KeyboardEvent, MouseEvent, PointerEvent, ResizeObserver, ResizeObserverEntry, WheelEvent};

use crate::screen::{number_of, Screen};
use crate::settle::{self, now as web_time};
use crate::{carry, taken, writing};
use crate::tip::Tip;

/// Movement after which a press is a drag, not a click.
const DRAG: f64 = 4.0;
/// A finger that rests this long on something that `lifts` takes it; one that
/// moves further before scrolls.
const REST_MS: i32 = 320;
const RESTS: f64 = 10.0;

struct Pointer {
    node: u32,
    id: i32,
    x: f64,
    y: f64,
    moved: bool,
    touch: bool,
    /// It is carried away from its place.
    lifts: bool,
    /// How far it goes before it is a drag.
    slack: f64,
    /// Where the pointer is now.
    now: (f64, f64),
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
    /// The node the pointer is over, and the one files are held over, of those
    /// that want to know.
    over: Cell<Option<u32>>,
    held: Cell<Option<u32>>,
    /// The node the pointer moves on.
    walks: Cell<Option<u32>>,
    /// The node something is carried over.
    under: Cell<Option<u32>>,
    /// Fingers on a node that can grow, each with its place.
    fingers: RefCell<Vec<(i32, f64, f64)>>,
    /// The window of the system for choosing files lives as long as its field.
    picker: RefCell<Option<HtmlInputElement>>,
    tip: Option<Rc<Tip>>,
    /// The browser puts a letter together, or a word is typed on a screen: it
    /// writes in the page itself and nothing may be drawn over it.
    composes: Cell<bool>,
    /// The pointer marks a text; the control waits for the end of it.
    marks: Cell<bool>,
    /// The key that is held for a node (`On::Held`).
    keyed: RefCell<Option<(u32, String)>>,
    /// The clipboard of a copy that goes on right now.
    clip: RefCell<Option<DataTransfer>>,
    listeners: RefCell<Vec<Listener>>,
    ended: Cell<bool>,
    /// It stays on the page until it is ended, whoever still holds it.
    itself: RefCell<Option<Rc<Self>>>,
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
    let tip = Tip::new(&root);
    let running = Rc::new_cyclic(|own: &Weak<Running<C>>| {
        let own = own.clone();
        let sized = Closure::<dyn FnMut(Array)>::new(move |entries: Array| {
            let Some(running) = own.upgrade() else { return };
            for entry in entries.iter() {
                running.sized(&entry.unchecked_into::<ResizeObserverEntry>().target());
            }
        });
        let sizes = ResizeObserver::new(sized.as_ref().unchecked_ref()).expect("a browser with ResizeObserver");
        // Lives as long as the page keeps the observer.
        sized.forget();
        Running {
            inside: RefCell::new(Inside { control, live: Live::default(), screen: Screen::new(document.clone(), root.clone(), sizes) }),
            root,
            tell: RefCell::default(),
            pointer: RefCell::default(),
            spent: Cell::default(),
            began: Cell::default(),
            swallow: Cell::default(),
            over: Cell::default(),
            held: Cell::default(),
            walks: Cell::default(),
            under: Cell::default(),
            fingers: RefCell::default(),
            picker: RefCell::default(),
            tip,
            composes: Cell::default(),
            marks: Cell::default(),
            keyed: RefCell::default(),
            clip: RefCell::default(),
            listeners: RefCell::default(),
            ended: Cell::default(),
            itself: RefCell::default(),
        }
    });
    *running.itself.borrow_mut() = Some(running.clone());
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

    /// The owner fills these elements with the children of the one the control
    /// stands in: a child with `slot="screen"` is seen in the host of that name.
    pub fn slots(&self) {
        let fill = Closure::<dyn Fn(Element, JsValue)>::new(|place: Element, name: JsValue| {
            let slot = place.owner_document().and_then(|page| page.create_element("slot").ok());
            if let (Some(slot), Some(name)) = (slot, name.as_string()) {
                let _ = slot.set_attribute("name", &name);
                let _ = place.append_child(&slot);
            }
        });
        self.on_host(Some(fill.into_js_value().unchecked_into()));
    }

    pub fn send(&self, message: C::Msg) {
        self.running.send(message);
    }

    /// Lets the owner do something to the control as if it did so itself: it is
    /// drawn again when it has to be, and what it asks for is done.
    pub fn change(&self, does: impl FnOnce(&mut C, &mut Cx<C::Msg>)) {
        self.running.change(does);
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
        self.running.itself.take();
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
            ("pointerover", false),
            ("pointerleave", false),
            ("mousedown", false),
            ("paste", false),
            ("copy", false),
            ("cut", false),
            ("beforeinput", false),
            ("compositionstart", false),
            ("compositionend", false),
            ("dragstart", false),
            ("dragenter", false),
            ("dragover", false),
            ("dragleave", false),
            ("drop", false),
            ("scroll", true),
            ("wheel", false),
            ("submit", false),
        ] {
            self.catch(root.clone(), name, capture);
        }
        let document: web_sys::EventTarget = document.into();
        self.catch(document.clone(), "pointerdown", true);
        self.catch(document.clone(), "click", true);
        self.catch(document.clone(), "dragover", false);
        self.catch(document.clone(), "drop", false);
        self.catch(document.clone(), "selectionchange", false);
        self.catch(document.clone(), "pointerup", true);
        self.catch(document.clone(), "keydown", false);
        self.catch(document, "keyup", false);
        if let Some(window) = web_sys::window() {
            if let Some(view) = Reflect::get(&window, &"visualViewport".into()).ok().and_then(|own| own.dyn_into::<web_sys::EventTarget>().ok()) {
                self.catch(view.clone(), "resize", false);
                self.catch(view, "scroll", false);
            }
            self.catch(window.clone().into(), "resize", false);
            self.catch(window.into(), "blur", false);
        }
    }

    fn catch(self: &Rc<Self>, target: web_sys::EventTarget, name: &'static str, capture: bool) {
        let running = Rc::downgrade(self);
        let outside = !target.is_instance_of::<Element>();
        let closure = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            if let Some(running) = running.upgrade() {
                match (name, outside) {
                    ("pointerdown", true) => running.pressed_outside(&event),
                    ("keydown", _) if running.lets_go(&event) => {}
                    ("keydown", true) => running.typed_anywhere(&event),
                    ("keyup" | "blur", _) => running.let_up(&event),
                    ("click", true) => {
                        if running.spent.take() {
                            event.prevent_default();
                            event.stop_propagation();
                        }
                    }
                    ("resize", _) => {
                        running.uncover();
                        running.stand(false);
                        running.lie();
                    }
                    ("scroll", true) => running.uncover(),
                    ("selectionchange", _) => running.selected(),
                    ("pointerup", true) => running.marked(),
                    ("dragover" | "drop", true) => running.missed(name, &event),
                    _ => running.caught(name, &event),
                }
            }
        });
        let options = AddEventListenerOptions::new();
        options.set_capture(capture);
        if matches!(name, "scroll" | "wheel") {
            options.set_passive(name == "scroll");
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
        // What the owner put in a slot of this control is not its own.
        let Some(element) = Self::target(event).filter(|own| self.root.contains(Some(own))) else { return };
        if let Some(tip) = &self.tip {
            match name {
                "pointerover" if event.dyn_ref::<PointerEvent>().is_some_and(|own| own.pointer_type() == "mouse" && own.buttons() == 0) => tip.at(Some(&element), false),
                "focusin" if element.matches(":focus-visible").unwrap_or(false) => tip.at(Some(&element), true),
                "pointerdown" | "keydown" | "focusout" => tip.pressed(),
                "pointerleave" | "scroll" => tip.hide(),
                _ => {}
            }
        }
        if name == "pointerleave" {
            self.hovers(None);
            self.leaves(false);
            return;
        }
        let Some(node) = number_of(&element) else { return };
        match name {
            "pointerover" => {
                if event.dyn_ref::<PointerEvent>().is_some_and(|own| own.pointer_type() == "mouse") {
                    let over = self.inside.borrow().live.listener(node, On::Hover);
                    self.hovers(over);
                }
            }
            "mousedown" => {
                if element.closest("[keeps]").ok().flatten().is_some() {
                    event.prevent_default();
                }
            }
            "paste" => self.pasted(node, event),
            "copy" | "cut" => self.copied(name == "cut", event),
            "beforeinput" => self.writes(node, event),
            "compositionstart" => self.composed(node, true),
            "compositionend" => self.composed(node, false),
            // What is marked in a written text is not carried around by the browser.
            "dragstart" if self.writing_of(node).is_some() => event.prevent_default(),
            "dragstart" => {}
            "dragenter" | "dragover" | "dragleave" | "drop" => self.carried(name, node, event),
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
                if !self.answer(node, On::Press, mouse(event, &element)) {
                    self.pick(&element);
                }
                // A tab that stood half behind the edge comes out of it.
                if element.closest("[role=tablist]").ok().flatten().is_some() {
                    into_sight(&element);
                }
            }
            "dblclick" => {
                self.answer(node, On::Double, mouse(event, &element));
            }
            // A long touch that carries something away does not open its menu too.
            "contextmenu" if self.pointer.borrow().as_ref().is_some_and(|own| own.touch && own.lifts) => event.prevent_default(),
            "contextmenu" => {
                if self.answer(node, On::Menu, mouse(event, &element)) {
                    event.prevent_default();
                }
            }
            "input" if self.writing_of(node).is_some() => {
                if !self.composes.get() {
                    self.reread(node, false);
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
                let left = self.inside.borrow_mut().screen.scrolled(node, &element);
                let at = Event { x: f64::from(element.scroll_left()), y: f64::from(element.scroll_top()), dy: left, ..Event::default() };
                self.answer(node, On::Scroll, at);
                if self.inside.borrow().screen.hangs_by_caret() {
                    self.stand(true);
                }
            }
            "keydown" => self.key(node, event),
            // The page stays where it is.
            "submit" => {
                event.prevent_default();
                self.answer(node, On::Send, Event::default());
            }
            "wheel" => self.wheeled(node, event),
            _ => self.pointed(name, node, event),
        }
    }

    fn wheeled(self: &Rc<Self>, node: u32, event: &web_sys::Event) {
        let Some(wheel) = event.dyn_ref::<WheelEvent>() else { return };
        let Some(on) = self.inside.borrow().live.listener(node, On::Zoom) else { return };
        let Some(element) = self.inside.borrow().screen.element(on).cloned() else { return };
        let grows = wheel.ctrl_key() || wheel.meta_key();
        if !grows && element.get_attribute("wheel").as_deref() == Some("page") {
            return;
        }
        event.prevent_default();
        // Lines and pages are told by some mice instead of pixels.
        let step = match wheel.delta_mode() {
            WheelEvent::DOM_DELTA_LINE => 18.0,
            WheelEvent::DOM_DELTA_PAGE => 400.0,
            _ => 1.0,
        };
        let (mut dx, mut dy) = (wheel.delta_x() * step, wheel.delta_y() * step);
        // Fingers on a touchpad tell a little many times, a wheel a lot at once.
        let grow = if grows { (-dy.clamp(-30.0, 30.0) * 0.0085).exp() } else { 1.0 };
        if grows {
            (dx, dy) = (0.0, 0.0);
        } else if wheel.shift_key() && dx == 0.0 {
            (dx, dy) = (dy, 0.0);
        }
        let rect = element.get_bounding_client_rect();
        let (x, y) = (f64::from(wheel.client_x()), f64::from(wheel.client_y()));
        self.answer(on, On::Zoom, Event { x, y, in_x: x - rect.left(), in_y: y - rect.top(), dx: -dx, dy: -dy, grow, width: rect.width(), height: rect.height(), phase: Phase::Move, ..Event::default() });
    }

    /// Two fingers on something that can grow. `true` when the pointer is one of
    /// them, and nothing else is to be done with it.
    fn pinched(self: &Rc<Self>, name: &str, node: u32, pointer: &PointerEvent) -> bool {
        let id = pointer.pointer_id();
        let (x, y) = (f64::from(pointer.client_x()), f64::from(pointer.client_y()));
        if name == "pointerdown" {
            // The first finger is there again only when the ones before are gone.
            if pointer.is_primary() {
                self.fingers.borrow_mut().clear();
            }
            if pointer.pointer_type() != "touch" || self.inside.borrow().live.listener(node, On::Zoom).is_none() {
                return false;
            }
            self.fingers.borrow_mut().push((id, x, y));
            if self.fingers.borrow().len() != 2 {
                return self.fingers.borrow().len() > 2;
            }
            // One finger was moving it, or something on it; now both do.
            let had = self.pointer.borrow_mut().take();
            if let Some(own) = had.filter(|own| own.moved) {
                if own.lifts {
                    self.put_down();
                }
                self.answer(own.node, On::Drag, Event { phase: Phase::Cancel, touch: true, ..Event::default() });
            }
            return true;
        }
        let at = self.fingers.borrow().iter().position(|own| own.0 == id);
        let Some(at) = at else { return false };
        let two = self.fingers.borrow().len() >= 2;
        if name != "pointermove" {
            self.fingers.borrow_mut().remove(at);
            if two {
                self.swallow.set(true);
            }
            return two;
        }
        if !two || at > 1 {
            self.fingers.borrow_mut()[at] = (id, x, y);
            return two;
        }
        let middle = |own: &[(i32, f64, f64)]| ((own[0].1 + own[1].1) / 2.0, (own[0].2 + own[1].2) / 2.0, (own[0].1 - own[1].1).hypot(own[0].2 - own[1].2).max(1.0));
        let (then, now) = {
            let mut all = self.fingers.borrow_mut();
            let then = middle(&all);
            all[at] = (id, x, y);
            (then, middle(&all))
        };
        let on = self.inside.borrow().live.listener(node, On::Zoom);
        let Some(rect) = on.and_then(|on| self.inside.borrow().screen.element(on).map(Element::get_bounding_client_rect)) else { return true };
        // It grows around the place where the fingers were, and goes where they are.
        let at = Event { x: then.0, y: then.1, in_x: then.0 - rect.left(), in_y: then.1 - rect.top(), dx: now.0 - then.0, dy: now.1 - then.1, grow: now.2 / then.2, width: rect.width(), height: rect.height(), touch: true, phase: Phase::Move, ..Event::default() };
        self.answer(node, On::Zoom, at);
        true
    }

    fn key(self: &Rc<Self>, node: u32, event: &web_sys::Event) {
        let Some(key) = event.dyn_ref::<KeyboardEvent>() else { return };
        if key.is_composing() {
            return;
        }
        // The browser says that the cursor moved only after a while.
        if self.writing_of(node).is_some() {
            self.selected();
        }
        let pressed = Event { text: key.key(), shift: key.shift_key(), command: key.ctrl_key() || key.meta_key(), control: key.ctrl_key(), alt: key.alt_key(), ..Event::default() };
        let kind = self.inside.borrow().live.kind(node);
        if let Some(own) = Self::target(event).filter(|own| matches!(own.get_attribute("role").as_deref(), Some("radio" | "tab"))) {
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
        // is a new line, with the command key it is what the window is for. Where
        // a message is written Enter sends it, but not from a screen keyboard,
        // which has no other way to begin a line.
        let sends = !pressed.shift && !pressed.alt && Self::target(event).is_some_and(|own| own.get_attribute("enter").as_deref() == Some("sends")) && !is_coarse();
        match (kind, pressed.text.as_str()) {
            (Some(Kind::Button), "Enter" | " ") => return,
            (Some(Kind::Area), "Enter") if !pressed.command && !sends => return,
            _ => {}
        }
        if self.answer(node, On::Key, pressed.clone()) {
            event.prevent_default();
            event.stop_propagation();
            return;
        }
        // Safari does not ask before it erases at the very beginning, and takes the
        // last line away with it.
        if let Some((writing, element)) = self.writing_of(node).filter(|_| pressed.text == "Backspace") {
            let marks = self.cursor(writing);
            if writing::at_start(&element, marks) {
                event.prevent_default();
                self.tells(writing, Written { does: Does::Back, from: marks.1, to: marks.1, ..Written::default() }, Phase::End);
                return;
            }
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

    fn hovers(self: &Rc<Self>, over: Option<u32>) {
        let had = self.over.replace(over);
        if had == over {
            return;
        }
        if let Some(had) = had {
            self.answer(had, On::Hover, Event { phase: Phase::Cancel, ..Event::default() });
        }
        if let Some(over) = over {
            self.answer(over, On::Hover, Event { phase: Phase::Start, ..Event::default() });
        }
    }

    /// Files over the control: held, taken away, dropped.
    fn carried(self: &Rc<Self>, name: &str, node: u32, event: &web_sys::Event) {
        let Some(drag) = event.dyn_ref::<DragEvent>() else { return };
        let Some(transfer) = drag.data_transfer().filter(taken::has_files) else { return };
        if name == "dragleave" {
            // Every edge inside is left too; only the last one counts.
            if drag.related_target().is_none() {
                self.holds(None);
            }
            return;
        }
        let over = self.inside.borrow().live.listener(node, On::Files);
        if name != "drop" {
            self.holds(over);
            if over.is_some() {
                event.prevent_default();
                transfer.set_drop_effect("copy");
            }
            return;
        }
        self.held.set(None);
        let Some(over) = over else { return };
        event.prevent_default();
        let folders = self.inside.borrow().screen.element(over).is_some_and(|element| element.has_attribute("folder"));
        let running = Rc::downgrade(self);
        taken::dropped(&transfer, folders, move |files| {
            if let Some(running) = running.upgrade().filter(|running| !running.ended.get()) {
                running.answer(over, On::Files, Event { files, phase: Phase::End, ..Event::default() });
            }
        });
    }

    /// A picture from the clipboard is a file like any other. When there is text
    /// too, the text is what was meant.
    fn pasted(self: &Rc<Self>, node: u32, event: &web_sys::Event) {
        let Some(transfer) = clipboard(event) else { return };
        let files = taken::has_files(&transfer) && transfer.get_data("text/plain").unwrap_or_default().is_empty();
        let over = self.inside.borrow().live.listener(node, On::Files).filter(|_| files);
        let Some(over) = over else {
            if let Some((writing, _)) = self.writing_of(node) {
                event.prevent_default();
                self.selected();
                let (from, to) = self.cursor(writing);
                self.tells(writing, Written { from: from.min(to), to: from.max(to), ..writing::pasted(&transfer) }, Phase::End);
            }
            return;
        };
        event.prevent_default();
        let running = Rc::downgrade(self);
        taken::dropped(&transfer, false, move |files| {
            if let Some(running) = running.upgrade().filter(|running| !running.ended.get()) {
                running.answer(over, On::Files, Event { files, phase: Phase::End, ..Event::default() });
            }
        });
    }

    // ---- writing ------------------------------------------------------------------

    /// The text the node belongs to, when somebody may write in it.
    fn writing_of(&self, node: u32) -> Option<(u32, Element)> {
        let inside = self.inside.borrow();
        let own = inside.live.listener(node, On::Write)?;
        inside.screen.element(own).filter(|own| own.get_attribute("contenteditable").as_deref() == Some("true")).map(|element| (own, element.clone()))
    }

    /// Where the control thinks the cursor is.
    fn cursor(&self, writing: u32) -> crate::screen::Marks {
        self.inside.borrow().screen.writings.iter().find(|(own, _)| *own == writing).map(|(_, marks)| *marks).unwrap_or_default()
    }

    fn tells(self: &Rc<Self>, writing: u32, own: Written, phase: Phase) -> bool {
        self.answer(writing, On::Write, Event { write: Some(own), phase, touch: is_coarse(), ..Event::default() })
    }

    /// The cursor went somewhere by itself: an arrow, a press, a menu of the system.
    fn selected(self: &Rc<Self>) {
        if self.busy() || self.ended.get() || self.composes.get() {
            return;
        }
        let moved = {
            let inside = self.inside.borrow();
            let Some((element, had)) = inside.screen.writes() else { return };
            number_of(element).zip(writing::marked(element).filter(|now| *now != had))
        };
        if let Some((node, (from, to))) = moved {
            self.tells(node, Written { does: Does::Go, from, to, ..Written::default() }, if self.marks.get() { Phase::Move } else { Phase::End });
        }
    }

    /// The hand let go of the pointer it marked with.
    fn marked(self: &Rc<Self>) {
        if !self.marks.replace(false) || self.busy() || self.ended.get() {
            return;
        }
        self.selected();
        let own = self.inside.borrow().screen.writes().and_then(|(element, marks)| Some((number_of(element)?, marks)));
        if let Some((node, (from, to))) = own {
            self.tells(node, Written { does: Does::Go, from, to, ..Written::default() }, Phase::End);
        }
    }

    /// The browser is about to change the text; the control does it in its place.
    fn writes(self: &Rc<Self>, node: u32, event: &web_sys::Event) {
        let (Some((writing, element)), Some(input)) = (self.writing_of(node), event.dyn_ref::<InputEvent>()) else { return };
        if self.composes.get() || input.is_composing() {
            return;
        }
        self.selected();
        let (from, to) = self.cursor(writing);
        let own = writing::intends(&element, input, (from, to));
        // A keyboard on the screen knows words only when it writes them itself;
        // what it wrote is read after it.
        let whole_line = |own: &Written| own.from.line == own.to.line && writing::line(&element, own.to.line).is_some_and(|(_, says)| !says.is_empty());
        if is_coarse() && own.as_ref().is_some_and(|own| matches!(own.does, Does::Type | Does::Erase) && whole_line(own)) {
            return;
        }
        event.prevent_default();
        if let Some(own) = own {
            self.tells(writing, own, Phase::End);
        }
    }

    fn composed(self: &Rc<Self>, node: u32, begins: bool) {
        let Some((writing, _)) = self.writing_of(node) else { return };
        if begins {
            self.selected();
            let (from, to) = self.cursor(writing);
            // The browser would join the lines its own way.
            if from.line != to.line {
                self.tells(writing, Written { does: Does::Erase, from: from.min(to), to: from.max(to), ..Written::default() }, Phase::End);
            }
            self.composes.set(true);
        } else {
            self.composes.set(false);
            self.reread(writing, true);
        }
    }

    /// The browser wrote in the page: the control is told what the line says now,
    /// and the page is made again of what the control has.
    fn reread(self: &Rc<Self>, node: u32, all: bool) {
        let Some((writing, element)) = self.writing_of(node) else { return };
        let Some((_, to)) = writing::marked(&element) else { return };
        let Some((line, says)) = writing::line(&element, to.line) else { return };
        let own = number_of(&line);
        self.tells(writing, Written { does: Does::Line, from: to, to, text: says, ..Written::default() }, Phase::End);
        let mut inside = self.inside.borrow_mut();
        let Inside { live, screen, .. } = &mut *inside;
        if let Some(from) = if all { Some(writing) } else { own } {
            live.mend(from, screen);
        }
        screen.mark(&element);
    }

    fn copied(self: &Rc<Self>, cuts: bool, event: &web_sys::Event) {
        self.selected();
        let own = self.inside.borrow().screen.writes().and_then(|(element, marks)| Some((number_of(element)?, marks)));
        let Some((node, (from, to))) = own.filter(|(_, (from, to))| from != to) else { return };
        *self.clip.borrow_mut() = clipboard(event);
        event.prevent_default();
        self.tells(node, Written { does: if cuts { Does::Cut } else { Does::Copy }, from: from.min(to), to: from.max(to), ..Written::default() }, Phase::End);
        self.clip.borrow_mut().take();
    }

    /// A keyboard came up on the screen, or went away.
    fn uncover(&self) {
        if let Ok(inside) = self.inside.try_borrow() {
            inside.screen.uncover();
            if let Some((element, (_, to))) = inside.screen.writes() {
                writing::show(element, to);
            }
        }
    }

    fn holds(self: &Rc<Self>, over: Option<u32>) {
        let had = self.held.replace(over);
        if had == over {
            return;
        }
        // The new one first would be undone by the one around it.
        if let Some(had) = had {
            self.answer(had, On::Files, Event { phase: Phase::Cancel, ..Event::default() });
        }
        if let Some(over) = over {
            self.answer(over, On::Files, Event { phase: Phase::Start, ..Event::default() });
        }
    }

    /// A file dropped beside the place for it would open instead of the program.
    fn missed(self: &Rc<Self>, name: &str, event: &web_sys::Event) {
        if event.default_prevented() || self.ended.get() || self.busy() || !self.inside.borrow().screen.takes_files() {
            return;
        }
        let transfer = event.dyn_ref::<DragEvent>().and_then(DragEvent::data_transfer).filter(taken::has_files);
        if let Some(transfer) = transfer {
            event.prevent_default();
            transfer.set_drop_effect("none");
            self.holds(None);
            if name == "drop" {
                self.held.set(None);
            }
        }
    }

    /// A pressed button that takes files opens the window to choose them.
    fn pick(self: &Rc<Self>, element: &Element) {
        let Some(button) = element.closest("button").ok().flatten() else { return };
        let Some(node) = number_of(&button).filter(|node| self.inside.borrow().live.listener(*node, On::Files) == Some(*node)) else { return };
        let made = self.root.owner_document().and_then(|page| page.create_element("input").ok()).and_then(|made| made.dyn_into::<HtmlInputElement>().ok());
        let Some(input) = made else { return };
        input.set_type("file");
        input.set_multiple(button.has_attribute("many"));
        if button.has_attribute("folder") {
            let _ = input.set_attribute("webkitdirectory", "");
        } else {
            input.set_accept(&button.get_attribute("accept").unwrap_or_default());
        }
        let running = Rc::downgrade(self);
        let chosen = Closure::once_into_js(move || {
            let Some(running) = running.upgrade().filter(|running| !running.ended.get()) else { return };
            let files = running.picker.borrow_mut().take().and_then(|input| input.files());
            let files = files.map(|list| taken::chosen(&Array::from(&list))).unwrap_or_default();
            if !files.is_empty() {
                running.answer(node, On::Files, Event { files, phase: Phase::End, ..Event::default() });
            }
        });
        let _ = input.add_event_listener_with_callback("change", chosen.unchecked_ref());
        input.click();
        *self.picker.borrow_mut() = Some(input);
    }

    fn pointed(self: &Rc<Self>, name: &str, node: u32, event: &web_sys::Event) {
        let Some(pointer) = event.dyn_ref::<PointerEvent>() else { return };
        if self.pinched(name, node, pointer) {
            return;
        }
        self.walked(name, node, pointer);
        let (x, y) = (f64::from(pointer.client_x()), f64::from(pointer.client_y()));
        if name == "pointerdown" {
            self.swallow.set(false);
            self.began.set(Some(node));
            if pointer.button() == 0 && self.writing_of(node).is_some() {
                self.marks.set(true);
            }
            if pointer.button() != 0 {
                return;
            }
            let touch = pointer.pointer_type() == "touch";
            let dragged = {
                let inside = self.inside.borrow();
                // A place that `pans` goes with the finger from a button too.
                let pans = || touch.then(|| inside.live.under_finger(node).find(|own| inside.screen.element(*own).is_some_and(|own| own.has_attribute("pans"))))?;
                inside.live.dragged(node).map(|own| (own, DRAG)).or_else(|| Some((pans()?, RESTS)))
            };
            if let Some((node, slack)) = dragged {
                let lifts = self.inside.borrow().screen.lifts(node);
                *self.pointer.borrow_mut() = Some(Pointer { node, id: pointer.pointer_id(), x, y, moved: false, touch, lifts, slack, now: (x, y) });
                if touch && lifts {
                    self.rests(pointer.pointer_id());
                }
            }
            return;
        }
        let mut held = self.pointer.borrow_mut();
        let Some(own) = held.as_mut().filter(|own| own.id == pointer.pointer_id()) else { return };
        // Let go where nobody told us, over another window: it goes back.
        let name = if name == "pointermove" && !own.touch && pointer.buttons() == 0 { "pointercancel" } else { name };
        let (dx, dy) = (x - own.x, y - own.y);
        let Some(element) = self.inside.borrow().screen.element(own.node).cloned() else {
            *held = None;
            return;
        };
        let rect = element.get_bounding_client_rect();
        let mut drag = Event { x, y, dx, dy, in_x: x - rect.left(), in_y: y - rect.top(), width: rect.width(), height: rect.height(), touch: own.touch, ..Event::default() };
        let node = own.node;
        own.now = (x, y);
        let lifts = own.lifts;
        if lifts && own.touch && !own.moved {
            // It scrolls, or was only touched.
            if name != "pointermove" {
                *held = None;
            } else if dx.hypot(dy) > RESTS {
                // What it lies on may go with the finger: a place that `pans`.
                let inside = self.inside.borrow();
                match inside.live.dragged_beyond(node).filter(|beyond| inside.screen.element(*beyond).is_some_and(|own| own.has_attribute("pans"))) {
                    Some(beyond) => (own.node, own.lifts, own.x, own.y) = (beyond, false, x, y),
                    None => *held = None,
                }
            }
            return;
        }
        let starts = !own.moved && dx.hypot(dy) >= own.slack && name == "pointermove";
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
            // Told as it was when the hand took it, however far it has gone since.
            self.answer(node, On::Drag, Event { phase: Phase::Start, x: x - dx, y: y - dy, in_x: drag.in_x - dx, in_y: drag.in_y - dy, dx: 0.0, dy: 0.0, ..drag.clone() });
            if lifts {
                // A quick hand is over the next place before the first word of it.
                self.carried_over(x - dx, y - dy);
                self.glides(web_time());
            }
        }
        if lifts && moved {
            if name == "pointermove" {
                self.carried_over(x, y);
            } else {
                self.put_down();
            }
        }
        // What is carried and was not even taken up has nothing to put down.
        if !moved && (lifts || name == "pointermove") {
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

    /// A finger is on something that can be carried; if it stays there, it is.
    fn rests(self: &Rc<Self>, id: i32) {
        let running = Rc::downgrade(self);
        let after = Closure::once_into_js(move || {
            let Some(running) = running.upgrade().filter(|running| !running.ended.get()) else { return };
            let taken = {
                let mut held = running.pointer.borrow_mut();
                let Some(own) = held.as_mut().filter(|own| own.id == id && own.lifts && !own.moved) else { return };
                own.moved = true;
                (own.node, own.now)
            };
            let (node, (x, y)) = taken;
            let Some(element) = running.inside.borrow().screen.element(node).cloned() else { return };
            let _ = element.set_pointer_capture(id);
            running.inside.borrow().screen.lifted.set(true);
            let rect = element.get_bounding_client_rect();
            let start = Event { x, y, in_x: x - rect.left(), in_y: y - rect.top(), width: rect.width(), height: rect.height(), touch: true, ..Event::default() };
            running.answer(node, On::Drag, start);
            running.carried_over(x, y);
            running.glides(web_time());
        });
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(after.unchecked_ref(), REST_MS);
        }
    }

    /// Tells the node under the pointer that something is carried over it.
    fn carried_over(self: &Rc<Self>, x: f64, y: f64) {
        // A thing may lie on the place it is not inside of: a bar over its days.
        let over = {
            let inside = self.inside.borrow();
            carry::all_under(&self.root, x, y).iter().filter_map(number_of).find(|node| inside.live.listener(*node, On::Over) == Some(*node))
        };
        let had = self.under.replace(over);
        match (over, had) {
            (Some(over), _) => {
                let Some(element) = self.inside.borrow().screen.element(over).cloned() else { return };
                let rect = element.get_bounding_client_rect();
                let at = Event { x, y, in_x: x - rect.left(), in_y: y - rect.top(), width: rect.width(), height: rect.height(), nth: carry::passed(&element, x, y), phase: Phase::Move, ..Event::default() };
                self.answer(over, On::Over, at);
            }
            (None, Some(had)) => {
                self.answer(had, On::Over, Event { phase: Phase::Cancel, ..Event::default() });
            }
            _ => {}
        }
    }

    fn put_down(&self) {
        self.under.set(None);
        self.inside.borrow().screen.lifted.set(false);
    }

    /// While something is carried, what is held at the edge of a list makes the
    /// list go on, also when the pointer stands still.
    fn glides(self: &Rc<Self>, then: f64) {
        let running = Rc::downgrade(self);
        settle::next_frame(move || {
            let Some(running) = running.upgrade().filter(|running| !running.ended.get()) else { return };
            let Some((x, y)) = running.pointer.borrow().as_ref().filter(|own| own.moved && own.lifts).map(|own| own.now) else { return };
            let now = web_time();
            if carry::glide(&running.root, x, y, (now - then).min(50.0)) {
                running.carried_over(x, y);
            }
            running.glides(now);
        });
    }

    /// Escape takes back a drag that is not over yet.
    fn lets_go(self: &Rc<Self>, event: &web_sys::Event) -> bool {
        if event.dyn_ref::<KeyboardEvent>().is_none_or(|key| key.key() != "Escape") || self.busy() {
            return false;
        }
        let Some(own) = self.pointer.borrow_mut().take_if(|own| own.moved) else { return false };
        self.put_down();
        self.swallow.set(true);
        self.answer(own.node, On::Drag, Event { phase: Phase::Cancel, touch: own.touch, ..Event::default() });
        event.prevent_default();
        event.stop_propagation();
        true
    }

    /// The pointer moved on something that follows it. A finger does so only while
    /// it lies there.
    fn walked(self: &Rc<Self>, name: &str, node: u32, pointer: &PointerEvent) {
        let touch = pointer.pointer_type() != "mouse";
        if touch && matches!(name, "pointerup" | "pointercancel") {
            self.leaves(true);
            return;
        }
        if self.pointer.borrow().as_ref().is_some_and(|own| own.moved) {
            return;
        }
        let on = self.inside.borrow().live.listener(node, On::Move);
        if self.walks.get() != on {
            self.leaves(touch);
        }
        let Some(rect) = on.and_then(|on| self.inside.borrow().screen.element(on).map(Element::get_bounding_client_rect)) else { return };
        self.walks.set(on);
        let (x, y) = (f64::from(pointer.client_x()), f64::from(pointer.client_y()));
        let at = Event { x, y, in_x: x - rect.left(), in_y: y - rect.top(), width: rect.width(), height: rect.height(), touch, phase: Phase::Move, ..Event::default() };
        self.answer(node, On::Move, at);
    }

    fn leaves(self: &Rc<Self>, touch: bool) {
        if let Some(had) = self.walks.take() {
            self.answer(had, On::Move, Event { phase: Phase::Cancel, touch, ..Event::default() });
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

    /// A key that belongs to one place of the screen, when nothing is written: what
    /// listens for `Held` is told until the key is let go, what can be pressed is
    /// pressed, and a field gets the keyboard, such as the one for searching at `/`.
    fn typed_anywhere(self: &Rc<Self>, event: &web_sys::Event) {
        let Some(key) = event.dyn_ref::<KeyboardEvent>() else { return };
        let writes = key.composed_path().get(0).dyn_ref::<HtmlElement>().is_some_and(|element| matches!(&*element.tag_name(), "INPUT" | "TEXTAREA" | "SELECT") || element.is_content_editable());
        if key.default_prevented() || writes || key.ctrl_key() || key.meta_key() || key.alt_key() {
            return;
        }
        if self.ended.get() || self.busy() || !self.inside.borrow().screen.overlays().is_empty() {
            return;
        }
        let name = named(key);
        if self.keyed.borrow().as_ref().is_some_and(|(_, held)| *held == name) {
            // It repeats itself while it is held.
            event.prevent_default();
            return;
        }
        let Some(place) = self.root.query_selector(&format!("[aria-keyshortcuts={name:?}]")).ok().flatten().and_then(|place| place.dyn_into::<HtmlElement>().ok()) else { return };
        event.prevent_default();
        let listens = |on| number_of(&place).filter(|node| self.inside.borrow().live.listener(*node, on) == Some(*node));
        if let Some(node) = listens(On::Held) {
            *self.keyed.borrow_mut() = Some((node, name));
            self.answer(node, On::Held, Event { phase: Phase::Start, ..Event::default() });
        } else if listens(On::Press).is_some() {
            place.click();
        } else {
            let _ = place.focus();
        }
    }

    /// The key that was held is up again, or nobody will hear when it is.
    fn let_up(self: &Rc<Self>, event: &web_sys::Event) {
        let still = event.dyn_ref::<KeyboardEvent>().map(named);
        let held = self.keyed.borrow_mut().take_if(|(_, held)| still.as_ref().is_none_or(|name| name == held));
        if let Some((node, _)) = held {
            self.answer(node, On::Held, Event { phase: Phase::End, ..Event::default() });
        }
    }

    fn sized(self: &Rc<Self>, element: &Element) {
        if self.busy() || self.ended.get() {
            return;
        }
        self.lie();
        self.inside.borrow_mut().screen.follow();
        // Some are watched only for what lies on them.
        if let Some(node) = number_of(element).filter(|node| self.inside.borrow().live.listener(*node, On::Resize) == Some(*node)) {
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
        self.change(|control, cx| control.update(message, cx));
    }

    fn change(self: &Rc<Self>, does: impl FnOnce(&mut C, &mut Cx<C::Msg>)) {
        let mut cx = Cx::default();
        does(&mut self.inside.borrow_mut().control, &mut cx);
        if cx.draw {
            self.draw();
        }
        for effect in cx.effects {
            self.carry_out(effect);
        }
    }

    fn draw(self: &Rc<Self>) {
        // The browser puts its cursor away when the letters around it change.
        let was = if self.composes.get() { None } else { self.inside.borrow().screen.writes().and_then(|(element, _)| writing::marked(element)) };
        let opened = {
            let mut inside = self.inside.borrow_mut();
            let Inside { control, live, screen } = &mut *inside;
            screen.marked = false;
            screen.hold();
            live.show(control.view(), screen);
            screen.float();
            screen.settle();
            std::mem::take(&mut screen.opened)
        };
        if !self.composes.get() {
            // Moving it tells the page at once; nobody is to answer that yet.
            let inside = self.inside.borrow_mut();
            if let Some((element, _)) = inside.screen.writes() {
                match was {
                    Some((from, to)) if !inside.screen.marked => {
                        writing::mark(element, from, to);
                    }
                    _ => inside.screen.mark(element),
                }
            }
        }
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
        self.lie();
        self.inside.borrow_mut().screen.follow();
        if let Some(tip) = &self.tip {
            tip.look_again();
        }
    }

    /// Puts what lies on another node where that node is now.
    fn lie(&self) {
        let Ok(inside) = self.inside.try_borrow() else { return };
        for (id, key) in &inside.screen.over {
            if let Some(on) = inside.live.beside(*id, key).and_then(|on| inside.screen.element(on)) {
                // The chosen one of a long line is always in sight. A moment later it
                // is known how wide the line really is: a screen on a phone is measured first.
                if inside.screen.lie(*id, on) && on.has_attribute("within") {
                    let on = on.clone();
                    let _ = web_sys::window().map(|window| window.set_timeout_with_callback_and_timeout_and_arguments_0(Closure::once_into_js(move || into_sight(&on)).unchecked_ref(), 60));
                }
                inside.screen.watch(on);
            }
        }
    }

    fn focused(&self) -> Option<HtmlElement> {
        let node = self.root.get_root_node();
        Reflect::get(&node, &"activeElement".into()).ok()?.dyn_into().ok()
    }

    /// An overlay that is gone gives the keyboard back to what had it. When another
    /// one opened in its place, that one keeps the keyboard and gives it back later.
    fn give_back(&self) {
        let (gone, here) = {
            let mut inside = self.inside.borrow_mut();
            let Inside { live, screen, .. } = &mut *inside;
            let (mut stay, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut screen.back).into_iter().partition(|(id, _)| live.kind(*id) == Some(Kind::Overlay));
            let here: Vec<Element> = stay.iter().filter_map(|(id, _)| screen.element(*id).cloned()).collect();
            let gone: Vec<HtmlElement> = gone.into_iter().filter_map(|(_, had)| had).collect();
            for (_, had) in stay.iter_mut().filter(|(_, had)| had.as_ref().is_some_and(|had| !stands(had, &here))) {
                *had = gone.iter().find(|had| stands(had, &here)).cloned();
            }
            screen.back = stay;
            (gone, here)
        };
        for had in gone {
            let lost = self.focused().is_none_or(|now| now.tag_name() == "BODY" || !stands(&now, &here));
            if lost && had.is_connected() {
                let guard = self.inside.borrow_mut();
                let _ = had.focus();
                guard.screen.mark(&had);
            }
        }
    }

    fn stand(&self, stay: bool) {
        let Ok(inside) = self.inside.try_borrow() else { return };
        for id in inside.screen.hanging() {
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
                    self.inside.borrow_mut().screen.mark(&element);
                }
            }
            Effect::Reveal(key) => {
                if let Some(element) = element(&key) {
                    into_sight(&element);
                }
            }
            Effect::Begin { list, with } => {
                if let (Some(list), Some(with)) = (element(&list), element(&with)) {
                    let by = with.get_bounding_client_rect().top() - list.get_bounding_client_rect().top() - f64::from(list.client_top());
                    list.set_scroll_top(list.scroll_top() + by.round() as i32);
                }
            }
            Effect::Scroll { key, y: Some(f64::INFINITY), .. } => {
                let mut inside = self.inside.borrow_mut();
                if let Some(id) = inside.live.find(&key) {
                    inside.screen.to_end(id);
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
            Effect::Forget(ticket) => taken::forget(ticket),
            Effect::Work(work) => {
                let running = Rc::downgrade(self);
                wasm_bindgen_futures::spawn_local(work.begin(move |message| {
                    if let Some(running) = running.upgrade().filter(|running| !running.ended.get()) {
                        running.send(message);
                    }
                }));
            }
            // Nobody around keeps the news, so the page is told; it may show them
            // its own way. The button is a function.
            Effect::Say(say) => {
                let tell = self.tell.borrow().clone();
                let Some(tell) = tell else { return };
                let object = Object::new();
                for (name, value) in [("tone", say.tone.name()), ("title", &*say.title), ("says", &*say.says)] {
                    let _ = Reflect::set(&object, &name.into(), &value.into());
                }
                if let Some((label, message)) = say.does {
                    let running = Rc::downgrade(self);
                    let does = Closure::once_into_js(move || {
                        if let Some(running) = running.upgrade().filter(|running| !running.ended.get()) {
                            running.send(message);
                        }
                    });
                    let _ = Reflect::set(&object, &"label".into(), &JsValue::from_str(&label));
                    let _ = Reflect::set(&object, &"does".into(), &does);
                }
                let _ = tell.call2(&JsValue::NULL, &"say".into(), &object);
            }
            Effect::Choose(key) => {
                if let Some(element) = element(&key) {
                    self.pick(&element);
                }
            }
            Effect::Clip { text, html, marks } => match &*self.clip.borrow() {
                Some(transfer) => writing::clip(transfer, &text, &html, &marks),
                None => {
                    if let Some(window) = web_sys::window() {
                        let _ = window.navigator().clipboard().write_text(&text);
                    }
                }
            },
            Effect::Save { name, text } => save(&self.root, &name, &text),
            Effect::Copy(text) => {
                if let Some(window) = web_sys::window() {
                    let _ = window.navigator().clipboard().write_text(&text);
                }
            }
        }
    }
}

/// The browser puts the file where it puts everything it is given to keep.
fn save(root: &Element, name: &str, text: &str) {
    let parts = Array::of1(&JsValue::from_str(text));
    let kind = web_sys::BlobPropertyBag::new();
    kind.set_type("text/plain;charset=utf-8");
    let made = web_sys::Blob::new_with_str_sequence_and_options(&parts, &kind).and_then(|blob| web_sys::Url::create_object_url_with_blob(&blob));
    let link = root.owner_document().and_then(|own| own.create_element("a").ok()).and_then(|own| own.dyn_into::<HtmlElement>().ok());
    if let (Ok(address), Some(link)) = (made, link) {
        let _ = link.set_attribute("href", &address);
        let _ = link.set_attribute("download", name);
        link.click();
        let _ = web_sys::Url::revoke_object_url(&address);
    }
}

fn clipboard(event: &web_sys::Event) -> Option<DataTransfer> {
    Reflect::get(event, &"clipboardData".into()).ok()?.dyn_into().ok()
}

/// Scrolls what is around so that all of the element can be seen. One with `within`
/// moves only what it lies in, sideways, and keeps so many pixels free beside it: the
/// page stays where the person has it.
fn into_sight(element: &Element) {
    if let Some(free) = element.get_attribute("within").and_then(|free| free.parse::<f64>().ok()) {
        let mut around = element.parent_element();
        while let Some(own) = around.take_if(|own| own.scroll_width() <= own.client_width() || own.matches("svg *").unwrap_or(false)) {
            around = own.parent_element();
        }
        let Some(around) = around else { return };
        let (own, room) = (element.get_bounding_client_rect(), around.get_bounding_client_rect());
        let by = if own.left() - free < room.left() { own.left() - free - room.left() } else { (own.right() + free - room.right()).max(0.0) };
        if by != 0.0 {
            let options = Object::new();
            let _ = Reflect::set(&options, &"left".into(), &(f64::from(around.scroll_left()) + by).into());
            let _ = Reflect::set(&options, &"behavior".into(), &"smooth".into());
            if let Some(scroll) = Reflect::get(&around, &"scrollTo".into()).ok().and_then(|own| own.dyn_into::<Function>().ok()) {
                let _ = scroll.call1(&around, &options);
            }
        }
        return;
    }
    let options = Object::new();
    for (name, value) in [("inline", "nearest"), ("block", "nearest"), ("behavior", "smooth")] {
        let _ = Reflect::set(&options, &name.into(), &value.into());
    }
    if let Some(scroll) = Reflect::get(element, &"scrollIntoView".into()).ok().and_then(|own| own.dyn_into::<Function>().ok()) {
        let _ = scroll.call1(element, &options);
    }
}

/// The next choice of a group, or the one before it, chosen right away.
fn choose_beside(own: &Element, step: i32) {
    let Some(group) = own.closest("[role=radiogroup], [role=tablist]").ok().flatten() else { return };
    let Ok(list) = group.query_selector_all("[role=radio]:not([disabled]), [role=tab]:not([disabled])") else { return };
    let all: Vec<HtmlElement> = (0..list.length()).filter_map(|at| list.get(at)?.dyn_into().ok()).collect();
    if let Some(at) = all.iter().position(|one| one.is_same_node(Some(own))) {
        let next = &all[(at as i32 + step).rem_euclid(all.len() as i32) as usize];
        let _ = next.focus();
        next.click();
    }
}

/// A key as `aria-keyshortcuts` names it.
fn named(key: &KeyboardEvent) -> String {
    if key.key() == " " { "Space".into() } else { key.key() }
}

/// The person works with a finger.
fn is_coarse() -> bool {
    web_sys::window().and_then(|window| window.match_media("(pointer: coarse)").ok().flatten()).is_some_and(|query| query.matches())
}

/// Not in an overlay that is on its way out; `here` are those that stay.
fn stands(element: &HtmlElement, here: &[Element]) -> bool {
    element.closest("[popover]").ok().flatten().is_none_or(|over| here.contains(&over))
}

/// A finger opening a menu does not want the keyboard of the phone.
fn first_focus(overlay: &Element) -> Option<HtmlElement> {
    let coarse = is_coarse();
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
            in_y: f64::from(mouse.client_y()) - rect.top(),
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
        // The one who saves it asks for the file with this number.
        Value::File(file) => file.ticket.into(),
    }
}
