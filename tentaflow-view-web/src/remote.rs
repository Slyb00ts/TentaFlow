// =============================================================================
// File: tentaflow-view-web/src/remote.rs
// Purpose: Rows that are on the server. Every question of the control goes out as
//          CBOR through a function of the page (the console has one connection for
//          everything), and the answer comes back to the control with its ticket.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Function, Intl, Object, Promise, Reflect, Uint8Array};
use tentaflow_rows::{pack, unpack, Ask, Seen, Told};
use tentaflow_view::data::{Answer, Can, Change, Facets, Field, Page, Query, Record, Reply, Source, Ticket};
use tentaflow_view::Str;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};

type Tell = Rc<RefCell<Option<Box<dyn Fn(Ticket, Answer)>>>>;

pub struct Remote {
    fields: Rc<[Field]>,
    can: Can,
    seen: Vec<Seen>,
    zone: Str,
    /// `(Uint8Array) => Promise<Uint8Array>`. When it fails, the text of its error
    /// is shown to the person.
    send: Function,
    tell: Tell,
}

impl Remote {
    pub fn new(fields: Vec<Field>, can: Can, send: Function) -> Rc<Remote> {
        Rc::new(Remote { seen: Seen::of(&fields), fields: fields.into(), can: Can { near: false, ..can }, zone: zone(), send, tell: Rc::default() })
    }

    /// Where the answers go; the control exists only after its source.
    pub fn tells(&self, tell: impl Fn(Ticket, Answer) + 'static) {
        *self.tell.borrow_mut() = Some(Box::new(tell));
    }

    fn ask(&self, ticket: Ticket, ask: &Ask) {
        let asked = self.send.call1(&JsValue::NULL, &Uint8Array::from(&pack(ask)[..]));
        let tell = self.tell.clone();
        spawn_local(async move {
            let came = match asked {
                Ok(promise) => JsFuture::from(Promise::resolve(&promise)).await,
                Err(error) => Err(error),
            };
            let answer = match came {
                Ok(bytes) => unpack::<Told>(&Uint8Array::new(&bytes).to_vec()).map_or_else(|| Answer::Refused("".into()), Told::answer),
                Err(error) => Answer::Refused(error.dyn_ref::<js_sys::Error>().map(|error| String::from(error.message())).unwrap_or_default().into()),
            };
            if let Some(tell) = &*tell.borrow() {
                tell(ticket, answer);
            }
        });
    }
}

impl Source for Remote {
    fn fields(&self) -> Rc<[Field]> {
        self.fields.clone()
    }

    fn can(&self) -> Can {
        self.can
    }

    fn load(&self, query: &Query, ticket: Ticket) -> Reply<Page> {
        self.ask(ticket, &Ask::Load { query: query.clone(), seen: self.seen.clone() });
        Reply::Later
    }

    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>> {
        self.ask(ticket, &Ask::Facets { field: field.into(), query: query.clone(), seen: self.seen.clone(), zone: self.zone.clone() });
        Reply::Later
    }

    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        self.ask(ticket, &Ask::Apply(change.clone()));
        Reply::Later
    }
}

/// The time zone of the person, `Europe/Warsaw`.
fn zone() -> Str {
    let options = Intl::DateTimeFormat::new(&js_sys::Array::new(), &Object::new()).resolved_options();
    Reflect::get(&options, &"timeZone".into()).ok().and_then(|zone| zone.as_string()).unwrap_or_else(|| "UTC".into()).into()
}
