//! WS-Addressing 1.0: who a message goes to, what it asks for and which answer
//! belongs to which question.

use roxmltree::Node;

use crate::value::text;
use crate::xml::Element;

pub const NS: &str = "http://www.w3.org/2005/08/addressing";
/// The answer comes back on the same connection.
pub const ANONYMOUS: &str = "http://www.w3.org/2005/08/addressing/anonymous";

/// A new number for a message.
pub fn message_id() -> String {
    format!("urn:uuid:{}", uuid::Uuid::new_v4())
}

/// The headers of a request. `reply_to` is an address for an answer that comes
/// later; without it the answer is expected on the same connection.
pub(crate) fn headers(
    to: &str,
    action: &str,
    message_id: &str,
    reply_to: Option<&str>,
) -> Vec<Element> {
    let header = |name: &str, value: &str| Element::of(NS, name).text(value);
    vec![
        header("Action", action),
        header("MessageID", message_id),
        Element::of(NS, "ReplyTo").with(header("Address", reply_to.unwrap_or(ANONYMOUS))),
        header("To", to),
    ]
}

/// The number of the question an answer belongs to. A header with another kind
/// of relation says something else.
pub(crate) fn relates_to(header: Node<'_, '_>) -> Option<String> {
    let reply = |node: &Node<'_, '_>| {
        let relation = node.attribute("RelationshipType").unwrap_or("");
        relation.is_empty() || relation == "http://www.w3.org/2005/08/addressing/reply"
    };
    let mut found = header
        .children()
        .filter(|node| node.has_tag_name((NS, "RelatesTo")));
    found.find(reply).map(|node| text(node).trim().to_string())
}
