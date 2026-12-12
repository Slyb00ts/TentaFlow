// =============================================================================
// File: message.rs - schema-aware message validator (Faza 6 Krok 4b)
//
// Given a `ManifestEnvelope` and a decoded `Component` (typed envelope from
// `tentaflow-sdk-spec`), verify the component conforms to its catalog
// schema entry:
//   - Tag is registered in the manifest.
//   - Every present field key has a `FieldMeta` entry.
//   - Every present field value matches the wire-type descriptor.
//   - Every required field (no default) is present.
//   - Nested `Component` / `ComponentRef<X>` values recurse through the
//     same validator.
//   - `Enum<X>` values are a uint equal to a known variant number.
//   - `Inline<X>` values match either an inline-struct schema or a tagged-
//     union schema ({0: discriminant, 1..n: variant fields}).
//
// Pre-condition: the input bytes must already have passed
// `tentaflow_sdk_spec::validate_canonical` (Krok 4a). This layer does
// *not* re-check wire-level canonicality; it operates on the typed
// `Component` produced by the typed decoder.
//
// Output: `Ok(())` if the component is valid, or `Err(MessageError)`
// describing the first defect (validation short-circuits - host policy
// rejects malformed messages outright).
// =============================================================================

use std::fmt;

use tentaflow_sdk_spec::{Component, Value};

use crate::manifest::{
    ComponentEntry, EnumEntry, FieldEntry, InlineEntry, ManifestEnvelope, UnionEntry,
};

/// Message-level validation failure. `path` records the dotted access
/// path from the top-level component (e.g. `"Header.actions[0]"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageError {
    pub path: String,
    pub message: String,
}

impl fmt::Display for MessageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for MessageError {}

impl MessageError {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self { path: path.into(), message: message.into() }
    }
}

/// Maximum nesting depth for schema validation. Matches the canonical
/// CBOR validator constant (`tentaflow_sdk_spec::canonical::MAX_NESTING_DEPTH`).
/// Even for already-decoded `Component` values this guards against
/// in-process callers handing us a deeply nested tree that would stack-
/// overflow the validator.
pub const MAX_VALIDATION_DEPTH: u32 = 64;

/// Validate a typed component against the manifest. See module docs.
pub fn validate_component(
    manifest: &ManifestEnvelope,
    component: &Component,
) -> Result<(), MessageError> {
    let mut ctx = Ctx::new(manifest);
    ctx.validate_component(component, component.id.clone())
}

struct Ctx<'a> {
    manifest: &'a ManifestEnvelope,
    depth: u32,
}

impl<'a> Ctx<'a> {
    fn new(manifest: &'a ManifestEnvelope) -> Self {
        Self { manifest, depth: 0 }
    }

    fn enter(&mut self, path: &str) -> Result<(), MessageError> {
        if self.depth >= MAX_VALIDATION_DEPTH {
            return Err(MessageError::new(
                path,
                format!("schema nesting exceeds MAX_VALIDATION_DEPTH ({MAX_VALIDATION_DEPTH})"),
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn exit(&mut self) {
        debug_assert!(self.depth > 0);
        self.depth -= 1;
    }

    fn lookup_component(&self, tag: u16) -> Option<&'a ComponentEntry> {
        self.manifest.components.iter().find(|c| c.tag == tag)
    }

    fn lookup_enum(&self, name: &str) -> Option<&'a EnumEntry> {
        self.manifest.enums.iter().find(|e| e.name == name)
    }

    fn lookup_inline(&self, name: &str) -> Option<&'a InlineEntry> {
        self.manifest.inline_structs.iter().find(|s| s.name == name)
    }

    fn lookup_union(&self, name: &str) -> Option<&'a UnionEntry> {
        self.manifest.tagged_unions.iter().find(|u| u.name == name)
    }

    fn validate_component(
        &mut self,
        component: &Component,
        path: String,
    ) -> Result<(), MessageError> {
        self.enter(&path)?;
        let result = (|| -> Result<(), MessageError> {
            let meta = self.lookup_component(component.tag).ok_or_else(|| {
                MessageError::new(
                    &path,
                    format!("unknown component tag 0x{:04X}", component.tag),
                )
            })?;
            self.validate_field_map(
                &path,
                meta.name.as_str(),
                &component.fields.0,
                &meta.fields,
            )
        })();
        self.exit();
        result
    }

    fn validate_field_map(
        &mut self,
        path: &str,
        owner_name: &str,
        entries: &[(u8, Value)],
        schema: &[FieldEntry],
    ) -> Result<(), MessageError> {
        // 0. No duplicate field keys at the typed layer. Canonical bytes
        //    already reject duplicates, but the typed API is also a
        //    public entry point; defence in depth.
        {
            let mut seen: std::collections::HashSet<u8> = std::collections::HashSet::new();
            for (k, _) in entries {
                if !seen.insert(*k) {
                    return Err(MessageError::new(
                        format!("{path}/{owner_name}"),
                        format!("duplicate field key {k} in {owner_name}"),
                    ));
                }
            }
        }
        // 1. Every present (key, value) must map to a known FieldMeta and
        //    its value must satisfy the wire-type descriptor.
        for (key, value) in entries {
            let field = schema.iter().find(|f| f.key == *key).ok_or_else(|| {
                MessageError::new(
                    format!("{path}/{owner_name}"),
                    format!("unknown field key {key} for {owner_name}"),
                )
            })?;
            let field_path = format!("{path}/{}", field.name);
            self.validate_value(&field_path, &field.wire, value)?;
        }
        // 2. Every required (no default) field must be present.
        for field in schema {
            if field.required && field.default.is_none() {
                let present = entries.iter().any(|(k, _)| *k == field.key);
                if !present {
                    return Err(MessageError::new(
                        format!("{path}/{}", field.name),
                        format!(
                            "missing required field '{}' (key {}) of {}",
                            field.name, field.key, owner_name,
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_value(
        &mut self,
        path: &str,
        wire: &str,
        value: &Value,
    ) -> Result<(), MessageError> {
        // Strip `Option<...>` wrapper: `None` semantics on the wire are
        // "field key absent", so an Option here unconditionally accepts
        // the inner type (omission is handled at the field-map level).
        if let Some(inner) = wire.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
            return self.validate_value(path, inner, value);
        }
        // Array<T>: every element must satisfy T.
        if let Some(inner) = wire.strip_prefix("Array<").and_then(|s| s.strip_suffix('>')) {
            let Value::Array(items) = value else {
                return Err(MessageError::new(
                    path,
                    format!("expected Array (wire '{wire}'), got {}", value_kind(value)),
                ));
            };
            for (i, v) in items.iter().enumerate() {
                self.validate_value(&format!("{path}[{i}]"), inner, v)?;
            }
            return Ok(());
        }
        // ComponentRef<X|Y|...>: must be a typed Component, recursively
        // validated, whose tag matches one of the allowed type names.
        if let Some(inner) = wire.strip_prefix("ComponentRef<").and_then(|s| s.strip_suffix('>')) {
            let targets: Vec<&str> = inner.split('|').collect();
            // ComponentRef payload is a CBOR Component envelope. Our
            // canonical encoder emits Component via `Component::encode`
            // (a map). After decode-to-Value it appears as Value::Map
            // shaped `{ 0: tag, 1: id, 2: fields, ... }`. The simplest
            // host-side path is to decode the bytes back to a typed
            // Component via the wire encoders. But the validator runs
            // post-decode and `Value::Map` is what we see - accept that
            // shape and walk it as a typed component reconstruction.
            let nested = component_from_value(value).map_err(|e| {
                MessageError::new(path, format!("ComponentRef payload: {e}"))
            })?;
            // Tag must match the manifest entry for one of `targets`.
            let allowed_tags: Vec<u16> = targets
                .iter()
                .filter_map(|t| self.lookup_component_by_name(t).map(|c| c.tag))
                .collect();
            if !allowed_tags.contains(&nested.tag) {
                return Err(MessageError::new(
                    path,
                    format!(
                        "ComponentRef<{inner}>: nested component tag 0x{:04X} not in allowed set",
                        nested.tag,
                    ),
                ));
            }
            return self.validate_component(&nested, path.to_string());
        }
        // Enum<X>: must be a uint equal to one of X's variant numbers.
        if let Some(name) = wire.strip_prefix("Enum<").and_then(|s| s.strip_suffix('>')) {
            let Value::U64(n) = value else {
                return Err(MessageError::new(
                    path,
                    format!("expected Enum<{name}> as uint, got {}", value_kind(value)),
                ));
            };
            let e = self.lookup_enum(name).ok_or_else(|| {
                MessageError::new(path, format!("Enum<{name}> not registered in manifest"))
            })?;
            if !e.variants.iter().any(|v| u64::from(v.number) == *n) {
                return Err(MessageError::new(
                    path,
                    format!("Enum<{name}>: value {n} is not a known variant"),
                ));
            }
            return Ok(());
        }
        // Inline<X>: either an inline-struct payload (field-keyed map) or
        // a tagged-union payload (discriminated map). Both are CBOR maps.
        if let Some(name) = wire.strip_prefix("Inline<").and_then(|s| s.strip_suffix('>')) {
            if let Some(inline) = self.lookup_inline(name) {
                return self.validate_inline(path, name, inline, value);
            }
            if let Some(union) = self.lookup_union(name) {
                return self.validate_union(path, name, union, value);
            }
            return Err(MessageError::new(
                path,
                format!("Inline<{name}> not registered in manifest"),
            ));
        }
        // Primitives + opaque types.
        match wire {
            "bool" => match value {
                Value::Bool(_) => Ok(()),
                _ => err(path, "bool", value),
            },
            "u8" => match value {
                Value::U64(n) if *n <= u8::MAX as u64 => Ok(()),
                _ => err(path, "u8", value),
            },
            "u16" => match value {
                Value::U64(n) if *n <= u16::MAX as u64 => Ok(()),
                _ => err(path, "u16", value),
            },
            "u32" => match value {
                Value::U64(n) if *n <= u32::MAX as u64 => Ok(()),
                _ => err(path, "u32", value),
            },
            "u64" => match value {
                Value::U64(_) => Ok(()),
                _ => err(path, "u64", value),
            },
            "i32" => match value {
                Value::I64(n) if i32::try_from(*n).is_ok() => Ok(()),
                Value::U64(n) if *n <= i32::MAX as u64 => Ok(()),
                _ => err(path, "i32", value),
            },
            "i64" => match value {
                Value::I64(_) => Ok(()),
                Value::U64(n) if *n <= i64::MAX as u64 => Ok(()),
                _ => err(path, "i64", value),
            },
            "f64" => match value {
                Value::F64(_) => Ok(()),
                _ => err(path, "f64", value),
            },
            "tstr" => match value {
                Value::Text(_) => Ok(()),
                _ => err(path, "tstr", value),
            },
            "BindRef" => match value {
                // BindRef is a tagged union; we resolve via the manifest.
                Value::Map(_) => self.validate_union_lookup(path, "BindRef", value),
                _ => err(path, "BindRef", value),
            },
            "StatePath" => match value {
                Value::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        self.validate_value(&format!("{path}[{i}]"), "PathSegment", item)?;
                    }
                    Ok(())
                }
                _ => err(path, "StatePath", value),
            },
            // A bare tstr key or uint index, not a union map.
            "PathSegment" => match value {
                Value::Text(_) => Ok(()),
                Value::U64(n) if *n <= u32::MAX as u64 => Ok(()),
                _ => err(path, "PathSegment", value),
            },
            "Component" => {
                let nested = component_from_value(value).map_err(|e| {
                    MessageError::new(path, format!("Component payload: {e}"))
                })?;
                self.validate_component(&nested, path.to_string())
            }
            "CborMap" => match value {
                Value::Map(_) => Ok(()),
                _ => err(path, "CborMap", value),
            },
            "Value" => Ok(()), // anything goes
            other => Err(MessageError::new(
                path,
                format!("unknown wire descriptor '{other}'"),
            )),
        }
    }

    fn lookup_component_by_name(&self, name: &str) -> Option<&'a ComponentEntry> {
        self.manifest.components.iter().find(|c| c.name == name)
    }

    fn validate_inline(
        &mut self,
        path: &str,
        name: &str,
        inline: &InlineEntry,
        value: &Value,
    ) -> Result<(), MessageError> {
        let Value::Map(pairs) = value else {
            return Err(MessageError::new(
                path,
                format!("Inline<{name}>: expected CBOR map, got {}", value_kind(value)),
            ));
        };
        // Inline structs use integer u8 keys.
        let mut entries: Vec<(u8, Value)> = Vec::with_capacity(pairs.len());
        for (k, v) in pairs {
            let Value::U64(n) = k else {
                return Err(MessageError::new(
                    path,
                    format!("Inline<{name}>: map key is not u8 (got {})", value_kind(k)),
                ));
            };
            let key = u8::try_from(*n).map_err(|_| {
                MessageError::new(
                    path,
                    format!("Inline<{name}>: map key {n} exceeds u8 range"),
                )
            })?;
            entries.push((key, v.clone()));
        }
        self.validate_field_map(path, name, &entries, &inline.fields)
    }

    fn validate_union(
        &mut self,
        path: &str,
        name: &str,
        union: &UnionEntry,
        value: &Value,
    ) -> Result<(), MessageError> {
        let Value::Map(pairs) = value else {
            return Err(MessageError::new(
                path,
                format!("Inline<{name}>: expected CBOR map (tagged union), got {}", value_kind(value)),
            ));
        };
        // Key 0 carries the discriminant; fields sit at u8 keys 1..n.
        let mut discriminant: Option<u64> = None;
        let mut entries: Vec<(u8, Value)> = Vec::with_capacity(pairs.len());
        for (k, v) in pairs {
            let key = match k {
                Value::U64(n) => u8::try_from(*n).map_err(|_| {
                    MessageError::new(path, format!("Inline<{name}>: map key {n} exceeds u8 range"))
                })?,
                other => {
                    return Err(MessageError::new(
                        path,
                        format!("Inline<{name}>: map key is not a uint (got {})", value_kind(other)),
                    ))
                }
            };
            if key == 0 {
                let Value::U64(d) = v else {
                    return Err(MessageError::new(
                        path,
                        format!(
                            "Inline<{name}>: discriminant is not a uint (got {})",
                            value_kind(v)
                        ),
                    ));
                };
                discriminant = Some(*d);
            } else {
                entries.push((key, v.clone()));
            }
        }
        let d = discriminant.ok_or_else(|| {
            MessageError::new(path, format!("Inline<{name}>: missing discriminant key 0"))
        })?;
        let variant = union
            .variants
            .iter()
            .find(|v| u64::from(v.discriminant) == d)
            .ok_or_else(|| {
                MessageError::new(path, format!("Inline<{name}>: unknown discriminant {d}"))
            })?;
        // Only the fields declared by THIS variant are accepted (a `path`
        // next to a literal `BindRef` is refused), matching the typed decoders.
        let owner = format!("{name}::{}", variant.rust_name);
        self.validate_field_map(path, &owner, &entries, &variant.fields)
    }

    fn validate_union_lookup(
        &mut self,
        path: &str,
        name: &str,
        value: &Value,
    ) -> Result<(), MessageError> {
        let union = self.lookup_union(name).ok_or_else(|| {
            MessageError::new(path, format!("tagged union '{name}' not registered"))
        })?;
        self.validate_union(path, name, union, value)
    }
}

fn err(path: &str, wire: &str, got: &Value) -> Result<(), MessageError> {
    Err(MessageError::new(
        path,
        format!("expected {wire}, got {}", value_kind(got)),
    ))
}

fn value_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::U64(_) => "u64",
        Value::I64(_) => "i64",
        Value::F64(_) => "f64",
        Value::Bytes(_) => "bstr",
        Value::Text(_) => "tstr",
        Value::Array(_) => "array",
        Value::Map(_) => "map",
    }
}

/// Reconstruct a typed `Component` from a `Value::Map` payload produced
/// by decoding component bytes into the generic `Value` enum. The map is
/// expected to follow the canonical Component layout: `{ 0: tag (u16),
/// 1: id (tstr), 2: fields (map<u8, Value>), ... }`. Optional handler /
/// a11y / visibility / test_id fields are ignored here - the schema
/// validator only needs `tag` and `fields`.
fn component_from_value(value: &Value) -> Result<Component, String> {
    use tentaflow_sdk_spec::FieldMap;
    let Value::Map(pairs) = value else {
        return Err(format!("expected map (Component), got {}", value_kind(value)));
    };
    let mut tag: Option<u16> = None;
    let mut id: Option<String> = None;
    let mut fields: Vec<(u8, Value)> = Vec::new();
    for (k, v) in pairs {
        let Value::U64(key) = k else {
            return Err(format!("Component map key not u8 (got {})", value_kind(k)));
        };
        match *key {
            0 => {
                let Value::U64(t) = v else {
                    return Err(format!("Component.tag not u16 (got {})", value_kind(v)));
                };
                tag = Some(u16::try_from(*t).map_err(|_| "Component.tag out of u16 range")?);
            }
            1 => {
                let Value::Text(s) = v else {
                    return Err(format!("Component.id not tstr (got {})", value_kind(v)));
                };
                id = Some(s.clone());
            }
            2 => {
                let Value::Map(inner) = v else {
                    return Err(format!("Component.fields not map (got {})", value_kind(v)));
                };
                for (ik, iv) in inner {
                    let Value::U64(k) = ik else {
                        return Err(format!(
                            "Component.fields key not u8 (got {})",
                            value_kind(ik),
                        ));
                    };
                    let key = u8::try_from(*k).map_err(|_| "Component field key out of u8 range")?;
                    fields.push((key, iv.clone()));
                }
            }
            // Other keys (handlers, a11y, visibility, test_id) are
            // ignored by the schema validator.
            _ => {}
        }
    }
    Ok(Component {
        tag: tag.ok_or("Component missing tag (key 0)")?,
        id: id.ok_or("Component missing id (key 1)")?,
        fields: FieldMap(fields),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_manifest;
    use tentaflow_sdk_spec::protocol::ui::icon_name::IconName;
    use tentaflow_sdk_spec::protocol::ui::inline::{BorderToken, IconRef};
    use tentaflow_sdk_spec::protocol::ui::tokens::{BackgroundToken, CardVariant, Density};
    use tentaflow_sdk_spec::{BindRef, FieldMap, ALL_COMPONENTS};

    fn component_with(tag: u16, fields: Vec<(u8, Value)>) -> Component {
        Component {
            tag,
            id: "x".into(),
            fields: FieldMap(fields),
            handlers: None,
            bind: None,
            a11y: None,
            visibility: None,
            test_id: None,
        }
    }

    fn manifest() -> ManifestEnvelope {
        build_manifest()
    }

    /// A typed spec value as the generic `Value` its encoder produces.
    fn v<T: minicbor::Encode<()>>(t: &T) -> Value {
        minicbor::decode(&minicbor::to_vec(t).expect("encode")).expect("decode")
    }

    fn icon() -> Value {
        v(&IconRef::Named {
            name: IconName::Check,
            size: None,
            tone: None,
        })
    }

    fn title() -> Value {
        v(&BindRef::Literal(Value::Text("Hi".into())))
    }

    /// Header (0x0001) fields with `title` replaced by `title_value`.
    fn header(title_value: Value, extra: Vec<(u8, Value)>) -> Component {
        let mut fields = vec![
            (0, icon()),
            (1, title_value),
            (4, Value::Array(vec![])),
            (5, Value::Array(vec![])),
            (6, v(&Density::Default)),
        ];
        fields.extend(extra);
        fields.sort_by_key(|(k, _)| *k);
        component_with(0x0001, fields)
    }

    #[test]
    fn rejects_unknown_tag() {
        let c = component_with(0xFFFE, vec![]);
        let err = validate_component(&manifest(), &c).unwrap_err();
        assert!(err.message.contains("unknown component tag"));
    }

    #[test]
    fn rejects_unknown_field_key_for_known_tag() {
        let any_tag = ALL_COMPONENTS[0].tag;
        let c = component_with(any_tag, vec![(250, Value::U64(0))]);
        let err = validate_component(&manifest(), &c).unwrap_err();
        assert!(err.message.contains("unknown field key"));
    }

    #[test]
    fn rejects_missing_required_field() {
        // Header (0x0001) has required `icon` at key 0 and `title` at key 1.
        let c = component_with(0x0001, vec![]);
        let err = validate_component(&manifest(), &c).unwrap_err();
        assert!(err.message.contains("missing required field"));
    }

    #[test]
    fn accepts_well_formed_header() {
        validate_component(&manifest(), &header(title(), vec![]))
            .expect("valid Header must validate");
    }

    #[test]
    fn rejects_wrong_type_for_field() {
        // Header.title (key 1) is a BindRef union map; a bool is refused.
        let err = validate_component(&manifest(), &header(Value::Bool(true), vec![])).unwrap_err();
        assert!(err.message.contains("BindRef"));
    }

    #[test]
    fn rejects_enum_given_by_name_or_unknown_number() {
        // Header.density (key 6) is Enum<Density>: a uint, never its name.
        for bad in [Value::Text("default".into()), Value::U64(999)] {
            let mut c = header(title(), vec![]);
            c.fields.0[4].1 = bad;
            assert!(validate_component(&manifest(), &c).is_err());
        }
    }

    #[test]
    fn rejects_component_ref_with_wrong_tag() {
        // Header.actions (key 5) is Array<ComponentRef<Button>>; embedding
        // a Fab (0x040C) must be rejected.
        let fab_payload = Value::Map(vec![
            (Value::U64(0), Value::U64(0x040C)),
            (Value::U64(1), Value::Text("fab".into())),
            (Value::U64(2), Value::Map(vec![])),
        ]);
        let mut c = header(title(), vec![]);
        c.fields.0[3].1 = Value::Array(vec![fab_payload]);
        let err = validate_component(&manifest(), &c).unwrap_err();
        assert!(err.message.contains("not in allowed set"));
    }

    #[test]
    fn rejects_union_with_foreign_field_or_text_keys() {
        // BindRef::Literal is {0: d, 1: value}; key 2 is a field of another
        // variant and must be refused, as must the old text-keyed form.
        let Value::Map(mut literal) = title() else {
            unreachable!()
        };
        literal.push((Value::U64(2), Value::Array(vec![])));
        let err = validate_component(&manifest(), &header(Value::Map(literal), vec![]))
            .unwrap_err();
        assert!(err.message.contains("unknown field key 2"), "{}", err.message);

        let old = Value::Map(vec![
            (Value::Text("kind".into()), Value::Text("literal".into())),
            (Value::Text("value".into()), Value::Text("Hi".into())),
        ]);
        let err = validate_component(&manifest(), &header(old, vec![])).unwrap_err();
        assert!(err.message.contains("not a uint"), "{}", err.message);
    }

    #[test]
    fn rejects_duplicate_field_key_in_component_field_map() {
        let c = header(title(), vec![(1, title())]);
        let err = validate_component(&manifest(), &c).unwrap_err();
        assert!(err.message.contains("duplicate field key"));
    }

    #[test]
    fn rejects_excessive_validation_depth() {
        // Card.children is Array<Component>; nest Cards past the limit.
        fn card(children: Value) -> Component {
            component_with(
                0x0106,
                vec![
                    (0, v(&CardVariant::Filled)),
                    (5, v(&BorderToken::None)),
                    (6, v(&BackgroundToken::None)),
                    (8, children),
                    (9, Value::Bool(false)),
                    (10, Value::Bool(false)),
                ],
            )
        }
        fn card_as_value(children: Value) -> Value {
            let c = card(children);
            let field_map = c
                .fields
                .0
                .iter()
                .map(|(k, v)| (Value::U64(*k as u64), v.clone()))
                .collect();
            Value::Map(vec![
                (Value::U64(0), Value::U64(c.tag as u64)),
                (Value::U64(1), Value::Text(c.id.clone())),
                (Value::U64(2), Value::Map(field_map)),
            ])
        }
        let mut inner = Value::Array(vec![]);
        for _ in 0..(MAX_VALIDATION_DEPTH + 2) {
            inner = Value::Array(vec![card_as_value(inner)]);
        }
        let err = validate_component(&manifest(), &card(inner)).unwrap_err();
        assert!(err.message.contains("MAX_VALIDATION_DEPTH"));
    }
}
