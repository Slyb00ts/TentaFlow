// =============================================================================
// File: tentaflow-view-web/src/tip.rs
// Purpose: The words of a thing that shows only a picture: the attribute `title`
//          of a node, in our own bubble instead of the one of the browser. It
//          comes for the keyboard too.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};

use crate::screen::call;

/// Where `Screen` puts the words.
pub const WORDS: &str = "data-tip";
/// The pointer that only goes across the screen does not leave a trail of tips.
const WAIT_MS: i32 = 450;
/// Going from one button to the next, the words change at once.
const NEXT_MS: f64 = 400.0;
const EDGE: f64 = 6.0;

pub struct Tip {
    bubble: HtmlElement,
    root: Element,
    over: RefCell<Option<Element>>,
    timer: Cell<Option<i32>>,
    shown: Cell<bool>,
    gone_at: Cell<f64>,
}

fn now() -> f64 {
    js_sys::Date::now()
}

impl Tip {
    pub fn new(root: &Element) -> Option<Rc<Tip>> {
        let bubble: HtmlElement = root.owner_document()?.create_element("div").ok()?.dyn_into().ok()?;
        for (name, value) in [("class", "tv-tip"), ("popover", "manual"), ("role", "tooltip"), ("aria-hidden", "true")] {
            let _ = bubble.set_attribute(name, value);
        }
        Some(Rc::new(Tip { bubble, root: root.clone(), over: RefCell::default(), timer: Cell::new(None), shown: Cell::new(false), gone_at: Cell::new(0.0) }))
    }

    /// The pointer or the keyboard is on `target` now.
    pub fn at(self: &Rc<Self>, target: Option<&Element>, at_once: bool) {
        let own = target.and_then(|target| target.closest(&format!("[{WORDS}]")).ok().flatten());
        let same = match (&*self.over.borrow(), &own) {
            (Some(had), Some(own)) => had.is_same_node(Some(own)),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.hide();
        let Some(own) = own else { return };
        *self.over.borrow_mut() = Some(own);
        if at_once || now() - self.gone_at.get() < NEXT_MS {
            self.show();
            return;
        }
        let tip: Weak<Tip> = Rc::downgrade(self);
        let late = Closure::once_into_js(move || {
            if let Some(tip) = tip.upgrade() {
                tip.timer.set(None);
                tip.show();
            }
        });
        if let Some(window) = web_sys::window() {
            self.timer.set(window.set_timeout_with_callback_and_timeout_and_arguments_0(late.unchecked_ref(), WAIT_MS).ok());
        }
    }

    /// The words changed or the thing went away while it was shown.
    pub fn look_again(&self) {
        if !self.shown.get() {
            return;
        }
        let still = self.over.borrow().as_ref().filter(|own| own.is_connected()).and_then(|own| own.get_attribute(WORDS)).is_some_and(|words| self.bubble.text_content().as_deref() == Some(&words));
        if !still {
            self.hide();
        }
    }

    /// The thing was pressed: no words over what it opened, until the pointer
    /// comes back to it.
    pub fn pressed(&self) {
        let over = self.over.borrow().clone();
        self.hide();
        self.gone_at.set(0.0);
        *self.over.borrow_mut() = over;
    }

    pub fn hide(&self) {
        if let (Some(timer), Some(window)) = (self.timer.take(), web_sys::window()) {
            window.clear_timeout_with_handle(timer);
        }
        *self.over.borrow_mut() = None;
        if self.shown.replace(false) {
            self.gone_at.set(now());
            call(&self.bubble, "hidePopover");
        }
    }

    fn show(&self) {
        let over = self.over.borrow();
        let Some(own) = over.as_ref().filter(|own| own.is_connected()) else { return };
        let Some(words) = own.get_attribute(WORDS).filter(|words| !words.is_empty()) else { return };
        let Some(window) = web_sys::window() else { return };
        let size = |value: Result<JsValue, JsValue>| value.ok().and_then(|value| value.as_f64()).unwrap_or(0.0);
        self.bubble.set_text_content(Some(&words));
        if !self.bubble.is_connected() {
            let _ = self.root.append_child(&self.bubble);
        }
        call(&self.bubble, "showPopover");
        self.shown.set(true);
        let (at, bubble) = (own.get_bounding_client_rect(), self.bubble.get_bounding_client_rect());
        let wide = size(window.inner_width());
        let left = (at.left() + at.width() / 2.0 - bubble.width() / 2.0).min(wide - bubble.width() - EDGE).max(EDGE);
        // Under the thing the pointer would lie on the words.
        let above = at.top() - bubble.height() - EDGE;
        let top = if above >= EDGE { above } else { at.bottom() + EDGE };
        let style = self.bubble.style();
        let _ = style.set_property("left", &format!("{}px", left.round()));
        let _ = style.set_property("top", &format!("{}px", top.round()));
        let _ = self.bubble.set_attribute("data-stands", if above >= EDGE { "above" } else { "below" });
    }
}
