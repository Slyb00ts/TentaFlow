// =============================================================================
// File: tentaflow-console-web/src/guest.rs
// Purpose: The door and single screens for the program written in JavaScript
//          (tentaflow-core/www/js/lib/rust-screen.js):
//              const door = openDoor(host, tells);
//              const room = openRoom(host, 'chat', tells);
//              const menu = openMenu(host, tells);
//          `tells(name, data)` hears what tentaflow-console/src/guest.rs says
//          they tell. All of them ask the server over one line.
// =============================================================================

use std::cell::OnceCell;

use js_sys::{Array, Function};
use tentaflow_console::around::Around;
use tentaflow_console::chat::Chat;
use tentaflow_console::guest::{Door, Room};
use tentaflow_console::home::Home;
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

const LOGO: &str = "/tentaflow.png";

#[wasm_bindgen]
pub struct OpenDoor(Mounted<Door>);

#[wasm_bindgen]
impl OpenDoor {
    pub fn end(&self) {
        self.0.end();
    }
}

#[wasm_bindgen(js_name = openDoor)]
pub fn open_door(host: &Element, tells: Function) -> Result<OpenDoor, JsValue> {
    let server = server()?;
    let door = mount(Door::new(server.clone(), LOGO, speaks(&server)), stage(host)?);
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

fn room<S: Screen + 'static>(host: &Element, tells: Function, makes: fn(Of) -> S) -> Result<Mounted<Room<S>>, JsValue>
where
    S::Msg: Clone,
{
    let server = server()?;
    let room = mount(Room::new(server.clone(), speaks(&server), makes), stage(host)?);
    room.on_tell(Some(tells));
    room.change(Room::begin);
    Ok(room)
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
    Ok(OpenRoom(match id {
        "apps-home" => Box::new(room(host, tells, |of| Home::new(of, LOGO))?),
        "chat" => Box::new(room(host, tells, |of| Chat::new(of.server, &of.me, of.locale))?),
        _ => return Err("no such screen".into()),
    }))
}

/// The menu and all else that is around every screen. The page of the program in
/// JavaScript stands in it, a child of `host` with `slot="screen"`.
#[wasm_bindgen]
pub struct OpenMenu(Mounted<Room<Around>>);

#[wasm_bindgen]
impl OpenMenu {
    /// Where the person is now: `s3?instance=1`.
    pub fn at(&self, address: &str) {
        self.0.change(|room, cx| room.does(cx, |around, _| around.at(address)));
    }

    /// Only its pictures are shown, or all of it.
    pub fn small(&self, on: bool) {
        self.0.change(|room, cx| room.does(cx, |around, _| around.frame.shrinks(on)));
    }

    /// What only the server knows may be something else now.
    pub fn asks(&self) {
        self.0.change(|room, cx| room.does(cx, Around::asks));
    }

    pub fn speaks(&self, code: &str) {
        self.0.change(|room, cx| room.speaks(code, cx));
    }

    /// Every place that can be opened now: its address, its name, the name of the
    /// part it is in, and its picture.
    pub fn places(&self) -> Array {
        let found = self.0.with(|room| room.screen().map(Around::found)).unwrap_or_default();
        found.iter().map(|own| Array::of4(&JsValue::from_str(&own.address), &JsValue::from_str(&own.name), &JsValue::from_str(&own.part), &own.icon.into())).collect()
    }
}

#[wasm_bindgen(js_name = openMenu)]
pub fn open_menu(host: &Element, tells: Function) -> Result<OpenMenu, JsValue> {
    let menu = room(host, tells, |of| {
        let mut around = Around::new(of.server, LOGO, of.me, of.locale);
        around.at(&of.address);
        around
    })?;
    menu.slots();
    Ok(OpenMenu(menu))
}
