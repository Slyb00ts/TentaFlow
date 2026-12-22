// =============================================================================
// Plik: tentaflow-protocol-wasm/src/ui_plan.rs
// Opis: Projection plans for the integer-keyed UI wire, compiled once per
//       page from the spec metadata (`ComponentMeta`, `InlineMeta`,
//       `UnionMeta`, `EnumMeta`). A field's wire string is parsed here, not
//       per decoded value, and fields are indexed by key; variant and enum
//       names are interned `JsValue`s, so projecting a number to its name
//       is an index and a clone.
// =============================================================================

use std::cell::RefCell;
use std::collections::HashMap;

use tentaflow_sdk_spec::protocol::ui::schema::{
    InlineMeta, ALL_COMPONENTS, ALL_INLINE_STRUCTS, ALL_MESSAGE_STRUCTS, ALL_WIRE_ENUMS,
    ALL_WIRE_UNIONS,
};
use tentaflow_sdk_spec::FieldMeta;
use wasm_bindgen::JsValue;

/// What a field's wire string denotes, resolved to plan indexes.
pub(crate) enum WireTy {
    /// Primitives, `tstr`, `CborMap`: projected without schema; never null.
    Plain,
    /// A free-form `Value`: projected without schema, and the one wire type
    /// where an explicit null is a value rather than a refused absent field.
    Value,
    Enum(usize),
    Union(usize),
    Inline(usize),
    Component,
    BindRef,
    StatePath,
    PathSegment,
    Array(Box<WireTy>),
}

/// Variant names of one enum, indexed by wire number.
pub(crate) struct EnumPlan {
    pub names: Vec<Option<JsValue>>,
}

pub(crate) struct FieldPlan {
    /// The key the browser reads (`ref_` → `ref`, `else_branch` → `else`).
    pub name: JsValue,
    pub ty: WireTy,
}

pub(crate) struct VariantPlan {
    pub kind: JsValue,
    /// Indexed by field key (key 0 is the discriminant, never a field).
    pub fields: Vec<Option<FieldPlan>>,
}

/// Variants of one union, indexed by discriminant.
pub(crate) struct UnionPlan {
    pub variants: Vec<Option<VariantPlan>>,
}

/// Field types of a key-indexed struct (inline struct or component).
pub(crate) type FieldPlans = Vec<Option<WireTy>>;

pub(crate) struct Plans {
    pub enums: Vec<EnumPlan>,
    pub unions: Vec<UnionPlan>,
    pub inlines: Vec<FieldPlans>,
    pub components: HashMap<u16, FieldPlans>,
    /// `BindRef` discriminants and field keys of the two variants projected
    /// straight from the value (the others go through the typed decoder).
    pub bind_literal: (u64, u64),
    pub bind_bound: (u64, u64),
    /// Index of `Handler` in `unions` and the discriminant of
    /// `Handler::Client`, so a client handler inside a field is seen.
    pub handler_client: (usize, u64),
}

thread_local! {
    static PLANS: Plans = Plans::build();
    static INTERNED: RefCell<HashMap<&'static str, JsValue>> = RefCell::new(HashMap::new());
}

/// Runs `f` with the page's plans, building them on first use.
pub(crate) fn with_plans<R>(f: impl FnOnce(&Plans) -> R) -> R {
    PLANS.with(f)
}

/// One `JsValue` per static string for the page lifetime: object keys and
/// fixed names cross the boundary once instead of on every decode.
pub(crate) fn interned(s: &'static str) -> JsValue {
    INTERNED.with(|m| {
        m.borrow_mut()
            .entry(s)
            .or_insert_with(|| JsValue::from_str(s))
            .clone()
    })
}

/// The browser-side key of a union field, as the text-keyed wire spelled it.
fn js_field_name(name: &'static str) -> &'static str {
    if name == "else_branch" {
        return "else";
    }
    name.trim_end_matches('_')
}

/// Catalog inline structs, then the message-level structs a union names;
/// `WireTy::Inline` indexes this order.
fn all_structs() -> impl Iterator<Item = &'static &'static InlineMeta> {
    ALL_INLINE_STRUCTS.iter().chain(ALL_MESSAGE_STRUCTS)
}

struct Index {
    enums: HashMap<&'static str, usize>,
    unions: HashMap<&'static str, usize>,
    inlines: HashMap<&'static str, usize>,
}

impl Index {
    fn new() -> Self {
        Index {
            enums: ALL_WIRE_ENUMS
                .iter()
                .enumerate()
                .map(|(i, e)| (e.name, i))
                .collect(),
            unions: ALL_WIRE_UNIONS
                .iter()
                .enumerate()
                .map(|(i, u)| (u.name, i))
                .collect(),
            inlines: all_structs()
                .enumerate()
                .map(|(i, s)| (s.name, i))
                .collect(),
        }
    }

    /// An `Enum<X>` or `Inline<X>` naming nothing in the registries is an
    /// error: projected as `Plain` it would hand the browser raw numbers.
    fn compile(&self, wire: &str) -> Result<WireTy, String> {
        let generic = |prefix: &str| wire.strip_prefix(prefix)?.strip_suffix('>');
        if let Some(inner) = generic("Option<") {
            return self.compile(inner);
        }
        if let Some(inner) = generic("Array<") {
            return Ok(WireTy::Array(Box::new(self.compile(inner)?)));
        }
        if let Some(name) = generic("Enum<") {
            return self
                .enums
                .get(name)
                .map(|i| WireTy::Enum(*i))
                .ok_or_else(|| format!("unknown enum {name} in {wire}"));
        }
        if let Some(name) = generic("Inline<") {
            if let Some(i) = self.unions.get(name) {
                return Ok(WireTy::Union(*i));
            }
            return self
                .inlines
                .get(name)
                .map(|i| WireTy::Inline(*i))
                .ok_or_else(|| format!("unknown inline {name} in {wire}"));
        }
        if wire == "Component" || wire.starts_with("ComponentRef<") {
            return Ok(WireTy::Component);
        }
        Ok(match wire {
            "BindRef" => WireTy::BindRef,
            "StatePath" => WireTy::StatePath,
            "PathSegment" => WireTy::PathSegment,
            "Value" => WireTy::Value,
            _ => WireTy::Plain,
        })
    }

    /// Compiled once per page from compile-time metadata; the registry test
    /// below proves every wire string resolves, so a failure is a build bug.
    fn compile_known(&self, wire: &str) -> WireTy {
        self.compile(wire)
            .unwrap_or_else(|e| panic!("UI plan metadata: {e}"))
    }

    fn field_plans(&self, fields: &[FieldMeta]) -> FieldPlans {
        let len = fields.iter().map(|f| f.key as usize + 1).max().unwrap_or(0);
        let mut plans: FieldPlans = (0..len).map(|_| None).collect();
        for f in fields {
            plans[f.key as usize] = Some(self.compile_known(f.wire));
        }
        plans
    }
}

impl Plans {
    /// The plan of one wire type string (`Inline<CollectionQuery>`), for a
    /// value the browser decodes outside a component.
    pub(crate) fn wire(&self, wire: &str) -> Result<WireTy, String> {
        Index::new().compile(wire)
    }

    fn build() -> Self {
        let index = Index::new();
        let enums = ALL_WIRE_ENUMS
            .iter()
            .map(|e| {
                let len = e
                    .variants
                    .iter()
                    .map(|v| v.number as usize + 1)
                    .max()
                    .unwrap_or(0);
                let mut names: Vec<Option<JsValue>> = vec![None; len];
                for v in e.variants {
                    names[v.number as usize] = Some(interned(v.name));
                }
                EnumPlan { names }
            })
            .collect();
        let unions = ALL_WIRE_UNIONS
            .iter()
            .map(|u| {
                let len = u
                    .variants
                    .iter()
                    .map(|v| v.discriminant as usize + 1)
                    .max()
                    .unwrap_or(0);
                let mut variants: Vec<Option<VariantPlan>> = (0..len).map(|_| None).collect();
                for v in u.variants {
                    let flen = v
                        .fields
                        .iter()
                        .map(|f| f.key as usize + 1)
                        .max()
                        .unwrap_or(0);
                    let mut fields: Vec<Option<FieldPlan>> = (0..flen).map(|_| None).collect();
                    for f in v.fields {
                        fields[f.key as usize] = Some(FieldPlan {
                            name: interned(js_field_name(f.name)),
                            ty: index.compile_known(f.wire),
                        });
                    }
                    variants[v.discriminant as usize] = Some(VariantPlan {
                        kind: interned(v.name),
                        fields,
                    });
                }
                UnionPlan { variants }
            })
            .collect();
        let inlines = all_structs()
            .map(|s| index.field_plans(s.fields))
            .collect();
        let components = ALL_COMPONENTS
            .iter()
            .map(|c| (c.tag, index.field_plans(c.fields)))
            .collect();
        let bind_variant = |rust_name: &str| {
            let v = tentaflow_sdk_spec::BindRef::META
                .variants
                .iter()
                .find(|v| v.rust_name == rust_name)
                .expect("BindRef variant in META");
            (u64::from(v.discriminant), u64::from(v.fields[0].key))
        };
        let handler = &tentaflow_sdk_spec::protocol::ui::handler::Handler::META;
        let handler_client = (
            ALL_WIRE_UNIONS
                .iter()
                .position(|u| u.name == handler.name)
                .expect("Handler in ALL_WIRE_UNIONS"),
            handler
                .variants
                .iter()
                .find(|v| v.rust_name == "Client")
                .map(|v| u64::from(v.discriminant))
                .expect("Handler::Client in META"),
        );
        Plans {
            enums,
            unions,
            inlines,
            components,
            bind_literal: bind_variant("Literal"),
            bind_bound: bind_variant("Bound"),
            handler_client,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field wire of every component, inline struct and union variant
    /// resolves, so `Plans::build` never meets an unknown name in a browser.
    #[test]
    fn every_field_wire_resolves() {
        let index = Index::new();
        let fields = ALL_COMPONENTS
            .iter()
            .flat_map(|c| c.fields.iter())
            .chain(all_structs().flat_map(|s| s.fields.iter()))
            .chain(
                ALL_WIRE_UNIONS
                    .iter()
                    .flat_map(|u| u.variants.iter())
                    .flat_map(|v| v.fields.iter()),
            );
        for f in fields {
            index.compile(f.wire).unwrap();
        }
        assert!(index.compile("Enum<NoSuchEnum>").is_err());
        assert!(index.compile("Option<Inline<NoSuchStruct>>").is_err());
    }
}
