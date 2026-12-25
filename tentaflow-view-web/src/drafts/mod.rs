// =============================================================================
// File: tentaflow-view-web/src/drafts/mod.rs
// Purpose: Screens of the program before they are written: made of the real
//          controls, on made-up data. A draft that was approved moves to
//          tentaflow-console and leaves this place.
// =============================================================================

pub mod account;
pub mod addons;
pub mod analytics;
pub mod assets;
pub mod events;
pub mod settings;
pub mod structure;

use tentaflow_view::data::{Field, FieldKind, Right, Value};
use tentaflow_view::form::Form;
use tentaflow_view::Str;

const MINUTE: i64 = 60_000;
const DAY: i64 = 1440 * MINUTE;
/// How long the other end takes to answer, here.
const ANSWER_MS: u32 = 900;
/// How long a person needs on the page of Microsoft.
const SIGNS_IN_MS: u32 = 2600;

/// What is behind one sign-in: what the program calls it and what it may do
/// there when nobody chose yet.
type Reach = (&'static str, &'static str, &'static str);
const MICROSOFT: [Reach; 4] = [("calendar", "Kalendarz", "write"), ("mail", "Poczta", "read"), ("talks", "Teams", "write"), ("files", "Pliki (OneDrive, SharePoint)", "read")];
const GOOGLE: [Reach; 3] = [("calendar", "Kalendarz", "write"), ("mail", "Gmail", "read"), ("files", "Dysk", "read")];

fn reach_fields(reach: &[Reach]) -> impl Iterator<Item = Field> + '_ {
    reach.iter().map(|(id, name, _)| Field::new(id, name, FieldKind::Right(Right::Level)).required())
}

/// What a field of a form has now, when it is a text.
fn picked(form: &Form, field: &str) -> Option<Str> {
    match form.field(field).and_then(|field| form.value(field).ok()) {
        Some(Value::Text(text)) => Some(text),
        _ => None,
    }
}
