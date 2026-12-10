// =============================================================================
// File: bus/schema_registry/avro.rs - Apache Avro schemas (F4 B1)
// =============================================================================
// SUM/tentabus/PLAN-F4-REST.md §B.1. `apache-avro` (ASF, no codec features)
// parses and serializes SCHEMAS; everything that touches untrusted bytes or
// decides compatibility runs on a small intermediate representation lowered
// from the parsed schema, because the library's own readers are not safe to
// put on the publish path:
//   - `from_avro_datum` allocates what the datum DECLARES (bounded only by a
//     process-global, set-once limit whose default is 512 MiB), allocates
//     `vec![0; size]` for a schema-declared `fixed`, and treats a payload that
//     ends inside a boolean or a union index as a valid null.
//   - `SchemaCompatibility::can_read` compares a `Ref` with an inline
//     definition as a type mismatch, so moving a named type's definition
//     between two fields reads as an incompatible change, and answers
//     `Partial` for "some data would fail", which registry semantics must
//     refuse.
//
// Wire format accepted by `validate`: ONE raw Avro binary datum per record
// payload, encoded with the registered schema as the writer schema. NOT
// supported (and so refused, not guessed at): Object Container Files
// (`Obj\x01` header), the Avro single-object encoding (`C3 01` + fingerprint)
// and the Confluent wire format (`00` + 4-byte schema id). A payload with any
// bytes left after the datum is a violation. Logical types are checked at
// their underlying type only (a `uuid` string is not parsed as a UUID).
//
// Resource bounds are structural, as in `xsd.rs`:
//   - `compile` first runs `prescan` on the parsed JSON, BEFORE the library
//     sees it, because `Schema::parse` multiplies memory: it clones a named
//     type's whole subtree once per name AND per alias (`register_parsed_schema`)
//     and returns a full copy for an object that merely names an already
//     parsed type `record`/`enum`/`fixed` (`parse_record` & co). The pre-scan
//     caps JSON values (`MAX_JSON_VALUES`), named definitions, aliases per
//     type and in total, fields, symbols, union branches, `fixed` size and
//     name length, and `doc` / custom-attribute strings (`MAX_ATTRIBUTE_TEXT`);
//     refuses a `record`/`enum`/`fixed` object without
//     `fields`/`symbols`/`size`, a type named like a keyword or primitive, and
//     a `"type"` that nests another type object; and bounds the clone work
//     `sum((1 + aliases) x subtree weight)` over named types by
//     `MAX_CLONE_WORK`, where a weight unit is a JSON value, an object key or
//     64 bytes of string content (so size, not just count). Worst case: 5 x 10^5
//     units, each at most ~180 bytes resident (an object entry: key `String`,
//     `Value` and map node; 64 string bytes cost less), i.e. about 90 MB of
//     transient peak. Record-field defaults are taken out of the document before the
//     library parses it (`STASHED_DEFAULT`): the library's own default check
//     is exponential on a default nested through a recursive union, and its
//     failed-default path copied every parsed type. Our `default_fits` takes
//     time proportional to the size of the default (it walks the default's
//     entries, not the record's fields) and is the only check. Type references stay small `Ref` values
//     bounded by MAX_JSON_VALUES. Nothing else in the library parse copies a
//     schema.
//   - `compile` then caps types (`MAX_SCHEMA_NODES`) and schema depth, and
//     refuses a schema that can have no value at all (a record that contains
//     itself without an optional branch).
//   - `validate` walks the datum against the lowered schema with NO per-value
//     allocation. A declared length is checked against the bytes left BEFORE
//     anything is read; an array or map block must be able to fit
//     `count x minimum encoded size` bytes (so a count bomb is a violation at
//     once); zero-width items (`null`, empty records) are charged for in one
//     step. Every value costs a unit of a `Budget` (a document cap shared by
//     a publish batch through `ValidationBudget`), nesting is capped at
//     `MAX_VALUE_DEPTH`, and running out is `LimitExceeded`, never a verdict.
//     There is no per-process gate: a check allocates nothing proportional to
//     the payload, so concurrency is bounded by the CPU budget alone.
//   - `check_compatibility` runs on the same representation under its own
//     `Budget` (`MAX_COMPAT_WORK`) with a depth cap and a bounded memo;
//     what it cannot decide in budget is `LimitExceeded`, never "compatible".
//
// Compatibility semantics (Avro schema resolution, Java `SchemaCompatibility`
// strictness): `reads(writer, reader)` holds when every datum written under
// `writer` can be read under `reader`. BACKWARD = `reads(old, new)` (a reader
// on the NEW schema reads data written under the OLD), FORWARD =
// `reads(new, old)`, FULL = both. A writer union needs EVERY branch readable;
// an enum needs every writer symbol known to the reader or a reader default;
// a reader field absent from the writer needs a default.
//
// `derive_subschema` keeps the record's allowed top-level fields and
// re-serializes through the library, hoisting the definition of a named type
// into the first kept place that mentions it (a `Ref` must never outlive its
// definition). The result is checked to compile.
//
// Violation messages are PATH + CONSTRAINT only (path = record field names,
// `[]` for array items, `{}` for map values) - never a payload value; they
// reach audit rows, warn logs and DLQ headers.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

use apache_avro::schema::{
    Alias, ArraySchema, EnumSchema, FixedSchema, InnerDecimalSchema, MapSchema, Name, RecordField,
    RecordSchema, Schema, UnionSchema, UuidSchema,
};
use serde_json::Value;

use super::{
    leaking_field, leaking_field_refusal, shorten_path, Budget, Compatibility, CompiledSchema,
    LimitExceeded, SchemaAwareFieldFormat, SchemaError, SchemaKindOps, Screened, ValidationBudget,
    MAX_SCHEMA_TEXT_BYTES,
};

const MAX_SCHEMA_NODES: usize = 4096;
const MAX_SCHEMA_DEPTH: usize = 64;
const MAX_RECORD_FIELDS: usize = 1024;
const MAX_UNION_BRANCHES: usize = 64;
const MAX_ENUM_SYMBOLS: usize = 1024;
const MAX_FIXED_SIZE: usize = 16 * 1024 * 1024;
/// Names, namespaces, aliases, field names and enum symbols. Compatibility
/// messages quote them, so the cap bounds every message.
const MAX_NAME_LEN: usize = 256;
const MAX_JSON_VALUES: usize = 50_000;
const MAX_NAMED_DEFINITIONS: usize = 4096;
const MAX_ALIASES_PER_TYPE: usize = 64;
const MAX_ALIASES_TOTAL: usize = 256;
/// `sum((1 + aliases) x JSON values of the definition)` over named types: the
/// number of value copies the library makes while registering them.
const MAX_CLONE_WORK: usize = 500_000;
/// Longest `doc` or custom-attribute string: free text the library copies once
/// per name and alias of every enclosing definition.
const MAX_ATTRIBUTE_TEXT: usize = 4096;

/// Nesting of containers (records, arrays, maps; a union adds none) a datum
/// may reach. Recursive schemas make the depth data-dependent, so it is capped
/// at check time; `a_deep_datum_needs_little_stack` pins that the walk fits a
/// small stack even in a debug build.
const MAX_VALUE_DEPTH: usize = 64;
/// Work units one document may spend: about 5 ns each, so ~0.1 s at most.
const MAX_VALIDATION_UNITS: u64 = 20_000_000;
const MAX_COMPAT_WORK: u64 = 1_000_000;
const MAX_COMPAT_DEPTH: usize = 128;
const MAX_COMPAT_MEMO: usize = 65_536;

const INFINITE: u64 = u64::MAX;

const TRUNCATED: &str = "payload ends before the value is complete";
const INT_TOO_LONG: &str = "integer encoding is longer than 10 bytes or overflows 64 bits";
const INT32_TOO_LONG: &str = "int encoding is longer than 5 bytes";
const INT_RANGE: &str = "value does not fit the int type";
const BAD_BOOLEAN: &str = "boolean is neither 0 nor 1";
const NEGATIVE_LENGTH: &str = "length is negative";
const LENGTH_EXCEEDS: &str = "declared length exceeds the remaining payload";
const BAD_UTF8: &str = "string is not valid UTF-8";
const BAD_ENUM: &str = "enum index is out of range";
const BAD_UNION: &str = "union branch index is out of range";
const BLOCK_COUNT: &str = "block declares more items than the remaining payload can hold";
const BLOCK_SIZE: &str = "block byte size does not match its items";
const TRAILING: &str = "bytes remain after the value";
const TOO_DEEP: &str = "value is nested too deeply to check";
const VALIDATION_BUDGET: &str = "document exceeds the validation work budget";
const TOO_COMPLEX: &str = "the schemas are too complex to compare; compatibility cannot be proven";

fn invalid(msg: impl Into<String>) -> SchemaError {
    SchemaError::Invalid(msg.into())
}

// =============================================================================
// Lowered schema
// =============================================================================

type NodeId = usize;

#[derive(Debug)]
struct Node {
    kind: Kind,
    /// Fewest bytes any value of this type encodes to; `INFINITE` when no
    /// finite value exists.
    min_bytes: u64,
}

#[derive(Debug)]
enum Kind {
    Null,
    Boolean,
    Int,
    Long,
    Float,
    Double,
    Bytes {
        decimal: Option<(usize, usize)>,
    },
    String,
    Fixed {
        name: String,
        /// Full names, for matching inside a union.
        full_names: FullNames,
        aliases: Vec<String>,
        size: usize,
        decimal: Option<(usize, usize)>,
    },
    Enum {
        name: String,
        full_names: FullNames,
        aliases: Vec<String>,
        symbols: Vec<String>,
        has_default: bool,
    },
    Array(NodeId),
    Map(NodeId),
    Union(Vec<NodeId>),
    Record {
        name: String,
        aliases: Vec<String>,
        fields: Vec<Field>,
        /// Field name to position, so a default object is matched entry by
        /// entry instead of field by default entry.
        index: HashMap<String, usize>,
        /// Fields without a default: a record default must supply all of them.
        required: usize,
    },
}

/// A named type's full name and the full names of its aliases.
#[derive(Debug)]
struct FullNames {
    name: String,
    aliases: Vec<String>,
}

impl FullNames {
    fn new(name: &Name, aliases: &Option<Vec<Alias>>) -> FullNames {
        FullNames {
            name: name.fullname(None),
            aliases: aliases.iter().flatten().map(|a| a.fullname(None)).collect(),
        }
    }

    /// Whether a writer type with full name `writer` is this reader type.
    fn accepts(&self, writer: &str) -> bool {
        self.name == writer || self.aliases.iter().any(|a| a == writer)
    }
}

#[derive(Debug)]
struct Field {
    name: String,
    aliases: Vec<String>,
    has_default: bool,
    node: NodeId,
}

/// What "the field is not set" is for one top-level field of a record root.
#[derive(Debug)]
enum Empty {
    /// The binary encoding of the field's empty value: its declared default,
    /// else the `null` branch of a nullable union.
    Bytes(Vec<u8>),
    /// The field has no empty value (no default, not nullable): always set.
    Always,
    /// The declared default expands past the budget of `DefaultEncoder`, so
    /// its encoding is not known; treated like `Always` (the safe side).
    TooLarge,
}

#[derive(Debug)]
pub struct Compiled {
    nodes: Vec<Node>,
    root: NodeId,
    /// The parsed schema, kept for what only a write rule needs: the defaults
    /// the lowered nodes dropped (`empties`) - and the projection.
    schema: Schema,
    /// For a record root, one entry per field, computed the first time a
    /// write rule asks (`empties`): a schema nobody writes a rule for never
    /// pays for evaluating its defaults, and a schema whose defaults expand
    /// without bound costs nothing at compile time.
    empty: OnceLock<Vec<Empty>>,
}

impl Compiled {
    fn empties(&self) -> &[Empty] {
        self.empty.get_or_init(|| root_empties(&self.schema))
    }
}

struct Lowerer<'s> {
    nodes: Vec<Node>,
    /// Full name (and alias full names) of every named type seen so far.
    named: HashMap<String, NodeId>,
    /// Field defaults, checked once every node is complete (a default may
    /// describe a record that is still being lowered).
    defaults: Vec<PendingDefault<'s>>,
}

struct PendingDefault<'s> {
    field: &'s str,
    node: NodeId,
    default: &'s Value,
}

fn alias_names(aliases: &Option<Vec<Alias>>) -> Vec<String> {
    aliases
        .iter()
        .flatten()
        .map(|a| a.name().to_string())
        .collect()
}

impl<'s> Lowerer<'s> {
    fn push(&mut self, kind: Kind) -> Result<NodeId, SchemaError> {
        if self.nodes.len() >= MAX_SCHEMA_NODES {
            return Err(invalid(format!(
                "the schema has more than {MAX_SCHEMA_NODES} types"
            )));
        }
        self.nodes.push(Node {
            kind,
            min_bytes: INFINITE,
        });
        Ok(self.nodes.len() - 1)
    }

    /// Records the definition of a named type. The parser lets a name be
    /// defined twice; a reference would then mean whichever came first.
    fn register(
        &mut self,
        full_name: String,
        aliases: &Option<Vec<Alias>>,
        id: NodeId,
    ) -> Result<(), SchemaError> {
        if self.named.insert(full_name.clone(), id).is_some() {
            return Err(invalid(format!(
                "type '{full_name}' is defined more than once"
            )));
        }
        for alias in aliases.iter().flatten() {
            let alias = alias.fullname(None);
            if self.named.insert(alias.clone(), id).is_some() {
                return Err(invalid(format!(
                    "alias '{alias}' of type '{full_name}' is also the name or alias of another type"
                )));
            }
        }
        Ok(())
    }

    fn fixed(
        &mut self,
        fixed: &'s FixedSchema,
        decimal: Option<(usize, usize)>,
    ) -> Result<NodeId, SchemaError> {
        if fixed.size > MAX_FIXED_SIZE {
            return Err(invalid(format!(
                "fixed '{}' is larger than {MAX_FIXED_SIZE} bytes",
                fixed.name.name()
            )));
        }
        let id = self.push(Kind::Fixed {
            name: fixed.name.name().to_string(),
            full_names: FullNames::new(&fixed.name, &fixed.aliases),
            aliases: alias_names(&fixed.aliases),
            size: fixed.size,
            decimal,
        })?;
        self.register(fixed.name.fullname(None), &fixed.aliases, id)?;
        Ok(id)
    }

    fn lower(&mut self, schema: &'s Schema, depth: usize) -> Result<NodeId, SchemaError> {
        if depth > MAX_SCHEMA_DEPTH {
            return Err(invalid(format!(
                "the schema is nested deeper than {MAX_SCHEMA_DEPTH} levels"
            )));
        }
        match schema {
            Schema::Null => self.push(Kind::Null),
            Schema::Boolean => self.push(Kind::Boolean),
            Schema::Int | Schema::Date | Schema::TimeMillis => self.push(Kind::Int),
            Schema::Long
            | Schema::TimeMicros
            | Schema::TimestampMillis
            | Schema::TimestampMicros
            | Schema::TimestampNanos
            | Schema::LocalTimestampMillis
            | Schema::LocalTimestampMicros
            | Schema::LocalTimestampNanos => self.push(Kind::Long),
            Schema::Float => self.push(Kind::Float),
            Schema::Double => self.push(Kind::Double),
            Schema::Bytes | Schema::BigDecimal | Schema::Uuid(UuidSchema::Bytes) => {
                self.push(Kind::Bytes { decimal: None })
            }
            Schema::String | Schema::Uuid(UuidSchema::String) => self.push(Kind::String),
            Schema::Decimal(d) => match &d.inner {
                InnerDecimalSchema::Bytes => self.push(Kind::Bytes {
                    decimal: Some((d.precision, d.scale)),
                }),
                InnerDecimalSchema::Fixed(f) => self.fixed(f, Some((d.precision, d.scale))),
            },
            Schema::Uuid(UuidSchema::Fixed(f)) | Schema::Duration(f) | Schema::Fixed(f) => {
                self.fixed(f, None)
            }
            Schema::Enum(e) => {
                if e.symbols.len() > MAX_ENUM_SYMBOLS {
                    return Err(invalid(format!(
                        "enum '{}' has more than {MAX_ENUM_SYMBOLS} symbols",
                        e.name.name()
                    )));
                }
                let id = self.push(Kind::Enum {
                    name: e.name.name().to_string(),
                    full_names: FullNames::new(&e.name, &e.aliases),
                    aliases: alias_names(&e.aliases),
                    symbols: e.symbols.clone(),
                    has_default: e.default.is_some(),
                })?;
                self.register(e.name.fullname(None), &e.aliases, id)?;
                Ok(id)
            }
            Schema::Array(ArraySchema { items, .. }) => {
                let id = self.push(Kind::Array(0))?;
                let item = self.lower(items, depth + 1)?;
                self.nodes[id].kind = Kind::Array(item);
                Ok(id)
            }
            Schema::Map(MapSchema { types, .. }) => {
                let id = self.push(Kind::Map(0))?;
                let value = self.lower(types, depth + 1)?;
                self.nodes[id].kind = Kind::Map(value);
                Ok(id)
            }
            Schema::Union(u) => {
                let branches = u.variants();
                if branches.len() > MAX_UNION_BRANCHES {
                    return Err(invalid(format!(
                        "a union has more than {MAX_UNION_BRANCHES} branches"
                    )));
                }
                let id = self.push(Kind::Union(Vec::new()))?;
                let mut lowered = Vec::with_capacity(branches.len());
                for branch in branches {
                    lowered.push(self.lower(branch, depth + 1)?);
                }
                self.nodes[id].kind = Kind::Union(lowered);
                Ok(id)
            }
            Schema::Record(r) => {
                if r.fields.len() > MAX_RECORD_FIELDS {
                    return Err(invalid(format!(
                        "record '{}' has more than {MAX_RECORD_FIELDS} fields",
                        r.name.name()
                    )));
                }
                let id = self.push(Kind::Record {
                    name: r.name.name().to_string(),
                    aliases: alias_names(&r.aliases),
                    fields: Vec::new(),
                    index: HashMap::new(),
                    required: 0,
                })?;
                self.register(r.name.fullname(None), &r.aliases, id)?;
                let mut fields = Vec::with_capacity(r.fields.len());
                for f in &r.fields {
                    let node = self.lower(&f.schema, depth + 1)?;
                    let default = f.custom_attributes.get(STASHED_DEFAULT);
                    if let Some(default) = default {
                        self.defaults.push(PendingDefault {
                            field: &f.name,
                            node,
                            default,
                        });
                    }
                    fields.push(Field {
                        name: f.name.clone(),
                        aliases: f.aliases.clone(),
                        has_default: default.is_some(),
                        node,
                    });
                }
                if let Kind::Record {
                    fields: slot,
                    index: names,
                    required: count,
                    ..
                } = &mut self.nodes[id].kind
                {
                    *names = fields
                        .iter()
                        .enumerate()
                        .map(|(i, f)| (f.name.clone(), i))
                        .collect();
                    *count = fields.iter().filter(|f| !f.has_default).count();
                    *slot = fields;
                }
                Ok(id)
            }
            Schema::Ref { name } => {
                self.named
                    .get(&name.fullname(None))
                    .copied()
                    .ok_or_else(|| {
                        invalid(format!(
                            "type '{}' is used before it is defined",
                            name.fullname(None)
                        ))
                    })
            }
        }
    }
}

impl Lowerer<'_> {
    /// The parser checks a union default against ANY branch and a fixed default
    /// not at all; Avro uses the FIRST branch (spec 1.11/1.12), and a default of
    /// the wrong kind, range or length would only surface when a reader fills
    /// the field.
    fn check_defaults(&self) -> Result<(), SchemaError> {
        for pending in &self.defaults {
            if !default_fits(&self.nodes, pending.node, pending.default, 0) {
                let target = if matches!(self.nodes[pending.node].kind, Kind::Union(_)) {
                    "the first branch of its union"
                } else {
                    "its type"
                };
                return Err(invalid(format!(
                    "the default of field '{}' does not fit {target}",
                    pending.field
                )));
            }
        }
        Ok(())
    }
}

/// Whether a JSON default is a valid value of the node's type (a union: of its
/// first branch). A record default may omit a field that has its own default.
fn default_fits(nodes: &[Node], id: NodeId, default: &Value, depth: usize) -> bool {
    if depth > MAX_SCHEMA_DEPTH * 2 {
        return false;
    }
    match &nodes[id].kind {
        Kind::Null => default.is_null(),
        Kind::Boolean => default.is_boolean(),
        Kind::Int => default.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
        Kind::Long => default.as_i64().is_some(),
        Kind::Float | Kind::Double => default.is_number(),
        Kind::Bytes { .. } | Kind::String => default.is_string(),
        // A string of code points 0-255, one per byte.
        Kind::Fixed { size, .. } => default
            .as_str()
            .is_some_and(|s| s.chars().all(|c| u32::from(c) <= 0xff) && s.chars().count() == *size),
        Kind::Enum { symbols, .. } => default
            .as_str()
            .is_some_and(|s| symbols.iter().any(|symbol| symbol == s)),
        Kind::Array(item) => default.as_array().is_some_and(|items| {
            items
                .iter()
                .all(|v| default_fits(nodes, *item, v, depth + 1))
        }),
        Kind::Map(value) => default.as_object().is_some_and(|entries| {
            entries
                .values()
                .all(|v| default_fits(nodes, *value, v, depth + 1))
        }),
        // A union adds no nesting of its own: its first branch is never a union.
        Kind::Union(branches) => branches
            .first()
            .is_some_and(|first| default_fits(nodes, *first, default, depth)),
        // Walks the default's entries, not the fields: a default is checked in
        // time proportional to its own size, however many fields the record
        // has. Keys that name no field are ignored.
        Kind::Record {
            fields,
            index,
            required,
            ..
        } => default.as_object().is_some_and(|entries| {
            let mut supplied = 0;
            for (key, value) in entries {
                let Some(&at) = index.get(key) else { continue };
                let field = &fields[at];
                if !default_fits(nodes, field.node, value, depth + 1) {
                    return false;
                }
                if !field.has_default {
                    supplied += 1;
                }
            }
            supplied == *required
        }),
    }
}

/// Smallest encoded size per type, as a fixpoint (types may refer to
/// themselves). A type left at `INFINITE` has no finite value.
fn compute_min_bytes(nodes: &mut [Node]) {
    for pass in 0..=nodes.len() {
        let mut changed = false;
        for i in (0..nodes.len()).rev() {
            let min = match &nodes[i].kind {
                Kind::Null => 0,
                Kind::Boolean | Kind::Int | Kind::Long | Kind::Bytes { .. } | Kind::String => 1,
                Kind::Enum { .. } | Kind::Array(_) | Kind::Map(_) => 1,
                Kind::Float => 4,
                Kind::Double => 8,
                Kind::Fixed { size, .. } => *size as u64,
                Kind::Union(branches) => branches
                    .iter()
                    .map(|b| nodes[*b].min_bytes)
                    .min()
                    .map_or(INFINITE, |m| m.saturating_add(1)),
                Kind::Record { fields, .. } => fields
                    .iter()
                    .fold(0u64, |sum, f| sum.saturating_add(nodes[f.node].min_bytes)),
            };
            if min < nodes[i].min_bytes {
                nodes[i].min_bytes = min;
                changed = true;
            }
        }
        if !changed || pass == nodes.len() {
            break;
        }
    }
}

/// Names a type may not take: a definition named like a keyword or a primitive
/// is shadowed or confused by the parser (`{"type": "record"}` then means "the
/// type named record").
const RESERVED_NAMES: [&str; 14] = [
    "null", "boolean", "int", "long", "float", "double", "bytes", "string", "record", "error",
    "enum", "fixed", "array", "map",
];

#[derive(Default)]
struct Prescan {
    named: usize,
    aliases: usize,
    clone_work: usize,
}

/// Size of a JSON value in clone-work units: a value or a key is one unit and
/// every 64 bytes of string content one more, so a few huge strings weigh what
/// they cost to copy rather than what they count as.
fn count_values(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(count_values).sum::<usize>(),
        Value::Object(map) => {
            1 + map
                .iter()
                .map(|(key, v)| 2 + key.len() / 64 + count_values(v))
                .sum::<usize>()
        }
        Value::String(text) => 1 + text.len() / 64,
        _ => 1,
    }
}

/// Keys the parser reads itself; anything else on a definition, field, array
/// or map object is a custom attribute the library keeps and copies verbatim.
const STRUCTURAL_KEYS: [&str; 12] = [
    "type",
    "name",
    "namespace",
    "aliases",
    "fields",
    "symbols",
    "size",
    "default",
    "items",
    "values",
    "precision",
    "scale",
];

fn check_text_len(what: &str, text: &str) -> Result<(), SchemaError> {
    if text.len() > MAX_ATTRIBUTE_TEXT {
        return Err(invalid(format!(
            "a {what} is longer than {MAX_ATTRIBUTE_TEXT} bytes"
        )));
    }
    Ok(())
}

fn check_attribute_strings(value: &Value) -> Result<(), SchemaError> {
    match value {
        Value::String(text) => check_text_len("custom attribute", text),
        Value::Array(items) => items.iter().try_for_each(check_attribute_strings),
        Value::Object(map) => map.iter().try_for_each(|(key, v)| {
            check_text_len("custom attribute", key)?;
            check_attribute_strings(v)
        }),
        _ => Ok(()),
    }
}

/// The free text of a schema object: `doc` and custom attributes.
fn check_annotations(map: &serde_json::Map<String, Value>) -> Result<(), SchemaError> {
    for (key, value) in map {
        if key == "doc" {
            if let Value::String(doc) = value {
                check_text_len("doc", doc)?;
            }
        } else if !STRUCTURAL_KEYS.contains(&key.as_str()) {
            check_text_len("custom attribute", key)?;
            check_attribute_strings(value)?;
        }
    }
    Ok(())
}

fn check_name_len(what: &str, name: &str) -> Result<(), SchemaError> {
    if name.len() > MAX_NAME_LEN {
        return Err(invalid(format!(
            "a {what} is longer than {MAX_NAME_LEN} bytes"
        )));
    }
    Ok(())
}

/// Where a record field's `default` waits while the library parses the schema.
/// `Schema::parse` checks every default itself by resolving the value against
/// the field type, and for a union that resolves the value twice per level, so
/// a default nested through a recursive union takes 2^depth. The parsed
/// schema keeps the default as this custom attribute; `default_fits` is the
/// only check (linear in the default's size), and a projection writes the key back as `default`.
const STASHED_DEFAULT: &str = "x-tentaflow-stashed-default";

/// Renames the `from` key of every record field in a schema document to `to`
/// (the document is walked by its structure, not searched). A field that
/// already has a `to` key is refused: the name is ours.
fn rename_field_key(value: &mut Value, from: &str, to: &str) -> Result<(), SchemaError> {
    match value {
        Value::Array(branches) => branches
            .iter_mut()
            .try_for_each(|b| rename_field_key(b, from, to)),
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str).map(str::to_owned);
            match kind.as_deref() {
                Some("record" | "error") => {
                    let Some(Value::Array(fields)) = map.get_mut("fields") else {
                        return Ok(());
                    };
                    for field in fields {
                        let Some(field) = field.as_object_mut() else {
                            continue;
                        };
                        if field.contains_key(to) {
                            return Err(invalid(format!("a field may not use the key '{to}'")));
                        }
                        if let Some(moved) = field.remove(from) {
                            field.insert(to.to_string(), moved);
                        }
                        if let Some(ty) = field.get_mut("type") {
                            rename_field_key(ty, from, to)?;
                        }
                    }
                    Ok(())
                }
                Some("array") => map
                    .get_mut("items")
                    .map_or(Ok(()), |v| rename_field_key(v, from, to)),
                Some("map") => map
                    .get_mut("values")
                    .map_or(Ok(()), |v| rename_field_key(v, from, to)),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

/// Structural checks on the JSON, run before the library parses it (see the
/// header for why). It follows the shapes the library accepts, and leaves
/// anything it does not recognise to the library to refuse.
fn prescan(root: &Value) -> Result<(), SchemaError> {
    if count_values(root) > MAX_JSON_VALUES {
        return Err(invalid(format!(
            "the schema has more than {MAX_JSON_VALUES} JSON values"
        )));
    }
    Prescan::default().schema(root)
}

impl Prescan {
    fn schema(&mut self, value: &Value) -> Result<(), SchemaError> {
        match value {
            Value::String(name) => check_name_len("type name", name),
            Value::Array(branches) => {
                if branches.len() > MAX_UNION_BRANCHES {
                    return Err(invalid(format!(
                        "a union has more than {MAX_UNION_BRANCHES} branches"
                    )));
                }
                branches.iter().try_for_each(|b| self.schema(b))
            }
            Value::Object(map) => match map.get("type") {
                Some(Value::String(kind)) => match kind.as_str() {
                    "record" | "error" => self.record(value, map),
                    "enum" => self.enumeration(value, map),
                    "fixed" => self.fixed(value, map),
                    "array" => {
                        check_annotations(map)?;
                        map.get("items").map_or(Ok(()), |v| self.schema(v))
                    }
                    "map" => {
                        check_annotations(map)?;
                        map.get("values").map_or(Ok(()), |v| self.schema(v))
                    }
                    other => check_name_len("type name", other),
                },
                Some(Value::Object(_) | Value::Array(_)) => Err(invalid(
                    "a type object may not hold another type in its 'type'",
                )),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Checks shared by every named definition; returns its display name.
    fn named<'v>(
        &mut self,
        value: &Value,
        map: &'v serde_json::Map<String, Value>,
    ) -> Result<&'v str, SchemaError> {
        let name = map.get("name").and_then(Value::as_str).unwrap_or("?");
        check_name_len("type name", name)?;
        check_annotations(map)?;
        if let Some(Value::String(namespace)) = map.get("namespace") {
            check_name_len("namespace", namespace)?;
        }
        let last = name.rsplit('.').next().unwrap_or(name);
        if RESERVED_NAMES.contains(&last) {
            return Err(invalid(format!("a type cannot be named '{last}'")));
        }
        self.named += 1;
        if self.named > MAX_NAMED_DEFINITIONS {
            return Err(invalid(format!(
                "the schema defines more than {MAX_NAMED_DEFINITIONS} named types"
            )));
        }
        let mut aliases = 0;
        if let Some(Value::Array(list)) = map.get("aliases") {
            aliases = list.len();
            if aliases > MAX_ALIASES_PER_TYPE {
                return Err(invalid(format!(
                    "type '{name}' has more than {MAX_ALIASES_PER_TYPE} aliases"
                )));
            }
            self.aliases += aliases;
            if self.aliases > MAX_ALIASES_TOTAL {
                return Err(invalid(format!(
                    "the schema has more than {MAX_ALIASES_TOTAL} aliases"
                )));
            }
            for alias in list.iter().filter_map(Value::as_str) {
                check_name_len("alias", alias)?;
            }
        }
        self.clone_work = self
            .clone_work
            .saturating_add((1 + aliases).saturating_mul(count_values(value)));
        if self.clone_work > MAX_CLONE_WORK {
            return Err(invalid(format!(
                "type '{name}' and its aliases make the schema too expensive to parse"
            )));
        }
        Ok(name)
    }

    fn record(
        &mut self,
        value: &Value,
        map: &serde_json::Map<String, Value>,
    ) -> Result<(), SchemaError> {
        let name = self.named(value, map)?;
        let Some(fields) = map.get("fields") else {
            return Err(invalid(format!("record '{name}' has no fields")));
        };
        let Some(fields) = fields.as_array() else {
            return Err(invalid(
                "a record lists its fields in something that is not an array",
            ));
        };
        if fields.len() > MAX_RECORD_FIELDS {
            return Err(invalid(format!(
                "record '{name}' has more than {MAX_RECORD_FIELDS} fields"
            )));
        }
        for field in fields {
            let Some(field) = field.as_object() else {
                return Err(invalid("a record lists a field that is not an object"));
            };
            if let Some(Value::String(field_name)) = field.get("name") {
                check_name_len("field name", field_name)?;
            }
            check_annotations(field)?;
            if let Some(ty) = field.get("type") {
                self.schema(ty)?;
            }
        }
        Ok(())
    }

    fn enumeration(
        &mut self,
        value: &Value,
        map: &serde_json::Map<String, Value>,
    ) -> Result<(), SchemaError> {
        let name = self.named(value, map)?;
        let Some(Value::Array(symbols)) = map.get("symbols") else {
            return Err(invalid(format!("enum '{name}' has no symbols")));
        };
        if symbols.len() > MAX_ENUM_SYMBOLS {
            return Err(invalid(format!(
                "enum '{name}' has more than {MAX_ENUM_SYMBOLS} symbols"
            )));
        }
        symbols
            .iter()
            .filter_map(Value::as_str)
            .try_for_each(|symbol| check_name_len("enum symbol", symbol))
    }

    fn fixed(
        &mut self,
        value: &Value,
        map: &serde_json::Map<String, Value>,
    ) -> Result<(), SchemaError> {
        let name = self.named(value, map)?;
        match map.get("size") {
            None => Err(invalid(format!("fixed '{name}' has no size"))),
            Some(size) => match size.as_u64() {
                Some(size) if size <= MAX_FIXED_SIZE as u64 => Ok(()),
                Some(_) => Err(invalid(format!(
                    "fixed '{name}' is larger than {MAX_FIXED_SIZE} bytes"
                ))),
                None => Err(invalid(format!(
                    "fixed '{name}' has a size that is not a non-negative integer"
                ))),
            },
        }
    }
}

fn parse_text(schema_text: &str) -> Result<Compiled, SchemaError> {
    if schema_text.len() > MAX_SCHEMA_TEXT_BYTES {
        return Err(invalid(format!(
            "schema text is {} bytes, exceeding the {MAX_SCHEMA_TEXT_BYTES}-byte limit",
            schema_text.len()
        )));
    }
    if schema_text.trim().is_empty() {
        return Err(invalid("schema text is empty"));
    }
    let mut value: Value = serde_json::from_str(schema_text)
        .map_err(|e| invalid(format!("the schema is not valid JSON: {e}")))?;
    prescan(&value)?;
    rename_field_key(&mut value, "default", STASHED_DEFAULT)?;
    let schema =
        Schema::parse(&value).map_err(|e| invalid(format!("not a valid Avro schema: {e}")))?;
    drop(value);
    let mut lowerer = Lowerer {
        nodes: Vec::new(),
        named: HashMap::new(),
        defaults: Vec::new(),
    };
    let root = lowerer.lower(&schema, 0)?;
    lowerer.check_defaults()?;
    let mut nodes = std::mem::take(&mut lowerer.nodes);
    compute_min_bytes(&mut nodes);
    if nodes[root].min_bytes == INFINITE {
        return Err(invalid(
            "the schema can never produce a value: a record contains itself without an optional \
             branch (a union with null, an array or a map)",
        ));
    }
    Ok(Compiled {
        nodes,
        root,
        schema,
        empty: OnceLock::new(),
    })
}

// =============================================================================
// Empty values (what "the field is not set" means in Avro)
// =============================================================================

fn put_long(out: &mut Vec<u8>, value: i64) {
    let mut n = ((value << 1) ^ (value >> 63)) as u64;
    while n >= 0x80 {
        out.push((n as u8 & 0x7f) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_long(out, bytes.len() as i64);
    out.extend_from_slice(bytes);
}

/// A JSON string of code points 0-255 as the bytes they stand for (the Avro
/// JSON form of `bytes` and `fixed`).
fn latin1_bytes(text: &str) -> Option<Vec<u8>> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).ok())
        .collect()
}

/// Work one top-level field's default may cost to evaluate before the field
/// is given up on as `Empty::TooLarge`: encoding steps and bytes of output.
/// A default that is legitimately larger than 64 KiB of Avro is not a default
/// a write rule can compare a record's bytes with.
const MAX_DEFAULT_STEPS: usize = 20_000;
const MAX_DEFAULT_BYTES: usize = 64 * 1024;
/// The same for all the fields of a root together.
const MAX_DEFAULT_STEPS_TOTAL: usize = 500_000;

/// Encodes JSON defaults. Filling a record default with its fields' OWN
/// defaults can multiply: `R0{a: R1 default {}, b: R1 default {}}` and so on
/// down a chain encodes every level twice, `2^depth` leaves from a text of a
/// few kilobytes. The budget bounds steps and output; the memo makes a field's
/// own default cost one encoding however many times a type is reached.
struct DefaultEncoder<'s> {
    definitions: &'s HashMap<String, &'s Schema>,
    /// Steps and output allowed for the field being evaluated.
    steps_left: usize,
    total_left: usize,
    /// Set when a budget ran out: the answer of the field is `TooLarge`, not
    /// "the default does not fit".
    exceeded: bool,
    /// Encoding of the own default of a record field, by the address of the
    /// field in the (immutable, borrowed) schema.
    memo: HashMap<usize, Vec<u8>>,
}

impl<'s> DefaultEncoder<'s> {
    fn new(definitions: &'s HashMap<String, &'s Schema>) -> Self {
        DefaultEncoder {
            definitions,
            steps_left: 0,
            total_left: MAX_DEFAULT_STEPS_TOTAL,
            exceeded: false,
            memo: HashMap::new(),
        }
    }

    /// The encoding of `default` as a value of `schema`: `Ok` when it fits,
    /// `Err(true)` when a budget ran out, `Err(false)` when it does not fit.
    fn field_default(&mut self, schema: &Schema, default: &Value) -> Result<Vec<u8>, bool> {
        self.steps_left = MAX_DEFAULT_STEPS.min(self.total_left);
        self.exceeded = self.total_left == 0;
        let before = self.steps_left;
        let mut out = Vec::new();
        let fits = !self.exceeded && self.encode(schema, default, &mut out, 0);
        self.total_left = self.total_left.saturating_sub(before - self.steps_left);
        match (fits, self.exceeded) {
            (true, _) => Ok(out),
            (false, exceeded) => Err(exceeded),
        }
    }

    fn charge(&mut self, out_len: usize) -> bool {
        if self.steps_left == 0 || out_len > MAX_DEFAULT_BYTES {
            self.exceeded = true;
            return false;
        }
        self.steps_left -= 1;
        true
    }

    /// The binary encoding of a JSON default under `schema` (a union: under
    /// its first branch). `false` when the default does not fit or a budget ran
    /// out (`exceeded` tells which); validated defaults always fit, so the
    /// first is only the guard of a function that must not panic.
    fn encode(&mut self, schema: &Schema, value: &Value, out: &mut Vec<u8>, depth: usize) -> bool {
        if depth > MAX_SCHEMA_DEPTH * 2 || !self.charge(out.len()) {
            return false;
        }
        match schema {
            Schema::Null => value.is_null(),
            Schema::Boolean => match value.as_bool() {
                Some(b) => {
                    out.push(u8::from(b));
                    true
                }
                None => false,
            },
            Schema::Int
            | Schema::Date
            | Schema::TimeMillis
            | Schema::Long
            | Schema::TimeMicros
            | Schema::TimestampMillis
            | Schema::TimestampMicros
            | Schema::TimestampNanos
            | Schema::LocalTimestampMillis
            | Schema::LocalTimestampMicros
            | Schema::LocalTimestampNanos => match value.as_i64() {
                Some(n) => {
                    put_long(out, n);
                    true
                }
                None => false,
            },
            Schema::Float => match value.as_f64() {
                Some(n) => {
                    out.extend_from_slice(&(n as f32).to_le_bytes());
                    true
                }
                None => false,
            },
            Schema::Double => match value.as_f64() {
                Some(n) => {
                    out.extend_from_slice(&n.to_le_bytes());
                    true
                }
                None => false,
            },
            Schema::Bytes
            | Schema::BigDecimal
            | Schema::Uuid(UuidSchema::Bytes)
            | Schema::Decimal(apache_avro::schema::DecimalSchema {
                inner: InnerDecimalSchema::Bytes,
                ..
            }) => match value.as_str().and_then(latin1_bytes) {
                Some(bytes) => {
                    put_bytes(out, &bytes);
                    true
                }
                None => false,
            },
            Schema::String | Schema::Uuid(UuidSchema::String) => match value.as_str() {
                Some(text) => {
                    put_bytes(out, text.as_bytes());
                    true
                }
                None => false,
            },
            Schema::Fixed(f)
            | Schema::Uuid(UuidSchema::Fixed(f))
            | Schema::Duration(f)
            | Schema::Decimal(apache_avro::schema::DecimalSchema {
                inner: InnerDecimalSchema::Fixed(f),
                ..
            }) => match value.as_str().and_then(latin1_bytes) {
                Some(bytes) if bytes.len() == f.size => {
                    out.extend_from_slice(&bytes);
                    true
                }
                _ => false,
            },
            Schema::Enum(e) => match value
                .as_str()
                .and_then(|s| e.symbols.iter().position(|symbol| symbol == s))
            {
                Some(index) => {
                    put_long(out, index as i64);
                    true
                }
                None => false,
            },
            Schema::Array(a) => match value.as_array() {
                Some(items) => {
                    if !items.is_empty() {
                        put_long(out, items.len() as i64);
                        for item in items {
                            if !self.encode(&a.items, item, out, depth + 1) {
                                return false;
                            }
                        }
                    }
                    put_long(out, 0);
                    true
                }
                None => false,
            },
            Schema::Map(m) => match value.as_object() {
                Some(entries) => {
                    if !entries.is_empty() {
                        put_long(out, entries.len() as i64);
                        for (key, item) in entries {
                            put_bytes(out, key.as_bytes());
                            if !self.encode(&m.types, item, out, depth + 1) {
                                return false;
                            }
                        }
                    }
                    put_long(out, 0);
                    true
                }
                None => false,
            },
            Schema::Union(u) => match u.variants().first() {
                Some(first) => {
                    put_long(out, 0);
                    self.encode(first, value, out, depth)
                }
                None => false,
            },
            Schema::Record(r) => match value.as_object() {
                Some(entries) => r.fields.iter().all(|field| match entries.get(&field.name) {
                    Some(item) => self.encode(&field.schema, item, out, depth + 1),
                    None => self.own_default(field, out, depth + 1),
                }),
                None => false,
            },
            Schema::Ref { name } => match self.definitions.get(&name.fullname(None)) {
                Some(definition) => self.encode(definition, value, out, depth + 1),
                None => false,
            },
        }
    }

    /// A record field the default object leaves out takes its own default,
    /// encoded once and appended from the memo afterwards.
    fn own_default(&mut self, field: &RecordField, out: &mut Vec<u8>, depth: usize) -> bool {
        let Some(default) = field.custom_attributes.get(STASHED_DEFAULT) else {
            return false;
        };
        let key = std::ptr::from_ref(field) as usize;
        if let Some(known) = self.memo.get(&key) {
            if out.len() + known.len() > MAX_DEFAULT_BYTES {
                self.exceeded = true;
                return false;
            }
            out.extend_from_slice(known);
            return true;
        }
        let mut sub = Vec::new();
        if !self.encode(&field.schema, default, &mut sub, depth) {
            return false;
        }
        if out.len() + sub.len() > MAX_DEFAULT_BYTES {
            self.exceeded = true;
            return false;
        }
        out.extend_from_slice(&sub);
        self.memo.insert(key, sub);
        true
    }
}

/// `Compiled::empty` of the root record of `schema` (nothing for another root).
fn root_empties(schema: &Schema) -> Vec<Empty> {
    let Schema::Record(root) = schema else {
        return Vec::new();
    };
    let mut definitions = HashMap::new();
    collect_definitions(schema, &mut definitions);
    let mut encoder = DefaultEncoder::new(&definitions);
    root.fields
        .iter()
        .map(|field| {
            if let Some(default) = field.custom_attributes.get(STASHED_DEFAULT) {
                return match encoder.field_default(&field.schema, default) {
                    Ok(bytes) => Empty::Bytes(bytes),
                    Err(true) => Empty::TooLarge,
                    Err(false) => Empty::Always,
                };
            }
            if let Schema::Union(u) = &field.schema {
                if let Some(null) = u.variants().iter().position(|b| matches!(b, Schema::Null)) {
                    let mut out = Vec::new();
                    put_long(&mut out, null as i64);
                    return Empty::Bytes(out);
                }
            }
            Empty::Always
        })
        .collect()
}

// =============================================================================
// Validation
// =============================================================================

enum Fail {
    Violation(&'static str),
    Limit(&'static str),
}

impl From<LimitExceeded> for Fail {
    fn from(_: LimitExceeded) -> Fail {
        Fail::Limit(VALIDATION_BUDGET)
    }
}

enum Seg<'a> {
    Field(&'a str),
    Item,
    Entry,
}

fn render_path(path: &[Seg<'_>]) -> String {
    if path.is_empty() {
        return "<root>".to_string();
    }
    let mut out = String::new();
    for seg in path {
        out.push('/');
        match seg {
            Seg::Field(name) => out.push_str(name),
            Seg::Item => out.push_str("[]"),
            Seg::Entry => out.push_str("{}"),
        }
    }
    out
}

struct Walker<'a> {
    nodes: &'a [Node],
    data: &'a [u8],
    pos: usize,
    budget: &'a mut Budget,
    path: Vec<Seg<'a>>,
}

type Walk<T> = Result<T, Fail>;

impl<'a> Walker<'a> {
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Walk<&'a [u8]> {
        if n > self.remaining() {
            return Err(Fail::Violation(TRUNCATED));
        }
        let bytes = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(bytes)
    }

    /// A zig-zag varint of at most `max_bytes` bytes: ten for a long, five for
    /// an int, an enum index or a union index (Java's `readInt` stops there).
    fn varint(&mut self, max_bytes: usize) -> Walk<u64> {
        let too_long = if max_bytes == 10 {
            INT_TOO_LONG
        } else {
            INT32_TOO_LONG
        };
        let mut value = 0u64;
        for i in 0..max_bytes {
            let byte = *self.data.get(self.pos).ok_or(Fail::Violation(TRUNCATED))?;
            self.pos += 1;
            // The tenth byte may only carry bit 63.
            if i == 9 && byte > 1 {
                return Err(Fail::Violation(INT_TOO_LONG));
            }
            value |= u64::from(byte & 0x7f) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Fail::Violation(too_long))
    }

    fn long(&mut self) -> Walk<i64> {
        let n = self.varint(10)?;
        Ok(((n >> 1) as i64) ^ -((n & 1) as i64))
    }

    /// An `int`, enum index or union index: the value may still be out of the
    /// i32 range, which the caller checks.
    fn int(&mut self) -> Walk<i64> {
        let n = self.varint(5)?;
        Ok(((n >> 1) as i64) ^ -((n & 1) as i64))
    }

    /// A byte length that is non-negative and fits in what is left.
    fn length(&mut self) -> Walk<usize> {
        let len = self.long()?;
        if len < 0 {
            return Err(Fail::Violation(NEGATIVE_LENGTH));
        }
        if len as u64 > self.remaining() as u64 {
            return Err(Fail::Violation(LENGTH_EXCEEDS));
        }
        Ok(len as usize)
    }

    fn string(&mut self) -> Walk<()> {
        let len = self.length()?;
        self.budget.charge(len as u64 / 8)?;
        std::str::from_utf8(self.take(len)?).map_err(|_| Fail::Violation(BAD_UTF8))?;
        Ok(())
    }

    fn value(&mut self, id: NodeId, depth: usize) -> Walk<()> {
        if depth > MAX_VALUE_DEPTH {
            return Err(Fail::Limit(TOO_DEEP));
        }
        self.budget.charge(1)?;
        let nodes = self.nodes;
        match &nodes[id].kind {
            Kind::Null => {}
            Kind::Boolean => {
                if self.take(1)?[0] > 1 {
                    return Err(Fail::Violation(BAD_BOOLEAN));
                }
            }
            Kind::Int => {
                if i32::try_from(self.int()?).is_err() {
                    return Err(Fail::Violation(INT_RANGE));
                }
            }
            Kind::Long => {
                self.long()?;
            }
            Kind::Float => {
                self.take(4)?;
            }
            Kind::Double => {
                self.take(8)?;
            }
            Kind::Bytes { .. } => {
                let len = self.length()?;
                self.budget.charge(len as u64 / 8)?;
                self.take(len)?;
            }
            Kind::String => self.string()?,
            Kind::Fixed { size, .. } => {
                if *size > self.remaining() {
                    return Err(Fail::Violation(TRUNCATED));
                }
                self.budget.charge(*size as u64 / 8)?;
                self.take(*size)?;
            }
            Kind::Enum { symbols, .. } => {
                let index = self.int()?;
                if index < 0 || index as u64 >= symbols.len() as u64 {
                    return Err(Fail::Violation(BAD_ENUM));
                }
            }
            Kind::Array(item) => self.blocks(*item, false, depth)?,
            Kind::Map(value) => self.blocks(*value, true, depth)?,
            Kind::Union(branches) => {
                let index = self.int()?;
                if index < 0 || index as u64 >= branches.len() as u64 {
                    return Err(Fail::Violation(BAD_UNION));
                }
                self.value(branches[index as usize], depth)?;
            }
            Kind::Record { fields, .. } => {
                for field in fields {
                    self.path.push(Seg::Field(&field.name));
                    self.value(field.node, depth + 1)?;
                    self.path.pop();
                }
            }
        }
        Ok(())
    }

    /// The blocks of an array or map. A negative count is followed by the
    /// block's byte size, which must match what the items consumed.
    fn blocks(&mut self, item: NodeId, is_map: bool, depth: usize) -> Walk<()> {
        let nodes = self.nodes;
        // A map entry is a key (a length, at least one byte) and a value.
        let per_item = nodes[item].min_bytes.saturating_add(u64::from(is_map));
        self.path.push(if is_map { Seg::Entry } else { Seg::Item });
        loop {
            let header = self.long()?;
            if header == 0 {
                break;
            }
            self.budget.charge(1)?;
            let count = header.unsigned_abs();
            let declared_size = if header < 0 {
                let size = self.long()?;
                if size < 0 || size as u64 > self.remaining() as u64 {
                    return Err(Fail::Violation(BLOCK_SIZE));
                }
                Some(size as u64)
            } else {
                None
            };
            if per_item > 0 && count.saturating_mul(per_item) > self.remaining() as u64 {
                return Err(Fail::Violation(BLOCK_COUNT));
            }
            if per_item == 0 && count > self.budget.remaining() {
                return Err(Fail::Limit(VALIDATION_BUDGET));
            }
            let start = self.pos;
            if !is_map && matches!(nodes[item].kind, Kind::Null) {
                self.budget.charge(count)?;
            } else {
                for _ in 0..count {
                    if is_map {
                        self.string()?;
                    }
                    self.value(item, depth + 1)?;
                }
            }
            if declared_size.is_some_and(|size| size != (self.pos - start) as u64) {
                return Err(Fail::Violation(BLOCK_SIZE));
            }
        }
        self.path.pop();
        Ok(())
    }
}

fn validate_with(c: &Compiled, payload: &[u8], budget: &mut Budget) -> Result<(), SchemaError> {
    let mut walker = Walker {
        nodes: &c.nodes,
        data: payload,
        pos: 0,
        budget,
        path: Vec::new(),
    };
    let outcome = walker.value(c.root, 0).and_then(|()| {
        if walker.pos == payload.len() {
            Ok(())
        } else {
            walker.path.clear();
            Err(Fail::Violation(TRAILING))
        }
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(Fail::Violation(msg)) => Err(SchemaError::Violation(format!(
            "{}: {msg}",
            shorten_path(&render_path(&walker.path))
        ))),
        Err(Fail::Limit(msg)) => Err(SchemaError::LimitExceeded(format!(
            "{}: {msg}",
            shorten_path(&render_path(&walker.path))
        ))),
    }
}

// =============================================================================
// Compatibility
// =============================================================================

/// One step of a failure path. It names a reader record and a field index, not
/// the field's name, so a path costs nothing per character.
#[derive(Clone, Copy)]
enum Step {
    Field { record: NodeId, index: usize },
    Item,
    Entry,
}

/// What differs. Node ids point into the writer / reader tables, strings are
/// built in `render` only: a memoized refusal is cloned on every hit, and a
/// message holding owned names would cost memory proportional to the names.
#[derive(Clone, Copy)]
enum Msg {
    Type {
        writer: NodeId,
        reader: NodeId,
    },
    Names {
        writer: NodeId,
        reader: NodeId,
    },
    FixedSize {
        writer: NodeId,
    },
    Decimal,
    EnumSymbol {
        writer: NodeId,
        symbol: usize,
    },
    MissingDefault {
        writer: NodeId,
        reader: NodeId,
        field: usize,
    },
    UnionWriter {
        branch: NodeId,
    },
    UnionReader {
        branch: NodeId,
    },
}

/// The enclosing steps of a failure, outermost first, as a shared list: a
/// clone is a reference count and `within` adds a step in constant time.
#[derive(Clone, Default)]
struct Trail(Option<Rc<Link>>);

struct Link {
    step: Step,
    inner: Trail,
}

#[derive(Clone)]
struct Why {
    trail: Trail,
    msg: Msg,
}

impl Why {
    fn new(msg: Msg) -> Why {
        Why {
            trail: Trail::default(),
            msg,
        }
    }

    fn within(self, step: Step) -> Why {
        Why {
            trail: Trail(Some(Rc::new(Link {
                step,
                inner: self.trail,
            }))),
            msg: self.msg,
        }
    }

    /// `writer` / `reader` are the labels of the sides ("old" / "new").
    fn render(&self, tables: (&[Node], &[Node]), writer: &str, reader: &str) -> String {
        let (writer_nodes, reader_nodes) = tables;
        let mut path = String::new();
        let mut at = &self.trail;
        while let Some(link) = &at.0 {
            path.push('/');
            match link.step {
                Step::Field { record, index } => {
                    if let Kind::Record { fields, .. } = &reader_nodes[record].kind {
                        path.push_str(&fields[index].name);
                    }
                }
                Step::Item => path.push_str("[]"),
                Step::Entry => path.push_str("{}"),
            }
            at = &link.inner;
        }
        if path.is_empty() {
            path.push_str("<root>");
        }
        let w = |id: NodeId| label(&writer_nodes[id]);
        let r = |id: NodeId| label(&reader_nodes[id]);
        let text = match self.msg {
            Msg::Type {
                writer: wn,
                reader: rn,
            } => format!(
                "{} written by the {writer} schema cannot be read as {} by the {reader} schema",
                w(wn),
                r(rn)
            ),
            Msg::Names {
                writer: wn,
                reader: rn,
            } => format!("{} cannot be read as {}: the names differ", w(wn), r(rn)),
            Msg::FixedSize { writer: wn } => {
                format!("{} has a different size", w(wn))
            }
            Msg::Decimal => "the decimal precision or scale differs".to_string(),
            Msg::EnumSymbol { writer: wn, symbol } => {
                let (name, symbol) = match &writer_nodes[wn].kind {
                    Kind::Enum { name, symbols, .. } => (name.as_str(), symbols[symbol].as_str()),
                    _ => ("?", "?"),
                };
                format!(
                    "enum '{name}': symbol '{symbol}' of the {writer} schema is unknown to the \
                     {reader} schema, which has no default symbol"
                )
            }
            Msg::MissingDefault {
                writer: wn,
                reader: rn,
                field,
            } => {
                let record = match &writer_nodes[wn].kind {
                    Kind::Record { name, .. } => name.as_str(),
                    _ => "?",
                };
                let field = match &reader_nodes[rn].kind {
                    Kind::Record { fields, .. } => fields[field].name.as_str(),
                    _ => "?",
                };
                format!(
                    "the {reader} schema requires field '{field}' of record '{record}', which has \
                     no default and is missing from the {writer} schema"
                )
            }
            Msg::UnionWriter { branch } => format!(
                "the {writer} schema may write {}, which the {reader} schema cannot read",
                w(branch)
            ),
            Msg::UnionReader { branch } => format!(
                "no branch of the {reader} union can read {} written by the {writer} schema",
                w(branch)
            ),
        };
        format!("{}: {text}", shorten_path(&path))
    }
}

enum Stop {
    No(Why),
    Complex,
}

type Verdict = Result<(), Stop>;

fn label(node: &Node) -> String {
    match &node.kind {
        Kind::Null => "null".to_string(),
        Kind::Boolean => "boolean".to_string(),
        Kind::Int => "int".to_string(),
        Kind::Long => "long".to_string(),
        Kind::Float => "float".to_string(),
        Kind::Double => "double".to_string(),
        Kind::Bytes { .. } => "bytes".to_string(),
        Kind::String => "string".to_string(),
        Kind::Fixed { name, .. } => format!("fixed '{name}'"),
        Kind::Enum { name, .. } => format!("enum '{name}'"),
        Kind::Array(_) => "an array".to_string(),
        Kind::Map(_) => "a map".to_string(),
        Kind::Union(_) => "a union".to_string(),
        Kind::Record { name, .. } => format!("record '{name}'"),
    }
}

/// The unqualified name of a named type, with the aliases a reader accepts.
fn named(kind: &Kind) -> Option<(&str, &[String])> {
    match kind {
        Kind::Fixed { name, aliases, .. }
        | Kind::Enum { name, aliases, .. }
        | Kind::Record { name, aliases, .. } => Some((name, aliases)),
        _ => None,
    }
}

fn names_match(writer: &Kind, reader: &Kind) -> bool {
    match (named(writer), named(reader)) {
        (Some((w, _)), Some((r, reader_aliases))) => {
            w == r || reader_aliases.iter().any(|a| a == w)
        }
        _ => true,
    }
}

/// Primitive promotions: int -> long, float, double; long -> float, double;
/// float -> double; string <-> bytes.
fn promotes(writer: &Kind, reader: &Kind) -> bool {
    matches!(
        (writer, reader),
        (Kind::Null, Kind::Null)
            | (Kind::Boolean, Kind::Boolean)
            | (
                Kind::Int,
                Kind::Int | Kind::Long | Kind::Float | Kind::Double
            )
            | (Kind::Long, Kind::Long | Kind::Float | Kind::Double)
            | (Kind::Float, Kind::Float | Kind::Double)
            | (Kind::Double, Kind::Double)
            | (
                Kind::String | Kind::Bytes { .. },
                Kind::String | Kind::Bytes { .. }
            )
    )
}

/// The reader branch a writer type is resolved against: Avro takes the FIRST
/// reader branch that matches and resolves against that one alone, so a later
/// branch never rescues an incompatible earlier one. A record matches by
/// unqualified name (or a reader alias); an enum or fixed must match by full
/// name, as Java's decoder requires; any other type by kind first, and only
/// then by promotion.
fn reader_branch(writer: &Kind, reader: &[Node], branches: &[NodeId]) -> Option<NodeId> {
    let first =
        |keep: &dyn Fn(&Kind) -> bool| branches.iter().copied().find(|&b| keep(&reader[b].kind));
    match writer {
        Kind::Record { .. } => {
            first(&|r| matches!(r, Kind::Record { .. }) && names_match(writer, r))
        }
        Kind::Enum { full_names: w, .. } => {
            first(&|r| matches!(r, Kind::Enum { full_names, .. } if full_names.accepts(&w.name)))
        }
        Kind::Fixed { full_names: w, .. } => {
            first(&|r| matches!(r, Kind::Fixed { full_names, .. } if full_names.accepts(&w.name)))
        }
        _ => first(&|r| std::mem::discriminant(writer) == std::mem::discriminant(r))
            .or_else(|| first(&|r| promotes(writer, r))),
    }
}

struct Compat<'a> {
    writer: &'a [Node],
    reader: &'a [Node],
    budget: Budget,
    memo: HashMap<(NodeId, NodeId), Option<Why>>,
    /// Pairs being decided, with their position on the stack: meeting one
    /// again assumes it holds (the greatest fixpoint, as recursive types need).
    active: HashMap<(NodeId, NodeId), usize>,
    /// The shallowest active pair the current subtree leaned on.
    lowest_assumption: usize,
}

impl Compat<'_> {
    fn charge(&mut self, units: u64) -> Result<(), Stop> {
        self.budget.charge(units).map_err(|_| Stop::Complex)
    }

    fn reads(&mut self, w: NodeId, r: NodeId) -> Verdict {
        self.charge(1)?;
        let key = (w, r);
        if let Some(known) = self.memo.get(&key) {
            return known.clone().map_or(Ok(()), |why| Err(Stop::No(why)));
        }
        if let Some(&at) = self.active.get(&key) {
            self.lowest_assumption = self.lowest_assumption.min(at);
            return Ok(());
        }
        if self.active.len() >= MAX_COMPAT_DEPTH {
            return Err(Stop::Complex);
        }
        let at = self.active.len();
        self.active.insert(key, at);
        let outer = std::mem::replace(&mut self.lowest_assumption, usize::MAX);
        let verdict = self.decide(w, r);
        self.active.remove(&key);
        let leaned = self.lowest_assumption;
        self.lowest_assumption = outer.min(if leaned < at { leaned } else { usize::MAX });
        // A refusal is final even when reached under an assumption (assuming
        // more can only make a pair easier); an acceptance that leaned on a
        // pair still being decided is not yet proven.
        if self.memo.len() < MAX_COMPAT_MEMO {
            match &verdict {
                Err(Stop::No(why)) => {
                    self.memo.insert(key, Some(why.clone()));
                }
                Ok(()) if leaned >= at => {
                    self.memo.insert(key, None);
                }
                _ => {}
            }
        }
        verdict
    }

    /// `w` read through a reader union: resolved against the one branch
    /// `reader_branch` picks, and refused when there is none.
    fn any_reader_branch(&mut self, w: NodeId, branches: &[NodeId]) -> Verdict {
        match reader_branch(&self.writer[w].kind, self.reader, branches) {
            Some(branch) => self.reads(w, branch),
            None => Err(Stop::No(Why::new(Msg::UnionReader { branch: w }))),
        }
    }

    fn decide(&mut self, w: NodeId, r: NodeId) -> Verdict {
        // Slices of the node tables outlive the `&mut self` borrows below.
        let (writer_nodes, reader_nodes) = (self.writer, self.reader);
        let (wk, rk) = (&writer_nodes[w].kind, &reader_nodes[r].kind);
        match (wk, rk) {
            (Kind::Union(wb), Kind::Union(rb)) => {
                self.charge((wb.len() * rb.len()) as u64)?;
                for &branch in wb {
                    match self.any_reader_branch(branch, rb) {
                        Ok(()) => {}
                        Err(Stop::No(_)) => {
                            return Err(Stop::No(Why::new(Msg::UnionWriter { branch })))
                        }
                        Err(Stop::Complex) => return Err(Stop::Complex),
                    }
                }
                Ok(())
            }
            (Kind::Union(wb), _) => {
                for &branch in wb {
                    match self.reads(branch, r) {
                        Ok(()) => {}
                        Err(Stop::No(_)) => {
                            return Err(Stop::No(Why::new(Msg::UnionWriter { branch })))
                        }
                        Err(Stop::Complex) => return Err(Stop::Complex),
                    }
                }
                Ok(())
            }
            (_, Kind::Union(rb)) => {
                self.charge(rb.len() as u64)?;
                self.any_reader_branch(w, rb)
            }
            (Kind::Bytes { decimal: wd }, Kind::Bytes { decimal: rd })
            | (Kind::Fixed { decimal: wd, .. }, Kind::Fixed { decimal: rd, .. })
                if matches!((wd, rd), (Some(a), Some(b)) if a != b) =>
            {
                Err(Stop::No(Why::new(Msg::Decimal)))
            }
            (Kind::Fixed { size: ws, .. }, Kind::Fixed { size: rs, .. }) => {
                if !names_match(wk, rk) {
                    return Err(Stop::No(Why::new(Msg::Names {
                        writer: w,
                        reader: r,
                    })));
                }
                if ws != rs {
                    return Err(Stop::No(Why::new(Msg::FixedSize { writer: w })));
                }
                Ok(())
            }
            (
                Kind::Enum { symbols: ws, .. },
                Kind::Enum {
                    symbols: rs,
                    has_default,
                    ..
                },
            ) => {
                if !names_match(wk, rk) {
                    return Err(Stop::No(Why::new(Msg::Names {
                        writer: w,
                        reader: r,
                    })));
                }
                if *has_default {
                    return Ok(());
                }
                self.charge((ws.len() + rs.len()) as u64)?;
                let known: HashSet<&String> = rs.iter().collect();
                match ws.iter().position(|s| !known.contains(s)) {
                    None => Ok(()),
                    Some(symbol) => Err(Stop::No(Why::new(Msg::EnumSymbol { writer: w, symbol }))),
                }
            }
            (Kind::Array(wi), Kind::Array(ri)) => self
                .reads(*wi, *ri)
                .map_err(|stop| within(stop, Step::Item)),
            (Kind::Map(wv), Kind::Map(rv)) => self
                .reads(*wv, *rv)
                .map_err(|stop| within(stop, Step::Entry)),
            (Kind::Record { fields: wf, .. }, Kind::Record { fields: rf, .. }) => {
                if !names_match(wk, rk) {
                    return Err(Stop::No(Why::new(Msg::Names {
                        writer: w,
                        reader: r,
                    })));
                }
                self.charge((wf.len() + rf.len()) as u64)?;
                let by_name: HashMap<&str, &Field> =
                    wf.iter().map(|f| (f.name.as_str(), f)).collect();
                for (index, field) in rf.iter().enumerate() {
                    let step = Step::Field { record: r, index };
                    // The reader's own name first, then its aliases; a writer
                    // alias never matches.
                    let source = std::iter::once(field.name.as_str())
                        .chain(field.aliases.iter().map(String::as_str))
                        .find_map(|n| by_name.get(n));
                    match source {
                        Some(from) => self
                            .reads(from.node, field.node)
                            .map_err(|stop| within(stop, step))?,
                        None if field.has_default => {}
                        None => {
                            return Err(Stop::No(
                                Why::new(Msg::MissingDefault {
                                    writer: w,
                                    reader: r,
                                    field: index,
                                })
                                .within(step),
                            ))
                        }
                    }
                }
                Ok(())
            }
            _ if promotes(wk, rk) => Ok(()),
            _ => Err(Stop::No(Why::new(Msg::Type {
                writer: w,
                reader: r,
            }))),
        }
    }
}

fn within(stop: Stop, step: Step) -> Stop {
    match stop {
        Stop::No(why) => Stop::No(why.within(step)),
        Stop::Complex => Stop::Complex,
    }
}

/// Whether data written under `writer` can all be read under `reader`.
fn reads(writer: &Compiled, reader: &Compiled) -> Verdict {
    Compat {
        writer: &writer.nodes,
        reader: &reader.nodes,
        budget: Budget::new(MAX_COMPAT_WORK),
        memo: HashMap::new(),
        active: HashMap::new(),
        lowest_assumption: usize::MAX,
    }
    .reads(writer.root, reader.root)
}

// =============================================================================
// Projection
// =============================================================================

/// The name and aliases of a schema that defines a named type.
fn definition_names(schema: &Schema) -> Option<(&Name, &Option<Vec<Alias>>)> {
    match schema {
        Schema::Record(r) => Some((&r.name, &r.aliases)),
        Schema::Enum(e) => Some((&e.name, &e.aliases)),
        Schema::Fixed(f) | Schema::Uuid(UuidSchema::Fixed(f)) | Schema::Duration(f) => {
            Some((&f.name, &f.aliases))
        }
        Schema::Decimal(d) => match &d.inner {
            InnerDecimalSchema::Fixed(f) => Some((&f.name, &f.aliases)),
            InnerDecimalSchema::Bytes => None,
        },
        _ => None,
    }
}

/// Every full name a definition answers to: its own and its aliases'.
fn answers_to(name: &Name, aliases: &Option<Vec<Alias>>) -> impl Iterator<Item = String> {
    std::iter::once(name.fullname(None)).chain(
        aliases
            .iter()
            .flatten()
            .map(|alias| alias.fullname(None))
            .collect::<Vec<_>>(),
    )
}

fn collect_definitions<'s>(schema: &'s Schema, out: &mut HashMap<String, &'s Schema>) {
    if let Some((name, aliases)) = definition_names(schema) {
        for full in answers_to(name, aliases) {
            out.entry(full).or_insert(schema);
        }
    }
    match schema {
        Schema::Record(r) => r
            .fields
            .iter()
            .for_each(|f| collect_definitions(&f.schema, out)),
        Schema::Array(a) => collect_definitions(&a.items, out),
        Schema::Map(m) => collect_definitions(&m.types, out),
        Schema::Union(u) => u
            .variants()
            .iter()
            .for_each(|b| collect_definitions(b, out)),
        _ => {}
    }
}

/// `schema` as it stands in the projection: a named type is written in full
/// at its first mention in the output and by reference afterwards, even when
/// its original definition was in a field the projection dropped (or an
/// inline definition sits after a mention that already pulled it in).
fn rebuild(
    schema: &Schema,
    definitions: &HashMap<String, &Schema>,
    written: &mut HashSet<String>,
) -> Result<Schema, SchemaError> {
    if let Some((name, aliases)) = definition_names(schema) {
        if written.contains(&name.fullname(None)) {
            return Ok(Schema::Ref { name: name.clone() });
        }
        written.extend(answers_to(name, aliases));
    }
    Ok(match schema {
        Schema::Ref { name } => {
            let full = name.fullname(None);
            if written.contains(&full) {
                schema.clone()
            } else if let Some(definition) = definitions.get(&full) {
                rebuild(definition, definitions, written)?
            } else {
                schema.clone()
            }
        }
        Schema::Record(r) => {
            let fields = r
                .fields
                .iter()
                .map(|f| rebuild_field(f, definitions, written))
                .collect::<Result<Vec<_>, _>>()?;
            record_with(r, fields)
        }
        Schema::Array(a) => Schema::Array(ArraySchema {
            items: Box::new(rebuild(&a.items, definitions, written)?),
            attributes: BTreeMap::new(),
        }),
        Schema::Map(m) => Schema::Map(MapSchema {
            types: Box::new(rebuild(&m.types, definitions, written)?),
            attributes: BTreeMap::new(),
        }),
        Schema::Union(u) => {
            let branches = u
                .variants()
                .iter()
                .map(|b| rebuild(b, definitions, written))
                .collect::<Result<Vec<_>, _>>()?;
            Schema::Union(
                UnionSchema::new(branches)
                    .map_err(|e| invalid(format!("not a valid Avro schema: {e}")))?,
            )
        }
        Schema::Enum(e) => Schema::Enum(EnumSchema {
            doc: None,
            attributes: BTreeMap::new(),
            ..e.clone()
        }),
        Schema::Fixed(f) => Schema::Fixed(FixedSchema {
            doc: None,
            attributes: BTreeMap::new(),
            ..f.clone()
        }),
        other => other.clone(),
    })
}

fn rebuild_field(
    field: &RecordField,
    definitions: &HashMap<String, &Schema>,
    written: &mut HashSet<String>,
) -> Result<RecordField, SchemaError> {
    Ok(RecordField {
        name: field.name.clone(),
        doc: None,
        aliases: field.aliases.clone(),
        default: field.default.clone(),
        schema: rebuild(&field.schema, definitions, written)?,
        // The stashed default is the one attribute that is data.
        custom_attributes: field
            .custom_attributes
            .iter()
            .filter(|(key, _)| key.as_str() == STASHED_DEFAULT)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    })
}

fn record_with(record: &RecordSchema, fields: Vec<RecordField>) -> Schema {
    let mut lookup = BTreeMap::new();
    for (position, field) in fields.iter().enumerate() {
        lookup.insert(field.name.clone(), position);
        for alias in &field.aliases {
            lookup.insert(alias.clone(), position);
        }
    }
    // The projection is what the READER sees: the author's `doc` and custom
    // attributes are prose and metadata that may describe the fields the rule
    // hides, and nothing about resolution or decoding depends on them.
    Schema::Record(RecordSchema {
        name: record.name.clone(),
        aliases: record.aliases.clone(),
        doc: None,
        fields,
        lookup,
        attributes: BTreeMap::new(),
    })
}

// =============================================================================
// SchemaKindOps
// =============================================================================

pub struct AvroOps;

impl SchemaKindOps for AvroOps {
    fn compile_screened(&self, schema_text: Screened<'_>) -> Result<CompiledSchema, SchemaError> {
        let schema_text = schema_text.as_str();
        parse_text(schema_text).map(CompiledSchema::Avro)
    }

    fn validate_metered(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        shared: &mut ValidationBudget,
    ) -> Result<(), SchemaError> {
        let CompiledSchema::Avro(c) = compiled else {
            return Err(invalid("validate called with a non-avro compiled schema"));
        };
        let mut budget = Budget::new(shared.allowance(MAX_VALIDATION_UNITS));
        let verdict = validate_with(c, payload, &mut budget);
        shared.spend(budget.used);
        verdict
    }

    fn derive_screened(
        &self,
        schema_text: Screened<'_>,
        allowed: &BTreeSet<String>,
    ) -> Result<String, SchemaError> {
        let schema_text = schema_text.as_str();
        let compiled = CompiledSchema::Avro(parse_text(schema_text)?);
        let schema = &avro_compiled(&compiled)?.schema;
        let Schema::Record(root) = schema else {
            return Err(invalid(
                "root schema must be a record to derive a projection",
            ));
        };
        if let Some(field) = leaking_field(self, &compiled, allowed)? {
            return Err(invalid(leaking_field_refusal(&field)));
        }
        let mut definitions = HashMap::new();
        collect_definitions(schema, &mut definitions);
        let mut written = HashSet::new();
        written.extend(answers_to(&root.name, &root.aliases));
        let fields = root
            .fields
            .iter()
            .filter(|f| allowed.contains(&f.name))
            .map(|f| rebuild_field(f, &definitions, &mut written))
            .collect::<Result<Vec<_>, _>>()?;
        let mut document = serde_json::to_value(record_with(root, fields))
            .map_err(|e| invalid(format!("the projection cannot be written: {e}")))?;
        rename_field_key(&mut document, STASHED_DEFAULT, "default")?;
        let derived = serde_json::to_string(&document)
            .map_err(|e| invalid(format!("the projection cannot be written: {e}")))?;
        // The projection must itself be a registrable schema.
        parse_text(&derived)?;
        Ok(derived)
    }

    fn compare_screened(
        &self,
        old_schema_text: &str,
        new_schema_text: Screened<'_>,
        mode: Compatibility,
    ) -> Result<(), SchemaError> {
        let new_schema_text = new_schema_text.as_str();
        if mode == Compatibility::None {
            return Ok(());
        }
        let old = parse_text(old_schema_text)?;
        let new = parse_text(new_schema_text)?;
        let check =
            |writer: &Compiled, reader: &Compiled, lead: &str, labels: (&str, &str)| match reads(
                writer, reader,
            ) {
                Ok(()) => Ok(()),
                Err(Stop::No(why)) => Err(SchemaError::Incompatible(format!(
                    "{lead} - {}",
                    why.render((&writer.nodes, &reader.nodes), labels.0, labels.1)
                ))),
                Err(Stop::Complex) => Err(SchemaError::LimitExceeded(TOO_COMPLEX.to_string())),
            };
        let backward = || {
            check(
                &old,
                &new,
                "backward: data written under the old schema may not be readable with the new one",
                ("old", "new"),
            )
        };
        let forward = || {
            check(
                &new,
                &old,
                "forward: data written under the new schema may not be readable with the old one",
                ("new", "old"),
            )
        };
        match mode {
            Compatibility::Backward => backward(),
            Compatibility::Forward => forward(),
            Compatibility::Full => backward().and_then(|()| forward()),
            Compatibility::None => Ok(()),
        }
    }
}

pub(super) static AVRO_OPS: AvroOps = AvroOps;

// =============================================================================
// Field policies on Avro records (F4 B6)
// =============================================================================
// An Avro datum has no field markers: a field is exactly the bytes its type
// takes, one after another in schema order. The strict walker above finds those
// bytes, so a read projection is a splice - the byte ranges of the kept fields
// in their original order - which is exactly what the datum looks like under
// the schema `derive_subschema` writes (same field order, same types, a union
// keeps its branch order, so a kept field's bytes mean the same thing there).
// Nothing is decoded or re-encoded, so nothing is lost: a float keeps its bit
// pattern, a map its entry order.

/// The byte range of every top-level field of the root record, in schema
/// order, after the WHOLE datum has been walked: a datum that is not valid
/// under the schema (truncated, trailing bytes, a bad union index) is an
/// error, never a partial answer.
fn root_spans(
    c: &Compiled,
    payload: &[u8],
    shared: &mut ValidationBudget,
) -> Result<Vec<std::ops::Range<usize>>, SchemaError> {
    let Kind::Record { fields, .. } = &c.nodes[c.root].kind else {
        return Err(invalid("the root of the schema is not a record"));
    };
    let mut budget = Budget::new(shared.allowance(MAX_VALIDATION_UNITS));
    let mut walker = Walker {
        nodes: &c.nodes,
        data: payload,
        pos: 0,
        budget: &mut budget,
        path: Vec::new(),
    };
    let mut spans = Vec::with_capacity(fields.len());
    let outcome: Walk<()> = (|| {
        walker.budget.charge(1)?;
        for field in fields {
            let start = walker.pos;
            walker.path.push(Seg::Field(&field.name));
            walker.value(field.node, 1)?;
            walker.path.pop();
            spans.push(start..walker.pos);
        }
        if walker.pos == payload.len() {
            Ok(())
        } else {
            walker.path.clear();
            Err(Fail::Violation(TRAILING))
        }
    })();
    let path = shorten_path(&render_path(&walker.path));
    drop(walker);
    shared.spend(budget.used);
    match outcome {
        Ok(()) => Ok(spans),
        Err(Fail::Violation(msg)) => Err(SchemaError::Violation(format!("{path}: {msg}"))),
        Err(Fail::Limit(msg)) => Err(SchemaError::LimitExceeded(format!("{path}: {msg}"))),
    }
}

fn avro_compiled(compiled: &CompiledSchema) -> Result<&Compiled, SchemaError> {
    match compiled {
        CompiledSchema::Avro(c) => Ok(c),
        _ => Err(invalid("called with a non-avro compiled schema")),
    }
}

impl SchemaAwareFieldFormat for AvroOps {
    fn declared_fields(&self, compiled: &CompiledSchema) -> Result<Vec<String>, SchemaError> {
        let c = avro_compiled(compiled)?;
        match &c.nodes[c.root].kind {
            Kind::Record { fields, .. } => Ok(fields.iter().map(|f| f.name.clone()).collect()),
            _ => Err(invalid("the root of the schema is not a record")),
        }
    }

    /// A field is SET when its value is not its empty value (`Compiled::empty`):
    /// the declared default, else the `null` of a nullable union; a field with
    /// neither can never be unset and is always listed. A "forbidden" field
    /// of a write rule is therefore one the producer must leave at its default
    /// (or null), a "required" one is satisfied only by a different value.
    fn list_fields(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        budget: &mut ValidationBudget,
    ) -> Result<BTreeSet<String>, SchemaError> {
        let c = avro_compiled(compiled)?;
        let Kind::Record { fields, .. } = &c.nodes[c.root].kind else {
            return Err(invalid("the root of the schema is not a record"));
        };
        let spans = root_spans(c, payload, budget)?;
        let empties = c.empties();
        Ok(fields
            .iter()
            .zip(&spans)
            .enumerate()
            .filter(|(i, (_, span))| match empties.get(*i) {
                Some(Empty::Bytes(empty)) => payload[(*span).clone()] != empty[..],
                _ => true,
            })
            .map(|(_, (field, _))| field.name.clone())
            .collect())
    }

    fn project(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        visible: &BTreeSet<String>,
        budget: &mut ValidationBudget,
    ) -> Result<Vec<u8>, SchemaError> {
        let c = avro_compiled(compiled)?;
        let Kind::Record { fields, .. } = &c.nodes[c.root].kind else {
            return Err(invalid("the root of the schema is not a record"));
        };
        let spans = root_spans(c, payload, budget)?;
        let mut out = Vec::new();
        for (field, span) in fields.iter().zip(spans) {
            if visible.contains(&field.name) {
                out.extend_from_slice(&payload[span]);
            }
        }
        Ok(out)
    }

    fn self_referencing_fields(
        &self,
        compiled: &CompiledSchema,
    ) -> Result<BTreeSet<String>, SchemaError> {
        let c = avro_compiled(compiled)?;
        let Kind::Record { fields, .. } = &c.nodes[c.root].kind else {
            return Err(invalid("the root of the schema is not a record"));
        };
        // Types that reach the root: the root, and everything that contains
        // one of them (walked from the root along the edges backwards).
        let mut parents: Vec<Vec<NodeId>> = vec![Vec::new(); c.nodes.len()];
        for (id, node) in c.nodes.iter().enumerate() {
            match &node.kind {
                Kind::Array(item) | Kind::Map(item) => parents[*item].push(id),
                Kind::Union(branches) => branches.iter().for_each(|b| parents[*b].push(id)),
                Kind::Record { fields, .. } => fields.iter().for_each(|f| parents[f.node].push(id)),
                _ => {}
            }
        }
        let mut reaches = vec![false; c.nodes.len()];
        reaches[c.root] = true;
        let mut work = vec![c.root];
        while let Some(id) = work.pop() {
            for &parent in &parents[id] {
                if !reaches[parent] {
                    reaches[parent] = true;
                    work.push(parent);
                }
            }
        }
        Ok(fields
            .iter()
            .filter(|f| reaches[f.node])
            .map(|f| f.name.clone())
            .collect())
    }

    /// Avro puts every field on the wire, so a write rule judges a field by
    /// comparing its bytes with the empty value (`Compiled::empty`). A field
    /// with no empty value is always "set": a rule that does not allow it
    /// refuses every record.
    fn write_rule_obstacle(
        &self,
        compiled: &CompiledSchema,
        allowed: &BTreeSet<String>,
    ) -> Result<Option<String>, SchemaError> {
        let c = avro_compiled(compiled)?;
        let Kind::Record { fields, .. } = &c.nodes[c.root].kind else {
            return Err(invalid("the root of the schema is not a record"));
        };
        let empties = c.empties();
        for (field, empty) in fields.iter().zip(empties) {
            if allowed.contains(&field.name) {
                continue;
            }
            match empty {
                Empty::Bytes(_) => {}
                Empty::Always => {
                    return Ok(Some(format!(
                        "field '{}' has no default value and is not nullable, so every record sets \
                         it and a write rule has to allow it",
                        field.name
                    )));
                }
                Empty::TooLarge => {
                    return Ok(Some(format!(
                        "the default value of field '{}' is too large to evaluate (more than \
                         {MAX_DEFAULT_BYTES} bytes or {MAX_DEFAULT_STEPS} steps once its nested \
                         defaults are filled in), so a write rule cannot tell whether the field \
                         is set and has to allow it",
                        field.name
                    )));
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use apache_avro::reader::datum::GenericDatumReader;
    use apache_avro::schema_compatibility::{Compatibility as LibraryVerdict, SchemaCompatibility};

    use super::*;
    use crate::bus::schema_registry::fixtures;

    fn zz(n: i64) -> Vec<u8> {
        let mut v = ((n << 1) ^ (n >> 63)) as u64;
        let mut out = Vec::new();
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    fn text(s: &str) -> Vec<u8> {
        let mut out = zz(s.len() as i64);
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn rec(fields: &str) -> String {
        format!(r#"{{"type":"record","name":"R","fields":[{fields}]}}"#)
    }

    fn compiled(schema: &str) -> CompiledSchema {
        AVRO_OPS
            .compile(schema)
            .unwrap_or_else(|e| panic!("{schema}: {e}"))
    }

    fn check(schema: &str, payload: &[u8]) -> Result<(), SchemaError> {
        AVRO_OPS.validate(&compiled(schema), payload)
    }

    fn violation(result: Result<(), SchemaError>) -> String {
        match result {
            Err(SchemaError::Violation(m)) => m,
            other => panic!("expected a violation, got {other:?}"),
        }
    }

    fn limit(result: Result<(), SchemaError>) -> String {
        match result {
            Err(SchemaError::LimitExceeded(m)) => m,
            other => panic!("expected LimitExceeded, got {other:?}"),
        }
    }

    /// How many bytes the library's own decoder takes from `payload`; `None`
    /// when it refuses. It runs on a big stack: in a debug build the library's
    /// recursive decoder needs tens of kilobytes per nesting level.
    fn library_consumes(schema: &str, payload: &[u8]) -> Option<usize> {
        let (schema, payload) = (schema.to_string(), payload.to_vec());
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let schema = Schema::parse_str(&schema).unwrap();
                let mut rest = payload.as_slice();
                GenericDatumReader::builder(&schema)
                    .build()
                    .ok()?
                    .read_value(&mut rest)
                    .ok()?;
                Some(payload.len() - rest.len())
            })
            .unwrap()
            .join()
            .unwrap()
    }

    // -------------------------------------------------------------------------
    // Golden fixtures
    // -------------------------------------------------------------------------

    #[test]
    fn golden_fixtures_validate_as_named() {
        let schema = fixtures::read("avro", "order.avsc");
        let c = compiled(&schema);
        let cases = fixtures::cases("avro", "datum");
        assert!(cases.len() >= 18);
        for case in cases {
            let verdict = AVRO_OPS.validate(&c, &case.payload);
            match &case.expect {
                None => assert!(verdict.is_ok(), "{}: {verdict:?}", case.name),
                Some(expected) => assert!(
                    matches!(&verdict, Err(SchemaError::Violation(m)) if m.contains(expected.as_str())),
                    "{}: expected {expected:?}, got {verdict:?}",
                    case.name
                ),
            }
        }
    }

    #[test]
    fn the_walker_never_accepts_what_the_library_rejects() {
        let order = fixtures::read("avro", "order.avsc");
        let list = r#"{"type":"record","name":"L","fields":[{"name":"v","type":"int"},{"name":"next","type":["null","L"]}]}"#;
        let mixed = rec(
            r#"{"name":"a","type":{"type":"array","items":["null","long",{"type":"map","values":"bytes"}]}},
               {"name":"b","type":{"type":"fixed","name":"F","size":3}},
               {"name":"c","type":"float"},{"name":"d","type":"string"}"#,
        );
        let mut seeds: Vec<(String, Vec<u8>)> = fixtures::cases("avro", "datum")
            .into_iter()
            .filter(|c| c.expect.is_none())
            .map(|c| (order.clone(), c.payload))
            .collect();
        let mut chain = Vec::new();
        for v in [3, 5, 8] {
            chain.extend(zz(v));
            chain.extend(zz(1));
        }
        chain.extend(zz(13));
        chain.extend(zz(0));
        seeds.push((list.to_string(), chain));
        // a: [null, long 5, {"x": "abc"}]; b: fixed "xyz"; c: float; d: "done".
        let mut m = zz(3);
        m.extend(zz(0));
        m.extend(zz(1));
        m.extend(zz(5));
        m.extend(zz(2));
        m.extend(zz(1));
        m.extend(text("x"));
        m.extend(zz(3));
        m.extend(b"abc");
        m.extend(zz(0));
        m.extend(zz(0));
        m.extend(b"xyz");
        m.extend([0, 0, 128, 63]);
        m.extend(text("done"));
        seeds.push((mixed, m));

        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let (mut accepted, mut total) = (0, 0);
        for (schema, seed) in &seeds {
            assert!(check(schema, seed).is_ok(), "seed must be valid");
            let c = compiled(schema);
            for _ in 0..600 {
                let mut bytes = seed.clone();
                match next() % 4 {
                    0 => {
                        let at = (next() as usize) % bytes.len();
                        bytes[at] = next() as u8;
                    }
                    1 => bytes.truncate((next() as usize) % bytes.len()),
                    2 => {
                        let at = (next() as usize) % bytes.len();
                        bytes.insert(at, next() as u8);
                    }
                    _ => {
                        let at = (next() as usize) % bytes.len();
                        bytes.remove(at);
                    }
                }
                total += 1;
                if AVRO_OPS.validate(&c, &bytes).is_ok() {
                    accepted += 1;
                    assert_eq!(
                        library_consumes(schema, &bytes),
                        Some(bytes.len()),
                        "accepted {bytes:?} that the library does not take whole"
                    );
                }
            }
        }
        assert!(accepted > 0 && accepted < total, "{accepted}/{total}");
    }

    // -------------------------------------------------------------------------
    // Recursion and productivity
    // -------------------------------------------------------------------------

    const LIST: &str = r#"{"type":"record","name":"L","fields":[{"name":"v","type":"int"},{"name":"next","type":["null","L"]}]}"#;

    fn list_datum(length: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..length {
            out.extend(zz(1));
            out.extend(zz(1));
        }
        out.extend(zz(1));
        out.extend(zz(0));
        out
    }

    #[test]
    fn a_recursive_schema_validates_and_deep_data_is_refused_not_overflowed() {
        assert!(check(LIST, &list_datum(20)).is_ok());
        assert_eq!(
            library_consumes(LIST, &list_datum(20)),
            Some(list_datum(20).len())
        );
        // 100 000 levels cost 200 000 bytes of payload; the walk stops at the
        // depth cap instead of recursing that far.
        let message = limit(check(LIST, &list_datum(100_000)));
        assert!(message.contains("nested too deeply"), "{message}");
        assert!(message.starts_with('/'), "{message}");
    }

    // -------------------------------------------------------------------------
    // Compile refusals
    // -------------------------------------------------------------------------

    #[test]
    fn compile_does_not_panic_on_mangled_schemas() {
        let seeds = [
            fixtures::read("avro", "order.avsc"),
            LIST.to_string(),
            r#"{"type":"record","name":"A","namespace":"x.y","aliases":["B"],"fields":[{"name":"e","type":{"type":"enum","name":"E","symbols":["P"],"default":"P"}},{"name":"f","type":{"type":"fixed","name":"F","size":2}},{"name":"g","type":["null",{"type":"map","values":"A"}],"default":null}]}"#.to_string(),
        ];
        let pieces = [
            "\"",
            "{",
            "}",
            "[",
            "]",
            ",",
            ":",
            "null",
            "\"type\"",
            "\"name\"",
            "0",
            "-1",
            "\"fields\"",
            "\"symbols\"",
            "\"size\"",
        ];
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for seed in &seeds {
            for _ in 0..1500 {
                let mut bytes = seed.clone().into_bytes();
                for _ in 0..1 + next() % 3 {
                    let at = (next() as usize) % bytes.len();
                    match next() % 3 {
                        0 => {
                            bytes.remove(at);
                        }
                        1 => {
                            let piece = pieces[(next() as usize) % pieces.len()];
                            bytes.splice(at..at, piece.bytes());
                        }
                        _ => bytes[at] = pieces[(next() as usize) % pieces.len()].as_bytes()[0],
                    }
                }
                if let Ok(mangled) = String::from_utf8(bytes) {
                    let _ = AVRO_OPS.compile(&mangled);
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Resource bounds
    // -------------------------------------------------------------------------

    fn quickly<T>(what: &str, ceiling: Duration, run: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let out = run();
        let took = started.elapsed();
        eprintln!("avro bound {what}: {took:?}");
        assert!(took < ceiling, "{what} took {took:?}");
        out
    }

    #[test]
    fn a_declared_length_larger_than_the_payload_is_refused_without_reading() {
        let s = rec(r#"{"name":"s","type":"string"},{"name":"b","type":"bytes"}"#);
        for declared in [i64::MAX, 1 << 62, 1 << 40, 1_000_000] {
            let payload = zz(declared);
            let message = quickly("huge string length", Duration::from_millis(250), || {
                violation(check(&s, &payload))
            });
            assert!(message.contains("/s: declared length exceeds"), "{message}");
        }
        let mut second = text("ok");
        second.extend(zz(1 << 50));
        assert!(violation(check(&s, &second)).contains("/b: declared length exceeds"));
    }

    // -------------------------------------------------------------------------
    // Compatibility
    // -------------------------------------------------------------------------

    fn reads_text(writer: &str, reader: &str) -> Result<(), String> {
        let w = parse_text(writer).unwrap();
        let r = parse_text(reader).unwrap();
        match reads(&w, &r) {
            Ok(()) => Ok(()),
            Err(Stop::No(why)) => Err(why.render((&w.nodes, &r.nodes), "writer", "reader")),
            Err(Stop::Complex) => panic!("too complex"),
        }
    }

    fn library_reads(writer: &str, reader: &str) -> bool {
        let w = Schema::parse_str(writer).unwrap();
        let r = Schema::parse_str(reader).unwrap();
        SchemaCompatibility::can_read(&w, &r) == Ok(LibraryVerdict::Full)
    }

    #[test]
    fn reads_follows_avro_schema_resolution() {
        let r = |fields: &str| rec(fields);
        let a_int = r(r#"{"name":"a","type":"int"}"#);
        let cases: Vec<(String, String, bool, &str)> = vec![
            // Promotions.
            (r#""int""#.into(), r#""long""#.into(), true, "int to long"),
            (r#""long""#.into(), r#""int""#.into(), false, "long to int"),
            (r#""int""#.into(), r#""float""#.into(), true, "int to float"),
            (
                r#""long""#.into(),
                r#""double""#.into(),
                true,
                "long to double",
            ),
            (
                r#""float""#.into(),
                r#""double""#.into(),
                true,
                "float to double",
            ),
            (
                r#""double""#.into(),
                r#""float""#.into(),
                false,
                "double to float",
            ),
            (
                r#""string""#.into(),
                r#""bytes""#.into(),
                true,
                "string to bytes",
            ),
            (
                r#""bytes""#.into(),
                r#""string""#.into(),
                true,
                "bytes to string",
            ),
            (
                r#""boolean""#.into(),
                r#""int""#.into(),
                false,
                "boolean to int",
            ),
            (r#""null""#.into(), r#""null""#.into(), true, "null"),
            (
                r#""int""#.into(),
                r#""string""#.into(),
                false,
                "int to string",
            ),
            // Containers.
            (
                r#"{"type":"array","items":"int"}"#.into(),
                r#"{"type":"array","items":"long"}"#.into(),
                true,
                "array promotion",
            ),
            (
                r#"{"type":"map","values":"long"}"#.into(),
                r#"{"type":"map","values":"int"}"#.into(),
                false,
                "map narrowing",
            ),
            (
                r#"{"type":"array","items":"int"}"#.into(),
                r#"{"type":"map","values":"int"}"#.into(),
                false,
                "array to map",
            ),
            // Records.
            (
                a_int.clone(),
                r(r#"{"name":"a","type":"int"},{"name":"b","type":"string","default":""}"#),
                true,
                "reader adds a field with a default",
            ),
            (
                a_int.clone(),
                r(r#"{"name":"a","type":"int"},{"name":"b","type":"string"}"#),
                false,
                "reader adds a field without a default",
            ),
            (
                r(r#"{"name":"a","type":"int"},{"name":"b","type":"string"}"#),
                a_int.clone(),
                true,
                "reader drops a field",
            ),
            (
                a_int.clone(),
                r(r#"{"name":"a","type":"long"}"#),
                true,
                "field promotion",
            ),
            (
                r(r#"{"name":"a","type":"long"}"#),
                a_int.clone(),
                false,
                "field narrowing",
            ),
            (
                a_int.clone(),
                r(r#"{"name":"c","type":"int","aliases":["a"]}"#),
                true,
                "reader alias names the writer field",
            ),
            (
                r(r#"{"name":"c","type":"int","aliases":["a"]}"#),
                a_int.clone(),
                false,
                "writer alias never matches",
            ),
            (
                a_int.clone(),
                a_int.replace("\"R\"", "\"S\""),
                false,
                "different record names",
            ),
            (
                a_int.clone(),
                a_int.replace("\"name\":\"R\"", "\"name\":\"R\",\"namespace\":\"n.s\""),
                true,
                "namespaces are ignored",
            ),
            (
                a_int.clone(),
                a_int.replace("\"name\":\"R\"", "\"name\":\"S\",\"aliases\":[\"R\"]"),
                true,
                "reader type alias",
            ),
            // Enums and fixed.
            (
                r#"{"type":"enum","name":"E","symbols":["A","B"]}"#.into(),
                r#"{"type":"enum","name":"E","symbols":["A","B","C"]}"#.into(),
                true,
                "enum gains a symbol",
            ),
            (
                r#"{"type":"enum","name":"E","symbols":["A","B","C"]}"#.into(),
                r#"{"type":"enum","name":"E","symbols":["A","B"]}"#.into(),
                false,
                "enum loses a symbol",
            ),
            (
                r#"{"type":"enum","name":"E","symbols":["A","B","C"]}"#.into(),
                r#"{"type":"enum","name":"E","symbols":["A"],"default":"A"}"#.into(),
                true,
                "enum default",
            ),
            (
                r#"{"type":"fixed","name":"F","size":4}"#.into(),
                r#"{"type":"fixed","name":"F","size":4}"#.into(),
                true,
                "fixed same size",
            ),
            (
                r#"{"type":"fixed","name":"F","size":4}"#.into(),
                r#"{"type":"fixed","name":"F","size":8}"#.into(),
                false,
                "fixed other size",
            ),
            // Unions.
            (
                r#""string""#.into(),
                r#"["null","string"]"#.into(),
                true,
                "reader wraps in a union",
            ),
            (
                r#"["null","string"]"#.into(),
                r#""string""#.into(),
                false,
                "reader unwraps a union (null may be written)",
            ),
            (
                r#"["null","string"]"#.into(),
                r#"["null","string","int"]"#.into(),
                true,
                "union gains a branch",
            ),
            (
                r#"["string","int"]"#.into(),
                r#"["string"]"#.into(),
                false,
                "union loses a branch",
            ),
            (
                r#"["int"]"#.into(),
                r#"["long","string"]"#.into(),
                true,
                "union promotion",
            ),
            // Decimals.
            (
                r#"{"type":"bytes","logicalType":"decimal","precision":6,"scale":2}"#.into(),
                r#"{"type":"bytes","logicalType":"decimal","precision":6,"scale":2}"#.into(),
                true,
                "same decimal",
            ),
            (
                r#"{"type":"bytes","logicalType":"decimal","precision":6,"scale":2}"#.into(),
                r#"{"type":"bytes","logicalType":"decimal","precision":8,"scale":2}"#.into(),
                false,
                "other decimal precision",
            ),
        ];
        for (writer, reader, expected, what) in &cases {
            let mine = reads_text(writer, reader);
            assert_eq!(mine.is_ok(), *expected, "{what}: {mine:?}");
            // The library ignores aliases of types, so it is no oracle there.
            if !what.contains("type alias") {
                assert_eq!(
                    library_reads(writer, reader),
                    *expected,
                    "{what}: the library disagrees, so this case is not an oracle"
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // Projection
    // -------------------------------------------------------------------------

    fn allowed(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    // -------------------------------------------------------------------------
    // Defaults, integer encodings, truncation
    // -------------------------------------------------------------------------

    /// `Root{f: R0 default {}}` where `Ri{a: R(i+1) default {}, b: R(i+1)
    /// default {}}` down to `R{depth}{x: int default 0}`: filling every default
    /// with its fields' own defaults writes `2^depth` leaves. `b` names the
    /// type `a` defines.
    fn doubling_defaults(depth: usize) -> String {
        fn level(i: usize, depth: usize) -> String {
            if i == depth {
                return format!(
                    r#"{{"type":"record","name":"R{i}","fields":[{{"name":"x","type":"int","default":0}}]}}"#
                );
            }
            format!(
                r#"{{"type":"record","name":"R{i}","fields":[{{"name":"a","type":{},"default":{{}}}},{{"name":"b","type":"R{}","default":{{}}}}]}}"#,
                level(i + 1, depth),
                i + 1
            )
        }
        format!(
            r#"{{"type":"record","name":"Root","fields":[{{"name":"f","type":{},"default":{{}}}},{{"name":"g","type":"int"}}]}}"#,
            level(0, depth)
        )
    }

    fn within<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        rx.recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{what}: did not finish in 10 s"))
    }

    #[test]
    fn defaults_that_multiply_through_nested_records_are_bounded_not_expanded() {
        // 2^20 leaves are a megabyte of defaults, 2^40 more than a machine
        // holds; both are a few kilobytes of schema text.
        for depth in [20, 40] {
            let schema = doubling_defaults(depth);
            assert!(schema.len() < 8 * 1024, "{}", schema.len());
            // Compiling (every publish to a topic with this pattern does) and
            // asking a write rule what it cannot live with take milliseconds,
            // and the default is given up on instead of being expanded.
            let (obstacle, took) = within("a doubling default", move || {
                let started = Instant::now();
                let compiled = AVRO_OPS.compile(&schema).unwrap();
                let obstacle = AVRO_OPS
                    .write_rule_obstacle(&compiled, &allowed(&["g"]))
                    .unwrap();
                (obstacle, started.elapsed())
            });
            assert!(took < Duration::from_secs(5), "{depth}: {took:?}");
            let obstacle = obstacle.expect("the default is too large to compare with");
            assert!(
                obstacle.contains("field 'f'") && obstacle.contains("too large"),
                "{depth}: {obstacle}"
            );
        }
    }

    // -------------------------------------------------------------------------
    // Field policies (F4 B6): the library is the oracle
    // -------------------------------------------------------------------------

    mod field_policy {
        use apache_avro::types::Value;
        use apache_avro::writer::datum::GenericDatumWriter;

        use super::*;

        const PATIENT: &str = r#"{"type":"record","name":"Patient","fields":[
            {"name":"id","type":"long"},
            {"name":"name","type":"string"},
            {"name":"ssn","type":["null","string"],"default":null},
            {"name":"tags","type":{"type":"array","items":"string"}},
            {"name":"status","type":{"type":"enum","name":"Status","symbols":["NEW","OLD"]}},
            {"name":"prev","type":["null","Status"],"default":null},
            {"name":"note","type":"string","default":"n/a"},
            {"name":"score","type":"double","default":0.5},
            {"name":"code","type":"int"}
        ]}"#;

        fn names(of: &[&str]) -> BTreeSet<String> {
            of.iter().map(|n| n.to_string()).collect()
        }

        fn patient(ssn: Option<&str>, note: &str) -> Value {
            Value::Record(vec![
                ("id".into(), Value::Long(7)),
                ("name".into(), Value::String("Anna".into())),
                (
                    "ssn".into(),
                    match ssn {
                        Some(s) => Value::Union(1, Box::new(Value::String(s.into()))),
                        None => Value::Union(0, Box::new(Value::Null)),
                    },
                ),
                (
                    "tags".into(),
                    Value::Array(vec![Value::String("a".into()), Value::String("b".into())]),
                ),
                ("status".into(), Value::Enum(1, "OLD".into())),
                (
                    "prev".into(),
                    Value::Union(1, Box::new(Value::Enum(0, "NEW".into()))),
                ),
                ("note".into(), Value::String(note.into())),
                ("score".into(), Value::Double(0.5)),
                ("code".into(), Value::Int(42)),
            ])
        }

        fn encode(schema: &str, value: Value) -> Vec<u8> {
            let schema = Schema::parse_str(schema).unwrap();
            GenericDatumWriter::builder(&schema)
                .build()
                .unwrap()
                .write_value_to_vec(value)
                .unwrap()
        }

        fn project(payload: &[u8], visible: &BTreeSet<String>) -> Result<Vec<u8>, SchemaError> {
            let compiled = compiled(PATIENT);
            AVRO_OPS.project(
                &compiled,
                payload,
                visible,
                &mut ValidationBudget::unshared(),
            )
        }

        #[test]
        fn a_datum_that_is_not_valid_under_the_schema_is_never_projected() {
            let payload = encode(PATIENT, patient(None, "n/a"));
            let visible = names(&["id"]);
            // Truncated, trailing bytes, an empty payload, a bad union index.
            assert!(project(&payload[..payload.len() - 1], &visible).is_err());
            let mut longer = payload.clone();
            longer.push(0);
            assert!(project(&longer, &visible).is_err());
            assert!(project(&[], &visible).is_err());
            let mut bad_union = payload.clone();
            // id (1 byte), name (1 + 4), then the ssn union index.
            bad_union[6] = 0x08;
            assert!(project(&bad_union, &visible).is_err());
            // The error names a path and a constraint, never a value.
            let message = project(&longer, &visible).unwrap_err().to_string();
            assert!(!message.contains("Anna"), "{message}");
        }
    }
}
