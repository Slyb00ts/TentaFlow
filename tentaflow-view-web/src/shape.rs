// =============================================================================
// File: tentaflow-view-web/src/shape.rs
// Purpose: Outlines of a drawing that are seen to change: the numbers of the old
//          one go to the numbers of the new one. The browsers can do it by
//          themselves only here and there.
// =============================================================================

use js_sys::Reflect;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::Element;

/// `--tf-calm` of the stylesheet.
const WAY_MS: f64 = 240.0;
/// Property of a path with the number of its last change; an older one stops.
const TURN: &str = "__turn";

/// The outline in two parts: what stands between the numbers, and the numbers.
fn apart(path: &str) -> (Vec<&str>, Vec<f64>) {
    let (mut words, mut numbers) = (Vec::new(), Vec::new());
    let mut rest = path;
    loop {
        let is_number = |c: char| c.is_ascii_digit() || c == '-' || c == '.';
        let begins = rest.find(is_number).unwrap_or(rest.len());
        words.push(&rest[..begins]);
        rest = &rest[begins..];
        if rest.is_empty() {
            return (words, numbers);
        }
        let ends = rest.char_indices().find(|(at, c)| !is_number(*c) || (*at > 0 && *c == '-')).map_or(rest.len(), |(at, _)| at);
        numbers.push(rest[..ends].parse().unwrap_or(0.0));
        rest = &rest[ends..];
    }
}

fn turn_of(element: &Element) -> f64 {
    Reflect::get(element, &TURN.into()).ok().and_then(|turn| turn.as_f64()).unwrap_or(0.0)
}

pub fn change(element: &Element, path: &str, seen: bool) {
    let had = element.get_attribute("d").unwrap_or_default();
    let turn = turn_of(element) + 1.0;
    let _ = Reflect::set(element, &TURN.into(), &turn.into());
    if had == path {
        return;
    }
    let (words, to) = apart(path);
    let (old, from) = apart(&had);
    if !seen || had.is_empty() || old != words || from.len() != to.len() {
        let _ = element.set_attribute("d", path);
        return;
    }
    let words = words.into_iter().map(str::to_owned).collect();
    step(Way { element: element.clone(), turn, words, from, to, end: path.to_owned(), began: None });
}

struct Way {
    element: Element,
    turn: f64,
    words: Vec<String>,
    from: Vec<f64>,
    to: Vec<f64>,
    end: String,
    began: Option<f64>,
}

fn step(mut way: Way) {
    let Some(window) = web_sys::window() else { return };
    let next = Closure::once_into_js(move |now: f64| {
        if turn_of(&way.element) != way.turn {
            return;
        }
        let share = (now - *way.began.get_or_insert(now)) / WAY_MS;
        if share >= 1.0 || !way.element.is_connected() {
            let _ = way.element.set_attribute("d", &way.end);
            return;
        }
        // Quick at first, calm at the end, like every other way of the screen.
        let share = 1.0 - (1.0 - share).powi(3);
        let mut path = String::with_capacity(way.end.len() + 16);
        for (at, word) in way.words.iter().enumerate() {
            path.push_str(word);
            if let (Some(from), Some(to)) = (way.from.get(at), way.to.get(at)) {
                path.push_str(&format!("{:.1}", from + (to - from) * share));
            }
        }
        let _ = way.element.set_attribute("d", &path);
        step(way);
    });
    let _ = window.request_animation_frame(next.unchecked_ref());
}
