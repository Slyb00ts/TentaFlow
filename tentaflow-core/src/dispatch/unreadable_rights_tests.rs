// =============================================================================
// File: dispatch/unreadable_rights_tests.rs - every operation of a signed-in
//       person, asked while the tables with the rights cannot be read
//
// The list of operations is the registry itself and the requests are made from
// the types of the protocol, so an operation added later is asked here too. It
// has to refuse. One that answers is named below, with why that lets nobody in.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use serde::de::{self, DeserializeSeed, IntoDeserializer, Visitor};
use serde::Deserialize;
use tentaflow_protocol::{MessageBody, SessionAuth};

use super::subscription::{self, SubscriptionEvent, SubscriptionKey};
use super::{test_handler_context, variant_name_of, AppState, HandlerContext, SessionAuthKind};
use crate::db::repository;

/// Builds a value of any type: a text is an id, a number is 1, a list is empty,
/// an optional field is left out, and an enum is the variant `chosen` says, the
/// first one past its end. `sizes` remembers how many variants there were, and
/// `words` holds the texts that may not be an id, by the order of the texts.
/// `named` holds the values that have to say first which variant they are, by
/// the order of the values of no given type.
struct Sample {
    chosen: Vec<usize>,
    sizes: Vec<usize>,
    words: BTreeMap<usize, String>,
    texts: usize,
    named: BTreeSet<usize>,
    untyped: usize,
}

impl Sample {
    fn text(&mut self) -> &str {
        self.texts += 1;
        self.words.get(&self.texts).map_or(ID, String::as_str)
    }
}

const ID: &str = "00000000-0000-4000-8000-0000000000aa";

#[derive(Debug)]
struct NoSample(String);

impl std::fmt::Display for NoSample {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoSample {}

impl de::Error for NoSample {
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

struct Fields<'a>(&'a mut Sample, usize);

impl<'de> de::SeqAccess<'de> for Fields<'_> {
    type Error = NoSample;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, NoSample> {
        if self.1 == 0 {
            return Ok(None);
        }
        self.1 -= 1;
        seed.deserialize(&mut *self.0).map(Some)
    }
}

struct Chosen<'a>(&'a mut Sample, &'static str);

impl<'de, 'a> de::EnumAccess<'de> for Chosen<'a> {
    type Error = NoSample;
    type Variant = Content<'a>;

    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, Content<'a>), NoSample> {
        let name: de::value::StrDeserializer<'_, NoSample> = self.1.into_deserializer();
        Ok((seed.deserialize(name)?, Content(self.0)))
    }
}

struct Content<'a>(&'a mut Sample);

impl<'de> de::VariantAccess<'de> for Content<'_> {
    type Error = NoSample;

    fn unit_variant(self) -> Result<(), NoSample> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, NoSample> {
        seed.deserialize(self.0)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, NoSample> {
        v.visit_seq(Fields(self.0, len))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, NoSample> {
        v.visit_seq(Fields(self.0, fields.len()))
    }
}

macro_rules! numbers {
    ($($method:ident $visit:ident $one:expr;)*) => {$(
        fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
            v.$visit($one)
        }
    )*};
}

impl<'de> de::Deserializer<'de> for &mut Sample {
    type Error = NoSample;

    numbers! {
        deserialize_i8 visit_i8 1;
        deserialize_i16 visit_i16 1;
        deserialize_i32 visit_i32 1;
        deserialize_i64 visit_i64 1;
        deserialize_u8 visit_u8 1;
        deserialize_u16 visit_u16 1;
        deserialize_u32 visit_u32 1;
        deserialize_u64 visit_u64 1;
        deserialize_f32 visit_f32 1.0;
        deserialize_f64 visit_f64 1.0;
        deserialize_bool visit_bool true;
        deserialize_char visit_char 'x';
        deserialize_bytes visit_bytes &[b'x'; 32];
        deserialize_byte_buf visit_bytes &[b'x'; 32];
    }

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_str(self.text())
    }

    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_str(self.text())
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_str(self.text())
    }

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        self.untyped += 1;
        if self.named.contains(&self.untyped) {
            return v.visit_seq(Fields(self, 1));
        }
        v.visit_unit()
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_unit()
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_none()
    }

    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, NoSample> {
        v.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, NoSample> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_seq(Fields(self, 0))
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, NoSample> {
        v.visit_seq(Fields(self, len))
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, NoSample> {
        v.visit_seq(Fields(self, len))
    }

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, NoSample> {
        v.visit_map(de::value::MapDeserializer::new(std::iter::empty::<(
            &str,
            &str,
        )>()))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, NoSample> {
        v.visit_seq(Fields(self, fields.len()))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, NoSample> {
        let depth = self.sizes.len();
        self.sizes.push(variants.len());
        let index = self.chosen.get(depth).copied().unwrap_or(0);
        v.visit_enum(Chosen(self, variants[index]))
    }
}

/// Every request of the protocol: each variant of the message, and of the
/// payload inside it. The names of those that could not be made come second.
fn requests() -> (Vec<(String, MessageBody)>, Vec<String>) {
    let make = |chosen: Vec<usize>| {
        let (mut words, mut named) = (BTreeMap::new(), BTreeSet::new());
        loop {
            let mut sample = Sample {
                chosen: chosen.clone(),
                sizes: Vec::new(),
                words: words.clone(),
                texts: 0,
                named: named.clone(),
                untyped: 0,
            };
            let made = MessageBody::deserialize(&mut sample);
            let said = made.as_ref().err().map_or("", |NoSample(said)| said);
            // A text that is one of a few words says which: "expected `a` or `b`",
            // "expected one of `a`, `b`, `c`".
            let word = said
                .split_once("expected `")
                .or_else(|| said.split_once("expected one of `"))
                .and_then(|(_, rest)| rest.split_once('`'))
                .map(|(word, _)| word.to_string());
            let another = match word {
                Some(word) => words.insert(sample.texts, word).is_none(),
                None => said.contains("internally tagged enum") && named.insert(sample.untyped),
            };
            if !another {
                return (made, sample.sizes);
            }
        }
    };
    let (mut requests, mut failed) = (Vec::new(), Vec::new());
    let outer = make(vec![0]).1[0];
    for message in 0..outer {
        let inner = make(vec![message]).1.get(1).copied().unwrap_or(1);
        for payload in 0..inner {
            match make(vec![message, payload]).0 {
                Ok(body) => {
                    let written = format!("{body:?}");
                    let end = |c: char| !c.is_alphanumeric() && c != '_';
                    let mut words = written.split(end).filter(|word| !word.is_empty());
                    let (_, second) = (words.next(), words.next().unwrap_or_default());
                    let mut name = variant_name_of(&body).to_string();
                    if inner > 1 {
                        name = format!("{name}.{second}");
                    }
                    requests.push((name, body));
                }
                Err(e) => failed.push(format!("{message}.{payload}: {e}")),
            }
        }
    }
    (requests, failed)
}

/// A node with a member of the default organization, and then without the tables
/// that say what anybody may do.
fn node_without_rights() -> HandlerContext {
    let state = AppState::for_test();
    let person = repository::create_user_account(&state.db, "ada", "hash", "Ada", "").unwrap();
    let org = crate::services::rbac::OrgContext {
        user_id: person.clone(),
        org_id: crate::services::org::DEFAULT_ORG_ID.to_string(),
        role_id: "role-org-member".to_string(),
        permissions: Default::default(),
    };
    {
        let conn = state.db.write().unwrap();
        conn.execute_batch(
            "INSERT INTO addons (addon_id, name, version) VALUES ('clip', 'Clip', '1');
             PRAGMA foreign_keys = OFF",
        )
        .unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let about_rights = [
            "user_accounts",
            "user_groups",
            "member",
            "grant",
            "permission",
            "share",
            "acl",
            "roles",
            "visibility",
        ];
        let lost: Vec<&String> = tables
            .iter()
            .filter(|table| about_rights.iter().any(|word| table.contains(word)))
            .collect();
        assert!(lost.len() > 12, "{lost:?}");
        for table in lost {
            conn.execute_batch(&format!("DROP TABLE \"{table}\""))
                .unwrap();
        }
    }
    let mut ctx = test_handler_context(Arc::clone(&state), Some("user"), Some(org));
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&person).unwrap().into_bytes(),
        role: Some("user".into()),
    };
    ctx
}

/// The operations that answer all the same, and why that lets nobody in.
const ANSWERS: &[(&str, &[&str])] = &[
    (
        "it says no in its own words",
        &[
            "AddonDocumentUploadAbortRequest.UploadAbortRequest",
            "BrowserCaptureRequest.Request",
            "ChatStreamRequest",
            "CodeStudioIndexStreamRequest.IndexStreamRequest",
            "CodeStudioSessionStreamRequest.SessionStreamRequest",
            "CodeStudioTerminalStreamRequest.TerminalStreamRequest",
            "RobotCameraShareRequest.CameraShareRequest",
            "S3ObjectOpenableRequest.ObjectOpenableRequest",
            "TentaQuantRunSubscribeRequest.RunSubscribeRequest",
            "VncTunnelCloseRequest.ReqClose",
            "VncTunnelOpenRequest.ReqOpen",
            "VncTunnelSendRequest.ReqSend",
        ],
    ),
    (
        "it is about the person who asks",
        &[
            "AgentRunEventsSubscribeRequest.RunEventsSubscribeRequest",
            "AgentRunsListRequest.RunsListRequest",
            "ChatTurnsRequest",
            "DeploymentListRequest.ReqList",
            "IamLogoutRequest.ReqLogout",
            "MyOAuthAccountsListRequest",
        ],
    ),
    (
        "it leaves out every laboratory whose rights cannot be read",
        &["TentaQuantLabListRequest.LabListRequest"],
    ),
    (
        "it lists what the person may use, and here there is nothing to list",
        &[
            "AgentsListRequest.ListRequest",
            "CatalogListRequest",
            "FlowExecutionsListRequest",
            "ImageAppsModelsRequest.ModelsRequest",
        ],
    ),
    (
        "it forgets only what the person has sent, and here nothing was",
        &["DocumentsUploadDiscardRequest.UploadDiscardRequest"],
    ),
    (
        "every member of the organization may see it",
        &[
            "RobotsListRequest.ListRequest",
            "SlaBreachListRequest.BreachListRequest",
            "SlaPolicyListRequest.PolicyListRequest",
            "SlaStatusRequest.StatusRequest",
        ],
    ),
    (
        "every signed-in person may see it",
        &[
            "AddonCatalogListRequest.ReqCatalogList",
            "DashboardMetricsRequest",
            "EnvironmentGetKindRequest.GetKindRequest",
            "FlowNodeTemplatesListRequest",
            "HubEngineListRequest",
            "MeshNodeListRequest",
            "NimCatalogListRequest",
            "RoleCatalogGetBySlugRequest.GetBySlugRequest",
            "RoleCatalogGetRequest.GetRequest",
            "RoleCatalogListLocalesRequest.ListLocalesRequest",
            "RoleCatalogListRequest.ListRequest",
        ],
    ),
];

/// Not asked: they go out to the internet before anything else.
const NOT_ASKED: &[&str] = &["HubModelSearchRequest"];

#[tokio::test(flavor = "multi_thread")]
async fn no_operation_lets_anybody_in_when_the_rights_cannot_be_read() {
    let (requests, failed) = requests();
    assert!(failed.is_empty(), "no request made: {failed:#?}");
    let ctx = node_without_rights();
    let (mut asked, mut let_in) = (BTreeSet::new(), BTreeMap::new());
    let mut not_answered = BTreeSet::new();
    let limit = Duration::from_secs(20);
    for (index, (name, body)) in requests.into_iter().enumerate() {
        let variant = variant_name_of(&body);
        if NOT_ASKED.contains(&variant) {
            continue;
        }
        let required = super::find(variant)
            .map(|handler| handler.required_auth)
            .or_else(|| subscription::find_stream_handler(variant).map(|h| h.required_auth));
        // Open to a stranger, or closed to a person already.
        if required.is_some_and(|auth| {
            auth == SessionAuthKind::Anonymous || !auth.session_satisfies(&ctx.session)
        }) {
            continue;
        }
        if let Some(handler) = super::find(variant) {
            asked.insert(name.clone());
            match tokio::time::timeout(limit, (handler.dispatch_fn)(&body, &ctx)).await {
                Ok(Err(_)) | Ok(Ok(MessageBody::Error(_))) => {}
                Ok(Ok(answer)) => {
                    let_in.insert(name, format!("{answer:?}").chars().take(160).collect());
                }
                Err(_) => {
                    not_answered.insert(name);
                }
            }
        } else if let Some(handler) = subscription::find_stream_handler(variant) {
            asked.insert(name.clone());
            let key = SubscriptionKey::new(77, index as u64);
            let (sub, mut events) = subscription::global().create(key, None);
            (handler.handler_fn)(body, ctx.clone(), sub);
            loop {
                match tokio::time::timeout(limit, events.recv()).await {
                    Ok(Some(SubscriptionEvent::Chunk(MessageBody::Error(_))))
                    | Ok(Some(SubscriptionEvent::Error(_)))
                    | Ok(None) => break,
                    Ok(Some(SubscriptionEvent::End(end))) => {
                        let end = format!("{end:?}");
                        // A refused stream ends with the reason, or at once and
                        // without a word.
                        if end != "None" && !end.contains("rror: Some(") && !end.contains("Error(")
                        {
                            let_in.insert(name, end.chars().take(160).collect::<String>());
                        }
                        break;
                    }
                    Ok(Some(SubscriptionEvent::Chunk(chunk))) => {
                        let_in.insert(name, format!("{chunk:?}").chars().take(160).collect());
                        break;
                    }
                    // It stays open and waits for something to tell.
                    Err(_) => {
                        let_in.insert(name, "a stream that stays open".to_string());
                        break;
                    }
                }
            }
            subscription::global().cancel(key);
        }
    }
    let mut known: BTreeSet<&str> = ANSWERS
        .iter()
        .flat_map(|(_, names)| *names)
        .copied()
        .collect();
    let_in.retain(|name, _: &mut String| !known.remove(name.as_str()));
    assert!(let_in.is_empty(), "let in without rights: {let_in:#?}");
    assert!(known.is_empty(), "these refuse now: {known:#?}");
    assert!(not_answered.is_empty(), "no answer: {not_answered:#?}");
    assert!(asked.len() > 500, "only {} operations asked", asked.len());
}
