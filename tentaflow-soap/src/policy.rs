//! What an endpoint asks of its callers, from the WS-Policy in its description.
//!
//! Only what a caller has to do is kept. An alternative with nothing unknown in
//! it wins over the others, and an optional demand is no demand.

use roxmltree::Node;

type Xml<'a> = Node<'a, 'a>;

const POLICY: &[&str] = &[
    "http://schemas.xmlsoap.org/ws/2004/09/policy",
    "http://www.w3.org/ns/ws-policy",
];
const SECURITY_POLICY: &[&str] = &[
    "http://schemas.xmlsoap.org/ws/2005/07/securitypolicy",
    "http://docs.oasis-open.org/ws-sx/ws-securitypolicy/200702",
];
/// A reference may lead to a policy with a reference.
const MAX_REFERENCES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordForm {
    Text,
    Digest,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    pub addressing: bool,
    pub https: bool,
    pub password: Option<PasswordForm>,
    pub timestamp: bool,
    pub signature: bool,
    pub encryption: bool,
    /// Name of the set of algorithms, such as `Basic256Sha256`.
    pub algorithms: Option<String>,
    /// Names of the demands this crate does not know how to meet.
    pub other: Vec<String>,
}

impl Needs {
    /// What the policies inside or named by `places` ask for together.
    pub(crate) fn of<'a>(places: impl IntoIterator<Item = Xml<'a>>) -> Needs {
        let mut needs = Needs::default();
        for place in places {
            for child in place.children().filter(|child| is_policy(*child)) {
                needs.demand(child, 0);
            }
            let named = place.attributes().filter(|attribute| {
                attribute.name() == "PolicyURIs"
                    && attribute.namespace().is_some_and(|ns| POLICY.contains(&ns))
            });
            for uri in named.flat_map(|attribute| attribute.value().split_whitespace()) {
                needs.refer(place, uri, 0);
            }
        }
        if needs.https && !needs.signature {
            // The connection itself hides the parts the policy names.
            needs.encryption = false;
        }
        needs
    }

    fn all(&mut self, node: Xml<'_>, references: usize) {
        for child in node.children().filter(Xml::is_element) {
            self.demand(child, references);
        }
    }

    fn demand(&mut self, node: Xml<'_>, references: usize) {
        let optional = |ns: &&str| matches!(node.attribute((*ns, "Optional")), Some("true" | "1"));
        if POLICY.iter().any(|ns| optional(&ns)) {
            return;
        }
        let name = node.tag_name().name();
        if is_policy(node) {
            match name {
                "ExactlyOne" => self.one_of(node, references),
                "PolicyReference" => {
                    self.refer(node, node.attribute("URI").unwrap_or_default(), references)
                }
                _ => self.all(node, references),
            }
            return;
        }
        match name {
            "Addressing" | "UsingAddressing" => self.addressing = true,
            "TransportBinding" | "HttpsToken" => self.https = true,
            "AsymmetricBinding"
            | "SymmetricBinding"
            | "EndorsingSupportingTokens"
            | "SignedEndorsingSupportingTokens" => self.signature = true,
            "EncryptedParts" | "EncryptedElements" | "ContentEncryptedElements" => {
                self.encryption = true;
            }
            "IncludeTimestamp" => self.timestamp = true,
            "UsernameToken" => {
                let has = |name| {
                    node.descendants()
                        .any(|node| node.tag_name().name() == name)
                };
                self.password = Some(if has("HashPassword") {
                    PasswordForm::Digest
                } else {
                    PasswordForm::Text
                });
                return;
            }
            "AlgorithmSuite" => {
                let mut names = node.descendants().skip(1).filter(|node| node.is_element());
                let name = names
                    .find(|node| !is_policy(*node))
                    .map(|node| node.tag_name().name());
                self.algorithms = name.map(str::to_string);
                return;
            }
            "KerberosToken"
            | "IssuedToken"
            | "SecureConversationToken"
            | "SamlToken"
            | "SpnegoContextToken"
            | "RequireClientCertificate" => return self.unknown(name),
            // The service signs or orders the headers; nothing to do for us.
            _ if is_security(node) => {}
            _ => return self.unknown(name),
        }
        self.all(node, references);
    }

    fn unknown(&mut self, name: &str) {
        if !self.other.iter().any(|other| other == name) {
            self.other.push(name.to_string());
        }
    }

    fn one_of(&mut self, node: Xml<'_>, references: usize) {
        let mut chosen: Option<Needs> = None;
        for alternative in node.children().filter(Xml::is_element) {
            let mut needs = Needs::default();
            needs.demand(alternative, references);
            let better = chosen
                .as_ref()
                .is_none_or(|chosen| needs.other.len() < chosen.other.len());
            if better {
                chosen = Some(needs);
            }
        }
        self.join(chosen.unwrap_or_default());
    }

    fn join(&mut self, more: Needs) {
        self.addressing |= more.addressing;
        self.https |= more.https;
        self.password = self.password.or(more.password);
        self.timestamp |= more.timestamp;
        self.signature |= more.signature;
        self.encryption |= more.encryption;
        self.algorithms = self.algorithms.take().or(more.algorithms);
        more.other.iter().for_each(|name| self.unknown(name));
    }

    fn refer(&mut self, node: Xml<'_>, uri: &str, references: usize) {
        let named = uri.strip_prefix('#').and_then(|id| {
            let has_id = |node: &Xml<'_>| {
                let mut ids = node
                    .attributes()
                    .filter(|other| other.name().eq_ignore_ascii_case("id"));
                is_policy(*node) && ids.any(|other| other.value() == id)
            };
            node.document().descendants().find(has_id)
        });
        match named {
            Some(policy) if references < MAX_REFERENCES => self.all(policy, references + 1),
            _ => self.unknown(uri),
        }
    }
}

fn is_policy(node: Xml<'_>) -> bool {
    node.tag_name()
        .namespace()
        .is_some_and(|ns| POLICY.contains(&ns))
}

fn is_security(node: Xml<'_>) -> bool {
    node.tag_name()
        .namespace()
        .is_some_and(|ns| SECURITY_POLICY.contains(&ns))
}
