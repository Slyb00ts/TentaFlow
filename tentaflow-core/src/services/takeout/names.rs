// ===== File: services/takeout/names.rs - names from the data as names of files that any system can open =====
//
// Names of stored files, attachments and modules come from people and from
// other programs. In the takeout they become parts of a path that never leaves
// its folder and that Windows and macOS accept too, because a takeout is often
// carried there. A changed name ends with `~` and the start of the checksum of
// the real one, and the list beside the files keeps the real one.

use std::path::Path;

use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

/// Most systems stop at 255 bytes, encrypted Linux folders at 143.
const LONGEST_NAME: usize = 140;
/// macOS takes paths of 1024 bytes, and the folder of the takeout has its own.
const LONGEST_PATH: usize = 700;
/// The longest ending that still is one: `.tar.gz` counts as `.gz`.
const LONGEST_ENDING: usize = 16;

/// What the names of a file from outside look like in the takeout: `inside` is
/// the folder it belongs to, made by the program; `name` comes from the data
/// and its slashes make folders.
pub fn path(inside: &str, name: &[u8]) -> String {
    let mut path = String::from(inside);
    for part in name.split(|byte| *byte == b'/') {
        path.push('/');
        path.push_str(&part_of_path(part));
    }
    if path.len() > LONGEST_PATH {
        let last = name.rsplit(|byte| *byte == b'/').next().unwrap_or(name);
        let ending = ending(&String::from_utf8_lossy(last)).to_string();
        path = format!("{inside}/~{}{ending}", mark(name, 32));
    }
    path
}

/// One name, without slashes, as the name of a file or a folder.
pub fn part_of_path(raw: &[u8]) -> String {
    // macOS writes `ó` as two signs, the rest of the world as one.
    let read: String = String::from_utf8_lossy(raw).nfc().collect();
    let mut name: String = read
        .chars()
        .map(|c| if allowed(c) { c } else { '_' })
        .collect();
    let kept = name.trim_end_matches(['.', ' ']).len();
    name.truncate(kept);
    if name.is_empty() || reserved(&name) {
        name.insert(0, '_');
    }
    if name == read && name.len() <= LONGEST_NAME {
        return name;
    }
    marked(&name, raw)
}

/// `name` with the mark of `raw` before its ending: for a changed name, and
/// for a second file whose name another one already has.
pub fn marked(name: &str, raw: &[u8]) -> String {
    let ending = ending(name);
    let mark = mark(raw, 8);
    let mut stem = &name[..name.len() - ending.len()];
    let room = LONGEST_NAME - ending.len() - mark.len() - 1;
    while stem.len() > room {
        let (cut, _) = stem.char_indices().next_back().unwrap_or_default();
        stem = &stem[..cut];
    }
    format!("{stem}~{mark}{ending}")
}

/// A name that is not text as one, different for every such name.
pub fn marked_text(raw: &[u8]) -> String {
    format!("{}~{}", String::from_utf8_lossy(raw), mark(raw, 8))
}

/// The same for two paths that some system takes for one.
pub fn folded(path: &str) -> String {
    path.nfkc().flat_map(char::to_lowercase).nfkc().collect()
}

fn mark(raw: &[u8], letters: usize) -> String {
    let mut sum = hex::encode(Sha256::digest(raw));
    sum.truncate(letters);
    sum
}

fn ending(name: &str) -> &str {
    match Path::new(name).extension().and_then(|e| e.to_str()) {
        Some(e) if e.len() < LONGEST_ENDING && e.chars().all(char::is_alphanumeric) => {
            &name[name.len() - e.len() - 1..]
        }
        _ => "",
    }
}

fn allowed(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        // A sign that is not a letter: replaced bytes, and marks that turn the
        // direction of reading and so hide the real ending.
        && !matches!(c, '\u{fffd}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Names Windows keeps for its devices, with any ending.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Component;

    #[test]
    fn no_name_leaves_its_folder() {
        let long = "ż".repeat(4000);
        let deep = "a/".repeat(900) + "b.txt";
        for name in [
            b"..".as_slice(),
            b"../../etc/passwd",
            b"/etc/passwd",
            b"a/../../b",
            b"a//b",
            b"C:\\Windows\\win.ini",
            b"..\\..\\x",
            b"nul.txt",
            b"a/",
            b"",
            b"x\0y\n",
            b"\xff\xfe.bin",
            long.as_bytes(),
            deep.as_bytes(),
        ] {
            let path = path("files/dane", name);
            let shown = String::from_utf8_lossy(&name[..name.len().min(40)]);
            assert!(path.starts_with("files/dane/"), "{shown}: {path}");
            assert!(path.len() <= LONGEST_PATH, "{shown}: {}", path.len());
            assert!(!path.contains('\\') && !path.contains(':'), "{path}");
            for part in Path::new(&path).components() {
                assert!(
                    matches!(part, Component::Normal(p) if p.len() <= LONGEST_NAME),
                    "{shown}: {path}"
                );
            }
        }
    }

    #[test]
    fn a_plain_name_stays_and_a_changed_one_is_marked() {
        assert_eq!(
            path("files/dane", "2026/próbka 1.tiff".as_bytes()),
            "files/dane/2026/próbka 1.tiff"
        );
        let first = path("files/dane", b"a:b.csv");
        let second = path("files/dane", b"a?b.csv");
        assert_ne!(first, second);
        assert!(first.starts_with("files/dane/a_b~") && first.ends_with(".csv"));
        assert_eq!(folded("Wyniki/ŻABA.txt"), folded("wyniki/żaba.TXT"));
        assert!(marked("raport.pdf", b"x").ends_with(".pdf"));
    }
}
