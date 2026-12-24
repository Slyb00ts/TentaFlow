// =============================================================================
// File: tentaflow-view-web/src/carry.rs
// Purpose: What lies under the pointer while something is carried: which node,
//          between which of its children, and whether a list has to go on
//          because the pointer is at its edge.
// =============================================================================

use js_sys::{Function, Reflect};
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
                own.set_scroll_top(had + (speed(y, rect.top(), rect.bottom()) * ms).round() as i32);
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

fn scrolls(element: &Element, side: &str) -> bool {
    let looks = web_sys::window().and_then(|window| window.get_computed_style(element).ok().flatten());
    looks.and_then(|looks| looks.get_property_value(side).ok()).is_some_and(|value| matches!(value.as_str(), "auto" | "scroll"))
}
