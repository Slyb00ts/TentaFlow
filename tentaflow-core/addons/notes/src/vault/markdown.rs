// ============ File: markdown.rs - Preserve note references, tags and metadata across Markdown archives ============

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;

use pulldown_cmark::{CowStr, Event, LinkType, OffsetIter, Options, Parser, Tag, TagEnd};
use serde_json::{Map, Value};

use crate::errors::NotesError;
use crate::{db, index, markup};

const MAX_HEADER: usize = 64 * 1024;
const MAX_ALIASES: usize = 64;
const EXTRA_FILES: &str = "tentaflow_attachments";

pub(super) fn document_stem(path: &str) -> Option<&str> {
    let (stem, ext) = path.rsplit_once('.')?;
    (!stem.is_empty() && (ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")))
        .then_some(stem)
}

pub(super) fn visible(path: &str) -> bool {
    !path
        .split('/')
        .any(|p| p.starts_with('.') || p == "__MACOSX")
}

pub(super) fn is_document(path: &str) -> bool {
    // A user can also have a regular folder called _attachments. Only
    // Markdown blobs inside a generated document scope are file assets.
    let asset = path
        .strip_prefix("_attachments/")
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(id, name)| crate::widgets::valid_note_id(id) && !name.contains('/'));
    visible(path) && document_stem(path).is_some() && !asset
}

pub(super) fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

pub(super) fn safe_name(name: &str) -> String {
    // All output must be portable as individual directory components,
    // including titles and media names originally supplied by collaborators.
    let mut s = String::new();
    for c in name.trim().chars() {
        if s.len() + c.len_utf8() > 200 {
            break;
        }
        if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
            s.push('_');
        } else {
            s.push(c);
        }
    }
    let s = s.trim_matches([' ', '.']);
    let device = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if s.is_empty() {
        "Untitled".into()
    } else if matches!(device.as_str(), "CON" | "NUL" | "AUX" | "PRN" | "__MACOSX")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.as_bytes()[3].is_ascii_digit())
    {
        format!("_{s}")
    } else {
        s.into()
    }
}

pub(super) fn mime(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "ogg" => "audio/ogg",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn metadata(text: &str) -> Result<(Map<String, Value>, &str), NotesError> {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next().filter(|l| l.trim_end() == "---") else {
        return Ok((Map::new(), text));
    };
    let mut end = open.len();
    for line in lines {
        if matches!(line.trim_end(), "---" | "...") {
            if end > MAX_HEADER {
                return Err(NotesError::VaultInvalid);
            }
            // A Markdown horizontal rule can also begin the document. Only
            // remove a header if we can preserve it as a key/value object.
            if let Ok(Value::Object(map)) = serde_yaml_ng::from_str::<Value>(&text[open.len()..end])
            {
                return Ok((map, &text[end + line.len()..]));
            }
            break;
        }
        end += line.len();
    }
    Ok((Map::new(), text))
}

struct Link<'a> {
    range: Range<usize>,
    image: bool,
    nested: bool,
    kind: LinkType,
    url: CowStr<'a>,
    label_end: usize,
    definition: Option<Range<usize>>,
}

impl Link<'_> {
    fn wiki(&self) -> bool {
        matches!(self.kind, LinkType::WikiLink { .. })
    }

    fn label<'a>(&self, body: &'a str) -> &'a str {
        let raw = &body[self.range.clone()];
        if self.wiki() {
            return raw
                .split_once('|')
                .and_then(|(_, s)| s.strip_suffix("]]"))
                .unwrap_or_default();
        }
        let start = self.range.start + if self.image { 2 } else { 1 };
        body.get(start..self.label_end).unwrap_or_default()
    }

    fn destination(&self, body: &str) -> Option<Range<usize>> {
        if let Some(span) = &self.definition {
            return definition_destination(body, span);
        }
        if self.kind != LinkType::Inline {
            return None;
        }
        let tail = body.get(self.label_end..self.range.end)?;
        let raw = tail.strip_prefix("](")?.strip_suffix(')')?;
        destination_span(raw, self.label_end + 2)
    }
}

fn link_events(text: &str) -> OffsetIter<'_> {
    let options = Options::ENABLE_WIKILINKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    Parser::new_ext(text, options).into_offset_iter()
}

/// Offset events delimit the label even when a nested image or a quoted
/// title contains its own closing brackets. Only the open links need to
/// survive between events, including for large repeated references.
fn links<'a>(text: &'a str, mut events: OffsetIter<'a>) -> impl Iterator<Item = Link<'a>> {
    let mut open: Vec<Link<'a>> = Vec::new();
    let mut last_end = 0;
    std::iter::from_fn(move || loop {
        let (event, range) = events.next()?;
        let image = matches!(event, Event::Start(Tag::Image { .. }));
        match event {
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    id,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    id,
                    ..
                },
            ) => {
                let definition = events
                    .reference_definitions()
                    .get(&id)
                    .map(|d| d.span.clone());
                let label_end = range.start + if image { 2 } else { 1 };
                if let Some(parent) = open.last_mut() {
                    parent.nested = true;
                }
                open.push(Link {
                    range,
                    image,
                    nested: false,
                    kind: link_type,
                    url: dest_url,
                    label_end,
                    definition,
                });
                last_end = label_end;
            }
            Event::End(TagEnd::Image | TagEnd::Link) => {
                let mut link = open.pop()?;
                if let Some(suffix) = text.get(last_end..link.range.end) {
                    link.label_end = last_end + suffix.find(']').unwrap_or(0);
                }
                last_end = range.end;
                return Some(link);
            }
            _ => last_end = range.end,
        }
    })
}

fn definition_destination(body: &str, span: &Range<usize>) -> Option<Range<usize>> {
    let raw = body.get(span.clone())?;
    let (colon, _) = raw
        .match_indices("]:")
        .find(|(i, _)| raw[..*i].bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 0)?;
    destination_span(&raw[colon + 2..], span.start + colon + 2)
}

fn destination_span(raw: &str, offset: usize) -> Option<Range<usize>> {
    let dest = raw.trim_start();
    let start = offset + raw.len() - dest.len();
    let len = if dest.starts_with('<') {
        dest.find('>')? + 1
    } else {
        dest.find(char::is_whitespace).unwrap_or(dest.len())
    };
    Some(start..start + len)
}

fn escape_label(label: &str) -> String {
    label
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn attachment(mut alt: &str, image: bool, wiki: bool, name: &str, file_id: &str) -> String {
    let url = format!("att:{file_id}");
    let embed = image && mime(name).starts_with("image/");
    let mut width = String::new();
    if wiki && embed {
        if let Some(w) = alt
            .split('x')
            .next()
            .and_then(|w| w.parse::<u32>().ok())
            .filter(|w| (1..=4096).contains(w))
        {
            width = format!("{{width={w}}}");
            alt = "";
        }
    }
    let alt = escape_label(if alt.is_empty() { name } else { alt });
    let mark = if embed { "!" } else { "" };
    format!("{mark}[{alt}]({url}){width}")
}

fn local_path(url: &str) -> Option<(String, &str)> {
    let (path, anchor) = url
        .split_once('#')
        .map_or((url, ""), |(p, _)| (p, &url[p.len()..]));
    let path = urlencoding::decode(path).ok()?.into_owned();
    if path.is_empty()
        || path.starts_with('/')
        || path.contains([':', '\\'])
        || path.chars().any(char::is_control)
    {
        return None;
    }
    Some((path, anchor))
}

fn note_link(
    raw: &str,
    desc: &str,
    image: bool,
    default_label: &str,
    target: &str,
    anchor: &str,
) -> String {
    if target.contains(['[', ']', '#', '|']) || target.chars().count() > markup::MAX_TARGET_CHARS {
        return raw.to_owned();
    }
    let desc = if desc.is_empty() { default_label } else { desc };
    let mark = if image { "!" } else { "" };
    let pipe = if desc.is_empty() { "" } else { "|" };
    format!("{mark}[[{target}{anchor}{pipe}{desc}]]")
}

struct Replacement {
    range: Range<usize>,
    content: ReplacementContent,
}

enum ReplacementContent {
    Text(String),
    Destination(u32),
    Attachment {
        index: u32,
        label: String,
        wiki: bool,
        image: bool,
    },
}

pub(super) struct Document<'a> {
    pub title: String,
    pub tags: Vec<String>,
    pub aliases: BTreeSet<String>,
    pub props_json: String,
    pub files: BTreeMap<u32, String>,
    body: &'a str,
    changes: Vec<Replacement>,
}

impl<'a> Document<'a> {
    pub fn parse(
        path: &str,
        text: &'a str,
        mut resolve: impl FnMut(&str) -> Result<Option<(u32, String)>, NotesError>,
    ) -> Result<Self, NotesError> {
        if !is_document(path) || text.contains('\0') {
            return Err(NotesError::VaultInvalid);
        }
        let stem = document_stem(path).ok_or(NotesError::VaultInvalid)?;
        let (mut header, body) = metadata(text)?;
        let title = header
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            .unwrap_or_else(|| leaf(stem))
            .to_string();
        db::check_size(Some(&title), Some(body))?;
        let mut aliases = strings(header.get("aliases"));
        aliases.extend(strings(header.get("alias")));
        aliases.truncate(MAX_ALIASES);
        aliases.extend([stem.into(), leaf(stem).into()]);
        let norm = markup::norm_title(&title);
        let aliases = aliases
            .iter()
            .filter(|s| s.chars().count() <= markup::MAX_TARGET_CHARS)
            .map(|s| markup::norm_title(s))
            .filter(|s| !s.is_empty() && *s != norm)
            .collect();
        let mut tags = strings(header.get("tags"));
        tags.extend(strings(header.get("tag")));
        let tags = db::normalize_tags(&tags);
        header.remove("tags");
        header.remove("tag");
        let mut files = BTreeMap::new();
        // Files uploaded to a note may no longer be linked by its body.
        // Our ZIP records those relative names in the document header.
        for path in strings(header.remove(EXTRA_FILES).as_ref()) {
            let (path, _) = local_path(&path).ok_or(NotesError::VaultFiles)?;
            let (entry, name) = resolve(&path)?
                .filter(|(_, name)| visible(name) && !is_document(name))
                .ok_or(NotesError::VaultFiles)?;
            files.insert(entry, leaf(&name).to_owned());
        }
        let props_json = crate::properties::storage::import_header(header, leaf(stem));
        if props_json.len() > MAX_HEADER * 2 {
            return Err(NotesError::VaultInvalid);
        }
        let mut changes = Vec::<Replacement>::new();
        let mut resolved = HashMap::new();
        let mut definitions = BTreeSet::new();
        for link in links(body, link_events(body)) {
            let wiki = link.wiki();
            let image = link.image;
            let Some((path, anchor)) = local_path(link.url.trim()) else {
                continue;
            };
            if !resolved.contains_key(&path) {
                let mut hit = resolve(&path)?;
                if hit.is_none() && wiki && document_stem(&path).is_none() {
                    hit = resolve(&format!("{path}.md"))?;
                    if hit.is_none() {
                        hit = resolve(&format!("{path}.markdown"))?;
                    }
                }
                resolved.insert(path.clone(), hit.filter(|(_, p)| visible(p)));
            }
            let Some((index, canonical)) = &resolved[&path] else {
                continue;
            };
            let mut range = link.range.clone();
            let content =
                if let Some(stem) = document_stem(canonical).filter(|_| is_document(canonical)) {
                    ReplacementContent::Text(note_link(
                        &body[range.clone()],
                        link.label(body),
                        image,
                        if !path.contains('/') && stem.contains('/') {
                            leaf(stem)
                        } else {
                            ""
                        },
                        stem,
                        anchor,
                    ))
                } else {
                    files.insert(*index, leaf(canonical).to_string());
                    if let Some(dest) = link.destination(body) {
                        if image && !mime(canonical).starts_with("image/") {
                            changes.push(Replacement {
                                range: range.start..range.start + 1,
                                content: ReplacementContent::Text(String::new()),
                            });
                        }
                        if link.definition.is_some() && !definitions.insert(dest.start) {
                            continue;
                        }
                        range = dest;
                        ReplacementContent::Destination(*index)
                    } else {
                        ReplacementContent::Attachment {
                            index: *index,
                            label: link.label(body).to_owned(),
                            wiki,
                            image,
                        }
                    }
                };
            changes.push(Replacement { range, content });
        }
        changes.sort_by_key(|r| r.range.start);
        Ok(Self {
            title,
            tags,
            aliases,
            props_json,
            files,
            body,
            changes,
        })
    }

    pub fn content(&self, file_ids: &HashMap<u32, String>) -> Result<String, NotesError> {
        let mut out = String::with_capacity(self.body.len());
        let mut start = 0;
        for change in &self.changes {
            if change.range.start < start {
                continue;
            }
            out.push_str(&self.body[start..change.range.start]);
            match &change.content {
                ReplacementContent::Text(link) => out.push_str(link),
                ReplacementContent::Destination(index) => {
                    let id = file_ids.get(index).ok_or(NotesError::VaultFiles)?;
                    out.push_str("att:");
                    out.push_str(id);
                }
                ReplacementContent::Attachment {
                    index,
                    label,
                    wiki,
                    image,
                } => {
                    let file_id = file_ids.get(index).ok_or(NotesError::VaultFiles)?;
                    let name = self.files.get(index).ok_or(NotesError::VaultFiles)?;
                    out.push_str(&attachment(label, *image, *wiki, name, file_id));
                }
            }
            start = change.range.end;
        }
        out.push_str(&self.body[start..]);
        db::check_size(None, Some(&out))?;
        Ok(out)
    }
}

/// Relative URI for the Markdown destination. The ZIP entry itself keeps
/// the original, unescaped UTF-8 name.
pub(super) fn asset_url(depth: usize, path: &str) -> String {
    let encoded = path
        .split('/')
        .map(urlencoding::encode)
        .collect::<Vec<_>>()
        .join("/");
    format!("{}{encoded}", "../".repeat(depth))
}

pub(super) fn rewrite_links(
    body: &str,
    assets: &BTreeMap<String, String>,
    targets: &BTreeMap<String, String>,
) -> (String, BTreeSet<String>) {
    let mut used = BTreeSet::new();
    let mut changes = Vec::new();
    let events = link_events(body);
    for (_, def) in events.reference_definitions().iter() {
        let Some(id) = def.dest.strip_prefix("att:") else {
            continue;
        };
        match (assets.get(id), definition_destination(body, &def.span)) {
            (Some(path), Some(dest)) => changes.push((dest, path.clone())),
            _ => changes.push((def.span.clone(), String::new())),
        }
    }
    for link in links(body, events) {
        if link.wiki() {
            let (path, anchor) = link
                .url
                .split_once('#')
                .map_or((link.url.as_ref(), ""), |(p, _)| (p, &link.url[p.len()..]));
            if let Some(target) = targets.get(&markup::norm_title(path)) {
                let raw = &body[link.range.clone()];
                let label = if path.contains('/') { "" } else { path };
                let replacement =
                    note_link(raw, link.label(body), link.image, label, target, anchor);
                changes.push((link.range, replacement));
            }
            continue;
        }
        let Some(id) = link.url.strip_prefix("att:") else {
            continue;
        };
        let Some(path) = assets.get(id) else {
            // A paste or an older version can name a file outside this
            // snapshot. Keep its label as text without forwarding the id.
            if link.nested {
                // A missing outer file must not swallow a live thumbnail.
                // Keep its independent destination edit inside the label.
                let start = link.range.start;
                let label_start = start + if link.image { 2 } else { 1 };
                changes.push((start..label_start, r"\[".to_owned()));
                changes.push((link.label_end..link.range.end, r"\]".to_owned()));
                continue;
            }
            let mut plain = String::from(r"\[");
            for ch in link.label(body).chars() {
                if ch.is_ascii_punctuation() {
                    plain.push('\\');
                }
                plain.push(ch);
            }
            plain.push_str(r"\]");
            changes.push((link.range, plain));
            continue;
        };
        if link.definition.is_none() {
            if let Some(dest) = link.destination(body) {
                changes.push((dest, path.clone()));
            } else {
                let mark = if link.image { "!" } else { "" };
                let alt = escape_label(link.label(body));
                changes.push((link.range, format!("{mark}[{alt}]({path})")));
            }
        }
        used.insert(id.to_owned());
    }
    changes.sort_by_key(|(span, _)| span.start);
    let mut content = String::with_capacity(body.len());
    let mut start = 0;
    for (range, replacement) in changes {
        if range.start < start {
            continue;
        }
        content.push_str(&body[start..range.start]);
        content.push_str(&replacement);
        start = range.end;
    }
    content.push_str(&body[start..]);
    (content, used)
}

pub(super) fn export(
    title: &str,
    body: &str,
    props_json: &str,
    assets: &BTreeMap<String, String>,
    targets: &BTreeMap<String, String>,
) -> Result<Vec<u8>, NotesError> {
    let (content, used) = rewrite_links(body, assets, targets);
    let mut header = crate::properties::storage::export_header(props_json)?;
    if !title.is_empty() {
        header.insert("title".into(), Value::String(title.into()));
    } else {
        header.remove("title");
    }
    let tags = index::explicit_tags(props_json);
    if !tags.is_empty() {
        header.insert("tags".into(), serde_json::json!(tags));
    }
    let unlinked = assets
        .iter()
        .filter(|(id, _)| !used.contains(*id))
        .map(|(_, path)| path.as_str())
        .collect::<Vec<_>>();
    if !unlinked.is_empty() {
        header.insert(EXTRA_FILES.into(), serde_json::json!(unlinked));
    }
    let mut out = Vec::new();
    if !header.is_empty() {
        let yaml = serde_yaml_ng::to_string(&header).map_err(|_| NotesError::VaultInvalid)?;
        if yaml.len() > MAX_HEADER {
            return Err(NotesError::VaultInvalid);
        }
        out.extend_from_slice(b"---\n");
        out.extend_from_slice(yaml.as_bytes());
        out.extend_from_slice(b"---\n");
    }
    out.extend_from_slice(content.as_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_and_reference_destinations_survive_export_import_and_template_copy() {
        let input = r#"[![mini](att:a)](att:b "Title ]( more") and [manual][file].

[file]: <att:b> "PDF"

`[sample](att:a)`"#;
        let paths = BTreeMap::from([
            ("a".into(), "mini.png".into()),
            ("b".into(), "book.pdf".into()),
        ]);
        let (exported, used) = rewrite_links(input, &paths, &BTreeMap::new());
        assert_eq!(used.len(), 2);
        assert!(
            exported.contains(r#"[![mini](mini.png)](book.pdf "Title ]( more")"#),
            "{exported}"
        );
        assert!(exported.contains(r#"[file]: book.pdf "PDF""#), "{exported}");
        assert!(exported.contains("`[sample](att:a)`"));
        let doc = Document::parse("index.md", &exported, |path| {
            Ok(match path {
                "mini.png" => Some((0, path.into())),
                "book.pdf" => Some((1, path.into())),
                _ => None,
            })
        })
        .unwrap();
        let body = doc
            .content(&HashMap::from([(0, "X".into()), (1, "Y".into())]))
            .unwrap();
        let (copy, _) = rewrite_links(
            input,
            &BTreeMap::from([("a".into(), "att:X".into()), ("b".into(), "att:Y".into())]),
            &BTreeMap::new(),
        );
        assert_eq!(body, copy);
        assert!(copy.contains("[![mini](att:X)](att:Y"));
        assert!(copy.contains("[file]: att:Y"));
        let (no_file, _) = rewrite_links(
            "[read][f]\n\n[f]: att:missing",
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert!(!no_file.contains("att:"));

        let (orphan, _) = rewrite_links("[![thumb](att:a)](att:missing)", &paths, &BTreeMap::new());
        assert!(!orphan.contains("att:"), "{orphan}");
        let rescued = Document::parse("index.md", &orphan, |path| {
            Ok((path == "mini.png").then(|| (0, path.into())))
        })
        .unwrap();
        assert_eq!(rescued.files.len(), 1);
        assert!(rescued
            .content(&HashMap::from([(0, "fresh".into())]))
            .unwrap()
            .contains("![thumb](att:fresh)"));
    }

    #[test]
    fn vault_roundtrip_preserves_aliases_fragments_tags_and_file_links_outside_code() {
        let source = "---\ntags: [Pies, 'Praca/Plan']\naliases: [Stary]\nstatus: open\n---\n\
            [[Projekty/Plan#Stan|zobacz]] oraz [plan](Plan.md#Stan) #dom\n\n\
            ![[Wykres ą.png|320]]\n\n[Stary plik](att:retired-file)\n\n[PDF](../Pliki/A%20B.pdf \"Treść\")\n\n\
            `![[Wykres ą.png]]` i https://example.com\n\n```md\n![[Wykres ą.png]]\n```\n";
        let doc = Document::parse("Projekty/Spis.md", source, |path| {
            Ok(match path {
                "Projekty/Plan.md" | "Plan.md" => Some((0, "Projekty/Plan.md".into())),
                "Wykres ą.png" => Some((1, "Pliki/Wykres ą.png".into())),
                "../Pliki/A B.pdf" => Some((2, "Pliki/A B.pdf".into())),
                _ => None,
            })
        })
        .unwrap();
        assert_eq!(doc.tags, ["pies", "praca/plan"]);
        assert!(doc.aliases.contains("stary") && doc.aliases.contains("projekty/spis"));
        let body = doc
            .content(&HashMap::from([(1, "abc".into()), (2, "def".into())]))
            .unwrap();
        assert!(
            body.contains("[[Projekty/Plan#Stan|zobacz]] oraz [[Projekty/Plan#Stan|plan]] #dom")
        );
        assert!(body.contains("![Wykres ą.png](att:abc){width=320}"));
        assert!(body.contains("[PDF](att:def \"Treść\")"));
        assert_eq!(body.matches("![[Wykres ą.png]]").count(), 2);
        let urls = BTreeMap::from([
            ("abc".into(), asset_url(1, "Pliki/Wykres ą.png")),
            ("def".into(), asset_url(1, "Pliki/A B.pdf")),
            (
                "ghi".into(),
                asset_url(1, "_attachments/note_example/instrukcja.md"),
            ),
        ]);
        // A filename or a quoted title can itself contain the old URL.
        let (renamed, _) =
            rewrite_links(r#"[att:def](att:def "att:def")"#, &urls, &BTreeMap::new());
        assert_eq!(renamed, r#"[att:def](../Pliki/A%20B.pdf "att:def")"#);
        let props = db::props_with_tags_of(&doc.props_json, &doc.tags);
        let exported =
            String::from_utf8(export(&doc.title, &body, &props, &urls, &BTreeMap::new()).unwrap())
                .unwrap();
        assert!(exported.contains("../Pliki/Wykres%20%C4%85.png"));
        assert!(exported.contains("status: open"));
        assert!(!exported.contains("att:"));
        assert!(exported.contains(r"\[Stary plik\]"));
        let roundtrip = Document::parse("Projekty/Spis.md", &exported, |path| {
            Ok(match path {
                "../Pliki/Wykres ą.png" => Some((1, "Pliki/Wykres ą.png".into())),
                "../Pliki/A B.pdf" => Some((2, "Pliki/A B.pdf".into())),
                "../_attachments/note_example/instrukcja.md" => {
                    Some((3, "_attachments/note_example/instrukcja.md".into()))
                }
                _ => None,
            })
        })
        .unwrap();
        assert_eq!(roundtrip.files.len(), 3);
        assert_eq!(roundtrip.tags, doc.tags);
        assert_eq!(roundtrip.aliases, doc.aliases);
        assert_eq!(
            roundtrip
                .content(&HashMap::from([(1, "abc".into()), (2, "def".into())]))
                .unwrap(),
            body.replace("[Stary plik](att:retired-file)", r"\[Stary plik\]")
        );
    }
}
