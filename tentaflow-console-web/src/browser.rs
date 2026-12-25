// =============================================================================
// File: tentaflow-console-web/src/browser.rs
// Purpose: What the program needs of the place it runs in, given by a browser:
//          its clock, its storage, its address bar, its files and its network.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_channel::mpsc;
use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use tentaflow_console::place::{Audio, Later, Line, Opened, Place, Sound, Stir};
use tentaflow_view_web::taken_file;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{AbortSignal, AddEventListenerOptions, Blob, BlobPropertyBag, CanvasRenderingContext2d, EventTarget, HtmlCanvasElement, HtmlElement, HtmlImageElement, RequestCache, RequestInit, Response, Storage, Url, Window};

use crate::audio;
use crate::socket;
use crate::sounds::Sounds;

/// A server that neither lets in nor refuses, and one that only has to say a word.
const OPEN_MS: u32 = 10_000;
const REACH_MS: u32 = 5_000;
/// How long a file stays at the address another window reads it from.
const SHOWN_MS: u32 = 60_000;
/// The one name kept here that the address bar can bring, see `Browser::new`.
const TOKEN: &str = "tentaflow_jwt";
const BROUGHT: &str = "#sso_token=";

pub struct Browser {
    window: Window,
    /// Where the program before this one is.
    before: Option<String>,
    touched: Rc<Cell<f64>>,
    stirs: Rc<RefCell<Vec<mpsc::UnboundedSender<Stir>>>>,
    sounds: Sounds,
}

impl Browser {
    /// Lives as long as the page, and so do its listeners.
    pub fn new(before: Option<String>) -> Result<Rc<Browser>, JsValue> {
        let window = web_sys::window().ok_or("a program without a page")?;
        let own = Browser { before, touched: Rc::new(Cell::new(js_sys::Date::now())), stirs: Rc::default(), sounds: Sounds::default(), window };
        own.takes_token();
        own.listens()?;
        Ok(Rc::new(own))
    }

    /// Signing in with an account of the hospital comes back with the session in
    /// the address, behind `#`, which no server and no log sees. It leaves the
    /// address before anything else, so it stays in no history either.
    fn takes_token(&self) {
        let Ok(hash) = self.window.location().hash() else { return };
        let Some(token) = hash.strip_prefix(BROUGHT) else { return };
        let token = js_sys::decode_uri_component(token).map(String::from).unwrap_or_default();
        self.write("", true);
        if !token.is_empty() {
            self.keep(TOKEN, &token);
        }
    }

    fn listens(&self) -> Result<(), JsValue> {
        let window: &EventTarget = &self.window;
        let document: EventTarget = self.window.document().ok_or("a window without a page")?.into();
        for (target, name, stir) in [
            (window, "storage", Stir::Kept),
            (window, "online", Stir::Awake),
            (&document, "visibilitychange", Stir::Awake),
            (window, "hashchange", Stir::Moved),
            (window, "pagehide", Stir::Leaves),
        ] {
            let (stirs, page) = (self.stirs.clone(), self.window.document());
            let heard = Closure::<dyn FnMut()>::new(move || {
                // It is woken when it is looked at, not when it is put away.
                if name == "visibilitychange" && page.as_ref().is_some_and(web_sys::Document::hidden) {
                    return;
                }
                stirs.borrow_mut().retain(|to| to.unbounded_send(stir).is_ok());
            });
            target.add_event_listener_with_callback(name, heard.as_ref().unchecked_ref())?;
            heard.forget();
        }
        let quiet = AddEventListenerOptions::new();
        quiet.set_capture(true);
        quiet.set_passive(true);
        for name in ["pointerdown", "pointermove", "keydown", "wheel", "touchstart"] {
            let touched = self.touched.clone();
            let heard = Closure::<dyn FnMut()>::new(move || touched.set(js_sys::Date::now()));
            window.add_event_listener_with_callback_and_add_event_listener_options(name, heard.as_ref().unchecked_ref(), &quiet)?;
            heard.forget();
        }
        Ok(())
    }

    /// Nobody can keep anything where the storage is turned off.
    fn storage(&self) -> Option<Storage> {
        self.window.local_storage().ok().flatten()
    }

    /// Writes the address of a screen; the page is not loaded again.
    fn write(&self, address: &str, instead: bool) {
        let location = self.window.location();
        let page = || format!("{}{}", location.pathname().unwrap_or_default(), location.search().unwrap_or_default());
        let address = if address.is_empty() { page() } else { format!("#/{address}") };
        if let Ok(history) = self.window.history() {
            let _ = if instead { history.replace_state_with_url(&JsValue::NULL, "", Some(&address)) } else { history.push_state_with_url(&JsValue::NULL, "", Some(&address)) };
        }
    }
}

#[wasm_bindgen]
extern "C" {
    /// Where the script of the program came from.
    #[wasm_bindgen(thread_local_v2, js_namespace = ["import", "meta"], js_name = url)]
    static SCRIPT: String;
}

/// The address of a file of the program; all of them lie beside its script.
pub fn beside(name: &str) -> Result<String, JsValue> {
    SCRIPT.with(|script| Url::new_with_base(name, script)).map(|own| own.href())
}

/// A part of the browser that may not be there: `navigator.serviceWorker`.
pub fn part(of: &JsValue, name: &str) -> Option<JsValue> {
    Reflect::get(of, &name.into()).ok().filter(|own| !own.is_undefined() && !own.is_null())
}

fn call(of: &JsValue, name: &str, with: &Array) -> Option<JsValue> {
    part(of, name)?.dyn_into::<Function>().ok()?.apply(of, with).ok()
}

async fn asked(of: &JsValue, name: &str, with: &Array) -> Option<JsValue> {
    JsFuture::from(call(of, name, with)?.dyn_into::<Promise>().ok()?).await.ok()
}

fn rests(window: &Window, ms: u32) -> Promise {
    Promise::new(&mut |done, _| {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms.min(i32::MAX as u32) as i32);
    })
}

fn blob(bytes: &[u8], kind: &str) -> Option<Blob> {
    let options = BlobPropertyBag::new();
    options.set_type(kind);
    Blob::new_with_u8_array_sequence_and_options(&Array::of1(&Uint8Array::from(bytes)), &options).ok()
}

/// Everything of the program this browser keeps for a time without a network goes
/// away first; only then the page and its files are asked of the server. Other
/// programs may live at the same address, so nothing else is touched.
async fn clears(window: &Window) {
    if let Some(workers) = part(&window.navigator(), "serviceWorker") {
        let all = asked(&workers, "getRegistrations", &Array::new()).await.and_then(|all| all.dyn_into::<Array>().ok()).unwrap_or_default();
        for own in all.iter() {
            let script = ["active", "installing", "waiting"].into_iter().find_map(|state| part(&own, state)).and_then(|worker| part(&worker, "scriptURL")).and_then(|url| url.as_string());
            if script.is_some_and(|url| url.ends_with("/sw.js")) {
                asked(&own, "unregister", &Array::new()).await;
            }
        }
    }
    if let Some(caches) = part(window, "caches") {
        let names = asked(&caches, "keys", &Array::new()).await.and_then(|all| all.dyn_into::<Array>().ok()).unwrap_or_default();
        for name in names.iter().filter(|name| name.as_string().is_some_and(|name| name.starts_with("tentaflow-"))) {
            asked(&caches, "delete", &Array::of1(&name)).await;
        }
    }
}

async fn picture(window: &Window, ticket: u32, longest: u32) -> Option<Opened> {
    let file = taken_file(ticket)?;
    let address = Url::create_object_url_with_blob(&file).ok()?;
    let image = HtmlImageElement::new().ok()?;
    let loads = Promise::new(&mut |good, bad| {
        image.set_onload(Some(&good));
        image.set_onerror(Some(&bad));
    });
    image.set_src(&address);
    let loaded = JsFuture::from(loads).await.is_ok();
    let opened = if loaded { shrunk(window, &image, longest) } else { None };
    let _ = Url::revoke_object_url(&address);
    opened
}

fn shrunk(window: &Window, image: &HtmlImageElement, longest: u32) -> Option<Opened> {
    let (width, height) = (image.natural_width(), image.natural_height());
    let scale = (f64::from(longest) / f64::from(width.max(height).max(1))).min(1.0);
    let fits = |side: u32| (f64::from(side) * scale).round().max(1.0);
    let (wide, high) = (fits(width), fits(height));
    let canvas: HtmlCanvasElement = window.document()?.create_element("canvas").ok()?.dyn_into().ok()?;
    canvas.set_width(wide as u32);
    canvas.set_height(high as u32);
    let draws: CanvasRenderingContext2d = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    // JPEG has nothing to see through and would make it black.
    draws.set_fill_style_str("#fff");
    draws.fill_rect(0.0, 0.0, wide, high);
    draws.draw_image_with_html_image_element_and_dw_and_dh(image, 0.0, 0.0, wide, high).ok()?;
    let preview = canvas.to_data_url_with_type_and_encoder_options("image/jpeg", &JsValue::from_f64(0.8)).ok()?;
    Some(Opened { width, height, preview })
}

impl Place for Browser {
    fn now(&self) -> f64 {
        js_sys::Date::now()
    }

    fn wait(&self, ms: u32) -> Later<()> {
        let rests = rests(&self.window, ms);
        Box::pin(async move { drop(JsFuture::from(rests).await) })
    }

    fn begin(&self, work: Later<()>) {
        spawn_local(work);
    }

    fn random(&self) -> u128 {
        let mut bytes = [0; 16];
        if self.window.crypto().and_then(|own| own.get_random_values_with_u8_array(&mut bytes)).is_err() {
            bytes.fill_with(|| (js_sys::Math::random() * 256.0) as u8);
        }
        u128::from_le_bytes(bytes)
    }

    fn kept(&self, name: &str) -> Option<String> {
        self.storage()?.get_item(name).ok().flatten()
    }

    fn keep(&self, name: &str, says: &str) -> bool {
        self.storage().is_some_and(|own| own.set_item(name, says).is_ok())
    }

    fn forget(&self, name: &str) {
        if let Some(own) = self.storage() {
            let _ = own.remove_item(name);
        }
    }

    fn open(&self, token: Option<&str>) -> Later<Option<Line>> {
        let location = self.window.location();
        let way = if location.protocol().is_ok_and(|own| own == "https:") { "wss" } else { "ws" };
        let address = format!("{way}://{}/ws/api", location.host().unwrap_or_default());
        let (opens, late) = (Box::pin(socket::open(address, token.map(str::to_owned))), self.wait(OPEN_MS));
        Box::pin(first(opens, late))
    }

    fn reaches(&self) -> Later<bool> {
        let options = RequestInit::new();
        options.set_method("HEAD");
        options.set_cache(RequestCache::NoStore);
        options.set_signal(Some(&AbortSignal::timeout_with_u32(REACH_MS)));
        let answer = self.window.fetch_with_str_and_init("/", &options);
        Box::pin(async move { JsFuture::from(answer).await.is_ok() })
    }

    fn online(&self) -> bool {
        self.window.navigator().on_line()
    }

    fn host(&self) -> String {
        self.window.location().host().unwrap_or_default()
    }

    fn language(&self) -> String {
        self.window.navigator().language().unwrap_or_default()
    }

    fn touched(&self) -> f64 {
        self.touched.get()
    }

    fn address(&self) -> String {
        let hash = self.window.location().hash().unwrap_or_default();
        hash.trim_start_matches('#').trim_start_matches('/').to_owned()
    }

    fn go(&self, address: &str) {
        // The first screen takes the place of an address that said nothing: going
        // back from it leaves the program instead of coming to it again.
        self.write(address, address.is_empty() || self.address().is_empty());
    }

    fn go_out(&self, address: &str) -> bool {
        self.before.as_ref().is_some_and(|before| self.window.location().assign(&format!("{before}#/{address}")).is_ok())
    }

    fn reload(&self) {
        let window = self.window.clone();
        spawn_local(async move {
            clears(&window).await;
            let _ = window.location().reload();
        });
    }

    fn stirs(&self) -> mpsc::UnboundedReceiver<Stir> {
        let (to, from) = mpsc::unbounded();
        self.stirs.borrow_mut().push(to);
        from
    }

    fn read(&self, ticket: u32, from: f64, to: f64) -> Later<Option<Vec<u8>>> {
        let part = taken_file(ticket).and_then(|file| file.slice_with_f64_and_f64(from, to).ok());
        Box::pin(async move {
            let bytes = JsFuture::from(part?.array_buffer()).await.ok()?;
            Some(Uint8Array::new(&bytes).to_vec())
        })
    }

    fn picture(&self, ticket: u32, longest: u32) -> Later<Option<Opened>> {
        let window = self.window.clone();
        Box::pin(async move { picture(&window, ticket, longest).await })
    }

    fn give(&self, name: &str, kind: &str, bytes: Vec<u8>) {
        let link = self.window.document().and_then(|own| own.create_element("a").ok()).and_then(|own| own.dyn_into::<HtmlElement>().ok());
        let address = blob(&bytes, kind).and_then(|own| Url::create_object_url_with_blob(&own).ok());
        if let (Some(link), Some(address)) = (link, address) {
            let _ = link.set_attribute("href", &address);
            let _ = link.set_attribute("download", name);
            link.click();
            let _ = Url::revoke_object_url(&address);
        }
    }

    fn window(&self) -> Box<dyn FnOnce(Option<Vec<u8>>)> {
        let window = self.window.clone();
        // A browser that opens no windows shows it in this one.
        let other = window.open_with_url_and_target("", "_blank").ok().flatten();
        Box::new(move |bytes| {
            let Some(address) = bytes.and_then(|bytes| blob(&bytes, "application/pdf")).and_then(|own| Url::create_object_url_with_blob(&own).ok()) else {
                let _ = other.map(|other| other.close());
                return;
            };
            let _ = other.as_ref().unwrap_or(&window).location().assign(&address);
            spawn_local(async move {
                let _ = JsFuture::from(rests(&window, SHOWN_MS)).await;
                let _ = Url::revoke_object_url(&address);
            });
        })
    }

    fn sounds(&self, sound: Sound) {
        self.sounds.play(sound, self.storage());
    }

    fn audio(&self) -> Rc<dyn Audio> {
        Rc::new(audio::Sounds::new(self.window.clone()))
    }

    fn part(&self, name: &str) -> Later<Option<Vec<u8>>> {
        let answer = beside(name).map(|address| self.window.fetch_with_str(&address));
        Box::pin(async move {
            let answer: Response = JsFuture::from(answer.ok()?).await.ok()?.unchecked_into();
            let bytes = JsFuture::from(answer.ok().then(|| answer.array_buffer().ok())??).await.ok()?;
            Some(Uint8Array::new(&bytes).to_vec())
        })
    }
}

/// What `opens` gives, or nothing when it takes too long.
async fn first<T>(mut opens: Later<Option<T>>, mut late: Later<()>) -> Option<T> {
    use std::task::Poll;
    std::future::poll_fn(move |cx| match opens.as_mut().poll(cx) {
        Poll::Ready(own) => Poll::Ready(own),
        Poll::Pending => late.as_mut().poll(cx).map(|()| None),
    })
    .await
}
