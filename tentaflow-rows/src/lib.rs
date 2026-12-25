// =============================================================================
// File: tentaflow-rows/src/lib.rs
// Purpose: A control asks its source the same questions whether the rows are in
//          the browser or on a server. Here are those questions and answers
//          written in CBOR, and, for the server, the answers read from SQLite.
// =============================================================================

#[cfg(feature = "sqlite")]
mod sqlite;

use std::rc::Rc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tentaflow_view::data::{Answer, Change, Facets, Field, FieldKind, Page, Query, Record};
use tentaflow_view::Str;

#[cfg(feature = "sqlite")]
pub use sqlite::{prepare, Column, Table};

/// No answer has more rows than this, whatever was asked for.
pub const MOST_ROWS: usize = 1000;

/// The words a person sees in place of the values of one field. The server knows
/// no language; it searches and sorts by these.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub field: Str,
    pub words: Vec<(Str, Str)>,
}

impl Seen {
    pub fn of(fields: &[Field]) -> Vec<Seen> {
        fields
            .iter()
            .filter_map(|field| match &field.kind {
                FieldKind::Choice(choices) => Some(Seen { field: field.id.clone(), words: choices.iter().map(|choice| (choice.value.clone(), choice.label.clone())).collect() }),
                _ => None,
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Ask {
    Load { query: Query, seen: Vec<Seen> },
    /// `zone` is the time zone of the person, `Europe/Warsaw`; days are counted in it.
    Facets { field: Str, query: Query, seen: Vec<Seen>, zone: Str },
    Apply(Change),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Told {
    Page(Page),
    /// `None`: this field is not counted.
    Facets(Option<Facets>),
    Saved(Vec<Rc<Record>>),
    /// The sentence is shown to the person as it is.
    Refused(Str),
}

impl Told {
    pub fn answer(self) -> Answer {
        match self {
            Told::Page(page) => Answer::Page(page),
            Told::Facets(facets) => Answer::Facets(facets),
            Told::Saved(rows) => Answer::Saved(rows),
            Told::Refused(why) => Answer::Refused(why),
        }
    }
}

pub fn pack<T: Serialize>(own: &T) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(own, &mut bytes).expect("writing into memory does not fail");
    bytes
}

/// `None` when the bytes are something else.
pub fn unpack<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    ciborium::from_reader(bytes).ok()
}
