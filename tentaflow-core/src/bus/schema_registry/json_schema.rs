// =============================================================================
// File: bus/schema_registry/json_schema.rs - JSON Schema subset (F3)
// =============================================================================
// SUM/tentabus/PLAN-F3.md, owner decision 2: a HAND-WRITTEN SUBSET validator,
// zero new dependencies. Any keyword outside the supported subset is
// REJECTED AT COMPILE (registration) TIME, never silently ignored - a
// partial validator that skips keywords would be worse than none for a
// compliance-facing feature. This module has no shared IR with `payload_format`
// - it owns its own compiled representation end to end.
//
// Supported subset (validated structurally, applied at `validate` time):
//   `type` (string or non-empty array), `properties`, `required` (unique
//   strings), `additionalProperties` (bool or schema), `minProperties`,
//   `maxProperties`, `items` (single schema only - tuple `items` arrays are
//   rejected), `minItems`, `maxItems`, `uniqueItems`, `enum` (non-empty),
//   `const`, `minimum`/`maximum`/`exclusiveMinimum`/`exclusiveMaximum`
//   (numeric only - the draft-04 boolean form is rejected), `multipleOf`
//   (> 0), `minLength`/`maxLength` (Unicode scalar values, not bytes),
//   `pattern` (compiled with `regex::RegexBuilder` + a ~1 MiB size limit at
//   registration time, a DoS guard per PLAN-F3 R2), `allOf`/`anyOf`/`oneOf`
//   (non-empty arrays), `not`, `dependentRequired`, `$defs`/`definitions`,
//   and ONLY LOCAL `$ref` (`#/$defs/<name>` or `#/definitions/<name>`,
//   resolved and cycle-checked at compile time - remote/relative/`$id`-based
//   refs are rejected, closing the SSRF surface named in PLAN-F3 R2).
//
// Annotation-only keywords are accepted, loosely type-checked, and otherwise
// ignored at validation time: `$schema`, `$id`, `title`, `description`,
// `$comment`, `examples`, `default`, `deprecated`, `readOnly`, `writeOnly`,
// and `format` (accepted and ignored - this build does not implement any
// `format` semantics, documented per the owner's subset list).
//
// Explicitly REJECTED (fall through to the generic "unsupported keyword"
// error): `if`/`then`/`else`, `patternProperties`, `propertyNames`,
// `contains`, `prefixItems`, `unevaluatedProperties`/`unevaluatedItems`,
// `$dynamicRef`/`$dynamicAnchor`/`$anchor`, `dependentSchemas`,
// `dependencies` (the draft-07 form), `contentEncoding`/`contentMediaType`,
// `minContains`/`maxContains`, tuple-form `items`.
//
// `$ref` is EXCLUSIVE: a schema object carrying `$ref` applies ONLY the
// resolved target's semantics - no sibling keyword is merged into
// validation, matching draft-07's ref-is-exclusive behavior (a deliberate
// simplification versus 2019-09+). Because a validating sibling next to
// `$ref` would then be silently inert, the owner's "nothing is silently
// ignored" rule is enforced here too: a `$ref` object may carry ONLY
// annotation-only siblings (`title`, `description`, `$comment`, `examples`,
// `default`, `deprecated`, `readOnly`, `writeOnly`) - any validating
// keyword (`type`, `properties`, `minLength`, ...) next to `$ref` is
// rejected at compile time with `SchemaError::Invalid`, naming the keyword
// and pointing at the referenced definition as the fix.
//
// `$ref` cycles (`#/$defs/a` -> `#/$defs/a`, directly or transitively) are
// rejected at compile time so `validate` never needs unbounded recursion; a
// combined structural/reference nesting depth of 64 is enforced for the
// same reason. Every `$defs`/`definitions` entry is validated at compile
// time even if never referenced by a `$ref` (a lazily-resolved-only def
// would let unsupported keywords hide in dead schema text).
//
// A root-level `$ref` may additionally carry `$defs`/`definitions` as
// siblings (ONLY at the schema root) - everywhere else `REF_ALLOWED_SIBLINGS`
// stays strict. `$defs`/`definitions` are pure lookup tables with no
// validating semantics of their own, so this does not weaken `$ref`
// exclusivity; without it a root-level `$ref` schema could never be
// registered at all, since its `$defs` would have nowhere else to live.
//
// Compilation is bounded against combinatorial `$ref`/combinator explosion:
// `$ref` targets are memoized per compiled schema, but `validate` still
// re-walks a resolved target on every occurrence (matching JSON Schema's own
// semantics - the same sub-schema can apply to different instance data at
// different points in `allOf`/`anyOf`/`oneOf`). A chain of `$defs` each
// referencing the previous one twice via `allOf` doubles the number of
// `validate_node` calls per level, so `compile` estimates that expansion
// (structural node count through `$ref`/`allOf`/`anyOf`/`oneOf`/`not`/
// `properties`/`items`, WITHOUT memoizing repeated subtrees - mirroring
// `validate`'s own unmemoized walk) and rejects the schema at registration
// time once the estimate exceeds `MAX_COMPILE_EXPANSION_ESTIMATE`. Because
// `properties`/`items` cardinality at validation time is driven by the
// PAYLOAD, not the schema, and is therefore invisible to that static
// estimate, `validate` additionally enforces a hard runtime step budget
// (`MAX_VALIDATION_STEPS`) via a counter threaded through every
// `validate_node` call: exhausting it fails the record closed with a
// `SchemaError::Violation`, never an unbounded hang. A schema/payload
// combination that needs more than that many steps to validate is
// considered unusable on the publish hot path by design.
//
// `validate` parses the payload once (`serde_json::from_slice`, unavoidable)
// and otherwise allocates only on the FAILURE path: JSON-pointer-ish error
// paths are built into a single reused `String` scratch buffer (push before
// recursing, truncate after) rather than per-call `format!` strings, and
// error messages are only formatted once a violation is confirmed. Violation
// messages are PATH + CONSTRAINT ONLY, never the offending payload value or
// string contents (e.g. matched/unmatched string text, a regex `pattern`'s
// text, a numeric magnitude) - these messages reach audit rows, warn-level
// logs, and DLQ headers, none of which are appropriate places for payload
// content to land.
//
// `uniqueItems` runs in O(n): each array item is canonicalized (numbers
// normalized to stay CONSISTENT with the `const`/`enum` numeric-equality
// rule below within +/-2^53 (the range that rule's own `f64` fallback tier
// is trustworthy over) - beyond that boundary the canonicalization also
// routes through `f64`, same as that fallback tier does, trading exactness
// for staying consistent with it rather than independently claiming exact
// integer precision `number_eq` itself does not always preserve; object keys
// EXPLICITLY sorted - this crate's `serde_json` has the `preserve_order`
// feature enabled transitively, so `Map` is an insertion-ordered `IndexMap`,
// not a `BTreeMap`, and relying on its iteration order would miss a
// duplicate whose object keys arrived in a different source order) into a
// `HashSet<String>` membership check, rather than the O(n^2) pairwise
// deep-equality comparison a naive implementation would use - the latter
// turns a large array of repeated values into a publish-time hang.
//
// Numeric equality for `const`/`enum`/general deep-equality compares a pair
// of `serde_json::Number`s by `as_i64`, then `as_u64`, then `as_f64`, in
// that order: two integer-typed numbers (any JSON literal syntax) compare
// exactly with no precision loss even above 2^53; only when neither side has
// an exact integer representation (a JSON float literal, or a magnitude
// beyond `u64::MAX`) do both fall back to `f64`, which is only trustworthy
// for integral values within +/-2^53 - an intrinsic property of that
// fallback tier, not a separately enforced bound. `uniqueItems`
// canonicalization (`canonical_number`) cannot replicate that PAIRWISE
// tiering on its own (it sees one value at a time, not the pair being
// compared), so above +/-2^53 it always takes the `f64` tier - meaning two
// distinct huge integer literals that happen to round to the same `f64` are
// treated as duplicates by `uniqueItems`, matching what `number_eq` would
// conclude if either of them were instead a float literal.
// `multipleOf` uses the same integer-exactness split: an integer value
// divided by an integer divisor is checked with exact modulo arithmetic;
// otherwise the ratio is checked against a relative epsilon, but a ratio
// whose magnitude exceeds 2^53 (where a `f64` has no fractional bits left to
// compare at all) or that is non-finite is treated as an unverifiable
// violation rather than silently accepted.
//
// `check_compatibility` compares the ROOT `properties`/`required`/
// `additionalProperties`/`type` level structurally, with per-shared-property
// type-set widening (`integer` treated as a subset of `number`); any other
// difference in a shared property's subschema (deep JSON inequality after
// stripping `type`) is `Incompatible`. Per owner decision 2 ("nothing
// outside the supported subset may be silently ignored"), every OTHER root
// keyword - `minProperties`/`maxProperties`, `allOf`/`anyOf`/`oneOf`/`not`,
// `dependentRequired`, `enum`, `const`, and any future addition to
// `SUPPORTED_KEYWORDS` - must be byte-for-byte deep-equal between old and
// new, EXCEPT the annotation-only keywords (`$schema`, `$id`, `title`,
// `description`, `$comment`, `examples`, `default`, `deprecated`,
// `readOnly`, `writeOnly`), which never affect validation. `$defs`/
// `definitions` are handled separately and more narrowly, by
// `check_reachable_defs_are_unchanged`: only entries transitively reachable
// (via `$ref`) from the OLD schema's `properties` must stay deep-equal -
// closing the same `$ref`-mediated bypass (`properties.x = {"$ref":
// "#/$defs/Id"}` looking unchanged while `$defs.Id` itself changed
// underneath it) without also rejecting a purely additive change that
// happens to introduce a brand-new, previously-unreferenced definition (see
// that function's doc comment). Schema-form `additionalProperties` (an
// object, not a boolean) is likewise required to be deep-equal on both
// sides; the existing boolean-only widening rule (`false` -> `true`) is
// unaffected. This is conservative and
// fail-closed by design, not a full recursive compatibility check.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use regex::{Regex, RegexBuilder};
use serde_json::{Map, Number, Value};

use super::{
    Compatibility, CompiledSchema, SchemaError, SchemaKindOps, Screened, ValidationBudget,
    MAX_SCHEMA_TEXT_BYTES,
};

/// Combined structural-nesting / `$ref`-chain-depth cap. Bounds both
/// pathologically deep schema trees and long (non-cyclic) `$ref` chains so
/// compilation never blows the stack - an admin-supplied schema is a DoS
/// surface (PLAN-F3 R2).
const MAX_SCHEMA_DEPTH: u32 = 64;

const SIZE_LIMIT_BYTES: usize = 1 << 20; // ~1 MiB compiled-pattern bound.

/// Compile-time cap on the estimated number of `validate_node` calls a
/// single `validate` invocation against this schema could perform, computed
/// WITHOUT memoizing repeated `$ref` targets (see `estimate_expansion_cost`
/// and the module header) - catches a combinatorial `allOf`/`anyOf`/`oneOf`
/// chain of `$ref`s at registration time, before it ever reaches the publish
/// hot path.
const MAX_COMPILE_EXPANSION_ESTIMATE: u64 = 100_000;

/// Hard runtime cap on the number of `validate_node` calls a single
/// `validate` invocation may perform, threaded through as a `&mut u32`
/// counter. Guards the case `MAX_COMPILE_EXPANSION_ESTIMATE` cannot see:
/// `properties`/`items` fan-out driven by the PAYLOAD (an admin cannot know
/// the size of a future record when registering a schema). See the module
/// header.
const MAX_VALIDATION_STEPS: u32 = 200_000;

/// Largest integer value a `f64` can represent exactly (2^53). Used as the
/// trust boundary for the `as_f64` fallback tier of numeric-equality and
/// `multipleOf` comparisons - see the module header.
const MAX_EXACT_INTEGER_F64: f64 = 9_007_199_254_740_992.0;

/// Same value as `MAX_EXACT_INTEGER_F64`, kept as a `u64` so
/// `canonical_number` can compare an integer literal's magnitude against it
/// with EXACT integer arithmetic. Casting the integer to `f64` first (as an
/// earlier version of this function did) would round a magnitude just past
/// this boundary DOWN to exactly `MAX_EXACT_INTEGER_F64` (e.g.
/// `9_007_199_254_740_993_u64 as f64 == 9_007_199_254_740_992.0`), making
/// the `<=` boundary check itself lossy and silently wrong right at the
/// boundary it exists to protect.
const MAX_EXACT_INTEGER_U64: u64 = 9_007_199_254_740_992;

const SUPPORTED_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "minProperties",
    "maxProperties",
    "items",
    "minItems",
    "maxItems",
    "uniqueItems",
    "enum",
    "const",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "dependentRequired",
    "$ref",
    "$defs",
    "definitions",
    "$schema",
    "$id",
    "title",
    "description",
    "$comment",
    "examples",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
    "format",
];

/// Keywords a `$ref` object may carry alongside `$ref` itself. `$ref` is
/// exclusive (see module header) - any keyword NOT in this list would be
/// silently inert next to `$ref`, which the owner's "nothing is silently
/// ignored" rule forbids, so `compile_node` rejects it outright instead.
/// `compile_node` additionally allows `$defs`/`definitions` here, but ONLY
/// at the schema root (see the module header) - kept out of this shared
/// list since it is not a general `$ref`-sibling rule.
const REF_ALLOWED_SIBLINGS: &[&str] = &[
    "$ref",
    "title",
    "description",
    "$comment",
    "examples",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
];

const SUPPORTED_DRAFTS: &[&str] = &[
    "http://json-schema.org/draft-07/schema#",
    "http://json-schema.org/draft-07/schema",
    "https://json-schema.org/draft-07/schema#",
    "https://json-schema.org/draft-07/schema",
    "https://json-schema.org/draft/2019-09/schema#",
    "https://json-schema.org/draft/2019-09/schema",
    "https://json-schema.org/draft/2020-12/schema#",
    "https://json-schema.org/draft/2020-12/schema",
];

// -----------------------------------------------------------------------
// Compiled representation
// -----------------------------------------------------------------------

/// Compiled JSON Schema (subset). Opaque outside this module. This is the
/// form held long-lived in the publish-path validator cache, so it carries
/// ONLY the validation-oriented IR - no copy of the raw parsed document.
/// `check_compatibility`/`derive_subschema` need the raw JSON shape too, but
/// they always operate on caller-supplied schema text directly (never on a
/// cached `Compiled` instance, see `registry::register`/`set_compatibility`)
/// and get it via `compile_schema_text`, not through this struct.
#[derive(Debug)]
pub struct Compiled {
    schema: SchemaNode,
}

#[derive(Debug, Clone)]
enum SchemaNode {
    Bool(bool),
    Object(Arc<ObjectSchema>),
}

#[derive(Debug)]
struct ObjectSchema {
    types: Option<Vec<JsonType>>,
    properties: BTreeMap<String, SchemaNode>,
    required: BTreeSet<String>,
    additional_properties: AdditionalProperties,
    min_properties: Option<u64>,
    max_properties: Option<u64>,
    items: Option<Box<SchemaNode>>,
    min_items: Option<u64>,
    max_items: Option<u64>,
    unique_items: bool,
    enum_values: Option<Vec<Value>>,
    const_value: Option<Value>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    exclusive_minimum: Option<f64>,
    exclusive_maximum: Option<f64>,
    /// Kept as the original `serde_json::Number` (not `f64`) so `validate`
    /// can distinguish an exact integer divisor from a float one - see
    /// `multipleOf` handling in `validate_object_schema` and the module
    /// header.
    multiple_of: Option<Number>,
    min_length: Option<u64>,
    max_length: Option<u64>,
    pattern: Option<Regex>,
    all_of: Vec<SchemaNode>,
    any_of: Vec<SchemaNode>,
    one_of: Vec<SchemaNode>,
    not: Option<Box<SchemaNode>>,
    dependent_required: BTreeMap<String, Vec<String>>,
}

impl Default for ObjectSchema {
    fn default() -> Self {
        ObjectSchema {
            types: None,
            properties: BTreeMap::new(),
            required: BTreeSet::new(),
            additional_properties: AdditionalProperties::Allowed,
            min_properties: None,
            max_properties: None,
            items: None,
            min_items: None,
            max_items: None,
            unique_items: false,
            enum_values: None,
            const_value: None,
            minimum: None,
            maximum: None,
            exclusive_minimum: None,
            exclusive_maximum: None,
            multiple_of: None,
            min_length: None,
            max_length: None,
            pattern: None,
            all_of: Vec::new(),
            any_of: Vec::new(),
            one_of: Vec::new(),
            not: None,
            dependent_required: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
enum AdditionalProperties {
    /// Absent or `true`.
    Allowed,
    /// `false`.
    Denied,
    /// A schema form - additional properties are validated against it.
    Schema(Box<SchemaNode>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonType {
    Object,
    Array,
    String,
    Number,
    Integer,
    Boolean,
    Null,
}

impl JsonType {
    fn parse(s: &str) -> Option<JsonType> {
        match s {
            "object" => Some(JsonType::Object),
            "array" => Some(JsonType::Array),
            "string" => Some(JsonType::String),
            "number" => Some(JsonType::Number),
            "integer" => Some(JsonType::Integer),
            "boolean" => Some(JsonType::Boolean),
            "null" => Some(JsonType::Null),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            JsonType::Object => "object",
            JsonType::Array => "array",
            JsonType::String => "string",
            JsonType::Number => "number",
            JsonType::Integer => "integer",
            JsonType::Boolean => "boolean",
            JsonType::Null => "null",
        }
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            JsonType::Object => value.is_object(),
            JsonType::Array => value.is_array(),
            JsonType::String => value.is_string(),
            JsonType::Number => value.is_number(),
            JsonType::Integer => is_integer_value(value),
            JsonType::Boolean => value.is_boolean(),
            JsonType::Null => value.is_null(),
        }
    }
}

fn is_integer_value(value: &Value) -> bool {
    match value {
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                true
            } else {
                n.as_f64()
                    .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
            }
        }
        _ => false,
    }
}

fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

// -----------------------------------------------------------------------
// Compile
// -----------------------------------------------------------------------

/// Compile-time context: raw (name -> definition) references for
/// `$defs`/`definitions` at the schema root, memoized compiled results
/// keyed the same way, and the set of keys currently being compiled (for
/// `$ref` cycle detection).
struct Ctx<'a> {
    defs: BTreeMap<String, &'a Value>,
    /// Memoized compiled `$ref` targets, keyed `"$defs/<name>"` /
    /// `"definitions/<name>"`, alongside each entry's HEIGHT: the maximum
    /// depth reached anywhere inside it (structurally, or transitively
    /// through its own `$ref`s) MINUS the depth its own root was compiled
    /// at - i.e. how much additional depth budget the subtree consumes
    /// beyond wherever it is rooted. A cache hit skips re-walking the
    /// target, so `compile_node`'s own `depth > MAX_SCHEMA_DEPTH` check
    /// never runs for anything inside it a second time; `resolve_ref`
    /// re-derives an equivalent bound from the stored height instead -
    /// without it, a `$ref` first resolved shallowly and reused much
    /// deeper elsewhere could push its own descendants past
    /// `MAX_SCHEMA_DEPTH` with no check ever catching it (finding 2).
    cache: HashMap<String, (SchemaNode, u32)>,
    compiling: HashSet<String>,
}

fn ptr(path: &str) -> &str {
    if path.is_empty() {
        "<root>"
    } else {
        path
    }
}

fn inv(path: &str, msg: &str) -> SchemaError {
    SchemaError::Invalid(format!("{}: {msg}", ptr(path)))
}

fn child_path(path: &str, segment: &str) -> String {
    format!("{path}/{segment}")
}

fn validate_schema_draft(map: &Map<String, Value>) -> Result<(), SchemaError> {
    let Some(v) = map.get("$schema") else {
        return Ok(());
    };
    let s = v
        .as_str()
        .ok_or_else(|| inv("", "'$schema' must be a string"))?;
    if !SUPPORTED_DRAFTS.contains(&s) {
        return Err(inv(
            "",
            &format!("unsupported '$schema' draft '{s}' (supported: draft-07, 2019-09, 2020-12)"),
        ));
    }
    Ok(())
}

fn collect_root_defs<'a>(
    map: &'a Map<String, Value>,
    keyword: &'static str,
    ctx: &mut Ctx<'a>,
) -> Result<(), SchemaError> {
    let Some(v) = map.get(keyword) else {
        return Ok(());
    };
    let obj = v
        .as_object()
        .ok_or_else(|| inv("", &format!("'{keyword}' must be an object")))?;
    for (name, sub) in obj {
        ctx.defs.insert(format!("{keyword}/{name}"), sub);
    }
    Ok(())
}

fn parse_local_ref(r: &str) -> Option<(&'static str, String)> {
    if let Some(name) = r.strip_prefix("#/$defs/") {
        if name.is_empty() || name.contains('/') {
            return None;
        }
        Some(("$defs", name.to_string()))
    } else if let Some(name) = r.strip_prefix("#/definitions/") {
        if name.is_empty() || name.contains('/') {
            return None;
        }
        Some(("definitions", name.to_string()))
    } else {
        None
    }
}

/// Compiles the raw JSON body `def_value` of a `$defs`/`definitions` entry
/// `key` fresh (cache miss), tracking the maximum absolute depth reached
/// anywhere within it via a dedicated LOCAL `max_depth` accumulator (seeded
/// at `compiled_depth`, the depth its own root is compiled at), then caches
/// the result alongside its HEIGHT (`max_depth` reached minus
/// `compiled_depth`) - see `Ctx::cache`'s doc comment. Shared by
/// `resolve_ref` (cache miss path) and `compile_schema_text`'s coverage pass
/// (unreferenced `$defs`/`definitions` entries), so both populate the cache
/// with the same height accounting.
fn compile_and_cache_def<'a>(
    key: String,
    def_value: &'a Value,
    ctx: &mut Ctx<'a>,
    compiled_depth: u32,
) -> Result<(SchemaNode, u32), SchemaError> {
    ctx.compiling.insert(key.clone());
    let mut max_depth = compiled_depth;
    let result = compile_node(
        def_value,
        &format!("/{key}"),
        ctx,
        compiled_depth,
        &mut max_depth,
    );
    ctx.compiling.remove(&key);
    let node = result?;
    let height = max_depth.saturating_sub(compiled_depth);
    ctx.cache.insert(key, (node.clone(), height));
    Ok((node, height))
}

fn resolve_ref<'a>(
    r: &str,
    path: &str,
    ctx: &mut Ctx<'a>,
    depth: u32,
    max_depth: &mut u32,
) -> Result<SchemaNode, SchemaError> {
    let Some((container, name)) = parse_local_ref(r) else {
        return Err(inv(
            path,
            &format!(
                "unsupported '$ref' target '{r}' (only '#/$defs/<name>' and \
                 '#/definitions/<name>' local references are supported)"
            ),
        ));
    };
    let key = format!("{container}/{name}");
    if let Some((cached, cached_height)) = ctx.cache.get(&key) {
        // The cache hit bypasses `compile_node`'s own depth check for
        // everything inside the cached subtree, so re-derive an equivalent
        // bound here from the subtree's stored HEIGHT: if reused here, its
        // root would sit at `depth + 1`, so the worst absolute depth any
        // node inside it could now reach is `depth + 1 + cached_height`.
        let worst_case_depth = (depth + 1).saturating_add(*cached_height);
        if worst_case_depth > MAX_SCHEMA_DEPTH {
            return Err(inv(
                path,
                &format!(
                    "schema nesting/`$ref` chain exceeds the maximum depth of {MAX_SCHEMA_DEPTH}"
                ),
            ));
        }
        *max_depth = (*max_depth).max(worst_case_depth);
        return Ok(cached.clone());
    }
    if ctx.compiling.contains(&key) {
        return Err(inv(path, &format!("'$ref' cycle detected at '#/{key}'")));
    }
    let Some(def_value) = ctx.defs.get(&key).copied() else {
        return Err(inv(
            path,
            &format!("'$ref' target '#/{key}' does not resolve to an existing definition"),
        ));
    };
    let compiled_depth = depth + 1;
    let (node, height) = compile_and_cache_def(key, def_value, ctx, compiled_depth)?;
    *max_depth = (*max_depth).max(compiled_depth + height);
    Ok(node)
}

fn compile_node<'a>(
    value: &Value,
    path: &str,
    ctx: &mut Ctx<'a>,
    depth: u32,
    max_depth: &mut u32,
) -> Result<SchemaNode, SchemaError> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(inv(
            path,
            &format!("schema nesting/`$ref` chain exceeds the maximum depth of {MAX_SCHEMA_DEPTH}"),
        ));
    }
    *max_depth = (*max_depth).max(depth);
    match value {
        Value::Bool(b) => Ok(SchemaNode::Bool(*b)),
        Value::Object(map) => {
            for key in map.keys() {
                if !SUPPORTED_KEYWORDS.contains(&key.as_str()) {
                    return Err(inv(path, &format!("unsupported keyword '{key}'")));
                }
            }
            if let Some(reference) = map.get("$ref") {
                // `$ref` is exclusive (see module header): a validating
                // sibling would be silently inert, so only annotation-only
                // siblings are allowed here - anything else is rejected
                // outright rather than ignored. `$defs`/`definitions` are
                // additionally allowed AT THE ROOT ONLY: they carry no
                // validating semantics of their own (they are a lookup
                // table, never applied directly to the instance), and
                // without this a root-level `$ref` schema could never be
                // registered at all, since its `$defs` would have nowhere
                // else to live.
                for key in map.keys() {
                    let allowed_here = REF_ALLOWED_SIBLINGS.contains(&key.as_str())
                        || (path.is_empty() && matches!(key.as_str(), "$defs" | "definitions"));
                    if !allowed_here {
                        return Err(SchemaError::Invalid(format!(
                            "keyword '{key}' next to '$ref' at {} is not supported (put it in \
                             the referenced definition)",
                            ptr(path)
                        )));
                    }
                }
                validate_annotation_keywords(map, path)?;
                let r = reference
                    .as_str()
                    .ok_or_else(|| inv(path, "'$ref' must be a string"))?;
                return resolve_ref(r, path, ctx, depth, max_depth);
            }
            Ok(SchemaNode::Object(Arc::new(compile_object(
                map, path, ctx, depth, max_depth,
            )?)))
        }
        other => Err(inv(
            path,
            &format!(
                "schema must be an object or a boolean, got {}",
                value_type_name(other)
            ),
        )),
    }
}

fn parse_type_keyword(v: &Value, path: &str) -> Result<Vec<JsonType>, SchemaError> {
    match v {
        Value::String(s) => JsonType::parse(s)
            .map(|t| vec![t])
            .ok_or_else(|| inv(path, &format!("unknown type '{s}'"))),
        Value::Array(arr) => {
            if arr.is_empty() {
                return Err(inv(path, "'type' array must not be empty"));
            }
            arr.iter()
                .map(|item| {
                    let s = item
                        .as_str()
                        .ok_or_else(|| inv(path, "'type' array items must be strings"))?;
                    JsonType::parse(s).ok_or_else(|| inv(path, &format!("unknown type '{s}'")))
                })
                .collect()
        }
        _ => Err(inv(
            path,
            "'type' must be a string or a non-empty array of strings",
        )),
    }
}

fn parse_string_array(
    v: &Value,
    path: &str,
    name: &str,
    enforce_unique: bool,
) -> Result<Vec<String>, SchemaError> {
    let arr = v
        .as_array()
        .ok_or_else(|| inv(path, &format!("'{name}' must be an array of strings")))?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| inv(path, &format!("'{name}' items must be strings")))?
            .to_string();
        if enforce_unique && !seen.insert(s.clone()) {
            return Err(inv(
                path,
                &format!("'{name}' must not contain duplicate entries (duplicate '{s}')"),
            ));
        }
        out.push(s);
    }
    Ok(out)
}

fn parse_non_negative_int(v: &Value, path: &str, name: &str) -> Result<u64, SchemaError> {
    v.as_u64()
        .ok_or_else(|| inv(path, &format!("'{name}' must be a non-negative integer")))
}

fn parse_number(v: &Value, path: &str, name: &str) -> Result<f64, SchemaError> {
    v.as_f64()
        .ok_or_else(|| inv(path, &format!("'{name}' must be a number")))
}

fn compile_object<'a>(
    map: &Map<String, Value>,
    path: &str,
    ctx: &mut Ctx<'a>,
    depth: u32,
    max_depth: &mut u32,
) -> Result<ObjectSchema, SchemaError> {
    let mut schema = ObjectSchema::default();

    if let Some(v) = map.get("type") {
        schema.types = Some(parse_type_keyword(v, path)?);
    }

    if let Some(v) = map.get("properties") {
        let obj = v
            .as_object()
            .ok_or_else(|| inv(path, "'properties' must be an object"))?;
        for (name, sub) in obj {
            let child = compile_node(
                sub,
                &child_path(path, &format!("properties/{name}")),
                ctx,
                depth + 1,
                max_depth,
            )?;
            schema.properties.insert(name.clone(), child);
        }
    }

    if let Some(v) = map.get("required") {
        schema.required = parse_string_array(v, path, "required", true)?
            .into_iter()
            .collect();
    }

    if let Some(v) = map.get("additionalProperties") {
        schema.additional_properties = match v {
            Value::Bool(true) => AdditionalProperties::Allowed,
            Value::Bool(false) => AdditionalProperties::Denied,
            Value::Object(_) => AdditionalProperties::Schema(Box::new(compile_node(
                v,
                &child_path(path, "additionalProperties"),
                ctx,
                depth + 1,
                max_depth,
            )?)),
            _ => {
                return Err(inv(
                    path,
                    "'additionalProperties' must be a boolean or a schema",
                ))
            }
        };
    }

    if let Some(v) = map.get("minProperties") {
        schema.min_properties = Some(parse_non_negative_int(v, path, "minProperties")?);
    }
    if let Some(v) = map.get("maxProperties") {
        schema.max_properties = Some(parse_non_negative_int(v, path, "maxProperties")?);
    }

    if let Some(v) = map.get("items") {
        if v.is_array() {
            return Err(inv(
                path,
                "'items' must be a single schema, not an array (tuple validation is not supported)",
            ));
        }
        schema.items = Some(Box::new(compile_node(
            v,
            &child_path(path, "items"),
            ctx,
            depth + 1,
            max_depth,
        )?));
    }

    if let Some(v) = map.get("minItems") {
        schema.min_items = Some(parse_non_negative_int(v, path, "minItems")?);
    }
    if let Some(v) = map.get("maxItems") {
        schema.max_items = Some(parse_non_negative_int(v, path, "maxItems")?);
    }
    if let Some(v) = map.get("uniqueItems") {
        schema.unique_items = v
            .as_bool()
            .ok_or_else(|| inv(path, "'uniqueItems' must be a boolean"))?;
    }

    if let Some(v) = map.get("enum") {
        let arr = v
            .as_array()
            .ok_or_else(|| inv(path, "'enum' must be a non-empty array"))?;
        if arr.is_empty() {
            return Err(inv(path, "'enum' must not be empty"));
        }
        schema.enum_values = Some(arr.clone());
    }

    if let Some(v) = map.get("const") {
        schema.const_value = Some(v.clone());
    }

    if let Some(v) = map.get("minimum") {
        schema.minimum = Some(parse_number(v, path, "minimum")?);
    }
    if let Some(v) = map.get("maximum") {
        schema.maximum = Some(parse_number(v, path, "maximum")?);
    }
    if let Some(v) = map.get("exclusiveMinimum") {
        schema.exclusive_minimum = Some(parse_number(v, path, "exclusiveMinimum")?);
    }
    if let Some(v) = map.get("exclusiveMaximum") {
        schema.exclusive_maximum = Some(parse_number(v, path, "exclusiveMaximum")?);
    }
    if let Some(v) = map.get("multipleOf") {
        // Kept as the original `Number` (not just its `f64` value) so
        // `validate` can tell an exact-integer divisor from a float one -
        // see `multiple_of`'s field doc and the module header.
        let Value::Number(num) = v else {
            return Err(inv(path, "'multipleOf' must be a number"));
        };
        let n = num
            .as_f64()
            .ok_or_else(|| inv(path, "'multipleOf' must be a number"))?;
        if n.is_nan() || n <= 0.0 {
            return Err(inv(path, "'multipleOf' must be greater than 0"));
        }
        schema.multiple_of = Some(num.clone());
    }

    if let Some(v) = map.get("minLength") {
        schema.min_length = Some(parse_non_negative_int(v, path, "minLength")?);
    }
    if let Some(v) = map.get("maxLength") {
        schema.max_length = Some(parse_non_negative_int(v, path, "maxLength")?);
    }

    if let Some(v) = map.get("pattern") {
        let s = v
            .as_str()
            .ok_or_else(|| inv(path, "'pattern' must be a string"))?;
        let re = RegexBuilder::new(s)
            .size_limit(SIZE_LIMIT_BYTES)
            .build()
            .map_err(|e| inv(path, &format!("invalid 'pattern': {e}")))?;
        schema.pattern = Some(re);
    }

    for kw in ["allOf", "anyOf", "oneOf"] {
        if let Some(v) = map.get(kw) {
            let arr = v
                .as_array()
                .ok_or_else(|| inv(path, &format!("'{kw}' must be a non-empty array")))?;
            if arr.is_empty() {
                return Err(inv(path, &format!("'{kw}' must not be empty")));
            }
            let mut nodes = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                nodes.push(compile_node(
                    item,
                    &child_path(path, &format!("{kw}/{i}")),
                    ctx,
                    depth + 1,
                    max_depth,
                )?);
            }
            match kw {
                "allOf" => schema.all_of = nodes,
                "anyOf" => schema.any_of = nodes,
                "oneOf" => schema.one_of = nodes,
                _ => unreachable!(),
            }
        }
    }

    if let Some(v) = map.get("not") {
        schema.not = Some(Box::new(compile_node(
            v,
            &child_path(path, "not"),
            ctx,
            depth + 1,
            max_depth,
        )?));
    }

    if let Some(v) = map.get("dependentRequired") {
        let obj = v
            .as_object()
            .ok_or_else(|| inv(path, "'dependentRequired' must be an object"))?;
        for (k, val) in obj {
            let arr = parse_string_array(val, path, "dependentRequired", false)?;
            schema.dependent_required.insert(k.clone(), arr);
        }
    }

    // `$defs`/`definitions`: root-level entries are pre-scanned into
    // `ctx.defs` (see `compile`) and validated either lazily via `$ref` or
    // by the post-compile coverage pass - never eagerly recursed into here,
    // to avoid compiling them out of dependency order. A NESTED occurrence
    // (unusual but structurally legal) is validated eagerly right here,
    // since `$ref` can never address it - JSON Pointer targets always
    // resolve against the document root, not the current schema position.
    for kw in ["$defs", "definitions"] {
        if let Some(v) = map.get(kw) {
            let obj = v
                .as_object()
                .ok_or_else(|| inv(path, &format!("'{kw}' must be an object")))?;
            if !path.is_empty() {
                for (name, sub) in obj {
                    compile_node(
                        sub,
                        &child_path(path, &format!("{kw}/{name}")),
                        ctx,
                        depth + 1,
                        max_depth,
                    )?;
                }
            }
        }
    }

    validate_annotation_keywords(map, path)?;
    // `default` and `$ref` themselves: no further structural validation.

    Ok(schema)
}

/// Loosely type-checks the annotation-only keywords (accepted, otherwise
/// ignored at validation time). Shared by `compile_object`'s normal walk
/// and by `compile_node`'s `$ref`-sibling check - the latter never sees
/// `$schema`/`$id`/`format` in practice since `REF_ALLOWED_SIBLINGS`
/// excludes them, but the checks are harmless no-ops when absent.
fn validate_annotation_keywords(map: &Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    if let Some(v) = map.get("$schema") {
        v.as_str()
            .ok_or_else(|| inv(path, "'$schema' must be a string"))?;
    }
    if let Some(v) = map.get("$id") {
        v.as_str()
            .ok_or_else(|| inv(path, "'$id' must be a string"))?;
    }
    for kw in ["title", "description", "$comment"] {
        if let Some(v) = map.get(kw) {
            v.as_str()
                .ok_or_else(|| inv(path, &format!("'{kw}' must be a string")))?;
        }
    }
    if let Some(v) = map.get("examples") {
        v.as_array()
            .ok_or_else(|| inv(path, "'examples' must be an array"))?;
    }
    for kw in ["deprecated", "readOnly", "writeOnly"] {
        if let Some(v) = map.get(kw) {
            v.as_bool()
                .ok_or_else(|| inv(path, &format!("'{kw}' must be a boolean")))?;
        }
    }
    if let Some(v) = map.get("format") {
        v.as_str()
            .ok_or_else(|| inv(path, "'format' must be a string"))?;
    }
    Ok(())
}

// -----------------------------------------------------------------------
// Validate
// -----------------------------------------------------------------------

fn violation(path: &str, msg: &str) -> SchemaError {
    SchemaError::Violation(format!("{}: {msg}", ptr(path)))
}

/// Numeric equality for `json_deep_eq`/`const`/`enum`/`uniqueItems`: compares
/// a pair of `serde_json::Number`s by `as_i64`, then `as_u64`, then `as_f64`,
/// in that priority order (see the module header). Two integer-typed numbers
/// - regardless of JSON literal syntax, and regardless of magnitude - compare
/// exactly with no precision loss; `serde_json::Number::as_f64` on an integer
/// beyond 2^53 would silently round to its nearest representable double,
/// which is exactly the bug this ordering avoids (two DIFFERENT large
/// integers can round to the SAME double). Only when neither side has an
/// exact integer representation do both fall back to `f64`, which is then
/// only trustworthy within +/-2^53 - an intrinsic property of that fallback
/// tier, not something this function separately re-checks.
fn number_eq(x: &Number, y: &Number) -> bool {
    if let (Some(a), Some(b)) = (x.as_i64(), y.as_i64()) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (x.as_u64(), y.as_u64()) {
        return a == b;
    }
    x.as_f64() == y.as_f64()
}

/// The exact integer value of `n`, if it has one - `Some` for any JSON
/// integer literal (`i64` or `u64` range, unified into `i128` so the two can
/// be compared/reduced directly), `None` for a JSON float literal. Used by
/// `multipleOf` to pick exact modulo arithmetic over `n`'s value and
/// divisor whenever both are exact integers.
fn number_as_exact_i128(n: &Number) -> Option<i128> {
    if let Some(i) = n.as_i64() {
        return Some(i as i128);
    }
    n.as_u64().map(|u| u as i128)
}

/// Deep JSON equality treating numbers by numeric value (so `1` and `1.0`
/// compare equal, matching JSON Schema's definition of instance equality)
/// rather than `serde_json::Value`'s derived `PartialEq`, which compares the
/// `Number`'s internal representation and would otherwise treat an
/// integer-typed and float-typed encoding of the same value as unequal.
fn json_deep_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => number_eq(x, y),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(xi, yi)| json_deep_eq(xi, yi))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|yv| json_deep_eq(v, yv)))
        }
        _ => a == b,
    }
}

/// Normalizes a number for `uniqueItems` canonicalization (see
/// `canonicalize`): folds any integral value within +/-2^53 - regardless of
/// whether it arrived as an exact `i64`/`u64` or as an integral `f64` (e.g.
/// JSON `5` vs `5.0`) - onto the SAME `serde_json::Number`, so two items
/// that `json_deep_eq`/`number_eq` treat as equal always canonicalize to the
/// same text.
///
/// Beyond +/-2^53, this deliberately gives up exactness and routes through
/// the SAME `as_f64` fallback tier `number_eq` itself falls back to once
/// neither side has a matching exact-integer representation: `number_eq`
/// compares an out-of-range integer literal against a float literal via
/// `as_f64`, which silently rounds the integer to its nearest representable
/// double - so keeping the integer's own exact text here (as an earlier
/// version of this function did) would let two values `number_eq` treats as
/// equal (because they round to the same double) canonicalize to DIFFERENT
/// keys, and `uniqueItems` would miss the duplicate (finding 6). Folding
/// every number beyond that boundary through the same lossy `as_f64` step
/// keeps `uniqueItems` consistent with `number_eq`'s own precision tier,
/// at the cost of two distinct huge integers that happen to round to the
/// same double now also canonicalizing identically - an intrinsic
/// consequence of `number_eq`'s fallback, not a separate bug here.
fn canonical_number(n: &Number) -> Number {
    if let Some(i) = n.as_i64() {
        if i.unsigned_abs() <= MAX_EXACT_INTEGER_U64 {
            return Number::from(i);
        }
    } else if let Some(u) = n.as_u64() {
        if u <= MAX_EXACT_INTEGER_U64 {
            return Number::from(u);
        }
    }
    let f = n.as_f64().unwrap_or(f64::NAN);
    if f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_EXACT_INTEGER_F64 {
        return Number::from(f as i64);
    }
    Number::from_f64(f).unwrap_or_else(|| n.clone())
}

/// Writes a canonical, deep-equality-consistent text form of `value` into
/// `out`: numbers normalized via `canonical_number`, object keys explicitly
/// sorted. This crate's `serde_json` is built with the `preserve_order`
/// feature ON (pulled in transitively - see `cargo tree -e features -i
/// serde_json`), so `serde_json::Map` is an insertion-ordered `IndexMap`,
/// NOT a `BTreeMap`: two objects with the same key/value pairs in a
/// different source order (`{"a":1,"b":2}` vs `{"b":2,"a":1}`, which JSON
/// Schema - and `json_deep_eq` - treat as equal) would otherwise
/// canonicalize to different text and `uniqueItems` would miss the
/// duplicate. Building the canonical text directly (rather than rebuilding
/// a `Value` and serializing that) avoids ever routing object keys back
/// through `Map`'s own iteration order.
fn canonicalize_into(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            write!(out, "{}", canonical_number(n)).expect("write! to a String never fails");
        }
        Value::String(s) => {
            out.push_str(&serde_json::to_string(s).expect("serializing a &str never fails"));
        }
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonicalize_into(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            out.push('{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).expect("serializing a &str never fails"));
                out.push(':');
                canonicalize_into(v, out);
            }
            out.push('}');
        }
    }
}

fn budget_exhausted(path: &str) -> SchemaError {
    violation(
        path,
        &format!("validation step budget exhausted (limit {MAX_VALIDATION_STEPS} steps)"),
    )
}

/// The violation detail of a payload that is not JSON at all; a bridge's dead
/// letter tells it apart (`dlq.bridge_reason = invalid_json`) by this value.
pub(crate) const PAYLOAD_NOT_JSON: &str = "<root>: payload is not valid JSON";

fn validate_node(
    node: &SchemaNode,
    value: &Value,
    path: &mut String,
    steps: &mut u32,
) -> Result<(), SchemaError> {
    *steps += 1;
    if *steps > MAX_VALIDATION_STEPS {
        return Err(budget_exhausted(path));
    }
    match node {
        SchemaNode::Bool(true) => Ok(()),
        SchemaNode::Bool(false) => {
            Err(violation(path, "schema is 'false': no value is valid here"))
        }
        SchemaNode::Object(schema) => validate_object_schema(schema, value, path, steps),
    }
}

fn validate_object_schema(
    schema: &ObjectSchema,
    value: &Value,
    path: &mut String,
    steps: &mut u32,
) -> Result<(), SchemaError> {
    if let Some(types) = &schema.types {
        if !types.iter().any(|t| t.matches(value)) {
            let expected: Vec<&str> = types.iter().map(|t| t.as_str()).collect();
            return Err(violation(
                path,
                &format!("expected {}", expected.join(" or ")),
            ));
        }
    }

    if let Some(values) = &schema.enum_values {
        if !values.iter().any(|v| json_deep_eq(v, value)) {
            return Err(violation(path, "value is not in 'enum'"));
        }
    }

    if let Some(cv) = &schema.const_value {
        if !json_deep_eq(cv, value) {
            return Err(violation(path, "value does not equal 'const'"));
        }
    }

    match value {
        Value::Object(obj) => {
            for name in &schema.required {
                if !obj.contains_key(name) {
                    return Err(violation(
                        path,
                        &format!("missing required property '{name}'"),
                    ));
                }
            }
            if let Some(min) = schema.min_properties {
                if (obj.len() as u64) < min {
                    return Err(violation(
                        path,
                        &format!("fewer properties than minProperties {min}"),
                    ));
                }
            }
            if let Some(max) = schema.max_properties {
                if (obj.len() as u64) > max {
                    return Err(violation(
                        path,
                        &format!("more properties than maxProperties {max}"),
                    ));
                }
            }

            for (name, sub_value) in obj {
                let mark = path.len();
                path.push('/');
                path.push_str(name);
                let result = if let Some(sub_schema) = schema.properties.get(name) {
                    validate_node(sub_schema, sub_value, path, steps)
                } else {
                    match &schema.additional_properties {
                        AdditionalProperties::Allowed => Ok(()),
                        AdditionalProperties::Denied => {
                            Err(violation(path, "additional property is not allowed"))
                        }
                        AdditionalProperties::Schema(sub) => {
                            validate_node(sub, sub_value, path, steps)
                        }
                    }
                };
                path.truncate(mark);
                result?;
            }

            for (dep_prop, deps) in &schema.dependent_required {
                if obj.contains_key(dep_prop) {
                    for req in deps {
                        if !obj.contains_key(req) {
                            return Err(violation(
                                path,
                                &format!(
                                    "property '{dep_prop}' requires property '{req}' to also be present"
                                ),
                            ));
                        }
                    }
                }
            }
        }
        Value::Array(arr) => {
            if let Some(min) = schema.min_items {
                if (arr.len() as u64) < min {
                    return Err(violation(path, &format!("fewer items than minItems {min}")));
                }
            }
            if let Some(max) = schema.max_items {
                if (arr.len() as u64) > max {
                    return Err(violation(path, &format!("more items than maxItems {max}")));
                }
            }
            if schema.unique_items {
                // O(n): canonicalize each item into a comparable text key
                // instead of an O(n^2) pairwise deep-equality scan - the
                // latter turns a large array of repeated values into a
                // publish-time hang (see the module header).
                let mut seen: HashSet<String> = HashSet::with_capacity(arr.len());
                for item in arr {
                    let mut key = String::new();
                    canonicalize_into(item, &mut key);
                    if !seen.insert(key) {
                        return Err(violation(path, "items are not unique"));
                    }
                }
            }
            if let Some(item_schema) = &schema.items {
                for (i, item) in arr.iter().enumerate() {
                    let mark = path.len();
                    write!(path, "/{i}").expect("write! to a String never fails");
                    let result = validate_node(item_schema, item, path, steps);
                    path.truncate(mark);
                    result?;
                }
            }
        }
        Value::String(s) => {
            let len = s.chars().count() as u64;
            if let Some(min) = schema.min_length {
                if len < min {
                    return Err(violation(path, &format!("shorter than minLength {min}")));
                }
            }
            if let Some(max) = schema.max_length {
                if len > max {
                    return Err(violation(path, &format!("longer than maxLength {max}")));
                }
            }
            if let Some(re) = &schema.pattern {
                if !re.is_match(s) {
                    return Err(violation(path, "does not match pattern"));
                }
            }
        }
        Value::Number(num) => {
            let n = num.as_f64().unwrap_or(f64::NAN);
            if let Some(min) = schema.minimum {
                if n < min {
                    return Err(violation(path, &format!("below minimum {min}")));
                }
            }
            if let Some(max) = schema.maximum {
                if n > max {
                    return Err(violation(path, &format!("above maximum {max}")));
                }
            }
            if let Some(ex_min) = schema.exclusive_minimum {
                if n <= ex_min {
                    return Err(violation(
                        path,
                        &format!("at or below exclusiveMinimum {ex_min}"),
                    ));
                }
            }
            if let Some(ex_max) = schema.exclusive_maximum {
                if n >= ex_max {
                    return Err(violation(
                        path,
                        &format!("at or above exclusiveMaximum {ex_max}"),
                    ));
                }
            }
            if let Some(m) = &schema.multiple_of {
                let violates = match (number_as_exact_i128(num), number_as_exact_i128(m)) {
                    // Both sides are exact integers (any magnitude): exact
                    // modulo arithmetic, no floating-point error possible.
                    (Some(value_i), Some(div_i)) => value_i % div_i != 0,
                    _ => {
                        let ratio = n / m.as_f64().unwrap_or(f64::NAN);
                        // Beyond +/-2^53 a `f64` has no fractional bits left
                        // to compare - the check would be a silent no-op
                        // rather than a real constraint, so treat it (and
                        // any non-finite ratio, e.g. from overflow) as an
                        // unverifiable violation instead of accepting it.
                        !ratio.is_finite()
                            || ratio.abs() > MAX_EXACT_INTEGER_F64
                            || (ratio - ratio.round()).abs() > 1e-9 * ratio.abs().max(1.0)
                    }
                };
                if violates {
                    return Err(violation(path, "not a multiple of 'multipleOf'"));
                }
            }
        }
        _ => {}
    }

    for sub in &schema.all_of {
        validate_node(sub, value, path, steps)?;
    }

    if !schema.any_of.is_empty() {
        let mut matched = false;
        for sub in &schema.any_of {
            let ok = validate_node(sub, value, path, steps).is_ok();
            if *steps > MAX_VALIDATION_STEPS {
                return Err(budget_exhausted(path));
            }
            if ok {
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(violation(
                path,
                "value does not match any branch of 'anyOf'",
            ));
        }
    }

    if !schema.one_of.is_empty() {
        let mut match_count = 0usize;
        for sub in &schema.one_of {
            let ok = validate_node(sub, value, path, steps).is_ok();
            if *steps > MAX_VALIDATION_STEPS {
                return Err(budget_exhausted(path));
            }
            if ok {
                match_count += 1;
            }
        }
        match match_count {
            1 => {}
            0 => {
                return Err(violation(
                    path,
                    "value does not match any branch of 'oneOf'",
                ))
            }
            _ => {
                return Err(violation(
                    path,
                    "value matches more than one branch of 'oneOf'",
                ))
            }
        }
    }

    if let Some(not_schema) = &schema.not {
        let matched_not = validate_node(not_schema, value, path, steps).is_ok();
        // Fail closed, matching the `anyOf`/`oneOf` arms above: if the inner
        // walk exhausted the step budget, `Ok` doesn't mean "not' was
        // satisfied", it means the walk gave up. Treating that as "not"
        // succeeding would accept an otherwise-violating record.
        if *steps > MAX_VALIDATION_STEPS {
            return Err(budget_exhausted(path));
        }
        if matched_not {
            return Err(violation(path, "value must not match the 'not' schema"));
        }
    }

    Ok(())
}

// -----------------------------------------------------------------------
// Compatibility
// -----------------------------------------------------------------------

fn properties_map(v: &Value) -> BTreeMap<&str, &Value> {
    v.get("properties")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
        .unwrap_or_default()
}

fn required_set(v: &Value) -> BTreeSet<&str> {
    v.get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn additional_properties_is_false(v: &Value) -> bool {
    matches!(v.get("additionalProperties"), Some(Value::Bool(false)))
}

/// Root keys the structural compatibility check evaluates directly
/// (`properties`/`required`/`type`) or handles via its own dedicated rule
/// (`additionalProperties`, see `check_additional_properties_schema_form`).
const COMPAT_STRUCTURALLY_HANDLED_ROOT_KEYS: &[&str] =
    &["properties", "required", "type", "additionalProperties"];

/// Root keys that never affect validation and so are exempt from the
/// "every other root key must be unchanged" rule below - same list as
/// `REF_ALLOWED_SIBLINGS` plus `format`, i.e. every annotation-only keyword
/// this module accepts.
const COMPAT_ANNOTATION_ONLY_ROOT_KEYS: &[&str] = &[
    "$schema",
    "$id",
    "title",
    "description",
    "$comment",
    "examples",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
    "format",
];

/// Owner decision 2 ("nothing outside the supported subset may be silently
/// ignored") applied to compatibility checking: every root keyword this
/// module supports OTHER than the four handled structurally above, the
/// annotation-only ones, and `$defs`/`definitions` (handled separately by
/// `check_reachable_defs_are_unchanged`, see its doc comment) must be
/// byte-for-byte deep-equal between `old` and `new`, or the change is
/// `Incompatible`. This is the fail-closed backstop for everything the
/// structural comparison cannot see on its own - `minProperties`/
/// `maxProperties`, `allOf`/`anyOf`/`oneOf`/`not`, `dependentRequired`,
/// `enum`, `const`.
fn check_other_root_keys_are_unchanged(old: &Value, new: &Value) -> Result<(), SchemaError> {
    let (Some(old_map), Some(new_map)) = (old.as_object(), new.as_object()) else {
        return Ok(()); // Non-object roots are rejected earlier by `root_type_includes_object`.
    };
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    keys.extend(old_map.keys().map(String::as_str));
    keys.extend(new_map.keys().map(String::as_str));
    for key in keys {
        if key == "$defs" || key == "definitions" {
            continue; // Handled by `check_reachable_defs_are_unchanged` instead.
        }
        if COMPAT_STRUCTURALLY_HANDLED_ROOT_KEYS.contains(&key)
            || COMPAT_ANNOTATION_ONLY_ROOT_KEYS.contains(&key)
        {
            continue;
        }
        let old_v = old_map.get(key);
        let new_v = new_map.get(key);
        let equal = match (old_v, new_v) {
            (Some(a), Some(b)) => json_deep_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !equal {
            return Err(SchemaError::Incompatible(format!(
                "root keyword '{key}' changed and is not covered by the structural \
                 properties/required/type/additionalProperties compatibility check"
            )));
        }
    }
    Ok(())
}

/// Collects `"$defs/<name>"` / `"definitions/<name>"` -> raw definition body
/// pairs present at `v`'s root. Shared by `derive_subschema`'s reachability
/// pruning and `check_reachable_defs_are_unchanged` below.
fn defs_by_key(v: &Value) -> BTreeMap<String, &Value> {
    let mut out = BTreeMap::new();
    for kw in ["$defs", "definitions"] {
        if let Some(Value::Object(obj)) = v.get(kw) {
            for (name, sub) in obj {
                out.insert(format!("{kw}/{name}"), sub);
            }
        }
    }
    out
}

/// `$defs`/`definitions` entries transitively reachable (via `$ref`) from
/// `v`'s `properties`.
fn defs_reachable_from_properties(v: &Value) -> BTreeSet<String> {
    let mut ref_roots = BTreeSet::new();
    if let Some(Value::Object(props)) = v.get("properties") {
        for sub in props.values() {
            collect_ref_targets(sub, &mut ref_roots);
        }
    }
    reachable_defs(&ref_roots, &defs_by_key(v))
}

/// Finding 5 (F3 second-pass review): only `$defs`/`definitions` entries
/// transitively reachable from the OLD schema's `properties` are required to
/// stay byte-for-byte unchanged between `old` and `new`. A definition that
/// is unreachable from any OLD property - including one added purely
/// alongside a brand-new, purely-additive `new` property - has no effect on
/// `validate`'s behavior against data written under the OLD schema, so
/// requiring it to match exactly would reject genuinely compatible changes
/// (e.g. Backward-adding an optional property whose subschema happens to be
/// factored out into a new `$defs` entry via `$ref` instead of inlined).
/// A definition reachable from an OLD property must still match exactly on
/// both sides: this is what keeps the `$ref`-mediated bypass closed, where
/// `properties.x = {"$ref": "#/$defs/Id"}` looks unchanged at the property
/// level but `$defs.Id` itself was silently swapped underneath it.
fn check_reachable_defs_are_unchanged(old: &Value, new: &Value) -> Result<(), SchemaError> {
    let reachable = defs_reachable_from_properties(old);
    if reachable.is_empty() {
        return Ok(());
    }
    let old_defs = defs_by_key(old);
    let new_defs = defs_by_key(new);
    for key in &reachable {
        let equal = match (old_defs.get(key.as_str()), new_defs.get(key.as_str())) {
            (Some(a), Some(b)) => json_deep_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !equal {
            return Err(SchemaError::Incompatible(format!(
                "definition '#/{key}', reachable from an old-schema property, changed and is not \
                 covered by the structural properties/required/type/additionalProperties \
                 compatibility check"
            )));
        }
    }
    Ok(())
}

/// Schema-form `additionalProperties` (an object, not a boolean) must be
/// deep-equal on both sides - the boolean-only widening rule in
/// `check_direction` does not apply to it, since a schema constrains the
/// SHAPE of additional properties, not just whether they are allowed.
fn check_additional_properties_schema_form_is_unchanged(
    old: &Value,
    new: &Value,
) -> Result<(), SchemaError> {
    let old_ap = old.get("additionalProperties");
    let new_ap = new.get("additionalProperties");
    let old_is_schema = matches!(old_ap, Some(Value::Object(_)));
    let new_is_schema = matches!(new_ap, Some(Value::Object(_)));
    if !old_is_schema && !new_is_schema {
        return Ok(());
    }
    let equal = match (old_ap, new_ap) {
        (Some(a), Some(b)) => json_deep_eq(a, b),
        _ => false,
    };
    if !equal {
        return Err(SchemaError::Incompatible(
            "root keyword 'additionalProperties' (schema form) changed".to_string(),
        ));
    }
    Ok(())
}

fn type_set(v: &Value) -> Option<BTreeSet<String>> {
    match v.get("type") {
        None => None,
        Some(Value::String(s)) => Some([s.clone()].into_iter().collect()),
        Some(Value::Array(arr)) => Some(
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

fn root_type_includes_object(v: &Value) -> bool {
    match v.get("type") {
        None => true,
        Some(Value::String(s)) => s == "object",
        Some(Value::Array(arr)) => arr.iter().any(|x| x.as_str() == Some("object")),
        _ => false,
    }
}

/// `types_reader` must be able to accept everything `types_data` allows -
/// equal types match, and `integer` in `types_data` is satisfied by
/// `number` in `types_reader` (the one widening rule this subset supports).
/// `None` means "no `type` restriction", i.e. every instance type: an
/// unrestricted reader accepts any data; an unrestricted data-writer can
/// only be safely read by an equally unrestricted reader.
fn types_widened_or_equal(
    data: &Option<BTreeSet<String>>,
    reader: &Option<BTreeSet<String>>,
) -> bool {
    match (data, reader) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(d), Some(r)) => d
            .iter()
            .all(|dt| r.contains(dt) || (dt == "integer" && r.contains("number"))),
    }
}

fn without_type_key(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut clone = map.clone();
            clone.remove("type");
            Value::Object(clone)
        }
        other => other.clone(),
    }
}

fn check_shared_properties_differ_only_by_type(
    old: &Value,
    new: &Value,
) -> Result<(), SchemaError> {
    let old_props = properties_map(old);
    let new_props = properties_map(new);
    for (name, old_schema) in &old_props {
        if let Some(new_schema) = new_props.get(name) {
            let old_stripped = without_type_key(old_schema);
            let new_stripped = without_type_key(new_schema);
            if !json_deep_eq(&old_stripped, &new_stripped) {
                return Err(SchemaError::Incompatible(format!(
                    "property '{name}' subschema differs beyond 'type' widening"
                )));
            }
        }
    }
    Ok(())
}

/// One direction of a compatibility check: can `reader` read data written
/// under `data`? Used for both `Backward` (`reader` = new, `data` = old)
/// and `Forward` (`reader` = old, `data` = new).
fn check_direction(reader: &Value, data: &Value) -> Result<(), SchemaError> {
    let reader_required = required_set(reader);
    let data_required = required_set(data);
    for r in &reader_required {
        if !data_required.contains(r) {
            return Err(SchemaError::Incompatible(format!(
                "property '{r}' is required by the reader schema but not guaranteed present by the writer schema"
            )));
        }
    }

    let reader_props = properties_map(reader);
    let data_props = properties_map(data);
    let reader_additional_false = additional_properties_is_false(reader);
    for name in data_props.keys() {
        if !reader_props.contains_key(name) && reader_additional_false {
            return Err(SchemaError::Incompatible(format!(
                "property '{name}' present in the writer schema has no counterpart in the reader \
                 schema, which rejects additional properties"
            )));
        }
    }

    for (name, data_schema) in &data_props {
        if let Some(reader_schema) = reader_props.get(name) {
            let data_types = type_set(data_schema);
            let reader_types = type_set(reader_schema);
            if !types_widened_or_equal(&data_types, &reader_types) {
                return Err(SchemaError::Incompatible(format!(
                    "property '{name}' type is narrowed: writer allows {data_types:?}, reader allows {reader_types:?}"
                )));
            }
        }
    }

    let data_additional_false = additional_properties_is_false(data);
    if !data_additional_false && reader_additional_false {
        return Err(SchemaError::Incompatible(
            "writer schema allows additional properties but reader schema rejects them \
             (additionalProperties: false)"
                .to_string(),
        ));
    }

    Ok(())
}

// -----------------------------------------------------------------------
// Trait impl
// -----------------------------------------------------------------------

/// Everything `compile` produces, before it is trimmed down to the
/// long-lived `Compiled` form. Shared by `compile` itself and by
/// `compiled_root`/`compiled_defs` (`check_compatibility`/`derive_subschema`
/// always recompile from caller-supplied text - see `Compiled`'s doc
/// comment - so there is exactly one place that walks a schema document).
struct CompileOutput {
    schema: SchemaNode,
    root: Value,
    /// Every `$defs`/`definitions` entry, compiled, keyed `"$defs/<name>"` /
    /// `"definitions/<name>"` - used by `compile`'s expansion-cost estimate
    /// (finding 1) to also catch a combinatorial chain that the root schema
    /// itself does not directly reference.
    defs: HashMap<String, SchemaNode>,
}

fn compile_schema_text(schema_text: &str) -> Result<CompileOutput, SchemaError> {
    if schema_text.len() > MAX_SCHEMA_TEXT_BYTES {
        return Err(SchemaError::Invalid(format!(
            "schema text is {} bytes, exceeding the {MAX_SCHEMA_TEXT_BYTES}-byte limit",
            schema_text.len()
        )));
    }
    let root: Value = serde_json::from_str(schema_text)
        .map_err(|e| SchemaError::Invalid(format!("not valid JSON: {e}")))?;
    let map = root
        .as_object()
        .ok_or_else(|| SchemaError::Invalid("root schema must be a JSON object".to_string()))?;

    validate_schema_draft(map)?;

    let mut ctx = Ctx {
        defs: BTreeMap::new(),
        cache: HashMap::new(),
        compiling: HashSet::new(),
    };
    collect_root_defs(map, "$defs", &mut ctx)?;
    collect_root_defs(map, "definitions", &mut ctx)?;

    let mut root_max_depth = 0u32;
    let node = compile_node(&root, "", &mut ctx, 0, &mut root_max_depth)?;

    // Coverage pass: every `$defs`/`definitions` entry is validated even
    // if never referenced by a `$ref` - the owner's hard requirement is
    // that nothing in a registered schema is silently ignored. `ctx.defs`
    // is a `BTreeMap` (not a `HashMap`) specifically so this iteration order
    // - and therefore which `$ref` cycle/depth errors fire first, and the
    // resulting `CompileOutput.defs` - is deterministic across repeated
    // compiles of the same text, instead of varying with the process's
    // random hash seed (finding 2).
    let remaining: Vec<String> = ctx
        .defs
        .keys()
        .filter(|k| !ctx.cache.contains_key(*k))
        .cloned()
        .collect();
    for key in remaining {
        let def_value = *ctx.defs.get(&key).expect("key came from ctx.defs.keys()");
        compile_and_cache_def(key, def_value, &mut ctx, 1)?;
    }

    // Explicitly destructure `ctx` to drop `defs` (borrows into `root`) here,
    // rather than at the end of scope - the latter would conflict with
    // moving `root` into the returned `CompileOutput` below, since a
    // borrow-holding field pending an implicit `Drop` must not outlive the
    // data it borrows.
    let Ctx { cache, .. } = ctx;
    let defs: HashMap<String, SchemaNode> = cache
        .into_iter()
        .map(|(key, (node, _height))| (key, node))
        .collect();

    Ok(CompileOutput {
        schema: node,
        root,
        defs,
    })
}

/// Estimates the worst-case number of `validate_node` calls a single
/// `validate` invocation against `node` could perform, WITHOUT memoizing
/// repeated `$ref` targets - mirroring `validate_node`'s own unmemoized walk,
/// which is exactly what lets a chain of `$ref`s inside `allOf`/`anyOf`/
/// `oneOf` multiply out combinatorially. Bails out with `Err` the moment the
/// running `total` exceeds `MAX_COMPILE_EXPANSION_ESTIMATE`, so the estimator
/// itself terminates in bounded time no matter how deep the (potentially
/// exponential) tree it is walking is - it never needs to finish counting a
/// schema it is about to reject anyway.
fn estimate_expansion_cost(node: &SchemaNode, total: &mut u64) -> Result<(), ()> {
    *total += 1;
    if *total > MAX_COMPILE_EXPANSION_ESTIMATE {
        return Err(());
    }
    let SchemaNode::Object(schema) = node else {
        return Ok(());
    };
    for sub in schema.properties.values() {
        estimate_expansion_cost(sub, total)?;
    }
    if let Some(items) = &schema.items {
        estimate_expansion_cost(items, total)?;
    }
    if let AdditionalProperties::Schema(sub) = &schema.additional_properties {
        estimate_expansion_cost(sub, total)?;
    }
    for sub in schema
        .all_of
        .iter()
        .chain(schema.any_of.iter())
        .chain(schema.one_of.iter())
    {
        estimate_expansion_cost(sub, total)?;
    }
    if let Some(sub) = &schema.not {
        estimate_expansion_cost(sub, total)?;
    }
    Ok(())
}

/// Collects every local `$ref` target (`"$defs/<name>"` / `"definitions/<name>"`)
/// found anywhere in `value`'s subtree - used by `derive_subschema` to find
/// which `$defs`/`definitions` entries a projection's surviving properties
/// still depend on.
fn collect_ref_targets(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(r) = map.get("$ref").and_then(Value::as_str) {
                if let Some((container, name)) = parse_local_ref(r) {
                    out.insert(format!("{container}/{name}"));
                }
            }
            for v in map.values() {
                collect_ref_targets(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_ref_targets(v, out);
            }
        }
        _ => {}
    }
}

/// Transitive closure of `$defs`/`definitions` entries reachable by `$ref`
/// from `roots`, using `defs_by_key` (`"$defs/<name>"` -> its raw JSON body)
/// to follow one more hop each time (`$defs/A` -> `$defs/B` -> ...).
fn reachable_defs(
    roots: &BTreeSet<String>,
    defs_by_key: &BTreeMap<String, &Value>,
) -> BTreeSet<String> {
    let mut reachable = BTreeSet::new();
    let mut stack: Vec<String> = roots.iter().cloned().collect();
    while let Some(key) = stack.pop() {
        if !reachable.insert(key.clone()) {
            continue;
        }
        if let Some(def_value) = defs_by_key.get(&key) {
            let mut nested = BTreeSet::new();
            collect_ref_targets(def_value, &mut nested);
            for n in nested {
                if !reachable.contains(&n) {
                    stack.push(n);
                }
            }
        }
    }
    reachable
}

pub struct JsonSchemaOps;

impl JsonSchemaOps {
    fn compiled_root(&self, schema_text: &str) -> Result<Value, SchemaError> {
        Ok(compile_schema_text(schema_text)?.root)
    }
}

impl SchemaKindOps for JsonSchemaOps {
    fn compile_screened(&self, schema_text: Screened<'_>) -> Result<CompiledSchema, SchemaError> {
        let schema_text = schema_text.as_str();
        let out = compile_schema_text(schema_text)?;

        // Reject at REGISTRATION time (never at publish time) a schema whose
        // structural `$ref`/combinator expansion is already too large for a
        // single `validate` call to complete safely - see
        // `estimate_expansion_cost` and the module header. Walking every
        // named `$defs`/`definitions` entry too (not just what the root
        // schema happens to reference) catches a pathological chain even
        // when nothing in `properties` points at its head yet.
        let mut expansion_total: u64 = 0;
        let mut exceeded = estimate_expansion_cost(&out.schema, &mut expansion_total).is_err();
        if !exceeded {
            for def_node in out.defs.values() {
                if estimate_expansion_cost(def_node, &mut expansion_total).is_err() {
                    exceeded = true;
                    break;
                }
            }
        }
        if exceeded {
            return Err(SchemaError::Invalid(format!(
                "schema's `$ref`/combinator expansion is too large to validate safely (estimated \
                 over {MAX_COMPILE_EXPANSION_ESTIMATE} `validate_node` calls per validation); \
                 shorten `allOf`/`anyOf`/`oneOf` chains through `$defs`/`definitions`"
            )));
        }

        Ok(CompiledSchema::JsonSchema(Compiled { schema: out.schema }))
    }

    fn validate_metered(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        _budget: &mut ValidationBudget,
    ) -> Result<(), SchemaError> {
        let CompiledSchema::JsonSchema(c) = compiled else {
            return Err(SchemaError::Invalid(
                "validate called with a non-json_schema compiled schema".to_string(),
            ));
        };
        let value: Value = serde_json::from_slice(payload)
            .map_err(|_| SchemaError::Violation(PAYLOAD_NOT_JSON.to_string()))?;
        let mut path = String::new();
        let mut steps: u32 = 0;
        validate_node(&c.schema, &value, &mut path, &mut steps)
    }

    fn derive_screened(
        &self,
        schema_text: Screened<'_>,
        allowed: &BTreeSet<String>,
    ) -> Result<String, SchemaError> {
        let schema_text = schema_text.as_str();
        let root = self.compiled_root(schema_text)?;
        let Value::Object(mut map) = root else {
            return Err(SchemaError::Invalid(
                "root schema must be an object to derive a projection".to_string(),
            ));
        };

        for combinator in ["allOf", "anyOf", "oneOf", "not"] {
            if map.contains_key(combinator) {
                return Err(SchemaError::Invalid(format!(
                    "cannot derive a projection through the root-level '{combinator}' combinator"
                )));
            }
        }

        if let Some(Value::Object(props)) = map.get_mut("properties") {
            props.retain(|name, _| allowed.contains(name));
        }

        if let Some(Value::Array(required)) = map.get_mut("required") {
            required.retain(|v| v.as_str().is_some_and(|s| allowed.contains(s)));
        }

        // Prune `$defs`/`definitions` to entries transitively reachable from
        // the SURVIVING root schema - not just `properties` - so a def only
        // referenced by a dropped property (e.g. a pattern-carrying
        // `$defs/SSN`) does not leak into the projection, and does not
        // become unsatisfiable dead weight the reader has no way to reach.
        // Scanning every root key OTHER than `$defs`/`definitions`
        // themselves (rather than `properties` alone) is required because
        // other root keywords are copied into the projection verbatim, e.g.
        // a root-level `items: {"$ref": "#/$defs/Item"}` - seeding roots
        // from `properties` only would prune `$defs/Item` out from under
        // that still-present `$ref`, leaving a dangling reference that
        // fails to recompile (finding 3).
        let reachable = {
            let mut ref_roots = BTreeSet::new();
            for (key, v) in map.iter() {
                if key == "$defs" || key == "definitions" {
                    continue;
                }
                collect_ref_targets(v, &mut ref_roots);
            }
            let mut defs_by_key: BTreeMap<String, &Value> = BTreeMap::new();
            for kw in ["$defs", "definitions"] {
                if let Some(Value::Object(obj)) = map.get(kw) {
                    for (name, sub) in obj {
                        defs_by_key.insert(format!("{kw}/{name}"), sub);
                    }
                }
            }
            reachable_defs(&ref_roots, &defs_by_key)
        };
        for kw in ["$defs", "definitions"] {
            if let Some(Value::Object(obj)) = map.get_mut(kw) {
                obj.retain(|name, _| reachable.contains(&format!("{kw}/{name}")));
            }
        }
        for kw in ["$defs", "definitions"] {
            if matches!(map.get(kw), Some(Value::Object(obj)) if obj.is_empty()) {
                map.remove(kw);
            }
        }

        // `additionalProperties: false` already caps the projected object at
        // the number of SURVIVING `properties` entries - not `allowed.len()`:
        // `allowed` may name fields the source schema never declared under
        // `properties` at all (e.g. a policy that allows a name the schema
        // doesn't happen to describe), which grant no room to satisfy
        // `additionalProperties: false` since they were never eligible to
        // survive the `properties.retain` above. Clamping against
        // `allowed.len()` in that case would leave `minProperties` above the
        // true achievable maximum, making the projection unsatisfiable
        // (finding 4). Any wider `minProperties`/`maxProperties` inherited
        // from the source schema is clamped to the actual surviving count.
        let surviving_properties = map
            .get("properties")
            .and_then(Value::as_object)
            .map_or(0u64, |props| props.len() as u64);
        if let Some(min_val) = map.get("minProperties").and_then(Value::as_u64) {
            let clamped = min_val.min(surviving_properties);
            map.insert("minProperties".to_string(), Value::Number(clamped.into()));
        }
        if let Some(max_val) = map.get("maxProperties").and_then(Value::as_u64) {
            let clamped = max_val.min(surviving_properties);
            map.insert("maxProperties".to_string(), Value::Number(clamped.into()));
        }

        if let Some(Value::Object(dep_req)) = map.get("dependentRequired") {
            for (key, deps) in dep_req {
                if !allowed.contains(key) {
                    continue; // Entry itself is dropped below; nothing to check.
                }
                if let Some(arr) = deps.as_array() {
                    for d in arr {
                        if let Some(name) = d.as_str() {
                            if !allowed.contains(name) {
                                return Err(SchemaError::Invalid(format!(
                                    "cannot derive a projection: 'dependentRequired' entry for \
                                     '{key}' references removed property '{name}'"
                                )));
                            }
                        }
                    }
                }
            }
        }
        if let Some(Value::Object(dep_req)) = map.get_mut("dependentRequired") {
            dep_req.retain(|key, _| allowed.contains(key));
        }

        // The projection must describe EXACTLY the allowed fields, so
        // `additionalProperties` is always forced to `false` - including
        // when the source schema had it absent, `true`, or a schema form.
        map.insert("additionalProperties".to_string(), Value::Bool(false));

        Ok(serde_json::to_string(&Value::Object(map))
            .expect("serializing a serde_json::Value never fails"))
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
        let old = self.compiled_root(old_schema_text)?;
        let new = self.compiled_root(new_schema_text)?;

        if json_deep_eq(&old, &new) {
            return Ok(());
        }

        if !root_type_includes_object(&old) || !root_type_includes_object(&new) {
            return Err(SchemaError::Incompatible(
                "root schema 'type' must include \"object\" on both sides for structural \
                 compatibility comparison"
                    .to_string(),
            ));
        }

        check_shared_properties_differ_only_by_type(&old, &new)?;
        check_other_root_keys_are_unchanged(&old, &new)?;
        check_reachable_defs_are_unchanged(&old, &new)?;
        check_additional_properties_schema_form_is_unchanged(&old, &new)?;

        match mode {
            Compatibility::Backward => check_direction(&new, &old)?,
            Compatibility::Forward => check_direction(&old, &new)?,
            Compatibility::Full => {
                check_direction(&new, &old)?;
                check_direction(&old, &new)?;
            }
            Compatibility::None => unreachable!(),
        }
        Ok(())
    }
}

pub(super) static JSON_SCHEMA_OPS: JsonSchemaOps = JsonSchemaOps;

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const PATIENT_SCHEMA: &str = r##"{
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Patient",
        "type": "object",
        "$defs": {
            "PatientId": { "type": "string", "pattern": "^[A-Z0-9]{6,10}$" }
        },
        "properties": {
            "id": { "$ref": "#/$defs/PatientId" },
            "name": { "type": "string", "minLength": 1 },
            "dob": { "type": "string", "format": "date" },
            "age": { "type": "integer", "minimum": 0 },
            "tags": { "type": "array", "items": { "type": "string" }, "uniqueItems": true }
        },
        "required": ["id", "name"],
        "additionalProperties": false
    }"##;

    fn allowed(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    // --- compile: rejections -------------------------------------------

    #[test]
    fn compile_rejects_remote_http_ref() {
        let text =
            r#"{"type":"object","properties":{"x":{"$ref":"http://evil.example/schema.json"}}}"#;
        let err = JSON_SCHEMA_OPS.compile(text).unwrap_err();
        assert!(matches!(err, SchemaError::Invalid(_)));
    }

    #[test]
    fn compile_rejects_ref_cycle() {
        let text = r##"{"type":"object","$defs":{"a":{"$ref":"#/$defs/a"}}}"##;
        let err = JSON_SCHEMA_OPS.compile(text).unwrap_err();
        assert!(matches!(err, SchemaError::Invalid(m) if m.contains("cycle")));
    }

    // --- compile: acceptance ---------------------------------------------

    #[test]
    fn compile_accepts_realistic_patient_schema_with_defs_ref_and_annotations() {
        JSON_SCHEMA_OPS
            .compile(PATIENT_SCHEMA)
            .expect("patient schema should compile");
    }

    // --- derive_subschema ---------------------------------------------------

    #[test]
    fn derive_fails_closed_on_root_all_of() {
        let text = r#"{"type":"object","allOf":[{"required":["a"]}],"properties":{"a":{"type":"string"}}}"#;
        let err = JSON_SCHEMA_OPS
            .derive_subschema(text, &allowed(&["a"]))
            .unwrap_err();
        assert!(matches!(err, SchemaError::Invalid(m) if m.contains("allOf")));
    }

    // --- check_compatibility -------------------------------------------------

    #[test]
    fn compatibility_backward_rejects_adding_a_required_property() {
        let old = r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["a"],
            "additionalProperties":false}"#;
        let new = r#"{"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},
            "required":["a","b"],"additionalProperties":false}"#;
        let err = JSON_SCHEMA_OPS
            .check_compatibility(old, new, Compatibility::Backward)
            .unwrap_err();
        assert!(matches!(err, SchemaError::Incompatible(_)));
    }

    // --- finding 3: compatibility fail-closed on everything outside the ---
    // --- structural properties/required/type/additionalProperties check ---

    #[test]
    fn compatibility_rejects_a_ref_mediated_type_change_hidden_behind_an_unchanged_property() {
        // Both sides look identical at `properties.id = {"$ref": "#/$defs/Id"}`
        // - only `$defs.Id` itself changed, string -> integer. Without
        // comparing the `$defs` maps this would be silently accepted.
        let old = r##"{"type":"object","$defs":{"Id":{"type":"string"}},
            "properties":{"id":{"$ref":"#/$defs/Id"}}}"##;
        let new = r##"{"type":"object","$defs":{"Id":{"type":"integer"}},
            "properties":{"id":{"$ref":"#/$defs/Id"}}}"##;
        let err = JSON_SCHEMA_OPS
            .check_compatibility(old, new, Compatibility::Backward)
            .unwrap_err();
        assert!(matches!(err, SchemaError::Incompatible(m) if m.contains("$defs")));
    }

    // --- finding 1: bounded validation work ------------------------------

    #[test]
    fn compile_rejects_a_ref_chain_whose_expansion_estimate_is_too_large() {
        // 30 `$defs`, each `{"allOf": [{"$ref": prev}, {"$ref": prev}]}` -
        // a naive unmemoized walk performs ~2^30 `validate_node` calls for a
        // schema text well under 4 KiB.
        let mut defs = String::from(r#""def0": {"type": "number"}"#);
        for i in 1..30 {
            let prev = i - 1;
            defs.push_str(&format!(
                r##", "def{i}": {{"allOf": [{{"$ref": "#/$defs/def{prev}"}}, {{"$ref": "#/$defs/def{prev}"}}]}}"##
            ));
        }
        let text = format!(
            r##"{{"type": "object", "$defs": {{{defs}}}, "properties": {{"x": {{"$ref": "#/$defs/def29"}}}}}}"##
        );
        assert!(text.len() < 4096, "schema text was {} bytes", text.len());
        let err = JSON_SCHEMA_OPS.compile(&text).unwrap_err();
        assert!(matches!(err, SchemaError::Invalid(m) if m.contains("expansion")));
    }

    #[test]
    fn validate_enforces_a_runtime_step_budget_on_a_large_payload() {
        // Compiles fine (tiny, non-explosive schema) - the array's runtime
        // cardinality, not anything visible at compile time, is what drives
        // the step count past the budget.
        let compiled = JSON_SCHEMA_OPS
            .compile(
                r#"{"type":"array","items":{"allOf":[
                    {"type":"number"},{"type":"number"},{"type":"number"},
                    {"type":"number"},{"type":"number"},{"type":"number"}]}}"#,
            )
            .unwrap();
        let huge_array = format!("[{}]", vec!["1"; 60_000].join(","));
        let err = JSON_SCHEMA_OPS
            .validate(&compiled, huge_array.as_bytes())
            .unwrap_err();
        assert!(matches!(err, SchemaError::Violation(m) if m.contains("step budget")));
    }

    // --- finding 2: O(n) uniqueItems --------------------------------------

    #[test]
    fn unique_items_completes_quickly_on_a_large_array_of_repeated_values() {
        // A naive O(n^2) pairwise scan over an array this size would not
        // complete in any reasonable test time; this is a regression guard
        // for the DoS the O(n) canonicalization fix closes.
        let compiled = JSON_SCHEMA_OPS
            .compile(r#"{"type":"array","uniqueItems":true}"#)
            .unwrap();
        let huge_array = format!("[{}]", vec!["1"; 200_000].join(","));
        let err = JSON_SCHEMA_OPS
            .validate(&compiled, huge_array.as_bytes())
            .unwrap_err();
        assert!(matches!(err, SchemaError::Violation(m) if m.contains("unique")));
    }

    // --- finding 7: violation messages never embed payload content --------

    #[test]
    fn violation_messages_never_embed_the_offending_numeric_value() {
        let compiled = JSON_SCHEMA_OPS
            .compile(r#"{"type":"object","properties":{"x":{"type":"integer","minimum":0}}}"#)
            .unwrap();
        let err = JSON_SCHEMA_OPS
            .validate(&compiled, br#"{"x":-12345678901}"#)
            .unwrap_err();
        let SchemaError::Violation(m) = err else {
            panic!("expected Violation")
        };
        assert!(
            !m.contains("12345678901"),
            "message leaked the payload value: {m}"
        );
        assert!(m.contains("minimum 0"), "message was: {m}");
    }
}
