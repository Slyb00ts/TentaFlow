//! What an endpoint asks of its callers, from the WS-Policy in its description.
//!
//! Only what a caller has to do is kept. An alternative with nothing unknown in
//! it wins over the others, and an optional demand is no demand.

use std::collections::HashMap;

use roxmltree::Node;

use crate::work::Work;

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
/// What the policies of one description may cost together. What is left out
/// after that stands among the unknown demands as `UNREAD`.
const MAX_WORK: usize = 200_000;
const UNREAD: &str = "Policy";
/// Unknown demands kept, and how much of the name of each.
const MAX_OTHER: usize = 20;
const MAX_OTHER_CHARS: usize = 200;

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

/// The policies of every file of a description.
pub(crate) struct Policies<'a> {
    /// By the document they stand in and their id.
    named: HashMap<(*const roxmltree::Document<'a>, &'a str), Xml<'a>>,
    work: Work,
}

impl<'a> Policies<'a> {
    pub(crate) fn new(roots: &[Xml<'a>]) -> Self {
        let mut named = HashMap::new();
        let policies = roots.iter().flat_map(|root| root.descendants());
        for policy in policies.filter(|node| is_policy(*node)) {
            for attribute in policy.attributes() {
                if attribute.name().eq_ignore_ascii_case("id") {
                    let document: *const _ = policy.document();
                    named.entry((document, attribute.value())).or_insert(policy);
                }
            }
        }
        Policies {
            named,
            work: Work::new(MAX_WORK),
        }
    }

    /// What the policies inside or named by `places` ask for together.
    pub(crate) fn needs(&self, places: impl IntoIterator<Item = Xml<'a>>) -> Needs {
        let mut needs = Reading {
            policies: self,
            needs: Needs::default(),
        };
        for place in places {
            if !needs.enter(place) {
                break;
            }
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
        let mut needs = needs.needs;
        if needs.https && !needs.signature {
            // The connection itself hides the parts the policy names.
            needs.encryption = false;
        }
        needs
    }
}

impl Needs {
    /// Whether the messages have to be signed or hidden, apart from the
    /// connection they go over.
    pub fn protection(&self) -> bool {
        self.signature || self.encryption && !self.https
    }

    fn unknown(&mut self, name: &str) {
        let name: String = name.chars().take(MAX_OTHER_CHARS).collect();
        let fits = self.other.len() < MAX_OTHER || name == UNREAD;
        if fits && !self.other.contains(&name) {
            self.other.push(name);
        }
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
}

struct Reading<'p, 'a> {
    policies: &'p Policies<'a>,
    needs: Needs,
}

impl<'a> Reading<'_, 'a> {
    /// Counts a look at everything directly inside `node`.
    fn enter(&mut self, node: Xml<'a>) -> bool {
        self.spend(1 + node.children().count())
    }

    fn spend(&mut self, units: usize) -> bool {
        let read = self.policies.work.spend(units);
        if !read {
            self.needs.unknown(UNREAD);
        }
        read
    }

    fn all(&mut self, node: Xml<'a>, references: usize) {
        if !self.enter(node) {
            return;
        }
        for child in node.children().filter(Xml::is_element) {
            self.demand(child, references);
        }
    }

    fn demand(&mut self, node: Xml<'a>, references: usize) {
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
        let needs = &mut self.needs;
        match name {
            "Addressing" | "UsingAddressing" => needs.addressing = true,
            "TransportBinding" | "HttpsToken" => needs.https = true,
            "AsymmetricBinding"
            | "SymmetricBinding"
            | "EndorsingSupportingTokens"
            | "SignedEndorsingSupportingTokens" => needs.signature = true,
            "EncryptedParts" | "EncryptedElements" | "ContentEncryptedElements" => {
                needs.encryption = true;
            }
            "IncludeTimestamp" => needs.timestamp = true,
            "UsernameToken" => {
                if !self.spend(1 + node.descendants().count()) {
                    return;
                }
                let has = |name| {
                    node.descendants()
                        .any(|node| node.tag_name().name() == name)
                };
                if has("NoPassword") {
                    // Only a name, which proves nothing by itself.
                    return self.needs.unknown("NoPassword");
                }
                self.needs.password = Some(match has("HashPassword") {
                    true => PasswordForm::Digest,
                    false => PasswordForm::Text,
                });
                return;
            }
            "AlgorithmSuite" => {
                if !self.spend(1 + node.descendants().count()) {
                    return;
                }
                let mut names = node.descendants().skip(1).filter(|node| node.is_element());
                let name = names
                    .find(|node| !is_policy(*node))
                    .map(|node| node.tag_name().name());
                self.needs.algorithms = name.map(str::to_string);
                return;
            }
            "KerberosToken"
            | "IssuedToken"
            | "SecureConversationToken"
            | "SamlToken"
            | "SpnegoContextToken"
            | "RequireClientCertificate" => return needs.unknown(name),
            // The service signs or orders the headers; nothing to do for us.
            _ if is_security(node) => {}
            _ => return needs.unknown(name),
        }
        self.all(node, references);
    }

    /// Of the alternatives the one with the fewest unknown demands; of those
    /// the first that wants no signature and no encryption, which are not
    /// written yet.
    fn one_of(&mut self, node: Xml<'a>, references: usize) {
        if !self.enter(node) {
            return;
        }
        let mut chosen: Option<Needs> = None;
        let hard = |needs: &Needs| (needs.other.len(), needs.protection());
        for alternative in node.children().filter(Xml::is_element) {
            let mut reading = Reading {
                policies: self.policies,
                needs: Needs::default(),
            };
            reading.demand(alternative, references);
            let needs = reading.needs;
            if chosen
                .as_ref()
                .is_none_or(|chosen| hard(&needs) < hard(chosen))
            {
                chosen = Some(needs);
            }
        }
        self.needs.join(chosen.unwrap_or_default());
    }

    fn refer(&mut self, node: Xml<'a>, uri: &str, references: usize) {
        if !self.spend(1 + uri.len() / 64) {
            return;
        }
        let document: *const _ = node.document();
        let policy = uri
            .strip_prefix('#')
            .and_then(|id| self.policies.named.get(&(document, id)));
        match policy {
            Some(policy) if references < MAX_REFERENCES => self.all(*policy, references + 1),
            _ => self.needs.unknown(uri),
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
