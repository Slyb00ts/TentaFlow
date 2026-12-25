// =============================================================================
// File: tentaflow-console-web/src/guest.rs
// Purpose: The door and single screens for the program written in JavaScript
//          (tentaflow-core/www/js/lib/rust-screen.js):
//              const door = openDoor(host, '/tentaflow.png', tells);
//              const room = openRoom(host, 'chat', tells);
//          `tells(name, data)` hears what tentaflow-console/src/guest.rs says
//          they tell. All of them ask the server over one line.
// =============================================================================

use std::cell::OnceCell;

use js_sys::Function;
use tentaflow_console::chat::Chat;
use tentaflow_console::guest::{Door, Room};
use tentaflow_console::{Of, Screen, Server};
use tentaflow_view_web::{locale, mount, stage, Mounted};
use wasm_bindgen::prelude::*;
use web_sys::Element;

use crate::Browser;

thread_local! {
    static SERVER: OnceCell<Server> = const { OnceCell::new() };
}

fn server() -> Result<Server, JsValue> {
    SERVER.with(|own| {
        if own.get().is_none() {
            let _ = own.set(Server::new(Browser::new(None)?));
        }
        own.get().cloned().ok_or_else(|| "no server".into())
    })
}

fn speaks(server: &Server) -> tentaflow_view::Locale {
    locale(&tentaflow_console::program::language(&**server.place()))
}

#[wasm_bindgen]
pub struct OpenDoor(Mounted<Door>);

#[wasm_bindgen]
impl OpenDoor {
    pub fn end(&self) {
        self.0.end();
    }
}

#[wasm_bindgen(js_name = openDoor)]
pub fn open_door(host: &Element, logo: &str, tells: Function) -> Result<OpenDoor, JsValue> {
    let server = server()?;
    let door = mount(Door::new(server.clone(), logo, speaks(&server)), stage(host)?);
    door.on_tell(Some(tells));
    door.change(Door::begin);
    Ok(OpenDoor(door))
}

trait Opened {
    fn seen(&self, is_seen: bool);
    fn speaks(&self, code: &str);
}

impl<S: Screen + 'static> Opened for Mounted<Room<S>>
where
    S::Msg: Clone,
{
    fn seen(&self, is_seen: bool) {
        self.change(|room, cx| room.seen(is_seen, cx));
    }

    fn speaks(&self, code: &str) {
        self.change(|room, cx| room.speaks(code, cx));
    }
}

fn room<S: Screen + 'static>(host: &Element, tells: Function, makes: fn(Of) -> S) -> Result<OpenRoom, JsValue>
where
    S::Msg: Clone,
{
    let server = server()?;
    let room = mount(Room::new(server.clone(), speaks(&server), makes), stage(host)?);
    room.on_tell(Some(tells));
    room.change(Room::begin);
    Ok(OpenRoom(Box::new(room)))
}

/// A screen that is there until the page is left.
#[wasm_bindgen]
pub struct OpenRoom(Box<dyn Opened>);

#[wasm_bindgen]
impl OpenRoom {
    /// Whether somebody looks at it now.
    pub fn seen(&self, is_seen: bool) {
        self.0.seen(is_seen);
    }

    pub fn speaks(&self, code: &str) {
        self.0.speaks(code);
    }
}

/// The screens written in Rust so far. Another one is one line here.
#[wasm_bindgen(js_name = openRoom)]
pub fn open_room(host: &Element, id: &str, tells: Function) -> Result<OpenRoom, JsValue> {
    match id {
        "chat" => room(host, tells, |of| Chat::new(of.server, &of.me, of.locale)),
        _ => Err("no such screen".into()),
    }
}
