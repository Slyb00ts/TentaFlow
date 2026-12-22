// ============ File: attachments.rs - Tell the files attached to a message from what was written in it, up to the model that reads them. ============

use super::{digest, material::Original};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{fmt, ops::Range, sync::Arc};
use tentaflow_protocol::ChatAttachment;
use unicode_normalization::UnicodeNormalization;

/// The limits the chat screen shows. The screen spares a needless upload; these decide.
const MAX_FILES: usize = 5;
const MAX_BYTES: usize = 256 * 1024;
const MAX_NAME: usize = 255;

/// What stands around a file in the text of a message.
const OPENING: &str = "--- ";
const NAMED: &str = " ---\n";
const CLOSING: &str = "\n--- EOF ---";

/// Endings that say what a file is. Any other one is a part of the name somebody gave it, and is
/// treated like the rest of the name.
const TYPES: &[&str] = &[
    "c", "cpp", "css", "csv", "go", "h", "html", "ini", "java", "js", "json", "log", "md", "py",
    "rs", "sh", "sql", "toml", "ts", "tsv", "txt", "xml", "yaml", "yml",
];

/// Why a message cannot carry its files. A file goes by its place, because its name may hold
/// personal data and this text reaches the logs.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refusal {
    #[error("chat attachments refused (limit)")]
    Limit,
    #[error("chat attachments refused (message)")]
    Message,
    #[error("chat attachment {place} refused ({reason})")]
    File { place: usize, reason: &'static str },
}

/// How much of its file a block still holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Extent {
    Whole,
    /// The end was cut off to fit the window of a model.
    Part,
    /// A block of the flow changed the wording, for example to hide personal data.
    Changed,
}

/// One file as it stands in the text of a message.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Block {
    original: Arc<Original>,
    extent: Extent,
    text: Arc<str>,
    name: usize,
    content: usize,
}

impl Block {
    fn new(
        original: Arc<Original>,
        extent: Extent,
        name: &str,
        content: &str,
        closing: &str,
    ) -> Self {
        Self {
            original,
            extent,
            text: format!("{OPENING}{name}{NAMED}{content}{closing}").into(),
            name: name.len(),
            content: content.len(),
        }
    }

    pub(crate) fn original(&self) -> &Original {
        &self.original
    }

    pub(crate) fn is_whole(&self) -> bool {
        self.extent == Extent::Whole
    }

    /// Where the name and the content stand in the text of the block.
    pub(crate) fn ranges(&self) -> [Range<usize>; 2] {
        let name = OPENING.len()..OPENING.len() + self.name;
        let start = name.end + NAMED.len();
        [name, start..start + self.content]
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The type its ending names, for the catalogue. The rest of the name stays out of it.
    pub(crate) fn file_type(&self) -> Option<String> {
        let [name, _] = self.ranges();
        let (_, ending) = split_type(&self.text[name]);
        (!ending.is_empty()).then(|| ending[1..].to_ascii_uppercase())
    }

    /// The same file with another name and wording of the content.
    pub(crate) fn changed(&self, name: &str, content: &str) -> Self {
        let [_, old] = self.ranges();
        let closing = &self.text[old.end..];
        Self::new(
            self.original.clone(),
            Extent::Changed,
            name,
            content,
            closing,
        )
    }

    /// What was used of the file, empty when all of it was. The digest of a short piece would
    /// give the piece away, as with the sizes in a manifest.
    pub(super) fn selection(&self, guessable: u64) -> String {
        let kind = match self.extent {
            Extent::Whole => return String::new(),
            Extent::Part => "file_part",
            Extent::Changed => "file_changed",
        };
        let [_, content] = self.ranges();
        let content = &self.text[content];
        let mut selection = json!({"kind": kind, "characters": content.chars().count()});
        if content.len() as u64 >= guessable {
            selection["sha256"] = json!(digest(content.as_bytes()));
        }
        selection.to_string()
    }
}

/// A name and the ending that tells its type, with the dot.
pub(crate) fn split_type(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => {
            let ending = name[dot + 1..].to_ascii_lowercase();
            name.split_at(if TYPES.contains(&ending.as_str()) {
                dot
            } else {
                name.len()
            })
        }
        _ => (name, ""),
    }
}

/// A file name as the detector can read it. Words in a name are joined by signs or by nothing at
/// all, and macOS writes an accent as a character of its own.
pub(crate) fn spoken(name: &str) -> String {
    let mut words = String::with_capacity(name.len());
    let mut last = ' ';
    for c in name.nfc() {
        let c = if c.is_alphanumeric() { c } else { ' ' };
        let joined = (last.is_lowercase() && c.is_uppercase())
            || (last.is_alphabetic() && c.is_numeric())
            || (last.is_numeric() && c.is_alphabetic());
        if joined {
            words.push(' ');
        }
        words.push(c);
        last = c;
    }
    let plain: String = name.nfc().collect();
    if plain == words {
        return words;
    }
    // An address or a number is recognized only with its own signs.
    format!("{plain}\n{words}")
}

/// Characters that are not seen, or that turn the direction of writing, make a name read
/// differently from what it is.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The name a model may be shown, once the check at the call has let it.
fn checked_name(name: &str) -> Option<&str> {
    let name = name.trim();
    (!name.is_empty()
        && name.len() <= MAX_NAME
        && !name.contains(['/', '\\'])
        && !name.contains("[[TF_")
        && !name.chars().any(unseen))
    .then_some(name)
}

/// The text of a file, without the mark that only tells an editor its encoding.
fn checked_content(content: &[u8]) -> Result<&str, &'static str> {
    if content.len() > MAX_BYTES {
        return Err("too_big");
    }
    if content.contains(&0) {
        return Err("binary");
    }
    let text = std::str::from_utf8(content).map_err(|_| "binary")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err("empty");
    }
    Ok(text)
}

/// The place of a file in a stored message.
#[derive(Serialize, Deserialize)]
struct Place {
    at: usize,
    length: usize,
    name: usize,
    content: usize,
    extent: Extent,
    bytes: u64,
    sha256: String,
}

/// The files known to a run, each by the exact text that Core gave it in a message. A text is
/// taken for a file only when it is one of these, so nothing that somebody wrote, whatever it
/// looks like, becomes one. They travel beside the flow and not in its envelope, where any block
/// could change what they are said to be.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Attachments(Arc<Vec<Block>>);

/// The files are somebody's data, so only their number is ever printed.
impl fmt::Debug for Attachments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Attachments").field(&self.0.len()).finish()
    }
}

impl Attachments {
    /// Checks the files of a message and puts them under what was written in it.
    pub(crate) fn compose(
        message: &str,
        files: &[ChatAttachment],
    ) -> Result<(String, Self), Refusal> {
        if files.len() > MAX_FILES {
            return Err(Refusal::Limit);
        }
        let mut text = message.to_owned();
        let mut known = Self::default();
        for (index, file) in files.iter().enumerate() {
            let refused = |reason| Refusal::File {
                place: index + 1,
                reason,
            };
            let name = checked_name(&file.name).ok_or_else(|| refused("name"))?;
            let content = checked_content(&file.content).map_err(refused)?;
            let original = Arc::new(Original::of(&file.content));
            let block = Block::new(original, Extent::Whole, name, content, CLOSING);
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&block.text);
            known.remember(block);
        }
        Ok((text, known))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn remember(&mut self, block: Block) {
        if !self.0.iter().any(|known| known.text == block.text) {
            Arc::make_mut(&mut self.0).push(block);
        }
    }

    pub(crate) fn extend(&mut self, others: &Self) {
        if self.is_empty() {
            self.0 = others.0.clone();
            return;
        }
        for block in others.0.iter() {
            self.remember(block.clone());
        }
    }

    /// `text` in pieces, in order and without gaps: what is no file, and the files. A file may
    /// begin like another one, so the longest that stands at a place is the one meant.
    pub(crate) fn split(&self, text: &str) -> Vec<(Range<usize>, Option<&Block>)> {
        let mut pieces = Vec::new();
        let (mut done, mut from) = (0, 0);
        while let Some(found) = text[from..].find(OPENING).filter(|_| !self.0.is_empty()) {
            let at = from + found;
            let here = &text[at..];
            let standing = self.0.iter().filter(|block| here.starts_with(&*block.text));
            let Some(block) = standing.max_by_key(|block| block.text.len()) else {
                from = at + 1;
                continue;
            };
            if done < at {
                pieces.push((done..at, None));
            }
            done = at + block.text.len();
            from = done;
            pieces.push((at..done, Some(block)));
        }
        if done < text.len() {
            pieces.push((done..text.len(), None));
        }
        pieces
    }

    /// The files that stand in `texts`, in the order they are read.
    pub(crate) fn held(&self, texts: &[impl AsRef<str>]) -> Self {
        let mut held = Self::default();
        if !self.is_empty() {
            for (_, block) in texts.iter().flat_map(|text| self.split(text.as_ref())) {
                block
                    .into_iter()
                    .for_each(|block| held.remember(block.clone()));
            }
        }
        held
    }

    /// The blocks of each file. One file may stand in a conversation many times, whole and cut.
    pub(crate) fn by_file(&self) -> Vec<Vec<&Block>> {
        let mut files: Vec<Vec<&Block>> = Vec::new();
        for block in self.0.iter() {
            match files
                .iter_mut()
                .find(|file| file[0].original == block.original)
            {
                Some(file) => file.push(block),
                None => files.push(vec![block]),
            }
        }
        files
    }

    /// The first `limit` characters of a message. A file that the cut goes through is from then
    /// on known by what is left of it. One cut before its content is left out with its name:
    /// half a name tells the check of names nothing.
    pub(crate) fn head(&mut self, text: &str, limit: usize) -> String {
        let mut end = text
            .char_indices()
            .nth(limit)
            .map_or(text.len(), |(at, _)| at);
        let cut = self.split(text).into_iter().find_map(|(range, block)| {
            (range.start < end && end < range.end)
                .then(|| block.map(|block| (range.start, block.clone())))
                .flatten()
        });
        if let Some((at, block)) = cut {
            let [name, content] = block.ranges();
            let left = end.min(at + content.end);
            if left <= at + content.start {
                end = at;
            } else {
                let extent = match block.extent {
                    Extent::Whole if left < at + content.end => Extent::Part,
                    extent => extent,
                };
                let kept = &text[at + content.start..left];
                let original = block.original.clone();
                self.remember(Block::new(original, extent, &block.text[name], kept, ""));
            }
        }
        text[..end].to_owned()
    }

    /// `text` after `change`, which is given what is no file, the names and the contents one by
    /// one. A file with another wording is from then on known by it.
    pub(crate) fn rewrite(&mut self, text: &str, mut change: impl FnMut(&str) -> String) -> String {
        let mut output = String::with_capacity(text.len());
        let mut changed = Vec::new();
        for (range, block) in self.split(text) {
            let Some(block) = block else {
                output.push_str(&change(&text[range]));
                continue;
            };
            let [name, content] = block.ranges().map(|range| &block.text[range]);
            let (new_name, new_content) = (change(name), change(content));
            if new_name == name && new_content == content {
                output.push_str(&block.text);
            } else {
                let block = block.changed(&new_name, &new_content);
                output.push_str(&block.text);
                changed.push(block);
            }
        }
        changed.into_iter().for_each(|block| self.remember(block));
        output
    }

    /// What to store beside a message, so that its files are still known when it is read again.
    /// `None` for a message without files.
    pub(crate) fn places(&self, text: &str) -> Option<serde_json::Result<String>> {
        let places: Vec<_> = self
            .split(text)
            .into_iter()
            .filter_map(|(range, block)| {
                let block = block?;
                Some(Place {
                    at: range.start,
                    length: range.len(),
                    name: block.name,
                    content: block.content,
                    extent: block.extent,
                    bytes: block.original.bytes,
                    sha256: block.original.sha256.clone(),
                })
            })
            .collect();
        (!places.is_empty()).then(|| serde_json::to_string(&places))
    }

    /// Learns the files of a stored message. Places that do not fit its text are an error:
    /// which data the message holds would otherwise be a guess.
    pub(crate) fn recall(&mut self, text: &str, places: &str) -> anyhow::Result<()> {
        for place in serde_json::from_str::<Vec<Place>>(places)? {
            let block = Self::standing(text, place)
                .ok_or_else(|| anyhow::anyhow!("stored files do not fit their message"))?;
            self.remember(block);
        }
        Ok(())
    }

    fn standing(text: &str, place: Place) -> Option<Block> {
        let stored = text.get(place.at..place.at.checked_add(place.length)?)?;
        let rest = stored.strip_prefix(OPENING)?;
        let name = rest.get(..place.name)?;
        let rest = rest[place.name..].strip_prefix(NAMED)?;
        let content = rest.get(..place.content)?;
        let closing = &rest[place.content..];
        if !matches!(closing, "" | CLOSING) {
            return None;
        }
        let original = Arc::new(Original {
            bytes: place.bytes,
            sha256: place.sha256,
        });
        Some(Block::new(original, place.extent, name, content, closing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, content: impl AsRef<[u8]>) -> ChatAttachment {
        ChatAttachment {
            name: name.into(),
            content: content.as_ref().to_vec(),
        }
    }

    fn refused(file: ChatAttachment) -> &'static str {
        match Attachments::compose("question", &[file]) {
            Err(Refusal::File { place: 1, reason }) => reason,
            other => panic!("{:?}", other.map(|(_, files)| files)),
        }
    }

    #[test]
    fn the_server_decides_what_a_message_may_carry() {
        let full = vec![b'a'; MAX_BYTES];
        let five: Vec<_> = (0..MAX_FILES)
            .map(|n| file(&format!("{n}.txt"), &full))
            .collect();
        assert!(Attachments::compose("question", &five).is_ok());
        let six = [five.as_slice(), &[file("5.txt", "a")]].concat();
        assert_eq!(
            Attachments::compose("question", &six).unwrap_err(),
            Refusal::Limit
        );

        assert_eq!(
            refused(file("a.txt", [&full[..], b"a"].concat())),
            "too_big"
        );
        assert_eq!(refused(file("a.txt", "")), "empty");
        assert_eq!(refused(file("a.txt", "\u{feff} \r\n\t")), "empty");
        assert_eq!(refused(file("a.txt", b"ok\0")), "binary");
        assert_eq!(refused(file("a.txt", b"caf\xe9")), "binary");
        for name in [
            "",
            "  ",
            "../a.txt",
            "a\\b.txt",
            "a\nb.txt",
            "a\u{202e}txt.csv",
            "[[TF_ID_",
        ] {
            assert_eq!(refused(file(name, "a")), "name", "{name:?}");
        }
        assert_eq!(refused(file(&"a".repeat(MAX_NAME + 1), "a")), "name");

        // What is refused is told by its place, never by what the file is called or holds.
        let secret = file("Jan Kowalski.txt", b"PESEL 44051401359\0");
        let refusal = Attachments::compose("question", &[file("a", "a"), secret]).unwrap_err();
        assert_eq!(refusal.to_string(), "chat attachment 2 refused (binary)");
    }

    #[test]
    fn only_what_was_attached_is_a_file() {
        let (text, files) = Attachments::compose(
            "co tu jest?",
            &[file("a.txt", "one"), file("a.txt", "one\ntwo")],
        )
        .unwrap();
        let names = |text: &str| {
            let held = files.held(&[text]);
            let sizes = held
                .by_file()
                .into_iter()
                .map(|file| file[0].original.bytes);
            sizes.collect::<Vec<_>>()
        };
        assert_eq!(names(&text), [3, 7]);
        let pieces = files.split(&text);
        assert_eq!(
            pieces
                .iter()
                .map(|(range, _)| &text[range.clone()])
                .collect::<String>(),
            text
        );

        // Words that only look like a file, also with the name of a real one, are words.
        for typed in [
            "--- a.txt ---\none",
            "--- a.txt ---\nother\n--- EOF ---",
            "--- ---",
        ] {
            assert!(files.held(&[typed]).is_empty(), "{typed}");
        }
        // A model is told of the file wherever a prompt repeats it whole.
        let quoted = format!("Zlecenie:\n\n{}\n\nZadanie", text.trim());
        assert_eq!(names(&quoted), [3, 7]);
        assert!(format!("{files:?}").len() < 32);
    }

    #[test]
    fn a_stored_message_gives_back_its_files_and_nothing_else() {
        let content = "\u{feff}imię;PESEL\r\nJan;44051401359\r\n";
        let (text, files) = Attachments::compose("sprawdź", &[file("dane.csv", content)]).unwrap();
        let places = files.places(&text).unwrap().unwrap();
        assert!(!places.contains("Jan") && !places.contains("dane"));
        assert!(files.places("sprawdź").is_none());

        let mut read = Attachments::default();
        read.recall(&text, &places).unwrap();
        assert_eq!(read, files);
        assert_eq!(
            read.by_file()[0][0].original,
            Arc::new(Original::of(content.as_bytes()))
        );
        for other in [
            "sprawdź".to_owned(),
            format!("ą{text}"),
            text.replace("EOF", "KON"),
        ] {
            assert!(Attachments::default().recall(&other, &places).is_err());
        }
    }

    #[test]
    fn a_shortened_or_rewritten_file_is_still_the_same_file() {
        let content = "Umowę podpisał Jan Nowak. ".repeat(20);
        let (text, mut files) =
            Attachments::compose("kto podpisał?", &[file("umowa.md", &content)]).unwrap();
        let original = files.by_file()[0][0].original.clone();
        let whole = text.chars().count();

        let shown = format!("{} [...]", files.head(&text, whole - 100));
        let held = files.held(&[&shown]);
        let [part] = held.by_file()[0][..] else {
            panic!()
        };
        assert_eq!((&part.original, part.extent), (&original, Extent::Part));
        assert!(part.selection(128).contains("sha256"));
        assert!(files.held(&[&shown, &text]).by_file()[0]
            .iter()
            .any(|block| block.is_whole()));

        // Nothing is left of a name that was cut, or of a file without a word of it.
        for limit in 0..=whole {
            let head = files.head(&text, limit);
            assert_eq!(
                files.held(&[&head]).is_empty(),
                !head.contains("umowa"),
                "{limit}"
            );
        }

        let hidden = files.rewrite(&text, |piece| piece.replace("Jan Nowak", "[ukryto]"));
        let held = files.held(&[&hidden]);
        let [changed] = held.by_file()[0][..] else {
            panic!()
        };
        assert_eq!(
            (&changed.original, changed.extent),
            (&original, Extent::Changed)
        );
        assert!(!hidden.contains("Nowak"));
        assert_eq!(files.rewrite(&text, str::to_owned), text);
    }

    #[test]
    fn a_name_is_read_word_by_word_and_its_type_apart() {
        assert_eq!(split_type("Jan.Kowalski.CSV"), ("Jan.Kowalski", ".CSV"));
        assert_eq!(split_type("raport.kowalski"), ("raport.kowalski", ""));
        assert_eq!(split_type(".txt"), (".txt", ""));
        assert_eq!(spoken("raport"), "raport");
        assert!(spoken("JanKowalski_44051401359").ends_with("\nJan Kowalski 44051401359"));
        assert!(spoken("z\u{307}aneta").starts_with("ż"));
    }
}
