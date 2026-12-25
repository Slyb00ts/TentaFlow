// =============================================================================
// File: tentaflow-view/src/data/mod.rs
// Purpose: The one contract between a control and its data. A grid, a list, a
//          select, a tree and a chart all take the same `Source`, so the owner
//          writes it once: which fields there are, how to read a part of the
//          rows, how to change them, and how to say that they changed.
// =============================================================================

mod feed;
pub mod json;
mod memory;
pub mod spread;
mod value;

use std::rc::Rc;

pub use feed::{Done, Feed, Line, Lines};
pub use memory::Memory;
pub use value::{Choice, Field, FieldKind, Id, Record, Right, Taken, Tone, Unwanted, Value, Wants};

use crate::node::Str;

#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Sort {
    pub field: Str,
    pub down: bool,
}

#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Contains(Str),
    Lacks(Str),
    Starts(Str),
    Ends(Str),
    /// The whole text or the exact number.
    Same(Value),
    Not(Value),
    /// Numbers and times; both ends belong to the range.
    Between { from: Option<f64>, to: Option<f64> },
    Above(f64),
    Below(f64),
    /// Texts picked from the list; an empty text stands for a missing value.
    OneOf(Rc<[Str]>),
    NoneOf(Rc<[Str]>),
    /// Numbers and days picked from the list, as ranges; `missing` picks the
    /// rows without a value too.
    Within { ranges: Rc<[(f64, f64)]>, missing: bool },
    Without { ranges: Rc<[(f64, f64)]>, missing: bool },
    Is(bool),
    Missing,
    Present,
}

#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub field: Str,
    pub test: Test,
}

/// What is asked for. The answer is the part `start..start + count` of the
/// children of `parent` (of the top rows without one) after filtering and
/// sorting.
#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub parent: Option<Id>,
    pub start: usize,
    pub count: usize,
    pub sort: Rc<[Sort]>,
    pub filters: Rc<[Filter]>,
    pub search: Str,
    /// Fields of numbers whose sums over everything that matches are wanted too.
    pub sums: Rc<[Str]>,
}

#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// How many rows the whole question matches, not only this part of it.
    pub total: usize,
    pub rows: Vec<Rc<Record>>,
    /// As many as were asked for, or none when the source does not count.
    pub sums: Vec<f64>,
}

/// What the values of one field look like, for its filter and for the small
/// picture in the head of a column.
#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum Facets {
    Choices {
        counts: Vec<(Str, usize)>,
        missing: usize,
        /// There are values the list does not have, so nobody can choose from it.
        more: bool,
    },
    Spread {
        from: f64,
        to: f64,
        /// Rows by their value: the first bucket begins at `from`, each is `step` wide.
        step: f64,
        buckets: Vec<usize>,
        missing: usize,
        /// The different values, or the days of a time, each with its rows. Empty
        /// when there are too many to choose from.
        values: Vec<(f64, f64, usize)>,
    },
}

#[cfg_attr(feature = "wire", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Add { parent: Option<Id>, values: Vec<(Str, Value)> },
    Set { id: Id, field: Str, value: Value },
    /// Fields that belong together, such as a beginning and an end: all or none.
    Edit { id: Id, values: Vec<(Str, Value)> },
    /// A `Set` of a row a person put into a place: before another one, or after
    /// all that have the value now. A source that keeps no order takes the value.
    Put { id: Id, field: Str, value: Value, before: Option<Id> },
    Remove { ids: Vec<Id> },
    /// Takes back a `Remove`; what is there again comes back with the answer.
    Restore { ids: Vec<Id> },
}

/// Joins a late answer with its question.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticket(pub u64);

/// An answer that is there at once, or one that will come as `Answer`.
pub enum Reply<T> {
    Now(T),
    Later,
}

#[derive(Clone, Debug)]
pub enum Answer {
    Page(Page),
    /// `None`: this field is not counted.
    Facets(Option<Facets>),
    /// The change is saved. The rows as they are now, when the source knows them.
    Saved(Vec<Rc<Record>>),
    /// The change was refused, or the rows cannot be read; the sentence is shown to
    /// the person as it is.
    Refused(Str),
    /// The rows changed for a reason of their own; what is on the screen is read again.
    Changed,
}

/// What a source can do besides reading, so a control offers nothing that would
/// be refused anyway.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can {
    pub add: bool,
    pub set: bool,
    pub remove: bool,
    /// Rows have rows under them.
    pub tree: bool,
    /// All rows are at hand, so reading every one of them at once is no harm.
    pub near: bool,
}

pub trait Source {
    fn fields(&self) -> Rc<[Field]>;
    fn can(&self) -> Can;
    fn load(&self, query: &Query, ticket: Ticket) -> Reply<Page>;
    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>>;
    /// `Now(Err(sentence))` is a refusal.
    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>>;
}
