// =============================================================================
// File: protocol/ui/shortcut.rs - keyboard shortcuts of a panel (§10.8)
// Purpose: `ShortcutDecl` (chord + Handler, declared in `PanelShell.shortcuts`)
// and the chord grammar every client parses the same way. Which chords a
// browser can actually deliver is the client's allowlist; the spec only fixes
// the spelling and keeps the chords the dashboard itself owns out of reach.
// =============================================================================

use minicbor::{Decode, Encode};

use super::handler::Handler;

/// Shortcuts one panel may declare.
pub const PANEL_MAX_SHORTCUTS: usize = 32;

/// Chords the dashboard or the browser itself handles: an addon must not
/// shadow the command palette, tab/window management or the editing chords
/// every text field needs (select all, copy, cut, paste, undo, redo) - a
/// `Mod` chord also fires inside an editable field.
pub const RESERVED_CHORDS: &[&str] = &[
    "Mod+K",
    "Mod+L",
    "Mod+N",
    "Mod+Q",
    "Mod+R",
    "Mod+T",
    "Mod+W",
    "Mod+Shift+N",
    "Mod+Shift+R",
    "Mod+Shift+T",
    "Mod+Shift+W",
    "Mod+A",
    "Mod+C",
    "Mod+V",
    "Mod+X",
    "Mod+Y",
    "Mod+Z",
    "Mod+Shift+V",
    "Mod+Shift+Z",
];

/// Named keys a chord may end with, besides `A`-`Z` and `0`-`9`.
const NAMED_KEYS: &[&str] = &[
    "Enter",
    "Escape",
    "Space",
    "Tab",
    "Backspace",
    "Delete",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Slash",
    "Comma",
    "Period",
    "BracketLeft",
    "BracketRight",
    "Backslash",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
];

/// Modifiers in the only order a chord may list them. `Mod` is Ctrl on
/// Windows/Linux and Cmd on macOS, so one declaration works on every client.
const MODIFIERS: &[&str] = &["Mod", "Alt", "Shift"];

/// One keyboard shortcut: when `chord` is pressed while the panel has focus
/// (and focus is not in an editable field, unless the chord has `Mod` or
/// `in_editable` is set), the client runs `handler` as if a component had
/// emitted it.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ShortcutDecl {
    #[n(0)]
    pub chord: String,
    #[n(1)]
    pub handler: Handler,
    /// The chord also fires with focus in an editable field (e.g. Escape
    /// leaving a focus mode from a Textarea). Only for chords that never type
    /// text ([`ShortcutDecl::validate`]); the client prevents the key's
    /// default only when the handler did something. Absent = false (N3).
    #[n(2)]
    #[cbor(default, skip_if = "is_false")]
    pub in_editable: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl ShortcutDecl {
    /// The chord grammar ([`validate_chord`]) plus `in_editable`, which only
    /// a chord that cannot type or edit text may set: one with `Mod` (where
    /// it changes nothing) or ending with Escape or F1-F12. `Shift+A`,
    /// `Alt+ArrowUp` or `Alt+Backspace` would take keys a text field needs.
    pub fn validate(&self) -> Result<(), ChordError> {
        validate_chord(&self.chord)?;
        if self.in_editable {
            let mut parts = self.chord.rsplit('+');
            let key = parts.next().unwrap_or_default();
            let has_mod = parts.any(|m| m == "Mod");
            if !has_mod && !is_non_typing_key(key) {
                return Err(ChordError::TypesInEditable);
            }
        }
        Ok(())
    }
}

/// Escape and F1-F12: keys that never insert or edit text.
fn is_non_typing_key(key: &str) -> bool {
    key == "Escape" || (key.starts_with('F') && key.len() > 1)
}

/// Reasons a chord is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordError {
    /// Not `[Mod+][Alt+][Shift+]<key>` with a known key.
    Malformed,
    /// A plain key (letters, digits, Enter, ...) without a modifier would
    /// fire while the user types; only Escape and F-keys may stand alone.
    NeedsModifier,
    /// Listed in [`RESERVED_CHORDS`].
    Reserved,
    /// `in_editable` on a chord without `Mod` whose key a text field needs
    /// (only Escape and F1-F12 qualify).
    TypesInEditable,
}

impl core::fmt::Display for ChordError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Malformed => "chord must be [Mod+][Alt+][Shift+]<key> with a known key",
            Self::NeedsModifier => "only Escape and F1-F12 may be used without a modifier",
            Self::Reserved => "chord is reserved by the dashboard",
            Self::TypesInEditable => "in_editable needs a Mod chord or the key Escape or F1-F12",
        })
    }
}

impl std::error::Error for ChordError {}

/// Validate one chord, e.g. `"Mod+Shift+P"`, `"Alt+ArrowUp"`, `"F2"`.
pub fn validate_chord(chord: &str) -> Result<(), ChordError> {
    let parts: Vec<&str> = chord.split('+').collect();
    let (key, modifiers) = parts.split_last().ok_or(ChordError::Malformed)?;
    let mut next_modifier = 0;
    for m in modifiers {
        let pos = MODIFIERS[next_modifier..]
            .iter()
            .position(|known| known == m)
            .ok_or(ChordError::Malformed)?;
        next_modifier += pos + 1;
    }
    let single = key.len() == 1
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if !single && !NAMED_KEYS.contains(key) {
        return Err(ChordError::Malformed);
    }
    let standalone_ok = is_non_typing_key(key);
    if modifiers.is_empty() && !standalone_ok {
        return Err(ChordError::NeedsModifier);
    }
    if RESERVED_CHORDS.contains(&chord) {
        return Err(ChordError::Reserved);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::handler::LocalAction;

    #[test]
    fn chord_grammar() {
        for ok in [
            "Mod+S",
            "Mod+Shift+P",
            "Alt+ArrowUp",
            "Mod+Alt+Shift+9",
            "Mod+Backslash",
            "Mod+Shift+Backslash",
            "F2",
            "Escape",
        ] {
            assert_eq!(validate_chord(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "Mod+",
            "Shift+Mod+S",
            "Mod+Mod+S",
            "Ctrl+S",
            "Mod+s",
            "Mod+Plus",
        ] {
            assert_eq!(validate_chord(bad), Err(ChordError::Malformed), "{bad}");
        }
        for bare in ["S", "Enter", "Delete", "1", "Backslash"] {
            assert_eq!(
                validate_chord(bare),
                Err(ChordError::NeedsModifier),
                "{bare}"
            );
        }
        assert_eq!(validate_chord("Mod+K"), Err(ChordError::Reserved));
        assert_eq!(validate_chord("Mod+Shift+T"), Err(ChordError::Reserved));
    }

    #[test]
    fn editing_chords_are_reserved() {
        for editing in [
            "Mod+A",
            "Mod+C",
            "Mod+V",
            "Mod+X",
            "Mod+Y",
            "Mod+Z",
            "Mod+Shift+V",
            "Mod+Shift+Z",
        ] {
            assert_eq!(
                validate_chord(editing),
                Err(ChordError::Reserved),
                "{editing}"
            );
        }
        // Only the exact editing chords: their Alt variants stay available.
        assert_eq!(validate_chord("Mod+Alt+Z"), Ok(()));
        assert_eq!(validate_chord("Mod+Shift+C"), Ok(()));
    }

    #[test]
    fn shortcut_decl_roundtrip() {
        let s = ShortcutDecl {
            chord: "Mod+Shift+P".into(),
            handler: Handler::Local(LocalAction::Noop),
            in_editable: false,
        };
        let bytes = minicbor::to_vec(&s).unwrap();
        // False stays off the wire: the N2 bytes {0: chord, 1: handler}.
        assert_eq!(bytes[0], 0xa2);
        let back: ShortcutDecl = minicbor::decode(&bytes).unwrap();
        assert_eq!(back, s);

        let esc = ShortcutDecl {
            chord: "Escape".into(),
            in_editable: true,
            ..s
        };
        let bytes = minicbor::to_vec(&esc).unwrap();
        assert_eq!(bytes[0], 0xa3);
        assert_eq!(&bytes[bytes.len() - 2..], [0x02, 0xf5]);
        let back: ShortcutDecl = minicbor::decode(&bytes).unwrap();
        assert_eq!(back, esc);
    }

    #[test]
    fn in_editable_only_for_chords_that_do_not_type() {
        let decl = |chord: &str, in_editable| ShortcutDecl {
            chord: chord.into(),
            handler: Handler::Local(LocalAction::Noop),
            in_editable,
        };
        for ok in [
            "Escape",
            "F2",
            "Shift+F10",
            "Alt+Escape",
            "Mod+S",
            "Mod+Alt+ArrowUp",
        ] {
            assert_eq!(decl(ok, true).validate(), Ok(()), "{ok}");
        }
        for typing in [
            "Shift+A",
            "Alt+ArrowUp",
            "Alt+Backspace",
            "Shift+Enter",
            "Alt+Shift+1",
        ] {
            assert_eq!(decl(typing, false).validate(), Ok(()), "{typing}");
            assert_eq!(
                decl(typing, true).validate(),
                Err(ChordError::TypesInEditable),
                "{typing}"
            );
        }
        // The grammar still comes first.
        assert_eq!(decl("Mod+K", true).validate(), Err(ChordError::Reserved));
        assert_eq!(decl("S", true).validate(), Err(ChordError::NeedsModifier));
    }
}
