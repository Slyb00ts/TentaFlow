// ===== File: fhir/mod.rs - resources of HL7 FHIR R4 (4.0.1) =====
//
// A resource is read from JSON or XML into one tree, element by element against the
// official definitions, so both forms are written back without losing anything: numbers
// keep their digits, repeated values their order, and single values their extensions.

mod check;
mod codes;
mod definitions;
mod demand;
mod draft;
#[cfg(test)]
mod examples;
mod fhirpath;
mod from_json;
mod from_xml;
mod json;
mod narrative;
mod node;
mod parts;
mod primitive;
mod problem;
mod raw;
mod references;
mod schemas;
mod values;

pub use codes::{Codes, NotADictionary};
pub use definitions::Definitions;
pub use draft::Draft;
pub use fhirpath::{Expression, Item, NoAnswer, Unread};
pub use node::Node;
pub use parts::{kinds, parts, Part};
pub use problem::{Level, Problem, Rule};
pub use schemas::{schemas, Schema};

use std::time::{Duration, Instant};

use crate::xml;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Json,
    Xml,
}

/// A document as it was read.
#[derive(Debug, Clone)]
pub struct Reading {
    pub root: Node,
    pub form: Form,
    /// What did not fit the definitions already while reading. An element that is not
    /// known at all is not in the tree, so a document with problems is not to be written
    /// anew.
    pub problems: Vec<Problem>,
    /// Comments of the XML; JSON has no place for them.
    pub comments: usize,
}

/// Reads a resource; the first sign of the document says in which form it is.
pub fn read(document: &[u8]) -> Result<Reading, Problem> {
    let text = xml::decode(document)?;
    if text.trim_start().starts_with('<') {
        let (root, problems, comments) = from_xml::read(&text)?;
        return Ok(Reading {
            root,
            form: Form::Xml,
            problems,
            comments,
        });
    }
    let (root, problems) = from_json::read(&text)?;
    Ok(Reading {
        root,
        form: Form::Json,
        problems,
        comments: 0,
    })
}

/// The checking of a document did not end in the time it was given, so nobody knows
/// whether the document is right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the checking of the resource did not end within {} s", .0.as_secs_f32())]
pub struct Unfinished(pub Duration);

impl Reading {
    /// Everything wrong with the document, and everything that could not be checked.
    pub fn check(&self, loaded: &Codes) -> Vec<Problem> {
        let mut problems = self.problems.clone();
        problems.extend(check::check(&self.root, loaded, None).unwrap_or_default());
        problems
    }

    /// The same, for a program that cannot wait long: the checking stops when the time
    /// is over.
    pub fn check_within(&self, loaded: &Codes, time: Duration) -> Result<Vec<Problem>, Unfinished> {
        let found = check::check(&self.root, loaded, Instant::now().checked_add(time));
        let mut problems = self.problems.clone();
        problems.extend(found.ok_or(Unfinished(time))?);
        Ok(problems)
    }
}

impl Node {
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        from_json::write(self, &mut out);
        out
    }

    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        from_xml::write(self, &mut out);
        out
    }
}
