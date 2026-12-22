// =============================================================================
// File: bus/schema_registry/mod.rs - per-kind schema operations (F3)
// =============================================================================
// SUM/tentabus/PLAN-F3.md. A topic may bind a registered, versioned schema
// subject (`bus_topics.schema_id` = subject name) and opt into
// `validation = warn | dlq` on publish. This module is the format-specific
// half: one `SchemaKindOps` implementation per `SchemaType`, structured like
// `bus::payload_format` - one submodule per kind, deliberately NO shared
// intermediate representation (an Avro sub-schema and a JSON Schema
// sub-schema have nothing in common structurally).
//
// Owner decisions (02.09.2026):
//   - `json_schema` is fully implemented here (validate, derive sub-schema
//     for field-policy read projections, version compatibility) by a
//     HAND-WRITTEN SUBSET validator with zero new dependencies. Any keyword
//     outside the supported subset is REJECTED at registration time
//     (`compile`), never silently ignored - a partial validator that skips
//     keywords would be worse than none for a compliance-facing feature.
//   - `avro` (F4 B1), `protobuf` (F4 B2) and `thrift` (F4 B3) validate
//     binary payloads and are bound to no payload format (they carry their
//     own encoding). Avro reads JSON schemas, Protobuf delegates the schema
//     text to `protobuf-parse` behind a pre-scan, Thrift has its own IDL
//     parser; all three walk payloads with their own iterative decoder.
//   - `xsd` (F4 B4) and `hl7v2_profile` (F4 B5) are a hand-written XSD subset
//     (no pure-Rust validator exists; libxml2 would be a native dependency)
//     and a JSON profile over the HL7 v2 parser. Unlike the binary kinds they
//     are bound to ONE payload format each (`required_payload_format`).
//     Both are fully implemented (validate, derive, compatibility).
//
// Everything expensive or rejectable happens in `compile` (admin time).
// `validate` runs on the publish hot path for opted-in topics only: it never
// re-parses the schema, its work is bounded by the payload size and a hard
// budget, and it may allocate scratch space proportional to the payload.
// =============================================================================

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::bus::payload_format::PayloadFormat;

mod avro;
mod hl7v2_profile;
mod json_schema;
pub(crate) use json_schema::PAYLOAD_NOT_JSON;
mod protobuf;
pub mod registry;
mod text_guard;
pub use text_guard::{Screened, Spellings, Syntax, TextRules, MAX_LISTED_SPELLINGS};
mod thrift;
mod xsd;

#[cfg(test)]
mod fixtures;

/// Hard cap on registered schema text, checked before compile and before
/// insert - an admin-supplied schema is a DoS surface (PLAN-F3 R2).
pub const MAX_SCHEMA_TEXT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaType {
    JsonSchema,
    Avro,
    Protobuf,
    Thrift,
    Xsd,
    Hl7v2Profile,
}

impl SchemaType {
    /// Every kind the registry stores, in the order the UI lists them.
    pub const ALL: [SchemaType; 6] = [
        SchemaType::JsonSchema,
        SchemaType::Avro,
        SchemaType::Protobuf,
        SchemaType::Thrift,
        SchemaType::Xsd,
        SchemaType::Hl7v2Profile,
    ];

    /// Persisted form (`bus_schema_subjects.schema_type` CHECK constraint).
    pub fn as_str(self) -> &'static str {
        match self {
            SchemaType::JsonSchema => "json_schema",
            SchemaType::Avro => "avro",
            SchemaType::Protobuf => "protobuf",
            SchemaType::Thrift => "thrift",
            SchemaType::Xsd => "xsd",
            SchemaType::Hl7v2Profile => "hl7v2_profile",
        }
    }

    /// `json_schema|avro|…` as listed in "must be one of" request errors,
    /// built from `ALL` so a new kind cannot be missing from the message.
    pub fn accepted_list() -> String {
        Self::ALL
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join("|")
    }

    pub fn parse(s: &str) -> Option<SchemaType> {
        match s {
            "json_schema" => Some(SchemaType::JsonSchema),
            "avro" => Some(SchemaType::Avro),
            "protobuf" => Some(SchemaType::Protobuf),
            "thrift" => Some(SchemaType::Thrift),
            "xsd" => Some(SchemaType::Xsd),
            "hl7v2_profile" => Some(SchemaType::Hl7v2Profile),
            _ => None,
        }
    }

    pub fn ops(self) -> &'static dyn SchemaKindOps {
        match self {
            SchemaType::JsonSchema => &json_schema::JSON_SCHEMA_OPS,
            SchemaType::Avro => &avro::AVRO_OPS,
            SchemaType::Protobuf => &protobuf::PROTOBUF_OPS,
            SchemaType::Thrift => &thrift::THRIFT_OPS,
            SchemaType::Xsd => &xsd::XSD_OPS,
            SchemaType::Hl7v2Profile => &hl7v2_profile::HL7V2_PROFILE_OPS,
        }
    }

    /// Whether the kind describes bytes of its own encoding (Avro, Protobuf,
    /// Thrift) rather than a text format a field policy can read.
    pub fn is_binary(self) -> bool {
        self.required_payload_format().is_none()
    }

    /// How a field policy reads and rewrites records of this kind: `Some` for
    /// exactly the binary kinds (F4 B6), whose bytes only the schema can name
    /// the fields of.
    pub fn field_format(self) -> Option<&'static dyn SchemaAwareFieldFormat> {
        match self {
            SchemaType::Avro => Some(&avro::AVRO_OPS),
            SchemaType::Protobuf => Some(&protobuf::PROTOBUF_OPS),
            SchemaType::Thrift => Some(&thrift::THRIFT_OPS),
            SchemaType::JsonSchema | SchemaType::Xsd | SchemaType::Hl7v2Profile => None,
        }
    }

    /// The one payload format a topic must carry to bind a subject of this
    /// kind; `None` for kinds that describe their own wire encoding
    /// (the binary ones) and so bind independently of `content_type`.
    /// `json_schema` is JSON-only today, `xsd` validates XML documents and
    /// an HL7 v2 profile validates ER7 messages.
    pub fn required_payload_format(self) -> Option<PayloadFormat> {
        match self {
            SchemaType::JsonSchema => Some(PayloadFormat::Json),
            SchemaType::Xsd => Some(PayloadFormat::Xml),
            SchemaType::Hl7v2Profile => Some(PayloadFormat::Hl7V2),
            SchemaType::Avro | SchemaType::Protobuf | SchemaType::Thrift => None,
        }
    }
}

/// Confluent-style version compatibility mode, per subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compatibility {
    None,
    /// A reader using the NEW schema can read data written under the OLD.
    Backward,
    /// A reader using the OLD schema can read data written under the NEW.
    Forward,
    Full,
}

impl Compatibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Compatibility::None => "none",
            Compatibility::Backward => "backward",
            Compatibility::Forward => "forward",
            Compatibility::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Option<Compatibility> {
        match s {
            "none" => Some(Compatibility::None),
            "backward" => Some(Compatibility::Backward),
            "forward" => Some(Compatibility::Forward),
            "full" => Some(Compatibility::Full),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    /// Schema text is not a valid schema of its declared type (malformed,
    /// unsupported keyword, unsupported draft, too large, remote `$ref`).
    Invalid(String),
    /// Payload does not conform to the compiled schema (publish path).
    Violation(String),
    /// The check gave up on a document (work budget, nesting depth) without
    /// finding it invalid, so it must not be reported as a violation: the
    /// document may well be valid.
    LimitExceeded(String),
    /// `old` -> `new` is not compatible under the requested mode.
    Incompatible(String),
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SchemaError::Invalid(m) => write!(f, "invalid schema: {m}"),
            SchemaError::Violation(m) => write!(f, "schema violation: {m}"),
            SchemaError::LimitExceeded(m) => write!(f, "schema check limit exceeded: {m}"),
            SchemaError::Incompatible(m) => write!(f, "incompatible schema change: {m}"),
        }
    }
}

/// Registration-time compiled form, opaque to callers; produced by
/// `SchemaKindOps::compile` and consumed only by the same kind's
/// `validate`. Kept as an enum (not a trait object) so the publish path can
/// hold it in an `Arc` inside a `DashMap` without extra indirection.
#[derive(Debug)]
pub enum CompiledSchema {
    JsonSchema(json_schema::Compiled),
    Avro(avro::Compiled),
    Protobuf(protobuf::Compiled),
    Thrift(thrift::Compiled),
    Xsd(xsd::Compiled),
    Hl7v2Profile(hl7v2_profile::Compiled),
}

impl CompiledSchema {
    /// Resident bytes beyond what the schema text suggests (compiled
    /// regexes and their caches, the expression arena of a Thrift schema),
    /// for cache accounting.
    pub fn extra_bytes(&self) -> usize {
        match self {
            CompiledSchema::Xsd(c) => c.extra_bytes(),
            CompiledSchema::Thrift(c) => c.extra_bytes(),
            _ => 0,
        }
    }
}

/// Work units a publish batch may spend validating all of its records, shared
/// so a batch of many hostile documents costs what its bytes justify, not
/// the per-document cap times its record count. One unit is about 10 ns.
#[derive(Debug)]
pub struct ValidationBudget {
    remaining: u64,
    /// Tenant the batch is published for; the XSD validation gate caps how
    /// many of its slots one org holds and how many of its checks may queue.
    org: String,
}

impl ValidationBudget {
    /// A batch may spend one maximal document's worth of work plus this many
    /// units per payload byte. Realistic documents use about 10 units per
    /// byte, so the allowance is generous for them and tight for payloads
    /// that are all expensive structure.
    pub const BATCH_BASE_UNITS: u64 = 50_000_000;
    pub const BATCH_UNITS_PER_BYTE: u64 = 64;

    pub fn for_batch(org: &str, payload_bytes: usize) -> ValidationBudget {
        ValidationBudget {
            org: org.to_string(),
            remaining: Self::BATCH_BASE_UNITS
                .saturating_add(Self::BATCH_UNITS_PER_BYTE.saturating_mul(payload_bytes as u64)),
        }
    }

    /// No shared limit: the kind's own per-document cap decides.
    pub fn unshared() -> ValidationBudget {
        ValidationBudget {
            org: String::new(),
            remaining: u64::MAX,
        }
    }

    pub fn org(&self) -> &str {
        &self.org
    }

    /// Units the next document may spend, at most `per_document_cap`.
    pub fn allowance(&self, per_document_cap: u64) -> u64 {
        self.remaining.min(per_document_cap)
    }

    pub fn spend(&mut self, units: u64) {
        self.remaining = self.remaining.saturating_sub(units);
    }
}

/// The single meter every expensive primitive charges. An absurd charge
/// (value length x pattern count) cannot wrap around: it simply does not fit.
#[derive(Debug)]
struct Budget {
    used: u64,
    limit: u64,
}

/// A [`Budget`] ran out: the check stopped before it could decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LimitExceeded;

impl Budget {
    fn new(limit: u64) -> Budget {
        Budget { used: 0, limit }
    }

    /// Check before commit: a charge that does not fit is refused WITHOUT
    /// being added, so `used` never exceeds `limit` and a shared batch is
    /// debited only for work that was actually allowed to run.
    fn charge(&mut self, units: u64) -> Result<(), LimitExceeded> {
        match self.used.checked_add(units) {
            Some(total) if total <= self.limit => {
                self.used = total;
                Ok(())
            }
            _ => Err(LimitExceeded),
        }
    }

    /// Units still available.
    fn remaining(&self) -> u64 {
        self.limit - self.used
    }
}

/// Longest element path a violation message carries. A document nested up to
/// `MAX_DOC_DEPTH` levels with long names would otherwise put kilobytes into
/// audit rows and DLQ headers.
pub(super) const MAX_PATH_CHARS: usize = 256;

/// `path` unchanged when short; otherwise its first two and last two
/// segments around `…`, bounded in characters whatever the names are.
pub(super) fn shorten_path(path: &str) -> String {
    if path.chars().count() <= MAX_PATH_CHARS {
        return path.to_string();
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let joined = if segments.len() > 4 {
        format!(
            "/{}/{}/…/{}/{}",
            segments[0],
            segments[1],
            segments[segments.len() - 2],
            segments[segments.len() - 1]
        )
    } else {
        path.to_string()
    };
    if joined.chars().count() <= MAX_PATH_CHARS {
        return joined;
    }
    let mut cut: String = joined.chars().take(MAX_PATH_CHARS).collect();
    cut.push('…');
    cut
}

/// Implemented once per `SchemaType`. See the module header for the split
/// between registration-time (`compile`, `check_compatibility`,
/// `derive_subschema`) and publish-time (`validate`) responsibilities.
pub trait SchemaKindOps: Send + Sync {
    /// How this format's text is screened: whether it may start with a
    /// byte-order mark and how it writes a character as an escape sequence.
    /// Text is JSON unless a kind says otherwise.
    fn text_rules(&self) -> TextRules {
        TextRules::JSON
    }

    /// Parse + compile at registration time. Everything expensive or
    /// rejectable happens here, never on the publish path. The text is
    /// screened for hidden characters (`text_guard`) before any format
    /// parser sees it, so every kind refuses the same set the same way.
    fn compile(&self, schema_text: &str) -> Result<CompiledSchema, SchemaError> {
        self.compile_screened(text_guard::screen(schema_text, self.text_rules())?)
    }

    /// The kind's own compile. It takes [`Screened`] text, which only
    /// `text_guard` can make, so it is reached through [`Self::compile`] alone.
    fn compile_screened(&self, schema_text: Screened<'_>) -> Result<CompiledSchema, SchemaError>;

    fn validate_metered(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        budget: &mut ValidationBudget,
    ) -> Result<(), SchemaError>;

    /// One document against a budget of its own.
    fn validate(&self, compiled: &CompiledSchema, payload: &[u8]) -> Result<(), SchemaError> {
        self.validate_metered(compiled, payload, &mut ValidationBudget::unshared())
    }

    /// Owner decision 1: the schema describing EXACTLY the projection a
    /// field policy's `allowed` top-level field set produces (F4's binary
    /// codecs re-encode a read against it). Output must be deterministic
    /// for the same inputs so it can be memoized by content. A stored text is
    /// screened like a new one: a version kept from before the screening
    /// existed fails here instead of passing its hidden characters on.
    fn derive_subschema(
        &self,
        schema_text: &str,
        allowed: &BTreeSet<String>,
    ) -> Result<String, SchemaError> {
        self.derive_screened(text_guard::screen(schema_text, self.text_rules())?, allowed)
    }

    /// The kind's own derivation; see [`Self::compile_screened`].
    fn derive_screened(
        &self,
        schema_text: Screened<'_>,
        allowed: &BTreeSet<String>,
    ) -> Result<String, SchemaError>;

    /// `Compatibility::None` is always `Ok`. The NEW text is screened. The OLD
    /// one is a stored version: when it holds a refused character it is
    /// compared with those characters removed (that version no longer
    /// compiles, and removing them is the correction being registered), and
    /// whatever the comparison says is still passed through
    /// `text_guard::sanitize` before it can reach the UI or the audit trail.
    fn check_compatibility(
        &self,
        old_schema_text: &str,
        new_schema_text: &str,
        mode: Compatibility,
    ) -> Result<(), SchemaError> {
        self.check_compatibility_noting(old_schema_text, new_schema_text, mode)
            .map(|_| ())
    }

    /// [`Self::check_compatibility`] that also answers the names and values
    /// (marked as `⟦U+XXXX⟧`) the stored records keep spelled with a refused
    /// character: those of the old text, in the positions where data carries a
    /// name or a value. The compatibility verdict does not decide it: a
    /// correction that passes because the characters were removed registers,
    /// but data written under the old spelling still carries it. A removal
    /// that would merge two keys of the old text into one is refused: the
    /// comparison could not tell them apart.
    fn check_compatibility_noting(
        &self,
        old_schema_text: &str,
        new_schema_text: &str,
        mode: Compatibility,
    ) -> Result<Spellings, SchemaError> {
        let rules = self.text_rules();
        let new_text = text_guard::screen(new_schema_text, rules)?;
        let old = text_guard::reveal(old_schema_text, rules);
        if text_guard::find_hidden(&old, rules).is_none() {
            self.compare_screened(old_schema_text, new_text, mode)
                .map_err(text_guard::sanitize_error)?;
            return Ok(Spellings::default());
        }
        if let Some(key) = text_guard::collapsed_key(&old, rules) {
            return Err(SchemaError::Incompatible(format!(
                "the stored previous version has the field '{}' and a field that differs from it only by \
                 invisible characters; they cannot be compared as separate fields",
                text_guard::sanitize(&key)
            )));
        }
        let cleaned = text_guard::strip_hidden(old_schema_text, rules);
        self.compare_screened(&cleaned, new_text, mode)
            .map_err(text_guard::sanitize_error)?;
        Ok(text_guard::hidden_spellings(&old, rules))
    }

    /// The names and values of a stored text that are spelled with a refused
    /// character, for a registration that compares nothing
    /// (`Compatibility::None`) but still leaves the records written under them.
    fn old_spellings(&self, old_schema_text: &str) -> Spellings {
        let rules = self.text_rules();
        let old = text_guard::reveal(old_schema_text, rules);
        text_guard::hidden_spellings(&old, rules)
    }

    /// The kind's own comparison; see [`Self::compile_screened`].
    fn compare_screened(
        &self,
        old_schema_text: &str,
        new_schema_text: Screened<'_>,
        mode: Compatibility,
    ) -> Result<(), SchemaError>;
}

/// Field policies on a topic whose messages are Avro, Protobuf or Thrift
/// (F4 B6, `SUM/tentabus/POLITYKI-POL-FORMATY.md` decision 1: a read is
/// re-encoded under a sub-schema). The payload cannot be read without the
/// schema it was written with, so unlike `payload_format::PayloadFieldFormat`
/// every call takes the writer's [`CompiledSchema`], compiled once and cached.
///
/// Addresses are the names of the TOP-LEVEL fields of the schema's root
/// record / designated message / root struct (the same level JSON, XML and
/// HL7 policies work at). Every method walks the payload with the format's own
/// strict, bounded, iterative walker (the one `validate` uses), so a record
/// that is not valid under its writer schema is an `Err` - never a guess -
/// and the caller's convention is to fail closed. An `Err` never carries a
/// payload value, only a path and a constraint. The walk is charged to the
/// caller's [`ValidationBudget`] (a publish batch, a fetch batch), so many
/// hostile records cost what their bytes justify, as in `validate_metered`.
pub trait SchemaAwareFieldFormat: Send + Sync {
    /// Names of the top-level fields the schema declares, in schema order.
    /// `Err` when the schema has no such level (an Avro root that is not a
    /// record).
    fn declared_fields(&self, compiled: &CompiledSchema) -> Result<Vec<String>, SchemaError>;

    /// The top-level fields `payload` SETS (write-path validation). Protobuf
    /// and Thrift: the fields whose tag / id is on the wire; a tag the schema
    /// does not declare is listed as `#<number>` (never a name a rule can
    /// allow). Avro, where every field is always on the wire: the fields whose
    /// value is not the field's empty value (its declared default, else `null`
    /// of a nullable union; a field with neither is always set).
    fn list_fields(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        budget: &mut ValidationBudget,
    ) -> Result<BTreeSet<String>, SchemaError>;

    /// `payload` re-encoded in the same format and protocol with only the
    /// top-level fields named in `visible` - exactly what a record written
    /// under the schema `derive_subschema(.., visible)` looks like. A field not
    /// declared by the schema is never kept (the sub-schema cannot describe it).
    fn project(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        visible: &BTreeSet<String>,
        budget: &mut ValidationBudget,
    ) -> Result<Vec<u8>, SchemaError>;

    /// The declared top-level fields whose type reaches the root type again
    /// (through unions, arrays, maps, optionals, named types, aliases and any
    /// number of other types): a value of such a field holds a nested copy of
    /// the root, with ALL its fields. A projection narrows the root only, so
    /// kept bytes of that field would carry the fields the rule hides.
    fn self_referencing_fields(
        &self,
        compiled: &CompiledSchema,
    ) -> Result<BTreeSet<String>, SchemaError>;

    /// Whether a record may carry fields its schema version does not declare
    /// (Protobuf and Thrift: a tag a newer version added, kept verbatim inside
    /// a nested message). A projection strips such fields at the root only, so
    /// a rule that shows every declared field of such a version still hides
    /// what the nested copy of the root carries (see [`leaking_field`]).
    fn carries_unknown_fields(&self) -> bool {
        false
    }

    /// What a WRITE rule that allows exactly `allowed` cannot live with, as a
    /// sentence for the administrator (`None` = nothing). Default: nothing.
    fn write_rule_obstacle(
        &self,
        _compiled: &CompiledSchema,
        _allowed: &BTreeSet<String>,
    ) -> Result<Option<String>, SchemaError> {
        Ok(None)
    }
}

/// The first field `kept` shows (or allows) that refers back to the root type
/// while another declared field is left out: the case a rule cannot cover,
/// because the nested copy of the root keeps what the rule leaves out. `None`
/// when no kept field reaches the root, or (a format whose records carry only
/// declared fields) the rule leaves nothing out. A format that can carry fields
/// the version does not declare has no such case: showing every declared field
/// leaves out whatever a newer version added.
pub fn leaking_field(
    format: &dyn SchemaAwareFieldFormat,
    compiled: &CompiledSchema,
    kept: &BTreeSet<String>,
) -> Result<Option<String>, SchemaError> {
    let declared = format.declared_fields(compiled)?;
    if !format.carries_unknown_fields() && declared.iter().all(|name| kept.contains(name)) {
        return Ok(None);
    }
    let reaching = format.self_referencing_fields(compiled)?;
    Ok(declared
        .into_iter()
        .find(|name| kept.contains(name) && reaching.contains(name)))
}

/// What a rule that shows `field` is refused with (and a sub-schema is not
/// derived with): see [`leaking_field`].
pub fn leaking_field_refusal(field: &str) -> String {
    format!(
        "field '{field}' refers back to the message itself and cannot be shown without \
         the fields the rule hides"
    )
}

/// Id of the sub-schema a reader with `kept` visible top-level fields gets
/// for the version of `subject` whose text hashes to `content_hash`
/// (`blake3(domain | org | subject | content_hash | each kept name)`, `u32`,
/// `0` - "no schema" - remapped). It is stamped into the records of the
/// projection (`FetchedRecordMeta::schema_id`) the way `schema_ref_id_for`'s
/// id is stamped into a stored record, and resolved back by
/// `BusService::schema_for_reader`. `kept` must be the fields the projection
/// really keeps (the allowed names that the version declares), so two
/// readers that see the same data share an id.
pub fn derived_ref_id_for(
    org_id: &str,
    subject: &str,
    content_hash: &str,
    kept: &BTreeSet<String>,
) -> u32 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"tentabus-derived-schema\0");
    hasher.update(org_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(subject.as_bytes());
    hasher.update(&[0]);
    hasher.update(content_hash.as_bytes());
    for name in kept {
        hasher.update(&[0]);
        hasher.update(name.as_bytes());
    }
    let digest = hasher.finalize();
    let bytes = digest.as_bytes();
    let id = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if id == 0 {
        1
    } else {
        id
    }
}

/// Node-independent, content-derived id stamped into each validated
/// record's on-disk `schema_id` (`tentaflow_bus::batch::RecordInput`):
/// `blake3(org_id | 0 | subject | 0 | content_hash)` truncated to `u32`,
/// with `0` (reserved: "no schema") remapped. Deriving from `content_hash`
/// rather than the version NUMBER is deliberate: a version number is a slot,
/// not content - delete v3 and register different text and the new v3 must
/// NOT inherit the old v3's id (already stamped on old on-disk records; a
/// consumer resolving that id would then decode the wrong schema). Content
/// addressing also means two mesh nodes registering the exact same bytes
/// under the same (subject, version) converge on the same id with no
/// coordination; a collision is caught by `UNIQUE(instance_id, org_id,
/// schema_ref_id)` and surfaces as a loud registration error, never silent
/// corruption.
///
/// Deliberately takes NO `instance_id`, unlike every other id in the bus:
/// two instances in one org that register byte-identical text under the
/// same subject derive the SAME `u32`. That is not a cross-instance leak -
/// the registry tables are keyed `(instance_id, org_id, subject, …)` and
/// the uniqueness constraint above is per-instance, so neither instance can
/// read or clobber the other's row, and a stamped id is only ever resolved
/// against its own instance's rows. Adding `instance_id` to the hash would
/// buy no isolation and would break the content-addressing property that
/// lets two mesh nodes converge without coordination.
pub fn schema_ref_id_for(org_id: &str, subject: &str, content_hash: &str) -> u32 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(org_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(subject.as_bytes());
    hasher.update(&[0]);
    hasher.update(content_hash.as_bytes());
    let digest = hasher.finalize();
    let bytes = digest.as_bytes();
    let id = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if id == 0 {
        1
    } else {
        id
    }
}

/// Hex blake3 of the schema text - `bus_schema_versions.content_hash`,
/// the dedup key that makes registration idempotent on content.
pub fn content_hash(schema_text: &str) -> String {
    blake3::hash(schema_text.as_bytes()).to_hex().to_string()
}

/// Process-global generation counter for the schema-registry validator
/// cache (PLAN-F3 §4.2). Bumped both by a local registry write
/// (`registry::register`/`set_compatibility`/`delete`) and by
/// `sync::core_materializer` applying a replicated `core.bus_schema_subject`
/// / `core.bus_schema_version` op - `BusService`'s `schema_cache` entry for
/// a subject is valid only as long as its captured generation matches this
/// counter's current value.
///
/// Originally lived in `sync::core_materializer` (the other of the two
/// writers, landed before this module's registration/mutation logic did)
/// and was moved here once this module existed, per the frozen contract:
/// `bus::mod::BusService` and `registry` both need to reach it, and this
/// module sits below both in the dependency graph.
///
/// R6 (accepted, `SUM/tentabus/PLAN-APP-PLATFORM.md`): this counter is
/// PROCESS-GLOBAL, not per-instance, unlike `schema_ref_id_for`'s content
/// hash above - a schema edit in instance A bumps the SAME counter instance
/// B reads, so it invalidates instance B's compiled-schema cache too, even
/// though instance B's schema tables were untouched. That is a deliberate
/// over-invalidation, not a bug: adding an instance dimension here would
/// only save a cache recompile on the next `publish`/`peek` after an
/// unrelated instance's schema write, and a stale-generation compile is
/// already the fallback path every cache miss takes.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Current value of [`GENERATION`] - a `BusService::schema_cache` entry is
/// still valid iff it was stamped with exactly this value.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Bumps [`GENERATION`]. `AcqRel`/`Acquire` mirrors
/// `services::bus_authorizer::{bump_acl_generation, ACL_GENERATION}` - the
/// existing precedent for a bus-related cache-invalidation counter in this
/// codebase - rather than `Relaxed`, so a reader that observes a bumped
/// generation also observes every write that happened-before the bump (the
/// row it would recompile against).
pub fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_ref_id_is_deterministic_and_never_zero() {
        let a = schema_ref_id_for("org-1", "patients", "hash-a");
        let b = schema_ref_id_for("org-1", "patients", "hash-a");
        assert_eq!(a, b);
        assert_ne!(a, 0);
        assert_ne!(a, schema_ref_id_for("org-1", "patients", "hash-b"));
        assert_ne!(a, schema_ref_id_for("org-2", "patients", "hash-a"));
    }
}
