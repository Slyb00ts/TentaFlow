// =============================================================================
// File: tentaflow-view-web/src/stage.rs
// Purpose: A place of its own for a control: a shadow root with the stylesheet
//          of tentaflow-view, so the page around it and the control do not
//          change each other's looks.
// =============================================================================

use js_sys::{Array, Function, Object, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::Element;

thread_local! {
    /// One sheet for every control of the page.
    static SHEET: Option<JsValue> = sheet().ok();
}

fn call(target: &JsValue, name: &str, argument: &JsValue) -> Result<JsValue, JsValue> {
    Reflect::get(target, &name.into())?.dyn_into::<Function>()?.call1(target, argument)
}

fn sheet() -> Result<JsValue, JsValue> {
    let kind = Reflect::get(&js_sys::global(), &"CSSStyleSheet".into())?.dyn_into::<Function>()?;
    let sheet = Reflect::construct(&kind, &Array::new())?;
    call(&sheet, "replaceSync", &tentaflow_view::STYLE.into())?;
    Ok(sheet)
}

/// How far the clock of the person is from that of the world at this moment.
pub(crate) fn minutes(ms: i64) -> i32 {
    -(js_sys::Date::new(&JsValue::from_f64(ms as f64)).get_timezone_offset() as i32)
}

/// The language with the clock of this browser.
pub fn locale(language: &str) -> tentaflow_view::Locale {
    tentaflow_view::Locale::new(language).clock(minutes).now(|| js_sys::Date::now() as i64)
}

/// Makes `host` a stage and returns the element a control is mounted in.
pub fn stage(host: &Element) -> Result<Element, JsValue> {
    let shadow: JsValue = match host.shadow_root() {
        Some(shadow) => shadow.into(),
        None => {
            let options = Object::new();
            Reflect::set(&options, &"mode".into(), &"open".into())?;
            call(host, "attachShadow", &options)?
        }
    };
    SHEET.with(|sheet| match sheet {
        Some(sheet) => Reflect::set(&shadow, &"adoptedStyleSheets".into(), &Array::of1(sheet)),
        None => Err(JsValue::from_str("the browser has no style sheets of its own")),
    })?;
    let document = host.owner_document().ok_or("an element without a page")?;
    let root = document.create_element("div")?;
    root.set_attribute("class", "tv-root")?;
    Reflect::set(&shadow, &"innerHTML".into(), &"".into())?;
    call(&shadow, "appendChild", &root)?;
    Ok(root)
}
