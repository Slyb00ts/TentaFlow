// =============================================================================
// File: tentaflow-view/src/terminal/keys.rs
// Purpose: What a key says to a program in a terminal, the way xterm says it.
// =============================================================================

/// What was held with the key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

/// `None` for a letter that comes as writing, and for a key that says nothing.
/// `program` is on when the program asked for the other way of saying arrows.
pub fn code(name: &str, held: Held, program: bool) -> Option<String> {
    let how = 1 + u8::from(held.shift) + 2 * u8::from(held.alt) + 4 * u8::from(held.control);
    let letter = match name {
        "ArrowUp" => Some('A'),
        "ArrowDown" => Some('B'),
        "ArrowRight" => Some('C'),
        "ArrowLeft" => Some('D'),
        "Home" => Some('H'),
        "End" => Some('F'),
        _ => None,
    };
    if let Some(letter) = letter {
        return Some(match (how, program) {
            (1, true) => format!("\x1bO{letter}"),
            (1, false) => format!("\x1b[{letter}"),
            _ => format!("\x1b[1;{how}{letter}"),
        });
    }
    let number = match name {
        "Insert" => Some(2),
        "Delete" => Some(3),
        "PageUp" => Some(5),
        "PageDown" => Some(6),
        "F5" => Some(15),
        "F6" => Some(17),
        "F7" => Some(18),
        "F8" => Some(19),
        "F9" => Some(20),
        "F10" => Some(21),
        "F11" => Some(23),
        "F12" => Some(24),
        _ => None,
    };
    if let Some(number) = number {
        return Some(if how == 1 { format!("\x1b[{number}~") } else { format!("\x1b[{number};{how}~") });
    }
    let first = match name {
        "F1" => Some('P'),
        "F2" => Some('Q'),
        "F3" => Some('R'),
        "F4" => Some('S'),
        _ => None,
    };
    if let Some(letter) = first {
        return Some(if how == 1 { format!("\x1bO{letter}") } else { format!("\x1b[1;{how}{letter}") });
    }
    let before = if held.alt { "\x1b" } else { "" };
    match name {
        "Enter" => return Some(format!("{before}\r")),
        "Tab" if held.shift => return Some("\x1b[Z".into()),
        "Tab" => return Some(format!("{before}\t")),
        "Backspace" => return Some(format!("{before}{}", if held.control { '\x08' } else { '\x7f' })),
        "Escape" => return Some("\x1b".into()),
        _ => {}
    }
    let mut letters = name.chars();
    let (Some(letter), None) = (letters.next(), letters.next()) else { return None };
    match (held.control, held.alt) {
        (true, false) => with_control(letter).map(String::from),
        // On many keyboards this is how other letters are written: ą, @, {.
        (true, true) => letter.is_ascii_alphabetic().then(|| with_control(letter)).flatten().map(|own| format!("\x1b{own}")),
        (false, true) => (letter.is_ascii_alphanumeric() || ".,_-<>?/".contains(letter)).then(|| format!("\x1b{letter}")),
        (false, false) => None,
    }
}

/// The letter with Ctrl.
pub fn with_control(letter: char) -> Option<char> {
    let own = letter.to_ascii_lowercase();
    match own {
        'a'..='z' => Some((own as u8 - b'a' + 1) as char),
        ' ' | '@' | '2' => Some('\0'),
        '[' | '3' => Some('\x1b'),
        '\\' | '4' => Some('\x1c'),
        ']' | '5' => Some('\x1d'),
        '^' | '6' => Some('\x1e'),
        '_' | '7' | '/' | '-' => Some('\x1f'),
        '?' | '8' => Some('\x7f'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Held = Held { shift: false, control: false, alt: false };

    #[test]
    fn keys_of_xterm() {
        let control = Held { control: true, ..NONE };
        let alt = Held { alt: true, ..NONE };
        let says = |name, held| code(name, held, false).unwrap_or_default();
        assert_eq!(says("ArrowUp", NONE), "\x1b[A");
        assert_eq!(code("ArrowUp", NONE, true).as_deref(), Some("\x1bOA"));
        assert_eq!(says("ArrowLeft", control), "\x1b[1;5D");
        assert_eq!(says("Delete", NONE), "\x1b[3~");
        assert_eq!(says("F5", Held { shift: true, ..NONE }), "\x1b[15;2~");
        assert_eq!((says("Enter", NONE), says("Tab", Held { shift: true, ..NONE }), says("Backspace", NONE)), ("\r".into(), "\x1b[Z".into(), "\x7f".into()));
        assert_eq!((says("c", control), says("C", control), says(" ", control)), ("\x03".into(), "\x03".into(), "\0".into()));
        assert_eq!((says("b", alt), says(".", alt)), ("\x1bb".into(), "\x1b.".into()));
    }

    #[test]
    fn letters_written_with_alt_are_letters() {
        let alt = Held { alt: true, ..NONE };
        let both = Held { alt: true, control: true, ..NONE };
        for own in ["ą", "Ż", "€", "@", "{"] {
            assert_eq!((code(own, alt, false), code(own, both, false)), (None, None), "{own}");
        }
        assert_eq!(code("x", NONE, false), None);
        assert_eq!(code("Shift", NONE, false), None);
        assert_eq!(code("Dead", NONE, false), None);
    }
}
