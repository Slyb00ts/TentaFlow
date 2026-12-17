// =============================================================================
// File: protocol/ui/schema/mod.rs - codegen schema (machine-readable catalog)
// Consumed by `tentaflow-sdk-gen` (Krok 2) and SDK generator backends (Krok 6).
// Auto-generated `data.rs` is re-built by `scripts/gen_schema.py`.
// =============================================================================

pub mod data;
pub mod data_unions;
pub mod types;
#[cfg(test)]
mod wire_lock;

pub use data::{ALL_COMPONENTS, ALL_ENUMS, ALL_INLINE_STRUCTS, ALL_WIRE_ENUMS};
pub use data_unions::{ALL_MESSAGE_STRUCTS, ALL_TAGGED_UNIONS, ALL_WIRE_UNIONS};
pub use types::{
    section, ComponentMeta, EnumMeta, EnumVariantMeta, FieldMeta, InlineMeta, UnionMeta,
    VariantMeta,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_has_no_duplicate_tags() {
        let mut seen: HashSet<u16> = HashSet::new();
        for c in ALL_COMPONENTS {
            assert!(
                seen.insert(c.tag),
                "duplicate tag 0x{:04X} (component '{}')",
                c.tag,
                c.name,
            );
        }
    }

    #[test]
    fn registry_has_no_duplicate_names() {
        let mut seen: HashSet<&'static str> = HashSet::new();
        for c in ALL_COMPONENTS {
            assert!(seen.insert(c.name), "duplicate component name '{}'", c.name,);
        }
    }

    #[test]
    fn registry_field_keys_are_unique_per_component() {
        for c in ALL_COMPONENTS {
            let mut seen: HashSet<u8> = HashSet::new();
            for f in c.fields {
                assert!(
                    seen.insert(f.key),
                    "{}: duplicate field key {} (field '{}')",
                    c.name,
                    f.key,
                    f.name,
                );
            }
        }
    }

    #[test]
    fn registry_section_strings_well_known() {
        let allowed = [
            section::MOLECULES,
            section::LAYOUT,
            section::DATA,
            section::FORM,
            section::ACTION,
            section::FEEDBACK,
            section::SPECIALIZED,
            section::DOMAIN,
        ];
        for c in ALL_COMPONENTS {
            assert!(
                allowed.contains(&c.section),
                "{}: unknown section '{}'",
                c.name,
                c.section,
            );
        }
    }

    /// Recursive grammar validator for wire-string descriptors. See
    /// `types.rs` grammar comment.
    fn validate_wire(s: &str) -> Result<(), String> {
        let primitives = [
            "bool",
            "u8",
            "u16",
            "u32",
            "u64",
            "i32",
            "i64",
            "f64",
            "tstr",
            "bstr",
            "BindRef",
            "StatePath",
            "PathSegment",
            "Component",
            "CborMap",
            "Value",
        ];
        if primitives.contains(&s) {
            return Ok(());
        }
        for wrap in ["Option", "Array"] {
            let prefix = format!("{wrap}<");
            if let Some(inner) = s.strip_prefix(&prefix) {
                if let Some(inner) = inner.strip_suffix('>') {
                    return validate_wire(inner);
                }
                return Err(format!("malformed {wrap} wrapper: '{s}'"));
            }
        }
        for wrap in ["Enum", "Inline"] {
            let prefix = format!("{wrap}<");
            if let Some(inner) = s.strip_prefix(&prefix) {
                if let Some(name) = inner.strip_suffix('>') {
                    if name.is_empty()
                        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        return Err(format!("bad {wrap} name: '{name}' in '{s}'"));
                    }
                    return Ok(());
                }
                return Err(format!("malformed {wrap} wrapper: '{s}'"));
            }
        }
        if let Some(inner) = s.strip_prefix("ComponentRef<") {
            if let Some(names) = inner.strip_suffix('>') {
                for n in names.split('|') {
                    if n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        return Err(format!("bad ComponentRef target '{n}' in '{s}'"));
                    }
                }
                return Ok(());
            }
            return Err(format!("malformed ComponentRef: '{s}'"));
        }
        Err(format!("unknown wire type: '{s}'"))
    }

    #[test]
    fn registry_wire_strings_conform_to_grammar() {
        for c in ALL_COMPONENTS {
            for f in c.fields {
                if let Err(e) = validate_wire(f.wire) {
                    panic!("{}: field '{}' wire '{}': {}", c.name, f.name, f.wire, e);
                }
            }
        }
        for s in ALL_INLINE_STRUCTS.iter().chain(ALL_MESSAGE_STRUCTS) {
            for f in s.fields {
                if let Err(e) = validate_wire(f.wire) {
                    panic!(
                        "Inline<{}>: field '{}' wire '{}': {}",
                        s.name, f.name, f.wire, e,
                    );
                }
            }
        }
    }

    #[test]
    fn registry_component_ref_targets_exist_in_registry() {
        // For each ComponentRef<X> in any field, X must be a registered component.
        let names: std::collections::HashSet<&str> =
            ALL_COMPONENTS.iter().map(|c| c.name).collect();
        for c in ALL_COMPONENTS {
            for f in c.fields {
                // Walk inside Option<...> and Array<...> wrappers.
                let mut w = f.wire;
                while let Some(inner) = w
                    .strip_prefix("Option<")
                    .and_then(|s| s.strip_suffix('>'))
                    .or_else(|| w.strip_prefix("Array<").and_then(|s| s.strip_suffix('>')))
                {
                    w = inner;
                }
                if let Some(inner) = w
                    .strip_prefix("ComponentRef<")
                    .and_then(|s| s.strip_suffix('>'))
                {
                    for target in inner.split('|') {
                        assert!(
                            names.contains(target),
                            "{}: field '{}' references unknown component '{}'",
                            c.name,
                            f.name,
                            target,
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn enum_registry_has_no_duplicate_names() {
        // Also keeps `wire-numbers.lock` keys (`Type.Variant`) unambiguous.
        let mut seen: HashSet<&'static str> = HashSet::new();
        for e in ALL_WIRE_ENUMS {
            assert!(seen.insert(e.name), "duplicate enum name '{}'", e.name);
        }
    }

    #[test]
    fn inline_registry_has_no_duplicate_names() {
        let mut seen: HashSet<&'static str> = HashSet::new();
        for s in ALL_INLINE_STRUCTS.iter().chain(ALL_MESSAGE_STRUCTS) {
            assert!(
                seen.insert(s.name),
                "duplicate inline struct name '{}'",
                s.name
            );
        }
    }

    #[test]
    fn inline_registry_field_keys_unique_per_struct() {
        for s in ALL_INLINE_STRUCTS.iter().chain(ALL_MESSAGE_STRUCTS) {
            let mut seen: HashSet<u8> = HashSet::new();
            for f in s.fields {
                assert!(
                    seen.insert(f.key),
                    "{}: duplicate field key {} (field '{}')",
                    s.name,
                    f.key,
                    f.name,
                );
            }
        }
    }

    /// Every `Enum<X>` / `Inline<X>` a field names - in a component, an
    /// inline struct or a union variant - resolves in the registries the
    /// walker and the browser projection read, so neither ever meets a name
    /// it cannot check (an unknown name is refused by both).
    #[test]
    fn every_referenced_enum_and_inline_resolves() {
        let enums: HashSet<&str> = ALL_WIRE_ENUMS.iter().map(|e| e.name).collect();
        let inlines: HashSet<&str> = ALL_INLINE_STRUCTS
            .iter()
            .chain(ALL_MESSAGE_STRUCTS)
            .map(|s| s.name)
            .chain(ALL_WIRE_UNIONS.iter().map(|u| u.name))
            .collect();
        let check = |wire: &'static str, ctx: String| {
            let mut w = wire;
            while let Some(inner) = w
                .strip_prefix("Option<")
                .and_then(|s| s.strip_suffix('>'))
                .or_else(|| w.strip_prefix("Array<").and_then(|s| s.strip_suffix('>')))
            {
                w = inner;
            }
            if let Some(name) = w.strip_prefix("Enum<").and_then(|s| s.strip_suffix('>')) {
                assert!(
                    enums.contains(name),
                    "{ctx}: Enum<{name}> is not registered"
                );
            }
            if let Some(name) = w.strip_prefix("Inline<").and_then(|s| s.strip_suffix('>')) {
                assert!(
                    inlines.contains(name),
                    "{ctx}: Inline<{name}> is not registered"
                );
            }
        };
        for c in ALL_COMPONENTS {
            for f in c.fields {
                check(f.wire, format!("{}.{}", c.name, f.name));
            }
        }
        for s in ALL_INLINE_STRUCTS.iter().chain(ALL_MESSAGE_STRUCTS) {
            for f in s.fields {
                check(f.wire, format!("{}.{}", s.name, f.name));
            }
        }
        for u in ALL_WIRE_UNIONS {
            for v in u.variants {
                for f in v.fields {
                    check(f.wire, format!("{}::{}.{}", u.name, v.rust_name, f.name));
                }
            }
        }
    }

    /// Every `wire_enum!` / `wire_union_meta!` of the crate sources is in
    /// `ALL_WIRE_ENUMS` / `ALL_WIRE_UNIONS`: a type missing there has its
    /// numbers unpinned by `wire-numbers.lock` and unknown to the walker.
    #[test]
    fn wire_registries_list_every_declared_type() {
        fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    rust_files(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        rust_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut enums = HashSet::new();
        let mut unions = HashSet::new();
        for file in files {
            let src = std::fs::read_to_string(&file).unwrap();
            let mut lines = src.lines();
            while let Some(line) = lines.next() {
                let line = line.trim();
                if line == "wire_enum! {" {
                    let name = lines
                        .by_ref()
                        .find_map(|l| l.trim().strip_prefix("pub enum "))
                        .and_then(|rest| rest.split_whitespace().next())
                        .unwrap_or_else(|| {
                            panic!("{}: wire_enum! without an enum", file.display())
                        });
                    enums.insert(name.to_owned());
                } else if line == "wire_union_meta! {" {
                    let name = lines
                        .by_ref()
                        .map(str::trim)
                        .find(|l| !l.is_empty() && !l.starts_with("//"))
                        .and_then(|l| l.split_whitespace().next())
                        .unwrap_or_else(|| panic!("{}: empty wire_union_meta!", file.display()));
                    unions.insert(name.to_owned());
                }
            }
        }
        let listed_enums: HashSet<String> =
            ALL_WIRE_ENUMS.iter().map(|e| e.name.to_owned()).collect();
        let listed_unions: HashSet<String> =
            ALL_WIRE_UNIONS.iter().map(|u| u.name.to_owned()).collect();
        assert!(!enums.is_empty() && !unions.is_empty());
        let mut missing: Vec<_> = enums.difference(&listed_enums).collect();
        missing.sort();
        assert!(
            missing.is_empty(),
            "wire_enum! not in ALL_WIRE_ENUMS: {missing:?}"
        );
        let mut missing: Vec<_> = unions.difference(&listed_unions).collect();
        missing.sort();
        assert!(
            missing.is_empty(),
            "wire_union_meta! not in ALL_WIRE_UNIONS: {missing:?}"
        );
    }

    #[test]
    fn registry_enum_and_inline_targets_compile() {
        // Sanity: for every Enum<X> or Inline<X> referenced in any field,
        // X must be a plain identifier and (heuristic) belong to the set of
        // names that exist in `protocol::ui::tokens` / `protocol::ui::inline`.
        // We can't reflect that at compile time; this test guards the
        // grammar invariant that the name is well-formed (no `::`).
        for c in ALL_COMPONENTS {
            for f in c.fields {
                let mut w = f.wire;
                while let Some(inner) = w
                    .strip_prefix("Option<")
                    .and_then(|s| s.strip_suffix('>'))
                    .or_else(|| w.strip_prefix("Array<").and_then(|s| s.strip_suffix('>')))
                {
                    w = inner;
                }
                for tag in ["Enum<", "Inline<"] {
                    if let Some(name) = w.strip_prefix(tag).and_then(|s| s.strip_suffix('>')) {
                        assert!(
                            !name.contains("::") && !name.is_empty(),
                            "{}: field '{}' wire '{}': {} target must be plain identifier",
                            c.name,
                            f.name,
                            f.wire,
                            tag.trim_end_matches('<'),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn union_registry_has_no_duplicate_names() {
        let mut seen: HashSet<&'static str> = HashSet::new();
        for u in ALL_WIRE_UNIONS {
            assert!(seen.insert(u.name), "duplicate union name '{}'", u.name);
        }
    }

    #[test]
    fn union_registry_field_wire_strings_conform_to_grammar() {
        for u in ALL_WIRE_UNIONS {
            for v in u.variants {
                for f in v.fields {
                    if let Err(e) = validate_wire(f.wire) {
                        panic!(
                            "{}::{} field '{}' wire '{}': {}",
                            u.name, v.rust_name, f.name, f.wire, e,
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn registry_covers_all_chunks() {
        // Sanity counts per chunk - keeps the generator output honest.
        let by_section = |s: &'static str| ALL_COMPONENTS.iter().filter(|c| c.section == s).count();
        assert_eq!(by_section(section::MOLECULES), 12, "§2 Molecules");
        assert_eq!(by_section(section::LAYOUT), 19, "§3 Layout");
        assert_eq!(by_section(section::DATA), 39, "§4 Data Display");
        assert_eq!(by_section(section::FORM), 29, "§5 Form");
        assert_eq!(by_section(section::ACTION), 12, "§6 Action");
        assert_eq!(by_section(section::FEEDBACK), 15, "§7 Feedback");
        assert_eq!(by_section(section::SPECIALIZED), 17, "§8 Specialized");
        assert_eq!(by_section(section::DOMAIN), 1, "§9 Domain-specific");
    }
}
