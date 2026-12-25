// =============================================================================
// File: tentaflow-console/src/chat/files.rs
// Purpose: What can be sent with a question: up to five small texts and one
//          picture. The server checks the same limits; here they spare the way.
// =============================================================================

use tentaflow_view::Locale;

use crate::asks::Readers;
use tentaflow_protocol::image_apps::NoReader;

pub const MOST: usize = 5;
pub const LARGEST: f64 = 256.0 * 1024.0;
/// All files of messages that wait to be sent, because each of them is kept in
/// memory.
pub const UNSENT: f64 = 20.0 * LARGEST;
/// For the window that chooses files. What a file is, its bytes say.
pub const OFFERED: &str = "image/png,image/jpeg,image/webp,text/*,.md,.json,.csv,.log,.yaml,.yml,.toml,.xml,.html,.css,.js,.ts,.py,.rs,.go,.java,.c,.cpp,.h,.sh,.sql";

pub const PICTURE_LARGEST: f64 = 20.0 * 1024.0 * 1024.0;
pub const PICTURE_PIXELS: u64 = 64_000_000;
/// The longer side of the copy a conversation keeps.
pub const PREVIEW: u32 = 480;
/// A file goes to the server in parts of this size.
pub const PART: f64 = 512.0 * 1024.0;

/// By the first bytes, because a name says only what somebody called the file.
pub fn is_picture(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n") || head.starts_with(b"\xff\xd8\xff") || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
}

/// The text of a file, or why it has none. The mark of the encoding stays in it,
/// so the server gets the very bytes that were picked.
pub fn text_of(bytes: Vec<u8>) -> Result<String, &'static str> {
    // UTF-16 is text in another encoding, though every other byte of it may be 0.
    let wide = bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff");
    if bytes.starts_with(b"%PDF-") || (!wide && bytes.contains(&0)) {
        return Err("binary");
    }
    let text = String::from_utf8(bytes).map_err(|_| "encoding")?;
    if text.trim_matches(|letter: char| letter.is_whitespace() || letter == '\u{feff}').is_empty() {
        return Err("empty");
    }
    Ok(text)
}

/// Why a file is not taken, in words.
pub fn file_refused(locale: &Locale, why: &str, name: &str) -> Option<String> {
    let kb = (LARGEST / 1024.0).to_string();
    Some(match why {
        "limit" => locale.with("chat.file.limit", &[&locale.count("chat.file.limit.n", MOST)]),
        "too_big" => locale.with("chat.file.big", &[name, &kb]),
        "unsent_limit" => locale.with("chat.file.unsent", &[&(UNSENT / 1024.0 / 1024.0).to_string(), name]),
        "read_failed" => locale.with("chat.file.read", &[name]),
        "binary" => locale.with("chat.file.binary", &[name]),
        "empty" => locale.with("chat.file.empty", &[name]),
        "encoding" => locale.with("chat.file.encoding", &[name]),
        "name" => locale.with("chat.file.name", &[name]),
        _ => return None,
    })
}

/// How much can be sent with a question.
pub fn limits(locale: &Locale) -> String {
    locale.with("chat.attach", &[&locale.count("chat.attach.n", MOST), &(LARGEST / 1024.0).to_string()])
}

pub fn picture_refused(locale: &Locale, why: &str) -> String {
    match why {
        "size" => locale.with("picture.size", &[&(PICTURE_LARGEST / 1024.0 / 1024.0).to_string()]),
        "pixels" => locale.with("picture.pixels", &[&(PICTURE_PIXELS / 1_000_000).to_string()]),
        "read_failed" => locale.t("picture.read").into(),
        "gone" => locale.t("picture.gone").into(),
        "message" => locale.t("picture.message").into(),
        "model" => locale.t("picture.model").into(),
        _ => locale.t("picture.format").into(),
    }
}

/// Who can answer a question about a picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Reads {
    /// The model of the conversation.
    Own,
    /// It cannot, but these can; the usual choice stands first.
    Others(Vec<String>),
    /// Nobody, and this is why.
    Nobody(String),
}

impl Reads {
    pub fn of(locale: &Locale, readers: Readers) -> Reads {
        let why = match readers.refusal {
            None if readers.reads => return Reads::Own,
            None if readers.models.is_empty() => locale.t("chat.picture.unknown").into(),
            None => return Reads::Others(readers.models.into_iter().map(|model| model.id).collect()),
            Some(NoReader::NoModel) => locale.t("picture.none.model").into(),
            Some(NoReader::NoRight) => locale.t("picture.none.right").into(),
            Some(NoReader::Version) => locale.t("picture.none.version").into(),
            Some(NoReader::Policy) => locale.t("picture.none.policy").into(),
            Some(NoReader::Flow) => locale.t("picture.none.flow").into(),
            Some(NoReader::SetModel { model }) => locale.with("picture.none.set", &[&model]),
        };
        Reads::Nobody(why)
    }
}
