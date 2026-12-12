// =============================================================================
// File: protocol/ui/schema/wire_lock.rs - append-only contract of wire numbers
// Purpose: `wire-numbers.lock` pins the number of every `wire_enum!` variant
// (`Type.Variant = n`), the discriminant of every union variant (same form)
// and the key of every union field (`Type.Variant.field = key`). A changed or
// removed number fails, and so does an entry the file does not list yet. Print the lines to append for new variants with:
//   TENTAFLOW_PRINT_WIRE_NUMBERS=1 cargo test -p tentaflow-sdk-spec --lib \
//     wire_numbers_are_append_only -- --nocapture
// A removed variant or field keeps its line with ` reserved` appended, so its
// number is never given to another one in the same scope.
// =============================================================================

use std::collections::BTreeMap;

use super::{ALL_WIRE_ENUMS, ALL_WIRE_UNIONS};

struct LockEntry {
    number: u16,
    reserved: bool,
}

fn read_lock() -> BTreeMap<String, LockEntry> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/wire-numbers.lock");
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut entries = BTreeMap::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, rest) = line
            .split_once(" = ")
            .unwrap_or_else(|| panic!("wire-numbers.lock:{}: expected `Name = n`", i + 1));
        let (number, reserved) = match rest.strip_suffix(" reserved") {
            Some(n) => (n, true),
            None => (rest, false),
        };
        let number = number
            .parse()
            .unwrap_or_else(|_| panic!("wire-numbers.lock:{}: bad number '{number}'", i + 1));
        let previous = entries.insert(key.to_string(), LockEntry { number, reserved });
        assert!(
            previous.is_none(),
            "wire-numbers.lock:{}: duplicate '{key}'",
            i + 1
        );
    }
    entries
}

#[test]
fn wire_numbers_are_append_only() {
    let print = std::env::var_os("TENTAFLOW_PRINT_WIRE_NUMBERS").is_some();
    let lock = read_lock();
    // Declaration order, so printed lines read like the source. `in_use`
    // maps (scope, number) to its owner, the scope being the entry name up
    // to its last dot: a type for variants, `Type.Variant` for fields.
    let mut declared: Vec<(String, u16)> = Vec::new();
    for e in ALL_WIRE_ENUMS {
        for v in e.variants {
            declared.push((format!("{}.{}", e.name, v.rust_name), v.number));
        }
    }
    for u in ALL_WIRE_UNIONS {
        for v in u.variants {
            declared.push((format!("{}.{}", u.name, v.rust_name), v.discriminant));
            for f in v.fields {
                let key = format!("{}.{}.{}", u.name, v.rust_name, f.name);
                declared.push((key, f.key.into()));
            }
        }
    }
    let scope_of = |key: &str| key.rsplit_once('.').map_or(key, |(s, _)| s).to_string();
    let in_use: BTreeMap<(String, u16), &str> = declared
        .iter()
        .map(|(k, n)| ((scope_of(k), *n), k.as_str()))
        .collect();
    let current: BTreeMap<&str, u16> = declared.iter().map(|(k, n)| (k.as_str(), *n)).collect();

    let mut errors = Vec::new();
    for (key, entry) in &lock {
        match (current.get(key.as_str()), entry.reserved) {
            (Some(&n), false) if n != entry.number => errors.push(format!(
                "{key}: number changed {} -> {n}; wire numbers never change",
                entry.number
            )),
            (Some(_), false) => {}
            (None, false) => errors.push(format!(
                "{key} = {}: removed; keep the line with ` reserved` appended",
                entry.number
            )),
            (Some(_), true) => errors.push(format!("{key}: reserved, but it exists")),
            (None, true) => {
                if let Some(user) = in_use.get(&(scope_of(key), entry.number)) {
                    errors.push(format!(
                        "{user}: takes reserved number {} of {key}",
                        entry.number
                    ));
                }
            }
        }
    }

    let new: Vec<String> = declared
        .iter()
        .filter(|(key, _)| !lock.contains_key(key))
        .map(|(key, n)| format!("{key} = {n}"))
        .collect();
    if print {
        for line in &new {
            println!("{line}");
        }
    } else if !new.is_empty() {
        errors.push(format!(
            "{} entr(y/ies) missing from wire-numbers.lock, append (or print them with \
             TENTAFLOW_PRINT_WIRE_NUMBERS=1):\n{}",
            new.len(),
            new.join("\n")
        ));
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
