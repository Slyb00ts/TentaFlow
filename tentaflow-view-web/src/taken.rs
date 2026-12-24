// =============================================================================
// File: tentaflow-view-web/src/taken.rs
// Purpose: Files a person gave to a control. The control knows a ticket, a name
//          and a size; the file itself stays here until the control forgets it.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use js_sys::{Array, Function, Reflect};
use tentaflow_view::data::Taken;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{DataTransfer, File};

struct Kept {
    file: File,
    /// The address its picture is shown from.
    address: Option<String>,
}

thread_local! {
    static KEPT: RefCell<HashMap<u32, Kept>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// The file with this ticket, for whoever sends it.
#[wasm_bindgen(js_name = takenFile)]
pub fn taken_file(ticket: u32) -> Option<File> {
    KEPT.with(|kept| kept.borrow().get(&ticket).map(|own| own.file.clone()))
}

pub fn forget(ticket: u32) {
    let address = KEPT.with(|kept| kept.borrow_mut().remove(&ticket)).and_then(|own| own.address);
    if let Some(address) = address {
        let _ = web_sys::Url::revoke_object_url(&address);
    }
}

fn keep(file: File, path: &str) -> Taken {
    let ticket = NEXT.with(|next| next.replace(next.get() + 1));
    let kind = file.type_();
    // A drawing may hold a script; it is not shown from an address of the page.
    let address = (kind.starts_with("image/") && kind != "image/svg+xml").then(|| web_sys::Url::create_object_url_with_blob(&file).ok()).flatten();
    let taken = Taken { ticket, name: file.name().into(), path: path.into(), size: file.size(), kind: kind.into(), picture: address.as_deref().map(Into::into), is_folder: false };
    KEPT.with(|kept| kept.borrow_mut().insert(ticket, Kept { file, address }));
    taken
}

/// What a system leaves in every folder.
fn is_litter(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
}

/// What was chosen in the window of the system.
pub fn chosen(list: &Array) -> Vec<Taken> {
    let mut all: Vec<Taken> = list
        .iter()
        .filter_map(|file| file.dyn_into::<File>().ok())
        .filter(|file| !is_litter(&file.name()))
        .map(|file| {
            let path = Reflect::get(&file, &"webkitRelativePath".into()).ok().and_then(|path| path.as_string()).unwrap_or_default();
            keep(file, &path)
        })
        .collect();
    all.sort_by(|a, b| a.path.cmp(&b.path));
    all
}

/// Whether what is held over the page has files in it.
pub fn has_files(transfer: &DataTransfer) -> bool {
    transfer.types().iter().any(|kind| kind.as_string().as_deref() == Some("Files"))
}

fn method(target: &JsValue, name: &str, arguments: &Array) -> Option<JsValue> {
    Reflect::get(target, &name.into()).ok()?.dyn_into::<Function>().ok()?.apply(target, arguments).ok()
}

fn is_folder(entry: &JsValue) -> bool {
    Reflect::get(entry, &"isDirectory".into()).ok().and_then(|yes| yes.as_bool()).unwrap_or(false)
}

fn word(entry: &JsValue, name: &str) -> String {
    Reflect::get(entry, &name.into()).ok().and_then(|word| word.as_string()).unwrap_or_default()
}

/// What was dropped. Folders are gone through only when they are wanted; the
/// browser lists them later, so the answer comes in `then`.
pub fn dropped(transfer: &DataTransfer, folders: bool, then: impl FnOnce(Vec<Taken>) + 'static) {
    let files: Vec<File> = transfer.files().map(|list| (0..list.length()).filter_map(|at| list.get(at)).collect()).unwrap_or_default();
    let items = transfer.items();
    // The entries are gone when this event is over, so they are taken first.
    let entries: Vec<JsValue> = (0..items.length()).filter_map(|at| items.get(at)).filter_map(|item| method(&item, "webkitGetAsEntry", &Array::new())).filter(|entry| entry.is_object()).collect();
    if !entries.iter().any(is_folder) {
        then(files.into_iter().map(|file| keep(file, "")).collect());
        return;
    }
    if !folders {
        let folders = entries.iter().filter(|entry| is_folder(entry)).map(|entry| Taken { ticket: u32::MAX, name: word(entry, "name").into(), path: "".into(), size: 0.0, kind: "".into(), picture: None, is_folder: true });
        // A folder is in the list of files too, as a file nobody can read.
        let names: Vec<String> = entries.iter().filter(|entry| is_folder(entry)).map(|entry| word(entry, "name")).collect();
        let files = files.into_iter().filter(|file| !names.contains(&file.name())).map(|file| keep(file, ""));
        then(folders.chain(files).collect());
        return;
    }
    let walk = Rc::new(Walk { left: Cell::new(1), found: RefCell::default(), then: RefCell::new(Some(Box::new(then))) });
    for entry in entries {
        walk.enter(entry);
    }
    walk.done();
}

type Then = Box<dyn FnOnce(Vec<Taken>)>;

/// Goes through folders; everything in it answers later.
struct Walk {
    left: Cell<usize>,
    found: RefCell<Vec<(String, File)>>,
    then: RefCell<Option<Then>>,
}

impl Walk {
    fn enter(self: &Rc<Self>, entry: JsValue) {
        self.left.set(self.left.get() + 1);
        if is_folder(&entry) {
            match method(&entry, "createReader", &Array::new()) {
                Some(reader) => self.read(reader),
                None => self.done(),
            }
            return;
        }
        let path = word(&entry, "fullPath").trim_start_matches('/').to_owned();
        let walk = self.clone();
        let good = Closure::once_into_js(move |file: File| {
            if !is_litter(&file.name()) {
                walk.found.borrow_mut().push((path, file));
            }
            walk.done();
        });
        if method(&entry, "file", &Array::of2(&good, &self.missed())).is_none() {
            self.done();
        }
    }

    /// A folder comes in pieces, until an empty one.
    fn read(self: &Rc<Self>, reader: JsValue) {
        let (walk, own) = (self.clone(), reader.clone());
        let good = Closure::once_into_js(move |entries: Array| {
            if entries.length() == 0 {
                walk.done();
                return;
            }
            for entry in entries.iter() {
                walk.enter(entry);
            }
            walk.read(own);
        });
        if method(&reader, "readEntries", &Array::of2(&good, &self.missed())).is_none() {
            self.done();
        }
    }

    /// What cannot be read is left out, the rest is not kept waiting.
    fn missed(self: &Rc<Self>) -> JsValue {
        let walk = self.clone();
        Closure::once_into_js(move |_: JsValue| walk.done())
    }

    fn done(&self) {
        self.left.set(self.left.get() - 1);
        if self.left.get() > 0 {
            return;
        }
        let mut found = self.found.take();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(then) = self.then.take() {
            then(found.into_iter().map(|(path, file)| keep(file, &path)).collect());
        }
    }
}
