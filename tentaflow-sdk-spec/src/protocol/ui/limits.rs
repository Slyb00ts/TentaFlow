// ===== File: limits.rs - the value limits the UI catalog states, which Core's walk enforces =====
//
// A field's wire type says what fits on the wire; the catalog
// (docs/ADDON_UI_COMPONENT_CATALOG_v1.md) narrows a few fields further
// (`level u8 // 1-6`). Those rules, and only those, are here: each cites its
// catalog line, and a rule without one does not belong in Core. `walk.rs`
// checks this table, and `limits_js()` emits it as
// `www/js/generated/ui-limits.js` (written by `tentaflow-core/build.rs`);
// what a renderer needs beyond the catalog it checks itself and, when a
// value fails, shows a placeholder for that component instead of failing
// the panel.

use super::bind::{MATCH_MAX_CASES, MATCH_MAX_DEPTH, RECORD_MAX_FIELDS};

/// What a limit bounds: the number itself, the length of a list or of a
/// text (in characters), or the size of a text in UTF-8 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Measure {
    Value,
    Length,
    Bytes,
}

/// One limit of one field. `owner` is a component, an inline struct or a
/// union; `variant` the union variant's Rust name ("" otherwise).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldLimit {
    pub owner: &'static str,
    pub variant: &'static str,
    pub field: &'static str,
    pub measure: Measure,
    pub min: Option<f64>,
    /// `min` itself is refused.
    pub min_exclusive: bool,
    pub max: Option<f64>,
    /// The only values allowed, when the catalog lists them instead of a
    /// range (`2 | 3 | 4 | 5 | 6`); empty for a range.
    pub one_of: &'static [f64],
    /// The line of docs/ADDON_UI_COMPONENT_CATALOG_v1.md that states it.
    pub catalog_line: u32,
}

impl FieldLimit {
    const fn of(
        owner: &'static str,
        variant: &'static str,
        field: &'static str,
        catalog_line: u32,
    ) -> Self {
        Self {
            owner,
            variant,
            field,
            measure: Measure::Value,
            min: None,
            min_exclusive: false,
            max: None,
            one_of: &[],
            catalog_line,
        }
    }
    const fn above(mut self, min: f64) -> Self {
        self.min = Some(min);
        self.min_exclusive = true;
        self
    }
    const fn at_least(mut self, min: f64) -> Self {
        self.min = Some(min);
        self.min_exclusive = false;
        self
    }
    const fn at_most(mut self, max: f64) -> Self {
        self.max = Some(max);
        self
    }
    const fn one_of(mut self, values: &'static [f64]) -> Self {
        self.one_of = values;
        self
    }
    const fn length(mut self) -> Self {
        self.measure = Measure::Length;
        self
    }
    const fn bytes(mut self) -> Self {
        self.measure = Measure::Bytes;
        self
    }

    /// Whether `n` (the value or the length) is within the limit.
    pub fn admits(&self, n: f64) -> bool {
        let low = match self.min {
            Some(min) if self.min_exclusive => n > min,
            Some(min) => n >= min,
            None => true,
        };
        low && self.max.is_none_or(|max| n <= max)
            && (self.one_of.is_empty() || self.one_of.contains(&n))
    }
}

pub const FIELD_LIMITS: &[FieldLimit] = &[
    // `1: level u8 // 1-6`
    FieldLimit::of("Heading", "", "level", 1581)
        .at_least(1.0)
        .at_most(6.0),
    // `9: opacity f64 // 0.0..=1.0 fill opacity`
    FieldLimit::of("AreaChart", "", "opacity", 2001)
        .at_least(0.0)
        .at_most(1.0),
    // `9: row_height_px u32 or null // ... (> 0)`
    FieldLimit::of("List", "", "row_height_px", 1845).above(0.0),
    // `2: columns u8 // 1-4`
    FieldLimit::of("RadioCardGroup", "", "columns", 2501)
        .at_least(1.0)
        .at_most(4.0),
    // `{ kind: "percent", value: f64 } // 0.0..=100.0`
    FieldLimit::of("SplitSize", "Percent", "value", 1314)
        .at_least(0.0)
        .at_most(100.0),
    // `{ kind: "initials", initials: tstr } // 1-3 chars`
    FieldLimit::of("AvatarRef", "Initials", "initials", 275)
        .length()
        .at_least(1.0)
        .at_most(3.0),
    // `4: meta_chips array<InlineChip> // max 6`
    FieldLimit::of("Header", "", "meta_chips", 1034)
        .length()
        .at_most(6.0),
    // `5: actions array<ComponentRef<Button>> // max 4 button refs`
    FieldLimit::of("Header", "", "actions", 1035)
        .length()
        .at_most(4.0),
    // `3: actions array<ComponentRef<Button>> // max 4`
    FieldLimit::of("PageHeader", "", "actions", 1049)
        .length()
        .at_most(4.0),
    // `2: actions array<ComponentRef<Button>> // max 3`
    FieldLimit::of("SectionHeader", "", "actions", 1077)
        .length()
        .at_most(3.0),
    // `1: filters array<FilterChipDef> // max 12`
    FieldLimit::of("Toolbar", "", "filters", 1089)
        .length()
        .at_most(12.0),
    // `4: trailing_actions array<ComponentRef<Button>> // max 4`
    FieldLimit::of("Toolbar", "", "trailing_actions", 1092)
        .length()
        .at_most(4.0),
    // `3: features array<FeatureItem> // max 5`
    FieldLimit::of("WelcomeHero", "", "features", 1148)
        .length()
        .at_most(5.0),
    // `0: stats array<StatCard> // min 2, max 6`
    FieldLimit::of("StatGroup", "", "stats", 1159)
        .length()
        .at_least(2.0)
        .at_most(6.0),
    // `2: header_actions array<ComponentRef<Button>> // max 3`
    FieldLimit::of("SectionCard", "", "header_actions", 1347)
        .length()
        .at_most(3.0),
    // `ChipPrefix: 0: text tstr // 1..=8 bajtów`
    FieldLimit::of("ChipPrefix", "", "text", 1715)
        .bytes()
        .at_least(1.0)
        .at_most(8.0),
    // `0: items array<BindRef<tstr>> // max 100`
    FieldLimit::of("BulletList", "", "items", 1764)
        .length()
        .at_most(100.0),
    // `1: columns u8 // 2 | 3 | 4 | 5 | 6; default = stats.len()` - an absent
    // field takes its default, which this rule does not bound.
    FieldLimit::of("StatGroup", "", "columns", 1160).one_of(&[2.0, 3.0, 4.0, 5.0, 6.0]),
    // `1: columns u8 // 1-6`
    FieldLimit::of("ImageGallery", "", "columns", 3462)
        .at_least(1.0)
        .at_most(6.0),
];

/// Limits of the bindings themselves, which the browser's resolver applies.
pub const BIND_CONSTANTS: &[(&str, usize)] = &[
    ("MATCH_MAX_CASES", MATCH_MAX_CASES),
    ("MATCH_MAX_DEPTH", MATCH_MAX_DEPTH),
    ("RECORD_MAX_FIELDS", RECORD_MAX_FIELDS),
];

/// Whether the limits of `owner.field` admit `n`; the typed structs' own
/// validation reads the table instead of repeating it.
pub fn admits(owner: &str, variant: &str, field: &str, n: f64) -> bool {
    FIELD_LIMITS
        .iter()
        .filter(|l| l.owner == owner && l.variant == variant && l.field == field)
        .all(|l| l.admits(n))
}

/// The owner key the browser uses: `SplitSize.Percent` for a union variant.
fn owner_key(owner: &str, variant: &str) -> String {
    if variant.is_empty() {
        owner.to_string()
    } else {
        format!("{owner}.{variant}")
    }
}

fn js_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn js_opt(n: Option<f64>) -> String {
    n.map_or_else(|| "null".to_string(), js_num)
}

fn js_list(values: &[f64]) -> String {
    if values.is_empty() {
        return "null".to_string();
    }
    let items: Vec<String> = values.iter().map(|&n| js_num(n)).collect();
    format!("Object.freeze([{}])", items.join(", "))
}

/// The table as an ES module, deterministic bytes: owners and their rules in
/// table order.
pub fn limits_js() -> String {
    let mut owners: Vec<String> = Vec::new();
    for l in FIELD_LIMITS {
        let key = owner_key(l.owner, l.variant);
        if !owners.contains(&key) {
            owners.push(key);
        }
    }
    let mut out = String::from(
        "// Auto-generated by tentaflow-core/build.rs from tentaflow-sdk-spec \
         (protocol/ui/limits.rs). Do not edit.\n\
         // The value limits the UI catalog states, which Core's tree walk enforces.\n\n\
         export const UI_LIMITS = Object.freeze({\n",
    );
    for key in &owners {
        let limits: Vec<String> = FIELD_LIMITS
            .iter()
            .filter(|l| owner_key(l.owner, l.variant) == *key)
            .map(|l| {
                format!(
                    "Object.freeze({{ field: \"{}\", length: {}, bytes: {}, min: {}, minExclusive: {}, max: {}, oneOf: {} }})",
                    l.field,
                    l.measure != Measure::Value,
                    l.measure == Measure::Bytes,
                    js_opt(l.min),
                    l.min_exclusive,
                    js_opt(l.max),
                    js_list(l.one_of),
                )
            })
            .collect();
        out.push_str(&format!(
            "  \"{key}\": Object.freeze({{ limits: Object.freeze([{}]) }}),\n",
            limits.join(", ")
        ));
    }
    out.push_str("});\n\nexport const UI_BIND_LIMITS = Object.freeze({\n");
    for (name, value) in BIND_CONSTANTS {
        out.push_str(&format!("  {name}: {value},\n"));
    }
    out.push_str("});\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::schema::{
        FieldMeta, ALL_COMPONENTS, ALL_INLINE_STRUCTS, ALL_WIRE_UNIONS,
    };

    /// The fields of a component or of an inline struct, by name.
    fn component_fields(owner: &str) -> Option<&'static [FieldMeta]> {
        ALL_COMPONENTS
            .iter()
            .find(|c| c.name == owner)
            .map(|c| c.fields)
            .or_else(|| {
                ALL_INLINE_STRUCTS
                    .iter()
                    .find(|s| s.name == owner)
                    .map(|s| s.fields)
            })
    }

    fn fields(owner: &str, variant: &str) -> &'static [FieldMeta] {
        let found = if variant.is_empty() {
            component_fields(owner)
        } else {
            ALL_WIRE_UNIONS
                .iter()
                .find(|u| u.name == owner)
                .and_then(|u| u.variants.iter().find(|v| v.rust_name == variant))
                .map(|v| v.fields)
        };
        found.unwrap_or_else(|| panic!("no owner {owner}::{variant}"))
    }

    const NUMBERS: &[&str] = &["u8", "u16", "u32", "u64", "i32", "i64", "f64"];

    /// Every rule names a real field of the right kind, so a renamed field
    /// cannot switch a limit off in Core while the browser still applies it,
    /// and cites a catalog line that states that field: a rule the catalog
    /// does not state is not Core's to enforce.
    #[test]
    fn every_rule_names_a_real_field_and_its_catalog_line() {
        let catalog = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/ADDON_UI_COMPONENT_CATALOG_v1.md"
        ))
        .expect("the catalog");
        let lines: Vec<&str> = catalog.lines().collect();
        for l in FIELD_LIMITS {
            let meta = fields(l.owner, l.variant)
                .iter()
                .find(|m| m.name == l.field)
                .unwrap_or_else(|| panic!("no field {}::{}.{}", l.owner, l.variant, l.field));
            let w = meta
                .wire
                .strip_prefix("Option<")
                .map_or(meta.wire, |w| &w[..w.len() - 1]);
            match l.measure {
                Measure::Value => assert!(NUMBERS.contains(&w), "{}.{} is {w}", l.owner, l.field),
                Measure::Length => assert!(
                    w == "tstr" || w.starts_with("Array<"),
                    "{}.{} is {w}",
                    l.owner,
                    l.field
                ),
                Measure::Bytes => assert!(w == "tstr", "{}.{} is {w}", l.owner, l.field),
            }
            let line = lines[l.catalog_line as usize - 1];
            assert!(
                line.contains(l.field),
                "catalog line {} does not state {}.{}: {line}",
                l.catalog_line,
                l.owner,
                l.field
            );
        }
    }
}
