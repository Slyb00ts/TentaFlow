// =============================================================================
// File: tentaflow-console-web/src/socket.rs
// Purpose: A line to the server: the same `/ws/api` the program always used, with
//          the token of the session as a name of the protocol, because a browser
//          lets nobody write headers of a socket.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use futures_channel::{mpsc, oneshot};
use js_sys::{Array, ArrayBuffer, Uint8Array};
use tentaflow_console::place::{Heard, Line};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

/// Closed when nobody holds it any more.
struct Socket {
    own: WebSocket,
    _open: Closure<dyn FnMut()>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut(CloseEvent)>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.own.set_onopen(None);
        self.own.set_onmessage(None);
        self.own.set_onclose(None);
        let _ = self.own.close();
    }
}

/// A line that opens; `None` in the end when it does not. Whoever waits for it
/// also says how long: dropped, it is given up.
pub async fn open(address: String, token: Option<String>) -> Option<Line> {
    let names = Array::new();
    if let Some(token) = &token {
        names.push(&JsValue::from_str(&format!("bearer.{token}")));
    }
    let own = WebSocket::new_with_str_sequence(&address, &names).ok()?;
    own.set_binary_type(BinaryType::Arraybuffer);
    let (to, hears) = mpsc::unbounded();
    let (opened, opens) = oneshot::channel::<bool>();
    // Told once: it opened, or it was closed before it did.
    let opened = Rc::new(RefCell::new(Some(opened)));

    let first = opened.clone();
    let open = Closure::<dyn FnMut()>::new(move || {
        if let Some(first) = first.borrow_mut().take() {
            let _ = first.send(true);
        }
    });
    let frames = to.clone();
    let message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        if let Ok(frame) = event.data().dyn_into::<ArrayBuffer>() {
            let _ = frames.unbounded_send(Heard::Frame(Uint8Array::new(&frame).to_vec()));
        }
    });
    let close = Closure::<dyn FnMut(CloseEvent)>::new(move |event: CloseEvent| {
        if let Some(opened) = opened.borrow_mut().take() {
            let _ = opened.send(false);
        }
        let _ = to.unbounded_send(Heard::Over(event.code(), event.reason()));
    });
    own.set_onopen(Some(open.as_ref().unchecked_ref()));
    own.set_onmessage(Some(message.as_ref().unchecked_ref()));
    own.set_onclose(Some(close.as_ref().unchecked_ref()));
    let socket = Socket { own, _open: open, _message: message, _close: close };
    if !opens.await.unwrap_or(false) {
        return None;
    }
    // A frame for a line that is closed is lost, and the end of the line says so.
    Some(Line { send: Box::new(move |frame| drop(socket.own.send_with_u8_array(&frame))), hears })
}
