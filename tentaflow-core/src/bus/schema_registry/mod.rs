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
        self.derive_screened(
            text_guard::screen(schema_text, self.text_rules())?,
            allowed,
        )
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

    #[test]
    fn schema_type_and_compatibility_round_trip_their_persisted_forms() {
        for t in SchemaType::ALL {
            assert_eq!(SchemaType::parse(t.as_str()), Some(t));
        }
        // `ALL` must list every variant: `BusCapabilitiesWire.schema_types` is
        // built from it, so a kind missing here could never reach that list.
        for t in SchemaType::ALL {
            match t {
                SchemaType::JsonSchema
                | SchemaType::Avro
                | SchemaType::Protobuf
                | SchemaType::Thrift
                | SchemaType::Xsd
                | SchemaType::Hl7v2Profile => {}
            }
        }
        assert_eq!(SchemaType::ALL.len(), 6);
        for c in [
            Compatibility::None,
            Compatibility::Backward,
            Compatibility::Forward,
            Compatibility::Full,
        ] {
            assert_eq!(Compatibility::parse(c.as_str()), Some(c));
        }
        assert_eq!(SchemaType::parse("xsd"), Some(SchemaType::Xsd));
        assert_eq!(
            SchemaType::parse("hl7v2_profile"),
            Some(SchemaType::Hl7v2Profile)
        );
        assert_eq!(SchemaType::parse("XSD"), None);
        assert_eq!(SchemaType::parse("hl7v2"), None);
    }

    #[test]
    fn payload_format_requirement_per_kind() {
        assert_eq!(
            SchemaType::JsonSchema.required_payload_format(),
            Some(PayloadFormat::Json)
        );
        assert_eq!(
            SchemaType::Xsd.required_payload_format(),
            Some(PayloadFormat::Xml)
        );
        assert_eq!(
            SchemaType::Hl7v2Profile.required_payload_format(),
            Some(PayloadFormat::Hl7V2)
        );
        for t in [SchemaType::Avro, SchemaType::Protobuf, SchemaType::Thrift] {
            assert_eq!(t.required_payload_format(), None);
        }
    }

    /// The dashboard explains a refused XSD or HL7 profile by matching these
    /// phrases (`schema-windows.js` `textRefusalReason`, `unprocessed.js`
    /// `plainCheckError`) and the XSD compatibility reason by
    /// `requires element 'x'`. Rewording one here without the dashboard turns
    /// a plain-language refusal back into a generic one.
    #[test]
    fn schema_error_phrases_are_stable() {
        let xsd = |body: &str| {
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
        };
        let element = r#"<xs:element name="a" type="xs:string"/>"#;
        let invalid_with = |kind: SchemaType, text: &str, phrase: &str| {
            let err = kind.ops().compile(text).unwrap_err();
            assert!(
                matches!(&err, SchemaError::Invalid(m) if m.contains(phrase)),
                "{text}: expected {phrase:?}, got {err:?}"
            );
        };
        for (text, phrase) in [
            (
                r#"{"required_fields":["MSH-1"]}"#,
                "'MSH-1' is the message's own field-separator",
            ),
            (
                r#"{"required_fields":["MSH-2"]}"#,
                "'MSH-2' is the message's own field-separator",
            ),
            (
                r#"{"required_fields":["pid5"]}"#,
                "'pid5' is not SEGMENT-N shaped",
            ),
            (
                r#"{"required_fields":["PID-0"]}"#,
                "is not a valid positive field number",
            ),
            (
                r#"{"required_fields":["PID-1000"]}"#,
                "exceeds the supported maximum of 999",
            ),
            (
                r#"{"required_fields":["PACJENT-3"]}"#,
                "'PACJENT' is not a valid 3-character segment id",
            ),
            (
                r#"{"required_segments":["pid"]}"#,
                "'pid' is not a valid 3-character segment id",
            ),
            (r#"{"required":[]}"#, "unknown field `required`"),
            (
                r#"{"required_fields":["PID-3","PID-3"]}"#,
                "required_fields lists 'PID-3' more than once",
            ),
            (
                r#"{"required_segments":["PID","PID"]}"#,
                "required_segments lists 'PID' more than once",
            ),
            (r#"{"required_fields":"x"}"#, "not a valid HL7 v2 profile"),
        ] {
            invalid_with(SchemaType::Hl7v2Profile, text, phrase);
        }
        let many: Vec<String> = (0..=512).map(|i| format!("\"PID-{}\"", i + 1)).collect();
        invalid_with(
            SchemaType::Hl7v2Profile,
            &format!("{{\"required_fields\":[{}]}}", many.join(",")),
            "entries, exceeding the 512-entry limit",
        );
        invalid_with(
            SchemaType::Hl7v2Profile,
            &format!("{{\"description\":\"{}\"}}", "x".repeat(1001)),
            "description exceeds 1000 characters",
        );
        for (body, phrase) in [
            (r#"<xs:element name="a"><xs:complexType><xs:sequence><xs:element ref="b"/></xs:sequence></xs:complexType></xs:element>"#.to_string(), " ref= is not supported"),
            (format!(r#"<xs:key name="k"/>{element}"#), "identity constraints are not supported"),
            (
                r#"<xs:element name="a"><xs:complexType><xs:complexContent/></xs:complexType></xs:element>"#.to_string(),
                "type derivation",
            ),
            (format!(r#"<xs:simpleType name="s"><xs:list itemType="xs:int"/></xs:simpleType>{element}"#), "list and union simple types are not supported"),
            (format!(r#"<xs:attribute name="x" type="xs:string"/>{element}"#), "global attributes are not supported"),
            (format!(r#"<xs:foo/>{element}"#), "xs:foo: this construct is not part of the supported XSD subset"),
            (format!(r#"<xs:element name="a" type="p:x" xmlns:p="urn:p"/>"#), "namespace declarations are only supported on xs:schema"),
            (format!(r#"<xs:element name="a" type="q:x"/>"#), "uses a namespace prefix that is not declared"),
            (format!(r#"<xs:include schemaLocation="x.xsd"/>{element}"#), "xs:include: schema composition is not supported"),
            (format!(r#"<xs:group name="g"><xs:sequence/></xs:group>{element}"#), "xs:group: named groups are not supported"),
            (
                r#"<xs:element name="a"><xs:complexType><xs:sequence><xs:any/></xs:sequence></xs:complexType></xs:element>"#.to_string(),
                "xs:any: wildcards are not supported",
            ),
            (format!(r#"<xs:notation name="n" public="p"/>{element}"#), "xs:notation: notations are not supported"),
            (r#"<xs:element name="a" type="xs:float"/>"#.to_string(), "built-in type xs:float is not supported"),
            (
                r#"<xs:element name="a"><xs:simpleType><xs:restriction base="xs:string"><xs:totalDigits value="2"/></xs:restriction></xs:simpleType></xs:element>"#.to_string(),
                "facet xs:totalDigits is not supported",
            ),
            (r#"<xs:simpleType name="s"><xs:restriction base="xs:string"/></xs:simpleType>"#.to_string(), "the schema declares no global element"),
            (
                r#"<xs:element name="a"><xs:complexType mixed="true"><xs:sequence/></xs:complexType></xs:element>"#.to_string(),
                "mixed content (mixed=\"true\") is not supported",
            ),
        ] {
            invalid_with(SchemaType::Xsd, &xsd(&body), phrase);
        }
        invalid_with(
            SchemaType::Protobuf,
            r#"syntax = "proto3"; option a.b.c = 1; message M {}"#,
            "option names with a dot are not supported",
        );
        // A pattern the engine cannot build keeps the engine's reason, in the
        // words the dashboard maps to plain language.
        for (pattern, phrase) in [
            (
                "a{2,1}",
                "regular expression: invalid repetition count range, the start must be <= the end",
            ),
            (
                "a{,3}",
                "regular expression: repetition quantifier expects a valid decimal",
            ),
            (
                "a{99999999999}",
                "regular expression: decimal literal invalid",
            ),
            (
                "[z-a]",
                "regular expression: invalid character class range, the start must be <= the end",
            ),
            (
                "a|*",
                "regular expression: repetition operator missing expression",
            ),
            (
                &format!("{}a{}", "(".repeat(40), ")".repeat(40)),
                "regular expression: exceed the maximum number of nested parentheses/brackets (32)",
            ),
        ] {
            invalid_with(
                SchemaType::Xsd,
                &xsd(&format!(
                    r#"<xs:simpleType name="t"><xs:restriction base="xs:string"><xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType><xs:element name="a" type="t"/>"#
                )),
                phrase,
            );
        }
        // `schema-windows.js` `refusalReasonOf` parses this sentence whole, for
        // every kind alike: the phrase, the code point, its name, line and column.
        for kind in SchemaType::ALL {
            let err = kind.ops().compile("{\n  \u{202E}}").unwrap_err();
            assert_eq!(
                err.to_string(),
                "invalid schema: the schema contains an invisible or direction-controlling \
                 character U+202E (RIGHT-TO-LEFT OVERRIDE) at line 2, column 3",
                "{}",
                kind.as_str()
            );
        }
        // The dashboard anchors these at the start of the sentence, so each
        // must begin with its phrase (after `invalid schema: `).
        let begins = |kind: SchemaType, text: &str, prefix: &str| {
            let err = kind.ops().compile(text).unwrap_err();
            assert!(
                matches!(&err, SchemaError::Invalid(m) if m.starts_with(prefix)),
                "{text}: expected a start of {prefix:?}, got {err:?}"
            );
        };
        for (text, prefix) in [
            (r#"{"required_fields":["MSH-1"]}"#, "hl7: "),
            (
                r#"{"required_fields":["pid5"]}"#,
                "hl7: 'pid5' is not SEGMENT-N shaped",
            ),
            (r#"{"required_fields":["PID-0"]}"#, "hl7: "),
            (r#"{"required_fields":["PID-1000"]}"#, "hl7: field number"),
            (
                r#"{"required_fields":["PID-3","PID-3"]}"#,
                "required_fields lists",
            ),
            (
                r#"{"required_segments":["PID","PID"]}"#,
                "required_segments lists",
            ),
            (r#"{"required":[]}"#, "not a valid HL7 v2 profile"),
            ("not json at all", "not a valid HL7 v2 profile"),
            (r#"["PID-3"]"#, "not a valid HL7 v2 profile"),
        ] {
            begins(SchemaType::Hl7v2Profile, text, prefix);
        }
        invalid_with(
            SchemaType::Hl7v2Profile,
            r#"["PID-3"]"#,
            "the profile must be a JSON object",
        );
        for (body, prefix) in [
            (
                r#"<xs:element name="a" type="xs:float"/>"#,
                "built-in type xs:float is not supported",
            ),
            (
                r#"<xs:element name="a"><xs:simpleType><xs:restriction base="xs:string"><xs:totalDigits value="2"/></xs:restriction></xs:simpleType></xs:element>"#,
                "facet xs:totalDigits is not supported",
            ),
            (
                r#"<xs:simpleType name="s"><xs:restriction base="xs:string"/></xs:simpleType>"#,
                "the schema declares no global element",
            ),
            (
                r#"<xs:element name="a"><xs:complexType mixed="true"><xs:sequence/></xs:complexType></xs:element>"#,
                "mixed content",
            ),
        ] {
            begins(SchemaType::Xsd, &xsd(body), prefix);
        }
        begins(
            SchemaType::Xsd,
            r#"<schema xmlns="urn:nie-xsd"><element name="a"/></schema>"#,
            "the root element must be xs:schema",
        );
        invalid_with(
            SchemaType::Xsd,
            &xsd(r#"<xs:element name="a" type="p:x" xmlns:p="urn:p"/>"#),
            "namespace declarations are only supported on xs:schema",
        );
        let other_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:other" targetNamespace="urn:mine"><xs:element name="a" type="p:x"/></xs:schema>"#;
        invalid_with(
            SchemaType::Xsd,
            other_ns,
            "belongs to namespace 'urn:other'; types from other namespaces are not supported",
        );
        invalid_with(
            SchemaType::Xsd,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><a:foo xmlns:a="urn:x"/></xs:schema>"#,
            "namespace declarations are only supported on xs:schema",
        );
        invalid_with(
            SchemaType::Xsd,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:o"><o:foo/><xs:element name="a" type="xs:string"/></xs:schema>"#,
            "element 'foo' is not in the XML Schema namespace",
        );

        // Instance-side phrases of the XSD checker the dashboard translates
        // for a message that reached the unprocessed list.
        let instance_schema = xsd(
            r#"<xs:simpleType name="s"><xs:restriction base="xs:string"><xs:minLength value="2"/><xs:maxLength value="3"/><xs:pattern value="[a-z]+"/></xs:restriction></xs:simpleType>
               <xs:simpleType name="e"><xs:restriction base="xs:string"><xs:enumeration value="x"/></xs:restriction></xs:simpleType>
               <xs:element name="r"><xs:complexType><xs:sequence>
                 <xs:element name="a" type="xs:int"/>
                 <xs:element name="b" type="s" minOccurs="0"/>
                 <xs:element name="c" type="e" minOccurs="0"/>
               </xs:sequence><xs:attribute name="id" type="xs:int" use="required"/></xs:complexType></xs:element>
               <xs:element name="u"><xs:complexType><xs:all>
                 <xs:element name="a" type="xs:string"/>
                 <xs:element name="b" type="xs:string"/>
               </xs:all></xs:complexType></xs:element>"#,
        );
        let xsd_ops = SchemaType::Xsd.ops();
        let compiled = xsd_ops.compile(&instance_schema).unwrap();
        for (payload, expected) in [
            (r#"<r id="1"><x/></r>"#, "/r/x: element is not allowed here"),
            (r#"<r id="1"/>"#, "/r: required child elements are missing"),
            (
                r#"<r id="1"><a>x</a></r>"#,
                "/r/a: value is not a valid xs:int",
            ),
            (
                r#"<r id="1"><a>1</a><b>a</b></r>"#,
                "/r/b: value is shorter than minLength",
            ),
            (
                r#"<r id="1"><a>1</a><b>abcd</b></r>"#,
                "/r/b: value is longer than maxLength",
            ),
            (
                r#"<r id="1"><a>1</a><b>ab1</b></r>"#,
                "/r/b: value does not match the pattern",
            ),
            (
                r#"<r id="1"><a>1</a><c>y</c></r>"#,
                "/r/c: value is not one of the enumerated values",
            ),
            (
                r#"<r id="x"><a>1</a></r>"#,
                "/r: attribute 'id' is not a valid xs:int",
            ),
            (
                r#"<r><a>1</a></r>"#,
                "/r: required attribute 'id' is missing",
            ),
            (
                r#"<r id="1" z="2"><a>1</a></r>"#,
                "/r: attribute 'z' is not declared",
            ),
            (
                r#"<r id="1" xsi:type="x"><a>1</a></r>"#,
                "/r: attribute 'xsi:type' is not supported (xsi:type and xsi:nil are not honoured)",
            ),
            (r#"<q/>"#, "<root>: root element 'q' is not declared"),
            (
                r#"<r id="1">text<a>1</a></r>"#,
                "/r: character data is not allowed in element-only content",
            ),
            (r#"<u><a/><a/></u>"#, "/u/a: element occurs more than once"),
            (
                r#"<u><a/></u>"#,
                "/u: required child element 'b' is missing",
            ),
            (
                r#"<r id="1"><a>1</a></r><r/>"#,
                "<root>: more than one root element",
            ),
            (
                r#"<!DOCTYPE r><r/>"#,
                "<root>: DOCTYPE declarations are not allowed",
            ),
            ("", "<root>: document has no root element"),
            (r#"<r id="1"><a>1</b></r>"#, "/r/a: not well-formed XML"),
            (
                r#"<r id="1"><a>&foo;</a></r>"#,
                "/r/a: entity references other than the five predefined ones are not supported",
            ),
        ] {
            assert!(
                matches!(
                    xsd_ops.validate(&compiled, payload.as_bytes()),
                    Err(SchemaError::Violation(ref m)) if m == expected
                ),
                "{payload}: expected {expected:?}, got {:?}",
                xsd_ops.validate(&compiled, payload.as_bytes())
            );
        }

        // Instance-side phrases of the HL7 parser.
        let hl7_ops = SchemaType::Hl7v2Profile.ops();
        let msh_only = hl7_ops.compile(r#"{"required_segments":["MSH"]}"#).unwrap();
        for (payload, expected) in [
            (
                &b"PID|1"[..],
                "hl7: message does not start with an MSH segment",
            ),
            (b"MSH", "hl7: MSH segment has no field separator"),
            (b"MSH|^~\\&|a\rP!D|1", "hl7: segment id is not valid"),
            (
                b"MSH|^~\\&|a\rPIDx",
                "hl7: a segment is missing the field separator after its id",
            ),
            (b"", "hl7: empty message"),
        ] {
            assert!(
                matches!(
                    hl7_ops.validate(&msh_only, payload),
                    Err(SchemaError::Violation(ref m)) if m == expected
                ),
                "{payload:?}: expected {expected:?}, got {:?}",
                hl7_ops.validate(&msh_only, payload)
            );
        }
        assert!(matches!(
            hl7_ops.validate(&msh_only, b"\xff\xfe"),
            Err(SchemaError::Violation(m)) if m.starts_with("hl7: not valid utf-8")
        ));

        // The Avro refusals and violations the dashboard translates
        // (`schema-windows.js` `textRefusalReason` / `incompatibilityReason`,
        // `unprocessed.js` `AVRO_PHRASES`).
        let record =
            |fields: &str| format!(r#"{{"type":"record","name":"R","fields":[{fields}]}}"#);
        let fields = |n: usize| {
            (0..n)
                .map(|i| format!(r#"{{"name":"f{i}","type":"int"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        };
        let enums = |n: usize| {
            (0..n)
                .map(|i| format!(r#"{{"type":"enum","name":"E{i}","symbols":["A"]}}"#))
                .collect::<Vec<_>>()
                .join(",")
        };
        let symbols = (0..=1024)
            .map(|i| format!("\"S{i}\""))
            .collect::<Vec<_>>()
            .join(",");
        let five_wide = (0..5)
            .map(|k| {
                format!(
                    r#"{{"name":"g{k}","type":{{"type":"record","name":"G{k}","fields":[{}]}}}}"#,
                    fields(1024)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let mut too_deep = String::from("\"int\"");
        for _ in 0..65 {
            too_deep = format!(r#"{{"type":"array","items":{too_deep}}}"#);
        }
        for (text, phrase) in [
            ("not json".to_string(), "the schema is not valid JSON"),
            ("   ".to_string(), "schema text is empty"),
            (r#"{"type":"nonsense"}"#.to_string(), "not a valid Avro schema"),
            (
                r#"{"type":"record","name":"R","fields":[1]}"#.to_string(),
                "a record lists a field that is not an object",
            ),
            (
                r#"{"type":"record","name":"R","fields":{}}"#.to_string(),
                "a record lists its fields in something that is not an array",
            ),
            (
                r#"{"type":"record","name":"A","fields":[{"name":"a","type":"A"}]}"#.to_string(),
                "the schema can never produce a value: a record contains itself without an optional branch",
            ),
            (record(&fields(1025)), "record 'R' has more than 1024 fields"),
            (
                record(&format!(r#"{{"name":"u","type":[{}]}}"#, enums(65))),
                "a union has more than 64 branches",
            ),
            (
                format!(r#"{{"type":"enum","name":"E","symbols":[{symbols}]}}"#),
                "enum 'E' has more than 1024 symbols",
            ),
            (
                r#"{"type":"fixed","name":"F","size":99999999}"#.to_string(),
                "fixed 'F' is larger than 16777216 bytes",
            ),
            (record(&five_wide), "the schema has more than 4096 types"),
            (
                record(r#"{"name":"a","type":["null","string"],"default":"x"}"#),
                "the default of field 'a' does not fit the first branch of its union",
            ),
            (
                record(r#"{"name":"a","type":"int","default":"x"}"#),
                "the default of field 'a' does not fit its type",
            ),
            (
                record(&format!(r#"{{"name":"a","type":"int","doc":"{}"}}"#, "d".repeat(4097))),
                "a doc is longer than 4096 bytes",
            ),
            (
                record(&format!(r#"{{"name":"a","type":"int","note":"{}"}}"#, "n".repeat(4097))),
                "a custom attribute is longer than 4096 bytes",
            ),
            (
                record(r#"{"name":"a","type":"int","x-tentaflow-stashed-default":1}"#),
                "a field may not use the key 'x-tentaflow-stashed-default'",
            ),
            (too_deep, "the schema is nested deeper than 64 levels"),
            (
                record(
                    r#"{"name":"a","type":{"type":"enum","name":"E","symbols":["X"]}},
                       {"name":"b","type":{"type":"enum","name":"E","symbols":["Y"]}}"#,
                ),
                "type 'E' is defined more than once",
            ),
        ] {
            invalid_with(SchemaType::Avro, &text, phrase);
        }
        let avro_ops = SchemaType::Avro.ops();
        let order = avro_ops
            .compile(&record(
                r#"{"name":"id","type":"int"},
                   {"name":"lines","type":{"type":"array","items":"string"}},
                   {"name":"status","type":{"type":"enum","name":"S","symbols":["A"]}},
                   {"name":"note","type":["null","int"]}"#,
            ))
            .unwrap();
        for (payload, expected) in [
            (&b""[..], "/id: payload ends before the value is complete"),
            (&[0, 0, 0, 0, 0][..], "<root>: bytes remain after the value"),
            (&[0xff; 11][..], "/id: int encoding is longer than 5 bytes"),
            (
                &[0x80, 0x80, 0x80, 0x80, 0x10][..],
                "/id: value does not fit the int type",
            ),
            (
                &[0, 1, 10][..],
                "/lines/[]: block byte size does not match its items",
            ),
            (
                &[0, 10, 0][..],
                "/lines/[]: block declares more items than the remaining payload can hold",
            ),
            (&[0, 0, 2][..], "/status: enum index is out of range"),
            (
                &[0, 0, 0, 6][..],
                "/note: union branch index is out of range",
            ),
            (
                &[0, 2, 100, 0][..],
                "/lines/[]: declared length exceeds the remaining payload",
            ),
            (&[0, 2, 1, 0][..], "/lines/[]: length is negative"),
            (
                &[0, 2, 4, 0xff, 0xfe, 0][..],
                "/lines/[]: string is not valid UTF-8",
            ),
        ] {
            let got = avro_ops.validate(&order, payload);
            assert!(
                matches!(&got, Err(SchemaError::Violation(m)) if m == expected),
                "{payload:?}: expected {expected:?}, got {got:?}"
            );
        }
        let boolean = avro_ops
            .compile(&record(r#"{"name":"b","type":"boolean"}"#))
            .unwrap();
        assert!(matches!(
            avro_ops.validate(&boolean, &[2]),
            Err(SchemaError::Violation(m)) if m == "/b: boolean is neither 0 nor 1"
        ));
        let list = avro_ops
            .compile(
                r#"{"type":"record","name":"L","fields":[{"name":"next","type":["null","L"]}]}"#,
            )
            .unwrap();
        let deep = [2u8; 100].iter().copied().chain([0]).collect::<Vec<u8>>();
        assert!(matches!(
            avro_ops.validate(&list, &deep),
            Err(SchemaError::LimitExceeded(m)) if m.ends_with(": value is nested too deeply to check")
        ));
        let nulls = avro_ops
            .compile(&record(
                r#"{"name":"a","type":{"type":"array","items":"null"}}"#,
            ))
            .unwrap();
        assert!(matches!(
            avro_ops.validate(&nulls, &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01, 0]),
            Err(SchemaError::LimitExceeded(m)) if m.ends_with(": document exceeds the validation work budget")
        ));
        // Compatibility reasons the dashboard names a field, type or symbol from.
        let old = record(
            r#"{"name":"a","type":"long"},{"name":"e","type":{"type":"enum","name":"S","symbols":["A","B"]}}"#,
        );
        let new = record(
            r#"{"name":"a","type":"int"},{"name":"e","type":{"type":"enum","name":"S","symbols":["A"]}}"#,
        );
        for (writer, reader, mode, phrase) in [
            (&old, &new, Compatibility::Backward, "/a: long written by the old schema cannot be read as int by the new schema"),
            (&record(r#"{"name":"a","type":"int"},{"name":"b","type":"string"}"#), &record(r#"{"name":"a","type":"int"}"#), Compatibility::Forward, "/b: the old schema requires field 'b' of record 'R', which has no default and is missing from the new schema"),
            (&old, &record(r#"{"name":"a","type":"long"},{"name":"b","type":"int"}"#), Compatibility::Backward, "/b: the new schema requires field 'b' of record 'R', which has no default and is missing from the old schema"),
            (
                &record(r#"{"name":"e","type":{"type":"enum","name":"S","symbols":["A","B"]}}"#),
                &record(r#"{"name":"e","type":{"type":"enum","name":"S","symbols":["A"]}}"#),
                Compatibility::Backward,
                "/e: enum 'S': symbol 'B' of the old schema is unknown to the new schema, which has no default symbol",
            ),
        ] {
            let got = avro_ops.check_compatibility(writer, reader, mode);
            assert!(
                matches!(&got, Err(SchemaError::Incompatible(m)) if m.contains(phrase)),
                "{mode:?}: expected {phrase:?}, got {got:?}"
            );
        }

        // The Protobuf violations and comparison reasons the dashboard translates
        // (`unprocessed.js` `PROTOBUF_PHRASES`, `schema-windows.js` `PROTO_*`; the
        // refusals are pinned by `protobuf.rs` `schema_text_refusals_are_stable`).
        let proto_ops = SchemaType::Protobuf.ops();
        let proto_schema = proto_ops
            .compile(
                "syntax = \"proto3\"; message M { int64 id = 1; string name = 2; repeated sint32 xs = 3; \
                 repeated fixed32 h = 4; Inner inner = 5; message Inner { int32 qty = 1; } }",
            )
            .unwrap();
        let closed = proto_ops
            .compile("syntax = \"proto2\"; message M { required int32 id = 1; optional K kind = 2; enum K { A = 1; } }")
            .unwrap();
        for (compiled, payload, expected) in [
            (
                &proto_schema,
                &[0x08][..],
                "/id: payload ends before the value is complete",
            ),
            (
                &proto_schema,
                &[0x00, 0x01][..],
                "<root>: field number is out of range",
            ),
            (
                &proto_schema,
                &[0xe0, 0xc2, 0x09, 0x01][..],
                "<root>: field number is in the range reserved for the protobuf implementation",
            ),
            (
                &proto_schema,
                &[0x0d, 0, 0, 0, 0][..],
                "/id: wire type does not match the type declared for the field",
            ),
            (
                &proto_schema,
                &[0x0b][..],
                "<root>: group wire types are not supported",
            ),
            (&proto_schema, &[0x0e][..], "<root>: wire type is not valid"),
            (
                &proto_schema,
                &[0x22, 0x03, 0, 0, 0][..],
                "/h: packed field does not hold a whole number of elements",
            ),
            (
                &proto_schema,
                &[0x2a, 0x06, 0x08, 0x80, 0x80, 0x80, 0x80, 0x10][..],
                "/inner/qty: value does not fit the declared type",
            ),
            (
                &proto_schema,
                &[0x12, 0x05, b'a'][..],
                "/name: declared length exceeds the remaining payload",
            ),
            (
                &proto_schema,
                &[0x12, 0x01, 0xff][..],
                "/name: string is not valid UTF-8",
            ),
            (
                &proto_schema,
                &[
                    0x08, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01,
                ][..],
                "/id: integer encoding is longer than 10 bytes or overflows 64 bits",
            ),
            (
                &closed,
                &[0x08, 0x01, 0x10, 0x09][..],
                "/kind: enum value is not declared in the closed enum",
            ),
            (&closed, &[0x10, 0x01][..], "/id: required field is missing"),
        ] {
            let got = proto_ops.validate(compiled, payload);
            assert!(
                matches!(&got, Err(SchemaError::Violation(m)) if m == expected),
                "{payload:?}: expected {expected:?}, got {got:?}"
            );
        }
        let bomb = proto_ops
            .compile("syntax = \"proto3\"; message M { repeated int32 xs = 1; }")
            .unwrap();
        let mut run = vec![0x0a, 120];
        run.extend(vec![1u8; 120]);
        let mut shared = ValidationBudget {
            org: String::new(),
            remaining: 100,
        };
        assert!(matches!(
            proto_ops.validate_metered(&bomb, &run, &mut shared),
            Err(SchemaError::LimitExceeded(m)) if m == "/xs: document exceeds the validation work budget"
        ));
        let old = "syntax = \"proto3\"; message M { int32 a = 1; E e = 2; enum E { Z = 0; } reserved 7; }";
        let proto2_old = "syntax = \"proto2\"; message M { optional int32 a = 1; optional E e = 2; enum E { A = 1; B = 2; } }";
        for (writer, reader, mode, phrase) in [
            (old, "syntax = \"proto3\"; message M { string a = 1; E e = 2; enum E { Z = 0; } }", Compatibility::Backward, "/a: int32 written by the old schema cannot be read as string by the new schema"),
            (old, "syntax = \"proto3\"; message M { int32 a = 1; string again = 7; }", Compatibility::Full, "/again: field number 7 is reserved by the old schema and cannot be used by the new one"),
            (proto2_old, "syntax = \"proto2\"; message M { optional int32 a = 1; required int64 b = 3; optional E e = 2; enum E { A = 1; B = 2; } }", Compatibility::Backward, "/b: the new schema requires field 'b' (number 3) of message 'M', which the old schema does not always write"),
            (proto2_old, "syntax = \"proto2\"; message M { optional int32 a = 1; optional E e = 2; enum E { A = 1; } }", Compatibility::Backward, "/e: enum 'E': value 2 of the old schema is unknown to the new schema, whose enum is closed"),
            ("syntax = \"proto3\"; message M { int32 a = 1; E e = 2; enum E { Z = 0; } }", proto2_old, Compatibility::Backward, "enum 'E' of the old schema accepts any number, but the enum of the new schema is closed"),
        ] {
            let got = proto_ops.check_compatibility(writer, reader, mode);
            assert!(
                matches!(&got, Err(SchemaError::Incompatible(m)) if m.contains(phrase)),
                "{mode:?}: expected {phrase:?}, got {got:?}"
            );
        }

        // The Thrift refusals, violations and comparison reasons the dashboard
        // translates (`schema-windows.js` `textRefusalReason` / `THRIFT_LIMIT_REFUSALS`,
        // `unprocessed.js` `THRIFT_PHRASES`; the whole refusal table is pinned by
        // `thrift/tests.rs` `schema_text_refusals_are_stable`).
        let thrift_ops = SchemaType::Thrift.ops();
        let many_fields: String = (1..=1025).map(|i| format!("{i}: i32 f{i}, ")).collect();
        let deep_type = format!(
            "struct S {{ 1: {}i32{} a }}",
            "list<".repeat(33),
            ">".repeat(33)
        );
        for (text, phrase) in [
            (
                r#"include "x.thrift""#.to_string(),
                "include is not supported",
            ),
            ("service S {}".to_string(), "service is not supported"),
            ("senum E {}".to_string(), "senum is not supported"),
            ("struct S { string a }".to_string(), "has no explicit id"),
            (
                "struct S { 0: string a }".to_string(),
                "has an id outside 1 to 32767",
            ),
            (
                "union U { 1: required i32 a }".to_string(),
                "cannot be required",
            ),
            (
                "struct S { 1: a.B x }".to_string(),
                "points into an included file",
            ),
            ("struct S { 1: i32 list }".to_string(), "is a reserved word"),
            (
                "struct S {} struct S {}".to_string(),
                "is defined more than once",
            ),
            (
                "struct S { 1: i32 a, 1: i32 b }".to_string(),
                "has two fields with the id 1",
            ),
            (
                "struct S { 1: i32 a, 2: i32 a }".to_string(),
                "has two fields named 'a'",
            ),
            (
                "enum E { A, A } struct S {}".to_string(),
                "has two values named 'A'",
            ),
            (
                "struct S { 1: Nope n }".to_string(),
                "is not defined in the schema",
            ),
            (
                "typedef list<A> A struct S {}".to_string(),
                "typedef 'A' refers to itself",
            ),
            (
                "struct S { 1: required S s }".to_string(),
                "the schema can never produce a value",
            ),
            (
                "enum E {}".to_string(),
                "the schema declares no struct, union or exception",
            ),
            (
                "// tentabus:struct X\nstruct S {}".to_string(),
                "the designated struct 'X' is not a top-level struct",
            ),
            (
                "// tentabus:protocol x\nstruct S {}".to_string(),
                "the comment '// tentabus:protocol' must be followed by",
            ),
            (
                "enum E { A = 2147483648 } struct S {}".to_string(),
                "does not fit a 32-bit integer",
            ),
            (
                format!("struct S {{ {many_fields} }}"),
                "has more than 1024 fields",
            ),
            (deep_type, "types are nested deeper than 32 levels"),
            ("/* open".to_string(), "a comment is never closed"),
            (
                "struct S { 1: i32 a = \"open }".to_string(),
                "a string is never closed on its line",
            ),
            (
                "struct S { 1: i32 a } \u{e9}".to_string(),
                "the schema contains a character a Thrift file cannot",
            ),
            ("struct S xsd_all {}".to_string(), "expected '{'"),
            (
                "stream S {}".to_string(),
                "is not part of the supported Thrift IDL subset",
            ),
            ("/// tentabus:struct S\nstruct S {}".to_string(), "the comment '// tentabus:struct' or '// tentabus:protocol' must be a // or # comment that starts with the directive"),
            ("/* tentabus:protocol compact */\nstruct S {}".to_string(), "must be a // or # comment that starts with the directive"),
            (format!("struct S {{}} ({} z)", (0..16).map(|i| format!("k{i}, ")).collect::<String>()), "an annotation has more than 16 entries"),
        ] {
            invalid_with(SchemaType::Thrift, &text, phrase);
        }
        let thrift_schema = thrift_ops
            .compile(
                "enum E { A } union U { 1: i32 a, 2: i32 b } \
                 // tentabus:struct M\nstruct M { 1: required i64 id, 2: list<string> xs, 3: E e, 4: U u, 5: bool ok }",
            )
            .unwrap();
        let compact = thrift_ops
            .compile("// tentabus:protocol compact\nstruct M { 1: i32 n, 2: list<i32> xs }")
            .unwrap();
        for (compiled, payload, expected) in [
            (
                &thrift_schema,
                &[][..],
                "<root>: payload ends before the value is complete",
            ),
            (
                &thrift_schema,
                &[10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..],
                "<root>: bytes remain after the value",
            ),
            (&thrift_schema, &[0][..], "/id: required field is missing"),
            (
                &thrift_schema,
                &[0x09, 0, 7][..],
                "<root>: type code is not a Thrift type",
            ),
            (
                &thrift_schema,
                &[3, 0, 1, 0][..],
                "/id: wire type does not match the type declared for the field",
            ),
            (
                &thrift_schema,
                &[2, 0, 5, 2, 10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0][..],
                "/ok: boolean is not a valid value",
            ),
            (
                &thrift_schema,
                &[
                    10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0, 2, 11, 0, 0, 0, 9, 0,
                ][..],
                "/xs: declared size exceeds the remaining payload",
            ),
            (
                &thrift_schema,
                &[
                    10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0, 2, 11, 0xff, 0xff, 0xff, 0xff, 0,
                ][..],
                "/xs: length or size is negative",
            ),
            (
                &thrift_schema,
                &[
                    10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0, 2, 8, 0, 0, 0, 1, 0, 0, 0, 1, 0,
                ][..],
                "/xs: element wire type does not match the type declared for the field",
            ),
            (
                &thrift_schema,
                &[10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 3, 0, 0, 0, 9, 0][..],
                "/e: enum value is not declared in the enum",
            ),
            (
                &thrift_schema,
                &[
                    10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 12, 0, 4, 8, 0, 1, 0, 0, 0, 1, 8, 0, 2, 0, 0,
                    0, 1, 0, 0,
                ][..],
                "/u/b: more than one member of the union is set",
            ),
            (
                &thrift_schema,
                &[
                    10, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0, 2, 11, 0, 0, 0, 1, 0, 0, 0, 2, 0xff,
                    0xfe, 0,
                ][..],
                "/xs/[]: string is not valid UTF-8",
            ),
            (
                &compact,
                &[0x15, 0xff, 0xff, 0xff, 0xff, 0x1f, 0][..],
                "/n: integer encoding is longer than allowed or overflows its type",
            ),
        ] {
            let got = thrift_ops.validate(compiled, payload);
            assert!(
                matches!(&got, Err(SchemaError::Violation(m)) if m == expected),
                "{payload:?}: expected {expected:?}, got {got:?}"
            );
        }
        let mut deep = vec![0u8];
        let nested = thrift_ops
            .compile("struct N { 1: optional N next }")
            .unwrap();
        for _ in 0..100 {
            let mut outer = vec![12, 0, 1];
            outer.append(&mut deep);
            outer.push(0);
            deep = outer;
        }
        assert!(matches!(
            thrift_ops.validate(&nested, &deep),
            Err(SchemaError::LimitExceeded(m)) if m.ends_with(": value is nested too deeply to check")
        ));
        let bool_list = thrift_ops.compile("struct S { 1: list<bool> l }").unwrap();
        let mut run = vec![15, 0, 1, 2, 0, 0, 0, 100];
        run.extend(vec![1u8; 100]);
        run.push(0);
        let mut shared = ValidationBudget {
            org: String::new(),
            remaining: 50,
        };
        assert!(matches!(
            thrift_ops.validate_metered(&bool_list, &run, &mut shared),
            Err(SchemaError::LimitExceeded(m)) if m == "/l: document exceeds the validation work budget"
        ));
        let old = "struct S { 1: i32 a, 2: E e } enum E { A, B }";
        for (writer, reader, mode, phrase) in [
            (old, "struct S { 1: string a, 2: E e } enum E { A, B }", Compatibility::Backward, "/a: i32 written by the old schema cannot be read as string by the new schema"),
            (old, "struct S { 1: i32 a, 2: E e, 3: required i32 c } enum E { A, B }", Compatibility::Backward, "/c: the new schema requires field 'c' (id 3) of struct 'S', which the old schema does not always write"),
            ("struct S { 1: required i32 a }", "struct S { 2: i32 b }", Compatibility::Forward, "/a: the old schema requires field 'a' (id 1) of struct 'S', which the new schema does not always write"),
            (old, "struct S { 1: i32 a, 2: E e } enum E { A }", Compatibility::Backward, "/e: enum 'E': value 1 of the old schema is unknown to the new schema"),
            ("struct S { 1: i32 a }", "union S { 1: i32 a }", Compatibility::Backward, "<root>: struct 'S' written by the old schema cannot be read as union 'S' by the new schema"),
            ("struct S { 1: i32 a }", "// tentabus:protocol compact\nstruct S { 1: i32 a }", Compatibility::Forward, "<root>: the old schema is written in the binary protocol, the new one in the compact protocol"),
        ] {
            let got = thrift_ops.check_compatibility(writer, reader, mode);
            assert!(
                matches!(&got, Err(SchemaError::Incompatible(m)) if m.contains(phrase)),
                "{mode:?}: expected {phrase:?}, got {got:?}"
            );
        }
        // The sentences of the stable-text refusals the dashboard recognizes
        // word for word (`schema-windows.js` `refusalHtml`, `tentabus.js`
        // `describeBusError`): pinned as text, not as the constants they come from.
        assert_eq!(
            registry::PREVIOUS_VERSION_UNREADABLE,
            "the previous version of this subject could not be checked under the current rules of its format, so it cannot be compared with the new one"
        );
        let doc_comment = SchemaType::Thrift
            .ops()
            .compile("/// tentabus:struct S\nstruct S {}")
            .unwrap_err();
        assert_eq!(
            doc_comment,
            SchemaError::Invalid(
                "the comment '// tentabus:struct' or '// tentabus:protocol' must be a // or # comment that starts with the directive (a block or doc comment, a directive in the middle of a comment or an unknown one is not read) (line 1)"
                    .to_string()
            )
        );

        // Instance-side phrases the dashboard translates for an HL7 message.
        let compiled = SchemaType::Hl7v2Profile
            .ops()
            .compile(r#"{"required_segments":["PV1"],"required_fields":["PID-3"]}"#)
            .unwrap();
        let ops = SchemaType::Hl7v2Profile.ops();
        let no_pv1 = b"MSH|^~\\&|A|B|C|D|2026||ADT^A01|1|P|2.5\rPID|1||MRN1\r";
        assert!(matches!(
            ops.validate(&compiled, no_pv1),
            Err(SchemaError::Violation(m)) if m == "required segment 'PV1' is missing"
        ));
        let empty_pid3 = b"MSH|^~\\&|A|B|C|D|2026||ADT^A01|1|P|2.5\rPID|1||\rPV1|1\r";
        assert!(matches!(
            ops.validate(&compiled, empty_pid3),
            Err(SchemaError::Violation(m)) if m == "PID-3 is required but empty or missing (segment occurrence 1)"
        ));
    }

    #[test]
    fn bump_generation_is_monotonic() {
        let before = generation();
        bump_generation();
        assert!(generation() > before);
    }
}
