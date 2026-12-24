// =============================================================================
// File: tentaflow-view-web/src/carry.rs
// Purpose: What lies under the pointer while something is carried: which node,
//          between which of its children, and whether a list has to go on
//          because the pointer is at its edge.
// =============================================================================

use js_sys::{Array, Function, Reflect};
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};

/// So near the edge of a list it begins to go.
const EDGE: f64 = 52.0;
/// Pixels in a millisecond at the very edge.
const FASTEST: f64 = 1.1;

/// The topmost element at the point, seen from inside of the control.
pub fn under(root: &Element, x: f64, y: f64) -> Option<Element> {
    let holder = root.get_root_node();
    let find = Reflect::get(&holder, &"elementFromPoint".into()).ok()?.dyn_into::<Function>().ok()?;
    find.call2(&holder, &x.into(), &y.into()).ok()?.dyn_into().ok()
}

/// Everything at the point, the topmost first. What is behind an open window is
/// not at hand, so the list ends with that window.
pub fn all_under(root: &Element, x: f64, y: f64) -> Vec<Element> {
    let holder = root.get_root_node();
    let find = Reflect::get(&holder, &"elementsFromPoint".into()).ok().and_then(|own| own.dyn_into::<Function>().ok());
    let found = find.and_then(|find| find.call2(&holder, &x.into(), &y.into()).ok()).and_then(|own| own.dyn_into::<Array>().ok());
    let mut all = Vec::new();
    for element in found.iter().flat_map(Array::iter).filter_map(|own| own.dyn_into::<Element>().ok()) {
        let window = element.has_attribute("popover");
        all.push(element);
        if window {
            break;
        }
    }
    all
}

/// How many children of the list the pointer has passed. Where they stand in the
/// page counts, not where they are seen: some may still be on their way.
pub fn passed(list: &Element, x: f64, y: f64) -> usize {
    let Some(own) = list.dyn_ref::<HtmlElement>() else { return 0 };
    let across = list.get_attribute("aria-orientation").as_deref() == Some("horizontal");
    let rect = list.get_bounding_client_rect();
    let children = list.children();
    (0..children.length())
        .filter_map(|at| children.item(at)?.dyn_into::<HtmlElement>().ok())
        .filter(|child| child.offset_height() > 0 && !child.has_attribute("aria-hidden"))
        .filter(|child| {
            let inside = child.offset_parent().is_some_and(|parent| parent == *list);
            let middle = |at: i32, size: i32, from: i32| f64::from(if inside { at } else { at - from }) + f64::from(size) / 2.0;
            if across {
                x - rect.left() + f64::from(list.scroll_left()) > middle(child.offset_left(), child.offset_width(), own.offset_left())
            } else {
                y - rect.top() + f64::from(list.scroll_top()) > middle(child.offset_top(), child.offset_height(), own.offset_top())
            }
        })
        .count()
}

/// How fast a side has to go: the nearer the edge, the faster.
fn speed(at: f64, from: f64, to: f64) -> f64 {
    let zone = EDGE.min((to - from) / 4.0);
    let near = |left: f64| (1.0 - left / zone).clamp(0.0, 1.0).powi(2) * FASTEST;
    near(to - at) - near(at - from)
}

/// Moves everything that scrolls under the point and is held at its edge.
/// `true` when something went.
pub fn glide(root: &Element, x: f64, y: f64, ms: f64) -> bool {
    let mut at = under(root, x, y);
    let mut went = false;
    while let Some(own) = at {
        let (wide, high) = (own.scroll_width() > own.client_width() + 1, own.scroll_height() > own.client_height() + 1);
        if wide || high {
            let rect = own.get_bounding_client_rect();
            if high && scrolls(&own, "overflow-y") {
                let had = own.scroll_top();
                // What stands still at the top is not the edge.
                let top = rect.top() + looks_of(&own, "scroll-padding-top").and_then(|value| value.strip_suffix("px")?.parse::<f64>().ok()).unwrap_or(0.0);
                own.set_scroll_top(had + (speed(y, top, rect.bottom()) * ms).round() as i32);
                went |= own.scroll_top() != had;
            }
            if wide && scrolls(&own, "overflow-x") {
                let had = own.scroll_left();
                own.set_scroll_left(had + (speed(x, rect.left(), rect.right()) * ms).round() as i32);
                went |= own.scroll_left() != had;
            }
        }
        at = own.parent_element();
    }
    went
}

fn looks_of(element: &Element, name: &str) -> Option<String> {
    web_sys::window()?.get_computed_style(element).ok()??.get_property_value(name).ok()
}

fn scrolls(element: &Element, side: &str) -> bool {
    looks_of(element, side).is_some_and(|value| matches!(value.as_str(), "auto" | "scroll"))
}
