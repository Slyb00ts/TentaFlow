// =============================================================================
// File: tentaflow-console-web/src/lib.rs
// Purpose: The program on a page. The page only has an empty element for it:
//              import init, { openProgram } from './console.js';
//              await init();
//              openProgram(document.body, '/tentaflow.png', '/');
//          Everything the program does is in tentaflow-console; here is what only
//          a browser can give it.
// =============================================================================

mod audio;
mod browser;
mod guest;
mod socket;
mod sounds;

use tentaflow_console::chat::Chat;
use tentaflow_console::home::Home;
use tentaflow_console::{Program, Server};
use tentaflow_view_web::{locale, mount, stage, Mounted};
use wasm_bindgen::prelude::*;
use web_sys::Element;

pub use browser::Browser;

/// The screens written in Rust so far. Another one is one line here.
pub fn program(server: Server, logo: &str) -> Program {
    let locale = locale(&tentaflow_console::program::language(&**server.place()));
    let own = logo.to_owned();
    Program::new(server, logo, locale).screen("apps-home", move |of| Home::new(of, &own)).screen("chat", |of| Chat::new(of.server, &of.me, of.locale))
}

/// Puts the program into the element and lets it begin.
pub fn run(host: &Element, program: Program) -> Result<Mounted<Program>, JsValue> {
    let program = mount(program, stage(host)?);
    program.change(Program::begin);
    Ok(program)
}

/// `before` is where the program written in JavaScript is; screens that are not
/// here yet are opened there. Without it there is nothing else to open.
#[wasm_bindgen(js_name = openProgram)]
pub fn open_program(host: &Element, logo: &str, before: Option<String>) -> Result<(), JsValue> {
    let server = Server::new(Browser::new(before)?);
    run(host, program(server, logo)).map(drop)
}
