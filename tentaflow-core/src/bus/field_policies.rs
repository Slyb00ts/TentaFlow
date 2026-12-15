// =============================================================================
// File: bus/field_policies.rs - TentaBus field-level access policies
// =============================================================================
// SUM/tentabus/POLITYKI-POL.md, decided with the owner via AskUserQuestion
// on 01.09.2026:
//   - write violation -> mode=reject: the WHOLE batch is rejected on any
//     disallowed or missing-required field, never stripped.
//   - read violation  -> hide: a restricted field is simply omitted from the
//     projected payload. F4 B7 (DECYZJE-2026-09-22.md, 23.09) adds two more
//     read actions for a field the rule shows: MASK (last 3 characters kept,
//     the rest `*`, a value shorter than 5 characters masked whole) and HASH
//     (`blake3::keyed_hash` under the organization's key, 256 bit hex) - JSON,
//     XML and HL7 v2 only, never a binary format.
//   - granularity     -> top-level JSON object keys only, v1 has no nested
//     dotted-path support (e.g. `patient.address.street`).
//   - enforcement     -> external AND internal: a policy applies to EVERY
//     publish/fetch/peek on a policy-bearing topic, not just callers
//     crossing the REST/WS/bridge/host-function boundary. See
//     `BusService::publish`/`ConsumerHandle::fetch`/`BusService::peek` for
//     the three call sites.
//   - payload format  -> pluggable per topic (`payload_format::PayloadFormat`,
//     SUM/tentabus/POLITYKI-POL-FORMATY.md). v1 shipped JSON-object-only
//     (covers FHIR R4, since its resources are JSON); F0 moves that JSON
//     logic behind `payload_format::PayloadFieldFormat` as the reference
//     implementation and routes by the topic's `content_type`, so later
//     phases (XML, HL7 v2, Avro, Protobuf, Thrift) add a format without
//     touching this file's enforcement logic. A payload that does not
//     parse as its topic's resolved format fails closed
//     (`BusServiceError::FieldPolicyPayloadMalformed`) rather than
//     silently bypassing the policy.
//
// A topic with no matching `bus_field_policies` row is entirely unaffected
// (opt-in feature) - `resolve` returning `None` is a plain indexed point
// lookup, same uncached shape as `RbacBusAuthorizer::topic_acl_allows`
// (not `BusService::topic_config_cache`: caching risks a stale "no policy"
// entry surviving after a policy is created, which isn't worth it here
// without a measured need). This keeps the overwhelmingly common no-policy
// case exactly as fast as before this feature - the JSON decode/validate
// cost this file adds is only ever paid by a topic that actually opted in.
// =============================================================================

use std::collections::BTreeSet;
use std::sync::Arc;

use bytes::Bytes;

use crate::auth::actor::ActorKind;
pub use crate::db::repository::BusFieldPolicyExpect;
use crate::db::repository::{self, BusFieldPolicyWrite, DbBusFieldPolicy};
use crate::db::DbPool;

use super::dlq;
use super::field_hash_key::{FieldHashKey, FieldHashKeys};
use super::payload_format::{FieldReplacer, PayloadFormat, ReplaceAction, ValueShape};
use super::{topics, BusServiceError};

/// Sentinel `subject_id` for the topic-wide wildcard row. Chosen over
/// `NULL` specifically to avoid SQLite's NULL-uniqueness pitfall in the
/// table's composite `PRIMARY KEY` - two `subject_type='any'` rows for the
/// same `(org_id, topic, direction)` would otherwise both satisfy a
/// `NULL`-based uniqueness check.
pub const SUBJECT_ANY: &str = "*";

/// Whose rule `resolve` looks up. An actor is what a publish/fetch/peek
/// resolves for, with the kind its entry point authenticated
/// (`BusCallContext::actor_kind`, `FP-subject-type`,
/// SUM/tentabus/DECYZJE-2026-09-22.md); `Group` and `Any` exist for the
/// administrator's "how does … see it" preview, which asks about a group or
/// the topic-wide rule directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicySubject<'a> {
    Actor(ActorKind, &'a str),
    Group(&'a str),
    Any,
}

impl<'a> PolicySubject<'a> {
    /// Parses a wire `(subject_type, subject_id)` pair; `None` for a type no
    /// rule can name or an `any` subject whose id is not `SUBJECT_ANY`.
    pub fn parse(subject_type: &str, subject_id: &'a str) -> Option<Self> {
        match subject_type {
            "user" => Some(PolicySubject::Actor(ActorKind::User, subject_id)),
            "addon" => Some(PolicySubject::Actor(ActorKind::Addon, subject_id)),
            "api_key" => Some(PolicySubject::Actor(ActorKind::ApiKey, subject_id)),
            "group" => Some(PolicySubject::Group(subject_id)),
            "any" if subject_id == SUBJECT_ANY => Some(PolicySubject::Any),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Write,
    Read,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Write => "write",
            Direction::Read => "read",
        }
    }

    /// Inverse of `as_str` - for wire-facing callers (dispatch layer)
    /// decoding the `direction: String` field of `FieldPolicySetRequest`/
    /// `FieldPolicyDeleteRequest`.
    pub fn parse(s: &str) -> Option<Direction> {
        match s {
            "write" => Some(Direction::Write),
            "read" => Some(Direction::Read),
            _ => None,
        }
    }
}

/// Resolved, decoded policy for one `(org_id, topic, subject, direction)`.
#[derive(Debug, Clone)]
pub struct FieldPolicy {
    /// Every field the rule shows, as it is or masked or hashed.
    pub fields: BTreeSet<String>,
    pub required_fields: BTreeSet<String>,
    /// Shown fields whose value a read replaces by its mask. A subset of
    /// `fields`, disjoint from `hashed_fields`; empty for a write rule.
    pub masked_fields: BTreeSet<String>,
    /// Shown fields whose value a read replaces by its keyed hash.
    pub hashed_fields: BTreeSet<String>,
}

/// What a read rule does to one field (`FieldPolicy::action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldAction {
    Show,
    Hide,
    Mask,
    Hash,
}

impl FieldAction {
    /// The spelling of `BusFieldActionWire::action` and `capabilities`.
    pub fn as_str(self) -> &'static str {
        match self {
            FieldAction::Show => "show",
            FieldAction::Hide => "hide",
            FieldAction::Mask => "mask",
            FieldAction::Hash => "hash",
        }
    }
}

impl FieldPolicy {
    pub fn action(&self, field: &str) -> FieldAction {
        if !self.fields.contains(field) {
            FieldAction::Hide
        } else if self.hashed_fields.contains(field) {
            FieldAction::Hash
        } else if self.masked_fields.contains(field) {
            FieldAction::Mask
        } else {
            FieldAction::Show
        }
    }

    /// The key a read through this rule hashes with: `None` when the rule
    /// hashes nothing (no key is looked up for it), and also when the node
    /// holds no usable key - `project_read` then hides the hashed fields. A
    /// read never creates the key (`FieldHashKeys::for_read`).
    pub fn hash_key(&self, keys: &FieldHashKeys, org_id: &str) -> Option<Arc<FieldHashKey>> {
        if self.hashed_fields.is_empty() {
            return None;
        }
        keys.for_read(org_id)
    }
}

fn decode_names(
    json: &str,
    column: &str,
    topic: &str,
) -> Result<BTreeSet<String>, BusServiceError> {
    serde_json::from_str(json).map_err(|e| {
        BusServiceError::Db(format!(
            "corrupt bus_field_policies.{column} for topic '{topic}': {e}"
        ))
    })
}

pub(crate) fn decode(row: DbBusFieldPolicy, topic: &str) -> Result<FieldPolicy, BusServiceError> {
    let mut fields = decode_names(&row.fields_json, "fields_json", topic)?;
    let required_fields = match row.required_fields_json {
        Some(json) => decode_names(&json, "required_fields_json", topic)?,
        None => BTreeSet::new(),
    };
    let hashed_fields = match row.hashed_fields_json {
        Some(json) => decode_names(&json, "hashed_fields_json", topic)?,
        None => BTreeSet::new(),
    };
    let mut masked_fields = match row.masked_fields_json {
        Some(json) => decode_names(&json, "masked_fields_json", topic)?,
        None => BTreeSet::new(),
    };
    // `set_policy` keeps the two disjoint; a stored row that is not (a peer's)
    // gets the stricter of the two, the hash.
    masked_fields.retain(|f| !hashed_fields.contains(f));
    // The stored `fields_json` names only the fields shown as they are.
    fields.extend(masked_fields.iter().cloned());
    fields.extend(hashed_fields.iter().cloned());
    Ok(FieldPolicy {
        fields,
        required_fields,
        masked_fields,
        hashed_fields,
    })
}

/// Resolves the effective policy for `(org_id, topic, direction)` for
/// `subject`. For an actor the caller decides its KIND (`FP-subject-type`,
/// SUM/tentabus/DECYZJE-2026-09-22.md) from context it already has
/// (`BusCallContext::actor_kind`) -
/// `BusCallContext.actor` itself carries no type tag.
///
/// Precedence, most to least specific:
///   1. the subject's own row (`'user'`, `'addon'`, `'group'` or
///      `'api_key'`). A general key (a bridge's, a service account) can have a
///      rule of its own; a key without one meets only step 3 - the
///      topic-wide rule, never a user's rule that happens to carry the same
///      id;
///   2. for a `User` only, a `subject_type='group'` row for one of the
///      groups the user belongs to (`repository::get_user_groups` - the
///      platform's one source of group membership; groups are not a
///      meaningful concept for an addon or API key actor, so this step is
///      skipped for `Addon` and `ApiKey`, and a `Group` subject has already
///      been matched in step 1).
///      Group rows are checked in the same `(group.id)` ascending order
///      `get_user_groups` already returns; the first match wins if a user
///      belongs to more than one group with a row on this topic - arbitrary
///      but deterministic, same tie-break shape as everywhere else in this
///      file that has no ordering signal from the domain itself;
///   3. the `subject_type='any'` topic-wide wildcard row (the only step for
///      `PolicySubject::Any`). An API key that reaches no row here while the
///      topic has rules of this direction for people, groups or addons (a
///      rule of another KEY does not count) is refused
///      (`BusServiceError::KeyNeedsTopicWideRule`), never let through.
///
/// `Ok(None)` means "unrestricted" - no matching row at any level - which is
/// also forced unconditionally for every OTHER `__`-prefixed reserved topic
/// (broker-internal topics, e.g. `__bus.bridge-status`, are never
/// subject-policy-bearing).
///
/// `__dlq.<source_topic>` is the one reserved-prefix exception (owner
/// decision, SUM/tentabus/DECYZJE-2026-09-22.md, `FP-reserved-bypass`): a DLQ
/// reader must see exactly what they would see reading the SOURCE topic
/// directly, so this resolves and returns the source topic's policy instead
/// of exempting the DLQ topic. `set_policy` still refuses to store a policy
/// row directly on `__dlq.<source_topic>` - there is nothing for such a row
/// to do, since a lookup on the DLQ topic is redirected here before it could
/// ever be consulted.
pub fn resolve(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    subject: PolicySubject<'_>,
    direction: Direction,
) -> Result<Option<FieldPolicy>, BusServiceError> {
    if let Some(source_topic) = topic.strip_prefix(dlq::DLQ_TOPIC_PREFIX) {
        // A DLQ topic is only ever named after a non-reserved source topic
        // (`dlq::dlq_topic_name`), so `source_topic` never itself starts
        // with `RESERVED_PREFIX` - no risk of looping back into this branch.
        return resolve(pool, instance_id, org_id, source_topic, subject, direction);
    }
    // Every OTHER reserved topic is broker-owned and carries no subject of
    // its own, so no policy applies to it. `set_policy` refuses to store one
    // on such a topic, so no newly created row can be silently shadowed
    // here; a row written before that guard shipped still is -
    // `list_policies` returns it and `delete_policy` (which deliberately
    // does not refuse a reserved topic) removes it.
    if topic.starts_with(topics::RESERVED_PREFIX) {
        return Ok(None);
    }
    let lookup = |subject_type: &str, subject_id: &str| {
        repository::bus_field_policy_get(
            pool,
            instance_id,
            org_id,
            topic,
            subject_type,
            subject_id,
            direction.as_str(),
        )
    };
    let own = match subject {
        PolicySubject::Actor(kind, id) => Some((kind.as_str(), id)),
        PolicySubject::Group(id) => Some(("group", id)),
        PolicySubject::Any => None,
    };
    if let Some((subject_type, subject_id)) = own {
        if let Some(row) = lookup(subject_type, subject_id)? {
            return decode(row, topic).map(Some);
        }
    }
    if let PolicySubject::Actor(ActorKind::User, user_id) = subject {
        let groups = repository::get_user_groups(pool, user_id)
            .map_err(|e| BusServiceError::Db(e.to_string()))?;
        for group in groups {
            if let Some(row) = lookup("group", &group.id)? {
                return decode(row, topic).map(Some);
            }
        }
    }
    if let Some(row) = lookup("any", SUBJECT_ANY)? {
        return decode(row, topic).map(Some);
    }
    // A key meets no rule but the topic-wide one. Rules written only for
    // chosen people, groups or addons say this topic's data is restricted;
    // reading or writing past them because no rule names a key would be the
    // one caller they were never meant to leave unrestricted - so the key is
    // refused until the topic-wide rule exists (fail closed). A rule of
    // another KEY says nothing about this one: it concerns only that key, so
    // hiding fields from a bridge never changes what any other key sees.
    if let PolicySubject::Actor(ActorKind::ApiKey, _) = subject {
        let restricted =
            repository::bus_field_policy_list_for_topic(pool, instance_id, org_id, topic)?
                .iter()
                .any(|row| row.direction == direction.as_str() && row.subject_type != "api_key");
        if restricted {
            return Err(BusServiceError::KeyNeedsTopicWideRule {
                topic: topic.to_string(),
                direction: direction.as_str(),
            });
        }
    }
    Ok(None)
}

/// Validates one record's payload against a resolved WRITE policy.
/// `mode=reject` (the owner's choice): the first violation found is
/// returned as-is so the caller can fail the whole batch atomically, never
/// silently stripping the offending fields. `format` is the topic's
/// resolved wire format (`payload_format::PayloadFormat::from_content_type`)
/// - the caller resolves it once per topic, not per record.
pub fn validate_write(
    policy: &FieldPolicy,
    format: PayloadFormat,
    payload: &[u8],
    topic: &str,
) -> Result<(), BusServiceError> {
    let codec = format.codec();
    let present =
        codec
            .list_fields(payload)
            .map_err(|_| BusServiceError::FieldPolicyPayloadMalformed {
                topic: topic.to_string(),
                format: format.as_str(),
            })?;
    check_present(policy, &present, topic)
}

/// `validate_write` for a record of a topic whose messages are Avro, Protobuf
/// or Thrift (F4 B6): the fields the record SETS (`SchemaAwareFieldFormat::
/// list_fields`, decoded with the topic's current pattern; for Avro "set"
/// means "not at its default or null") against the rule. A record that is not
/// valid under the pattern is malformed - never let through unchecked.
pub fn validate_write_binary(
    policy: &FieldPolicy,
    schema_type: super::schema_registry::SchemaType,
    compiled: &super::schema_registry::CompiledSchema,
    payload: &[u8],
    topic: &str,
    budget: &mut super::schema_registry::ValidationBudget,
) -> Result<(), BusServiceError> {
    let malformed = || BusServiceError::FieldPolicyPayloadMalformed {
        topic: topic.to_string(),
        format: schema_type.as_str(),
    };
    let format = schema_type.field_format().ok_or_else(malformed)?;
    let present = format
        .list_fields(compiled, payload, budget)
        .map_err(|_| malformed())?;
    check_present(policy, &present, topic)
}

fn check_present(
    policy: &FieldPolicy,
    present: &BTreeSet<String>,
    topic: &str,
) -> Result<(), BusServiceError> {
    let mut disallowed: Vec<String> = present
        .iter()
        .filter(|f| !policy.fields.contains(*f))
        .cloned()
        .collect();
    if !disallowed.is_empty() {
        disallowed.sort();
        return Err(BusServiceError::FieldNotAllowed {
            topic: topic.to_string(),
            fields: disallowed,
        });
    }
    let mut missing: Vec<String> = policy
        .required_fields
        .iter()
        .filter(|f| !present.contains(*f))
        .cloned()
        .collect();
    if !missing.is_empty() {
        missing.sort();
        return Err(BusServiceError::RequiredFieldMissing {
            topic: topic.to_string(),
            fields: missing,
        });
    }
    Ok(())
}

/// Visible characters a mask keeps at the end of a value.
const MASK_KEPT_TAIL: usize = 3;
/// A value shorter than this is masked whole.
const MASK_MIN_LEN_FOR_TAIL: usize = 5;
/// The mask of a value whose length says nothing worth keeping (JSON boolean,
/// object, array): constant, so it cannot tell `true` from `false`.
const MASK_OPAQUE: &str = "***";

/// The mask of a value: its last 3 characters visible, every other character
/// an asterisk - the length is kept - and a value of fewer than 5 characters
/// masked whole. Characters are Unicode scalar values (`char`), not bytes: a
/// 5-character value of 4-byte emoji keeps its last 3 emoji. A combining mark
/// or a joiner counts as its own character, so a tail can start on one.
pub fn mask_text(value: &str) -> String {
    let len = value.chars().count();
    if len < MASK_MIN_LEN_FOR_TAIL {
        return "*".repeat(len);
    }
    let tail_start = value
        .char_indices()
        .nth(len - MASK_KEPT_TAIL)
        .map_or(value.len(), |(index, _)| index);
    let mut masked = "*".repeat(len - MASK_KEPT_TAIL);
    masked.push_str(&value[tail_start..]);
    masked
}

/// A rule's masks and hashes as a codec asks for them.
struct PolicyReplacer<'a> {
    policy: &'a FieldPolicy,
    hash_key: Option<&'a FieldHashKey>,
}

impl FieldReplacer for PolicyReplacer<'_> {
    fn action(&self, field: &str) -> Option<ReplaceAction> {
        match self.policy.action(field) {
            FieldAction::Hash => Some(ReplaceAction::Hash),
            FieldAction::Mask => Some(ReplaceAction::Mask),
            FieldAction::Show | FieldAction::Hide => None,
        }
    }

    fn replace(&self, action: ReplaceAction, text: &str, shape: ValueShape) -> String {
        match (action, shape) {
            (ReplaceAction::Hash, _) => match self.hash_key {
                Some(key) => key.hash_hex(text.as_bytes()),
                // `project_read` never lets a hashed field through without its key.
                None => MASK_OPAQUE.to_string(),
            },
            (ReplaceAction::Mask, ValueShape::Text) => mask_text(text),
            (ReplaceAction::Mask, ValueShape::Opaque) => MASK_OPAQUE.to_string(),
        }
    }
}

/// Projects one record's payload through a resolved READ policy: a field the
/// rule does not show is absent, one it masks or hashes carries the mask or
/// the hash of its value, every other shown field is as published. The result
/// is in the SAME wire format. Fails CLOSED - any payload the format's codec
/// cannot parse becomes that format's empty projection (e.g. `{}` for JSON)
/// rather than being returned verbatim, since a policy that cannot parse the
/// payload cannot prove what is safe to show.
///
/// `hash_key` is `FieldPolicy::hash_key` of the same rule. A rule that hashes
/// without being given its key hides the fields it would hash.
pub fn project_read(
    policy: &FieldPolicy,
    format: PayloadFormat,
    payload: &Bytes,
    hash_key: Option<&FieldHashKey>,
) -> Bytes {
    let codec = format.codec();
    let projected = if policy.masked_fields.is_empty() && policy.hashed_fields.is_empty() {
        codec.project(payload, &policy.fields, None)
    } else if policy.hashed_fields.is_empty() || hash_key.is_some() {
        codec.project(
            payload,
            &policy.fields,
            Some(&PolicyReplacer { policy, hash_key }),
        )
    } else {
        let shown: BTreeSet<String> = policy
            .fields
            .difference(&policy.hashed_fields)
            .cloned()
            .collect();
        codec.project(
            payload,
            &shown,
            Some(&PolicyReplacer {
                policy,
                hash_key: None,
            }),
        )
    };
    match projected {
        Ok(bytes) => bytes,
        Err(_) => codec.empty_projection(),
    }
}

/// Whether reading a topic through `policy` hides, masks or hashes anything -
/// the question behind "store the content of a topic in a message journal"
/// (TB-05 decisions 12 and 12a): a rule that shows every field as it is would
/// let the whole content through.
///
/// A rule is the list of fields that are shown (what it does not name is
/// dropped), with some of them masked or hashed. On a topic checked with a JSON
/// Schema, closed or open, the schema says which fields there are (its
/// top-level `properties`, the only level a rule names): a mask or a hash
/// counts only on a declared field (one of a field the schema does not have
/// changes nothing), and a rule that names every declared field with neither
/// conceals nothing, whatever an open schema lets the records carry beyond
/// them. A schema that declares no `properties` at the top (composed with
/// `$ref` or `allOf`) shows no field to be concealed, so the route has to be
/// confirmed. Without a JSON Schema (XML, HL7, text) there is nothing to check a
/// rule against, and declaring one is enough. A topic of binary messages has no
/// text to conceal and is left out of the journal anyway.
pub fn conceals_anything(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    content_type: &str,
    schema_id: Option<&str>,
    policy: &FieldPolicy,
) -> Result<bool, BusServiceError> {
    let Some(subject) = schema_id.filter(|s| !s.is_empty()) else {
        return Ok(true);
    };
    if !matches!(
        topic_kind(pool, instance_id, org_id, content_type, Some(subject))?,
        TopicKind::Text(_)
    ) {
        return Ok(true);
    }
    let Some(effective) =
        super::schema_registry::registry::resolve_effective(pool, instance_id, org_id, subject)?
    else {
        // A pattern that cannot be read shows no field to be concealed.
        return Ok(false);
    };
    if effective.schema_type != super::schema_registry::SchemaType::JsonSchema {
        return Ok(true);
    }
    let declared = json_schema_fields(&effective.schema_text);
    Ok(declared.iter().any(|field| {
        !policy.fields.contains(field)
            || policy.masked_fields.contains(field)
            || policy.hashed_fields.contains(field)
    }))
}

/// The top-level `properties` of a JSON Schema.
fn json_schema_fields(schema_text: &str) -> BTreeSet<String> {
    serde_json::from_str::<serde_json::Value>(schema_text)
        .ok()
        .and_then(|schema| {
            Some(
                schema
                    .get("properties")?
                    .as_object()?
                    .keys()
                    .cloned()
                    .collect(),
            )
        })
        .unwrap_or_default()
}

/// What a rule that masks or hashes is refused with on a topic of binary
/// messages: those two actions replace text, and a binary record has none
/// (DECYZJE-2026-09-22, 23.09). The dashboard recognizes the sentence.
pub const BINARY_TOPIC_NO_MASK_HASH: &str =
    "masking and hashing do not apply to a topic whose messages are binary";

/// What a rule on a topic of binary messages is refused with when no message
/// pattern that is not withdrawn is linked to the topic: the pattern is what
/// names the fields and what the reader's sub-schema is derived from.
pub const BINARY_TOPIC_NEEDS_PATTERN: &str =
    "field policies on a topic whose messages are binary need a linked message pattern that is not withdrawn";

/// The middle of the refusal of a rule that names a field the topic's binary
/// pattern does not have: `field 'x' is not a field of the message pattern 'p' …`.
pub const FIELD_NOT_IN_PATTERN: &str = "is not a field of the message pattern";

/// Content types that declare the messages of a topic to be Avro, Protobuf or
/// Thrift. `application/octet-stream` is NOT among them: it is also the
/// default of every topic created before content types existed, and those are
/// JSON topics (`PayloadFormat::from_content_type`).
const BINARY_CONTENT_TYPES: [&str; 8] = [
    "application/avro",
    "avro/binary",
    "application/x-protobuf",
    "application/protobuf",
    "application/vnd.google.protobuf",
    "application/x-thrift",
    "application/vnd.apache.thrift.binary",
    "application/vnd.apache.thrift.compact",
];

/// What the messages of a topic are, as far as a field policy is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopicKind {
    /// JSON, XML or HL7 v2 text.
    Text(PayloadFormat),
    /// Checked with an Avro, Protobuf or Thrift pattern. `withdrawn`: the
    /// subject is deprecated (a deprecated pattern keeps validating the topic
    /// but cannot take a new rule).
    Binary {
        subject: String,
        schema_type: super::schema_registry::SchemaType,
        withdrawn: bool,
    },
    /// Declared binary by its content type, with no binary pattern linked.
    BinaryUnbound,
}

/// The kind of a topic from its `content_type` and `schema_id` (a subject
/// name). One point lookup of the subject, only when the topic names one.
pub fn topic_kind(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    content_type: &str,
    schema_id: Option<&str>,
) -> Result<TopicKind, BusServiceError> {
    if let Some(subject) = schema_id.filter(|s| !s.is_empty()) {
        if let Some(row) = repository::bus_schema_subject_get(pool, instance_id, org_id, subject)? {
            if let Some(schema_type) = super::schema_registry::SchemaType::parse(&row.schema_type)
                .filter(|kind| kind.is_binary())
            {
                return Ok(TopicKind::Binary {
                    subject: subject.to_string(),
                    schema_type,
                    withdrawn: row.deprecated_at_ms.is_some(),
                });
            }
        }
    }
    if BINARY_CONTENT_TYPES.contains(&content_type) {
        return Ok(TopicKind::BinaryUnbound);
    }
    Ok(TopicKind::Text(PayloadFormat::from_content_type(
        content_type,
    )))
}

/// What a rule on a topic of binary messages is checked against: the version
/// of `subject` the topic validates with. Its top-level fields are the names
/// the rule may use; a rule that shows a field reaching the message itself while
/// hiding another is refused (the nested copy keeps what the rule hides, see
/// `schema_registry::leaking_field`); a WRITE rule that cannot be satisfied by
/// any record is refused (`SchemaAwareFieldFormat::write_rule_obstacle`).
fn check_binary_rule(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    subject: &str,
    topic: &str,
    direction: Direction,
    fields: &BTreeSet<String>,
) -> Result<(), BusServiceError> {
    let effective =
        super::schema_registry::registry::resolve_effective(pool, instance_id, org_id, subject)?
            .ok_or_else(|| BusServiceError::SchemaNotFound {
                subject: subject.to_string(),
            })?;
    let unreadable = |e: super::schema_registry::SchemaError| {
        BusServiceError::InvalidArgument(format!(
            "subject '{subject}' v{}: {}: {e}",
            effective.version,
            super::STORED_SCHEMA_UNREADABLE
        ))
    };
    let compiled = effective
        .schema_type
        .ops()
        .compile(&effective.schema_text)
        .map_err(unreadable)?;
    let format = effective.schema_type.field_format().ok_or_else(|| {
        BusServiceError::InvalidArgument(format!("subject '{subject}' is not a binary pattern"))
    })?;
    let declared: BTreeSet<String> = format
        .declared_fields(&compiled)
        .map_err(unreadable)?
        .into_iter()
        .collect();
    // The required fields are a subset of `fields` (`prepare_policy` checks).
    for f in fields {
        if !declared.contains(f) {
            return Err(BusServiceError::InvalidArgument(format!(
                "field '{f}' {FIELD_NOT_IN_PATTERN} '{subject}' of topic '{topic}'"
            )));
        }
    }
    if let Some(field) =
        super::schema_registry::leaking_field(format, &compiled, fields).map_err(unreadable)?
    {
        return Err(BusServiceError::InvalidArgument(format!(
            "{}: topic '{topic}' is checked with the pattern '{subject}'",
            super::schema_registry::leaking_field_refusal(&field)
        )));
    }
    if direction == Direction::Write {
        if let Some(obstacle) = format
            .write_rule_obstacle(&compiled, fields)
            .map_err(unreadable)?
        {
            return Err(BusServiceError::InvalidArgument(format!(
                "{obstacle}: topic '{topic}' is checked with the pattern '{subject}'"
            )));
        }
    }
    Ok(())
}

/// What a read rule on a topic of binary messages is refused with while the
/// topic does not validate its messages (`validation = off`): such records
/// carry no id of the pattern version they were written under.
pub const BINARY_TOPIC_READ_NEEDS_VALIDATION: &str =
    "a read rule on a topic of binary messages needs the topic to validate its messages";

/// What a rule on a topic of binary messages is refused with. The dashboard
/// recognizes the sentence (`schemas.js` `busRefusalText`): reword both together.
pub const BINARY_TOPIC_NO_POLICY: &str =
    "field policies cannot apply to a topic whose messages are binary";

/// What a rule that masks or hashes is refused with when it is not a read
/// rule. The dashboard recognizes the sentence (`schemas.js` `busRefusalText`):
/// reword both together.
pub const MASK_HASH_READ_ONLY: &str = "masking and hashing apply to read rules only";

/// What a rule naming a masked or hashed field it does not show is refused with.
pub const MASK_HASH_NOT_SHOWN: &str = "masked_fields and hashed_fields must be subsets of fields";

/// What a rule masking and hashing the same field is refused with.
pub const MASK_HASH_OVERLAP: &str = "a field cannot be both masked and hashed";

/// Creates or replaces the policy row for `(org_id, topic, subject_type,
/// subject_id, direction)`. `subject_type` must be one of `"user"`,
/// `"group"`, `"addon"` or `"any"` (mirroring the table's own widened `CHECK`
/// constraint since v167/`FP-subject-type`, validated here first so the
/// caller gets a clean `InvalidArgument` instead of a raw SQL error);
/// `subject_type="any"` requires `subject_id == SUBJECT_ANY`. For `"group"`,
/// `subject_id` is a `user_groups.id` - not validated for existence here,
/// same as `"user"`'s `subject_id` is never checked against a real user:
/// this feature is opt-in and tolerates a row naming a subject that has not
/// been created (or has since been deleted) yet.
/// `required_fields` must be a subset of `fields` - a field cannot be
/// required if it is not even allowed. `masked_fields` and `hashed_fields`
/// are the fields of `fields` a READ rule shows masked or hashed: subsets of
/// `fields`, disjoint, and empty for a write rule. A binary topic, which takes
/// no rule at all, takes no mask or hash either. A `__`-prefixed reserved topic is
/// refused outright, since `resolve` never applies a policy to one.
/// `expect` is checked atomically with the write: a stored rule that is not
/// what it names is `FieldPolicyChanged` and nothing is written.
#[allow(clippy::too_many_arguments)]
pub fn set_policy(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    subject_type: &str,
    subject_id: &str,
    direction: Direction,
    fields: &BTreeSet<String>,
    required_fields: &BTreeSet<String>,
    masked_fields: &BTreeSet<String>,
    hashed_fields: &BTreeSet<String>,
    expect: BusFieldPolicyExpect,
) -> Result<(), BusServiceError> {
    set_policy_marks(
        pool,
        instance_id,
        org_id,
        topic,
        subject_type,
        subject_id,
        direction,
        fields,
        required_fields,
        Some(masked_fields),
        Some(hashed_fields),
        expect,
    )
}

/// `set_policy` for a caller that may not know masks and hashes exist (a
/// client from before F4 B7 that sends only `fields`). `None` for
/// `masked_fields`/`hashed_fields` means "keep what the stored rule has,
/// narrowed to `fields`" - never "show them as they are": a stale editor must
/// not turn a masked field into a clear one. `Some` (even empty) is the new
/// list. Kept marks are written against the stored row's `updated_at_ms`
/// (`expect` is tightened to it when it was `Any`), so a rule changed meanwhile
/// is `FieldPolicyChanged` instead of being overwritten with stale marks.
#[allow(clippy::too_many_arguments)]
pub fn set_policy_marks(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    subject_type: &str,
    subject_id: &str,
    direction: Direction,
    fields: &BTreeSet<String>,
    required_fields: &BTreeSet<String>,
    masked_fields: Option<&BTreeSet<String>>,
    hashed_fields: Option<&BTreeSet<String>>,
    expect: BusFieldPolicyExpect,
) -> Result<(), BusServiceError> {
    let prepared = prepare_policy(
        pool,
        instance_id,
        org_id,
        topic,
        subject_type,
        subject_id,
        direction,
        fields,
        required_fields,
        masked_fields,
        hashed_fields,
        expect,
    )?;
    commit_policy(pool, prepared)
}

/// A rule that passed every check of `set_policy_marks` and waits to be
/// written (`commit_policy`). The step between the two is for a caller that
/// must do something only a VALID request deserves - the dispatcher makes the
/// organization's hash key here, so a request that is refused leaves no key
/// behind.
#[derive(Debug)]
pub struct PreparedPolicy {
    row: DbBusFieldPolicy,
    expect: BusFieldPolicyExpect,
    adds_hashed_fields: bool,
    /// The Avro, Protobuf or Thrift pattern the rule's field names were
    /// checked against; written only while the topic is still bound to it.
    binary_pattern: Option<String>,
}

impl PreparedPolicy {
    /// Whether the rule hashes a field the stored rule did not: only then does
    /// it need the organization's key now. A rule that keeps the hashes it
    /// already has (an edit of something else) needs nothing the rule that
    /// introduced them did not.
    pub fn adds_hashed_fields(&self) -> bool {
        self.adds_hashed_fields
    }
}

/// Everything `set_policy_marks` checks, without writing.
#[allow(clippy::too_many_arguments)]
pub fn prepare_policy(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    subject_type: &str,
    subject_id: &str,
    direction: Direction,
    fields: &BTreeSet<String>,
    required_fields: &BTreeSet<String>,
    masked_fields: Option<&BTreeSet<String>>,
    hashed_fields: Option<&BTreeSet<String>>,
    expect: BusFieldPolicyExpect,
) -> Result<PreparedPolicy, BusServiceError> {
    let kept;
    let (masked_fields, hashed_fields, expect) = match (masked_fields, hashed_fields) {
        (Some(masked), Some(hashed)) => (masked, hashed, expect),
        (masked, hashed) => {
            let stored = repository::bus_field_policy_get(
                pool,
                instance_id,
                org_id,
                topic,
                subject_type,
                subject_id,
                direction.as_str(),
            )?;
            let keep = |column: &Option<String>,
                        name: &str|
             -> Result<BTreeSet<String>, BusServiceError> {
                let names = match column {
                    Some(json) => decode_names(json, name, topic)?,
                    None => BTreeSet::new(),
                };
                Ok(names.intersection(fields).cloned().collect())
            };
            let stored_hashed = stored.as_ref().map(|r| &r.hashed_fields_json);
            let stored_masked = stored.as_ref().map(|r| &r.masked_fields_json);
            let hashed_kept = match hashed {
                Some(given) => given.clone(),
                None => keep(stored_hashed.unwrap_or(&None), "hashed_fields_json")?,
            };
            let mut masked_kept = match masked {
                Some(given) => given.clone(),
                None => keep(stored_masked.unwrap_or(&None), "masked_fields_json")?,
            };
            // A kept mark never overrides a given one: the stricter hash wins.
            if masked.is_none() {
                masked_kept.retain(|f| !hashed_kept.contains(f));
            }
            let expect = match (expect, &stored) {
                (BusFieldPolicyExpect::Any, Some(row)) => {
                    BusFieldPolicyExpect::UpdatedAt(row.updated_at_ms)
                }
                (BusFieldPolicyExpect::Any, None) => BusFieldPolicyExpect::Absent,
                (other, _) => other,
            };
            kept = (masked_kept, hashed_kept);
            (&kept.0, &kept.1, expect)
        }
    };
    if !["user", "group", "addon", "api_key", "any"].contains(&subject_type) {
        return Err(BusServiceError::InvalidArgument(format!(
            "subject_type must be one of 'user', 'group', 'addon', 'api_key', 'any', got '{subject_type}'"
        )));
    }
    // A user-bound key acts as its user and a group key has no bus path, so
    // only a general key has a rule of its own.
    if subject_type == "api_key" {
        let general = repository::get_api_key_by_uid(pool, subject_id)
            .map_err(|e| BusServiceError::Db(e.to_string()))?
            .is_some_and(|key| key.key_type == "general");
        if !general {
            return Err(BusServiceError::InvalidArgument(
                "subject_type='api_key' needs the uid of an existing general key".to_string(),
            ));
        }
    }
    if subject_type == "any" && subject_id != SUBJECT_ANY {
        return Err(BusServiceError::InvalidArgument(format!(
            "subject_type='any' requires subject_id='{SUBJECT_ANY}'"
        )));
    }
    if !required_fields.is_subset(fields) {
        return Err(BusServiceError::InvalidArgument(
            "required_fields must be a subset of fields".to_string(),
        ));
    }
    if direction == Direction::Write && !(masked_fields.is_empty() && hashed_fields.is_empty()) {
        return Err(BusServiceError::InvalidArgument(
            MASK_HASH_READ_ONLY.to_string(),
        ));
    }
    if !masked_fields.is_subset(fields) || !hashed_fields.is_subset(fields) {
        return Err(BusServiceError::InvalidArgument(
            MASK_HASH_NOT_SHOWN.to_string(),
        ));
    }
    if !masked_fields.is_disjoint(hashed_fields) {
        return Err(BusServiceError::InvalidArgument(
            MASK_HASH_OVERLAP.to_string(),
        ));
    }
    // `resolve` forces "unrestricted" for every reserved topic, so a row
    // written here would be stored, listed back to the admin who created it,
    // and never enforced by anything. Refused for the same reason (and in the
    // same shape) as `topics::apply_schema_binding_guard`'s refusal to bind a
    // schema to a reserved topic.
    if topic.starts_with(topics::RESERVED_PREFIX) {
        return Err(BusServiceError::InvalidArgument(format!(
            "topic '{topic}' is a broker-internal reserved topic and cannot carry a field \
             policy: reserved topics are not covered by field-policy enforcement"
        )));
    }
    // SUM/tentabus/POLITYKI-POL-FORMATY.md (F0): a policy's field names are
    // meaningless without a wire format to interpret them against, and a
    // policy on a topic that does not exist is an orphaned row nothing can
    // ever enforce - both fail closed here rather than writing a silently
    // unusable row.
    let cfg = topics::get_topic(pool, instance_id, org_id, topic)?.ok_or_else(|| {
        BusServiceError::TopicNotFound {
            name: topic.to_string(),
        }
    })?;
    // What the topic's messages are decides what a field name means: a key of
    // JSON, an element of XML, an address of HL7 v2 - or, for a topic checked
    // with an Avro, Protobuf or Thrift pattern, a top-level field of that
    // pattern (F4 B6). A rule hides fields of a binary record by re-encoding it
    // under a sub-schema (`binary_projection`); masking and hashing need text
    // to replace, so they stay refused there (DECYZJE-2026-09-22, 23.09).
    let kind = topic_kind(
        pool,
        instance_id,
        org_id,
        &cfg.content_type,
        cfg.schema_id.as_deref(),
    )?;
    let mut binary_pattern = None;
    match &kind {
        TopicKind::Text(format) => {
            let codec = format.codec();
            for f in fields.iter().chain(required_fields.iter()) {
                codec.validate_field_name(f).map_err(|e| {
                    BusServiceError::InvalidArgument(format!(
                        "field '{f}' is not a valid field address for topic '{topic}'s payload format: {e}"
                    ))
                })?;
            }
        }
        TopicKind::BinaryUnbound => {
            return Err(BusServiceError::InvalidArgument(format!(
                "{BINARY_TOPIC_NEEDS_PATTERN}: topic '{topic}' declares binary messages \
                 (content_type '{}') but no message pattern is linked to it",
                cfg.content_type
            )));
        }
        TopicKind::Binary {
            subject,
            schema_type,
            withdrawn,
        } => {
            if !masked_fields.is_empty() || !hashed_fields.is_empty() {
                return Err(BusServiceError::InvalidArgument(format!(
                    "{BINARY_TOPIC_NO_MASK_HASH}: topic '{topic}' is checked with the {} \
                     pattern '{subject}'",
                    schema_type.as_str()
                )));
            }
            if *withdrawn {
                return Err(BusServiceError::InvalidArgument(format!(
                    "{BINARY_TOPIC_NEEDS_PATTERN}: the {} pattern '{subject}' of topic '{topic}' \
                     is withdrawn",
                    schema_type.as_str()
                )));
            }
            // A read rule is only enforced on records that carry the id of
            // the version they were validated under: an unstamped record (a
            // topic that does not validate) cannot be told apart from one an
            // evolved pattern would read differently, so it is withheld.
            if direction == Direction::Read && cfg.validation == topics::ValidationMode::Off {
                return Err(BusServiceError::InvalidArgument(format!(
                    "{BINARY_TOPIC_READ_NEEDS_VALIDATION}: topic '{topic}' is checked with the {} \
                     pattern '{subject}' but does not validate its messages",
                    schema_type.as_str()
                )));
            }
            check_binary_rule(pool, instance_id, org_id, subject, topic, direction, fields)?;
            binary_pattern = Some(subject.clone());
        }
    }
    let now = super::now_ms();
    let existing = repository::bus_field_policy_get(
        pool,
        instance_id,
        org_id,
        topic,
        subject_type,
        subject_id,
        direction.as_str(),
    )?;
    let created_at_ms = existing.as_ref().map(|r| r.created_at_ms).unwrap_or(now);
    let stored_hashed = match existing
        .as_ref()
        .and_then(|r| r.hashed_fields_json.as_deref())
    {
        Some(json) => decode_names(json, "hashed_fields_json", topic)?,
        None => BTreeSet::new(),
    };
    let adds_hashed_fields = !hashed_fields.is_subset(&stored_hashed);
    let row = DbBusFieldPolicy {
        instance_id: instance_id.to_string(),
        org_id: org_id.to_string(),
        topic: topic.to_string(),
        subject_type: subject_type.to_string(),
        subject_id: subject_id.to_string(),
        direction: direction.as_str().to_string(),
        // Only the fields shown as they are: see `DbBusFieldPolicy::fields_json`.
        fields_json: serde_json::to_string(
            &fields
                .iter()
                .filter(|f| !masked_fields.contains(*f) && !hashed_fields.contains(*f))
                .collect::<Vec<_>>(),
        )
        .map_err(|e| BusServiceError::Db(e.to_string()))?,
        required_fields_json: names_json(required_fields)?,
        created_at_ms,
        updated_at_ms: now,
        masked_fields_json: names_json(masked_fields)?,
        hashed_fields_json: names_json(hashed_fields)?,
    };
    Ok(PreparedPolicy {
        row,
        expect,
        adds_hashed_fields,
        binary_pattern,
    })
}

/// Writes a rule `prepare_policy` accepted.
pub fn commit_policy(pool: &DbPool, prepared: PreparedPolicy) -> Result<(), BusServiceError> {
    let PreparedPolicy {
        row,
        expect,
        binary_pattern,
        ..
    } = prepared;
    let topic = row.topic.as_str();
    // The topic and `expect` are checked again where the rule is written: the
    // topic may have been deleted, or the rule changed, since they were read.
    match repository::bus_field_policy_set_bound(pool, &row, expect, binary_pattern.as_deref())? {
        BusFieldPolicyWrite::Written => Ok(()),
        BusFieldPolicyWrite::TopicMissing => Err(BusServiceError::TopicNotFound {
            name: topic.to_string(),
        }),
        BusFieldPolicyWrite::BinaryPattern {
            subject,
            schema_type,
        } => Err(BusServiceError::InvalidArgument(format!(
            "{BINARY_TOPIC_NO_POLICY}: topic '{topic}' is checked with the {schema_type} pattern '{subject}'"
        ))),
        BusFieldPolicyWrite::PatternChanged => Err(BusServiceError::InvalidArgument(format!(
            "{BINARY_TOPIC_NEEDS_PATTERN}: the message pattern of topic '{topic}' was changed \
             or withdrawn while the rule was being saved; try again"
        ))),
        BusFieldPolicyWrite::Changed => Err(BusServiceError::FieldPolicyChanged {
            topic: topic.to_string(),
        }),
    }
}

/// A set of field names as the JSON array a rule column stores, `None` for an
/// empty set.
fn names_json(names: &BTreeSet<String>) -> Result<Option<String>, BusServiceError> {
    if names.is_empty() {
        return Ok(None);
    }
    serde_json::to_string(names)
        .map(Some)
        .map_err(|e| BusServiceError::Db(e.to_string()))
}

/// Removes a rule; with `expected_updated_at_ms` only while it still carries
/// that value (`FieldPolicyChanged` otherwise, nothing removed).
#[allow(clippy::too_many_arguments)]
pub fn delete_policy(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    subject_type: &str,
    subject_id: &str,
    direction: Direction,
    expected_updated_at_ms: Option<i64>,
) -> Result<(), BusServiceError> {
    let removed = repository::bus_field_policy_delete(
        pool,
        instance_id,
        org_id,
        topic,
        subject_type,
        subject_id,
        direction.as_str(),
        expected_updated_at_ms,
    )?;
    if removed {
        Ok(())
    } else {
        Err(BusServiceError::FieldPolicyChanged {
            topic: topic.to_string(),
        })
    }
}

pub fn list_policies(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
) -> Result<Vec<DbBusFieldPolicy>, BusServiceError> {
    Ok(repository::bus_field_policy_list_for_topic(
        pool,
        instance_id,
        org_id,
        topic,
    )?)
}

#[cfg(test)]
mod tests {
    use tentaflow_protocol::environment::NodeEnvironment;

    use super::*;

    const TEST_INSTANCE: &str = "tentabus-00000001";
    const TEST_ORG: &str = "org-1";

    fn test_db() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).expect("test db")
    }

    fn field_set(fields: &[&str]) -> BTreeSet<String> {
        fields.iter().map(|s| s.to_string()).collect()
    }

    fn policy(fields: &[&str], required: &[&str]) -> FieldPolicy {
        FieldPolicy {
            fields: fields.iter().map(|s| s.to_string()).collect(),
            required_fields: required.iter().map(|s| s.to_string()).collect(),
            masked_fields: BTreeSet::new(),
            hashed_fields: BTreeSet::new(),
        }
    }

    #[test]
    fn validate_write_rejects_disallowed_field() {
        let p = policy(&["patient_id"], &[]);
        let payload = br#"{"patient_id":"123","ssn":"999-99-9999"}"#;
        let err = validate_write(&p, PayloadFormat::Json, payload, "t").unwrap_err();
        match err {
            BusServiceError::FieldNotAllowed { fields, .. } => {
                assert_eq!(fields, vec!["ssn".to_string()]);
            }
            other => panic!("expected FieldNotAllowed, got {other:?}"),
        }
    }

    /// TB-05 decision 12a: on a topic with a JSON Schema, open or not, a rule
    /// conceals something only through the fields the schema declares.
    #[test]
    fn a_rule_conceals_only_through_declared_fields_of_a_json_schema() {
        let db = test_db();
        crate::bus::schema_registry::registry::register(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            "open-v",
            crate::bus::schema_registry::SchemaType::JsonSchema,
            r#"{"type":"object","properties":{"id":{"type":"string"},"name":{"type":"string"}}}"#,
            None,
            None,
        )
        .expect("schema");
        let conceals = |schema: Option<&str>, shown: &[&str], masked: &[&str]| {
            let mut rule = policy(shown, &[]);
            rule.masked_fields = field_set(masked);
            conceals_anything(
                &db,
                TEST_INSTANCE,
                TEST_ORG,
                "application/json",
                schema,
                &rule,
            )
            .expect("decided")
        };
        let open = Some("open-v");
        assert!(
            !conceals(open, &["id", "name"], &[]),
            "every field is shown"
        );
        assert!(
            !conceals(open, &["id", "name", "pesell"], &["pesell"]),
            "a mask of a field the schema does not have changes nothing"
        );
        assert!(conceals(open, &["id", "name"], &["name"]));
        assert!(conceals(open, &["id"], &[]), "a declared field is hidden");
        assert!(
            conceals(None, &["id", "name"], &[]),
            "without a schema a declared rule is enough"
        );
    }

    #[test]
    fn project_read_fails_closed_on_non_object_payload() {
        let p = policy(&["a"], &[]);
        let payload = Bytes::from_static(b"not json");
        let out = project_read(&p, PayloadFormat::Json, &payload, None);
        assert_eq!(out.as_ref(), b"{}");
    }

    /// `FP-reserved-bypass` (SUM/tentabus/DECYZJE-2026-09-22.md): a DLQ
    /// reader must see exactly what they would see reading the source topic
    /// - resolving a read policy on `__dlq.<topic>` must return the SAME
    /// policy as resolving it on `<topic>` directly, not `None`.
    #[test]
    fn resolve_on_a_dlq_topic_inherits_the_source_topics_read_policy() {
        let db = test_db();
        let source = "orders.created";
        let cfg = topics::create_topic(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            source,
            topics::TopicOptions::default(),
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("create source topic")
        .0;
        let dlq_topic = dlq::dlq_topic_name(source);
        topics::create_internal_topic(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            &dlq_topic,
            dlq::dlq_topic_options(&cfg),
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("create DLQ topic");

        set_policy(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            source,
            "any",
            SUBJECT_ANY,
            Direction::Read,
            &field_set(&["patient_id"]),
            &BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            BusFieldPolicyExpect::Any,
        )
        .expect("set a read policy on the source topic");

        let via_dlq = resolve(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            &dlq_topic,
            PolicySubject::Actor(ActorKind::User, "some-actor"),
            Direction::Read,
        )
        .expect("resolve on the DLQ topic")
        .expect("DLQ topic must inherit the source topic's read policy");
        assert_eq!(via_dlq.fields, field_set(&["patient_id"]));

        let via_source = resolve(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            source,
            PolicySubject::Actor(ActorKind::User, "some-actor"),
            Direction::Read,
        )
        .expect("resolve on the source topic")
        .expect("source topic has a policy");
        assert_eq!(via_dlq.fields, via_source.fields);
    }

    // ---- M5-0b: a general key's own rule -------------------------------------

    fn key_topic(db: &DbPool, topic: &str) {
        topics::create_topic(
            db,
            TEST_INSTANCE,
            TEST_ORG,
            topic,
            topics::TopicOptions::default(),
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("create topic");
    }

    fn general_key(db: &DbPool, name: &str) -> String {
        repository::create_api_key(
            db,
            &format!("{:0>64}", name),
            "sk-...x",
            name,
            "general",
            None,
            60,
        )
        .expect("general key")
        .1
    }

    fn put_rule(
        db: &DbPool,
        topic: &str,
        subject_type: &str,
        subject_id: &str,
        dir: Direction,
        fields: &[&str],
    ) {
        set_policy(
            db,
            TEST_INSTANCE,
            TEST_ORG,
            topic,
            subject_type,
            subject_id,
            dir,
            &field_set(fields),
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
            BusFieldPolicyExpect::Any,
        )
        .expect("set rule");
    }

    fn key_fields(
        db: &DbPool,
        topic: &str,
        key: &str,
        dir: Direction,
    ) -> Result<Option<BTreeSet<String>>, BusServiceError> {
        resolve(
            db,
            TEST_INSTANCE,
            TEST_ORG,
            topic,
            PolicySubject::Actor(ActorKind::ApiKey, key),
            dir,
        )
        .map(|p| p.map(|p| p.fields))
    }

    /// A rule of one key concerns only that key: hiding fields from bridge A
    /// changes nothing for key B, which stays unrestricted as before. Rules
    /// for people close the topic to a key without a rule of its own, as they
    /// did before key rules existed.
    #[test]
    fn a_rule_of_one_key_does_not_close_the_topic_to_another_key() {
        let db = test_db();
        key_topic(&db, "orders.k3");
        let key_a = general_key(&db, "bridge-d");
        let key_b = general_key(&db, "bridge-e");
        put_rule(
            &db,
            "orders.k3",
            "api_key",
            &key_a,
            Direction::Read,
            &["id"],
        );
        assert_eq!(
            key_fields(&db, "orders.k3", &key_a, Direction::Read).unwrap(),
            Some(field_set(&["id"]))
        );
        assert_eq!(
            key_fields(&db, "orders.k3", &key_b, Direction::Read).unwrap(),
            None
        );
        assert_eq!(
            key_fields(&db, "orders.k3", &key_b, Direction::Write).unwrap(),
            None
        );

        // A rule for a person: key B (no own rule, no topic-wide rule) is refused
        // for that direction only; key A keeps its own rule.
        put_rule(
            &db,
            "orders.k3",
            "user",
            "someone",
            Direction::Read,
            &["id", "name"],
        );
        let err = key_fields(&db, "orders.k3", &key_b, Direction::Read).unwrap_err();
        assert!(
            matches!(err, BusServiceError::KeyNeedsTopicWideRule { .. }),
            "{err:?}"
        );
        assert_eq!(
            key_fields(&db, "orders.k3", &key_b, Direction::Write).unwrap(),
            None
        );
        assert_eq!(
            key_fields(&db, "orders.k3", &key_a, Direction::Read).unwrap(),
            Some(field_set(&["id"]))
        );
    }

    #[test]
    fn a_keys_read_rule_does_not_leak_into_write_and_a_users_rule_is_not_the_keys() {
        let db = test_db();
        key_topic(&db, "orders.k4");
        let key = general_key(&db, "bridge-f");
        put_rule(&db, "orders.k4", "api_key", &key, Direction::Read, &["id"]);
        assert_eq!(
            key_fields(&db, "orders.k4", &key, Direction::Write).unwrap(),
            None
        );
        // A user rule that carries the same id string never applies to the key.
        put_rule(
            &db,
            "orders.k4",
            "user",
            "same-id",
            Direction::Write,
            &["a"],
        );
        let same_id = general_key(&db, "same-id");
        let err = key_fields(&db, "orders.k4", &same_id, Direction::Write).unwrap_err();
        assert!(matches!(err, BusServiceError::KeyNeedsTopicWideRule { .. }));
        let user_view = resolve(
            &db,
            TEST_INSTANCE,
            TEST_ORG,
            "orders.k4",
            PolicySubject::Actor(ActorKind::User, &key),
            Direction::Read,
        )
        .unwrap();
        assert!(user_view.is_none(), "a key's rule is not a user's");
    }

    // ---- F4 B7: mask and hash ----------------------------------------------

    fn rule(fields: &[&str], masked: &[&str], hashed: &[&str]) -> FieldPolicy {
        FieldPolicy {
            fields: field_set(fields),
            required_fields: BTreeSet::new(),
            masked_fields: field_set(masked),
            hashed_fields: field_set(hashed),
        }
    }

    #[test]
    fn the_mask_counts_unicode_characters_not_bytes() {
        // 4 characters, 8 bytes: masked whole.
        assert_eq!(mask_text("żółć"), "****");
        // 6 characters, 12 bytes: three kept, intact.
        assert_eq!(mask_text("zażółć"), "***ółć");
        // CJK: 3 bytes a character.
        assert_eq!(mask_text("山田太郎花子"), "***郎花子");
        // Emoji are 4 bytes; five of them keep the last three.
        assert_eq!(mask_text("😀😀😀😀😀"), "**😀😀😀");
        assert_eq!(mask_text("😀😀😀😀"), "****");
        // Combining marks and joiners count as characters of their own.
        assert_eq!(mask_text("e\u{301}e\u{301}x"), "**e\u{301}x");
    }

    #[test]
    fn a_rule_that_hashes_without_its_key_hides_the_hashed_fields() {
        let policy = rule(&["a", "b", "c"], &["b"], &["c"]);
        let payload = Bytes::from_static(br#"{"a":"keep","b":"masked-value","c":"secret"}"#);
        let out = project_read(&policy, PayloadFormat::Json, &payload, None);
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value, serde_json::json!({"a": "keep", "b": "*********lue"}));
    }
}
