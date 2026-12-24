// ===== File: fhir/references.rs - where a reference leads =====

use super::definitions::Definitions;
use super::node::Node;

/// Resources a reference can lead to without asking anybody.
pub(super) struct Reach<'a> {
    pub root: &'a Node,
    pub document: &'a Node,
}

/// `Patient/12`, also at the end of an address, without the version.
pub(super) struct Target<'t> {
    pub kind: &'t str,
    pub id: &'t str,
}

impl<'t> Target<'t> {
    pub fn of(reference: &'t str) -> Option<Self> {
        let reference = reference.split("/_history/").next()?;
        let (above, id) = reference.rsplit_once('/')?;
        let kind = above.rsplit('/').next()?;
        let is_known = Definitions::r4().resource(kind).is_some();
        (is_known && is_an_id(id)).then_some(Self { kind, id })
    }
}

fn is_an_id(id: &str) -> bool {
    let is_in = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.');
    (1..=64).contains(&id.len()) && id.bytes().all(is_in)
}

/// Whether an address says on its own where it leads, as `https:` and `urn:` do.
pub(super) fn is_absolute(address: &str) -> bool {
    let scheme = address.split(':').next().unwrap_or_default();
    scheme.len() < address.len()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Whether a reference has one of the forms a server can follow: inside the document,
/// an address, or a kind with an id, or with a question in place of the id.
pub(super) fn is_well_formed(reference: &str) -> bool {
    if reference.starts_with('#') {
        return true;
    }
    if is_absolute(reference) {
        return true;
    }
    match reference.split_once('?') {
        Some((kind, _)) => Definitions::r4().resource(kind).is_some(),
        None => Target::of(reference).is_some_and(|target| {
            let plain = reference.split("/_history/").next().unwrap_or_default();
            plain.len() == target.kind.len() + target.id.len() + 1
        }),
    }
}

impl<'a> Reach<'a> {
    pub fn find(&self, reference: &str) -> Option<&'a Node> {
        if let Some(id) = reference.strip_prefix('#') {
            if id.is_empty() {
                return Some(self.root);
            }
            return self
                .root
                .all("contained")
                .find(|inside| inside.text("id") == Some(id));
        }
        let entries = || {
            self.document
                .all("entry")
                .filter(|_| self.document.kind() == "Bundle")
        };
        let plain = reference.split("/_history/").next().unwrap_or(reference);
        let resource = |entry: &'a Node| entry.child("resource");
        if let Some(entry) = entries().find(|entry| entry.text("fullUrl") == Some(plain)) {
            return resource(entry);
        }
        let target = Target::of(reference).filter(|_| !reference.contains(':'))?;
        entries().filter_map(resource).find(|resource| {
            resource.kind() == target.kind && resource.text("id") == Some(target.id)
        })
    }
}
