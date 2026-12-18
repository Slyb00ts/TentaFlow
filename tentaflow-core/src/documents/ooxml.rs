// =============================================================================
// File: documents/ooxml.rs - the Office Open XML package both Office writers use
// Purpose: a .docx/.pptx is a zip of XML parts tied together by
//          [Content_Types].xml and `_rels/*.rels`. The writers open the
//          client's template as a `Package`, replace or add parts and save it
//          back; this module owns the zip, the content types and the
//          relationships so neither writer edits them by hand. Reading is
//          bounded (part count, expanded size), because a template is an
//          uploaded file.
// =============================================================================

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use quick_xml::events::Event;
use quick_xml::Reader;

use super::spec::{plain, DocumentSpec};
use super::{RenderContext, RenderError};

const MAX_PARTS: usize = 4_000;
const MAX_EXPANDED_BYTES: u64 = 400 * 1024 * 1024;

pub const CONTENT_TYPES: &str = "[Content_Types].xml";
pub const REL_OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
pub const REL_IMAGE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
pub const REL_CORE_PROPERTIES: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
pub const REL_EXTENDED_PROPERTIES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties";
pub const REL_FONT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/font";
pub const REL_THEME: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme";
pub const CT_CORE: &str = "application/vnd.openxmlformats-package.core-properties+xml";
pub const CT_APP: &str = "application/vnd.openxmlformats-officedocument.extended-properties+xml";
pub const CT_RELS: &str = "application/vnd.openxmlformats-package.relationships+xml";
pub const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

/// EMUs per typographic point and per pixel at 96 dpi.
pub const EMU_PER_PT: i64 = 12_700;
pub const EMU_PER_PX: i64 = 9_525;

#[derive(Debug, Clone, PartialEq)]
pub struct Relationship {
    pub id: String,
    pub rel_type: String,
    pub target: String,
    pub external: bool,
}

/// Parts of an OOXML zip, by part name without a leading slash.
#[derive(Debug, Clone, Default)]
pub struct Package {
    parts: BTreeMap<String, Vec<u8>>,
}

impl Package {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(bytes: &[u8]) -> Result<Self, RenderError> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
            .map_err(|e| RenderError::Template(format!("not an Office file (zip: {e})")))?;
        if archive.len() > MAX_PARTS {
            return Err(RenderError::Template(format!(
                "the file has more than {MAX_PARTS} parts"
            )));
        }
        let mut parts = BTreeMap::new();
        let mut expanded = 0u64;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| RenderError::Template(format!("zip entry: {e}")))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().trim_start_matches('/').to_string();
            // Read with a bound: the declared size of a zip entry is not
            // trusted.
            let budget = MAX_EXPANDED_BYTES.saturating_sub(expanded);
            let mut data = Vec::new();
            (&mut entry)
                .take(budget + 1)
                .read_to_end(&mut data)
                .map_err(|e| RenderError::Template(format!("zip read {name}: {e}")))?;
            expanded += data.len() as u64;
            if expanded > MAX_EXPANDED_BYTES {
                return Err(RenderError::Template(
                    "the file expands to more than 400 MB".into(),
                ));
            }
            parts.insert(name, data);
        }
        if !parts.contains_key(CONTENT_TYPES) {
            return Err(RenderError::Template(
                "not an Office file ([Content_Types].xml missing)".into(),
            ));
        }
        Ok(Self { parts })
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.parts.get(name).map(Vec::as_slice)
    }

    pub fn get_str(&self, name: &str) -> Option<String> {
        self.get(name)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.parts.contains_key(name)
    }

    pub fn put(&mut self, name: &str, bytes: impl Into<Vec<u8>>) {
        self.parts
            .insert(name.trim_start_matches('/').to_string(), bytes.into());
    }

    pub fn remove(&mut self, name: &str) {
        self.parts.remove(name);
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.parts.keys().map(String::as_str)
    }

    /// The zip, [Content_Types].xml first (some readers expect it there),
    /// every part deflated, with a fixed timestamp so equal input gives
    /// equal bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, RenderError> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(zip::DateTime::default());
        let ordered = std::iter::once(CONTENT_TYPES).chain(
            self.parts
                .keys()
                .map(String::as_str)
                .filter(|n| *n != CONTENT_TYPES),
        );
        for name in ordered {
            let Some(data) = self.parts.get(name) else {
                continue;
            };
            writer
                .start_file(name, options)
                .map_err(|e| RenderError::Engine(format!("zip write {name}: {e}")))?;
            writer
                .write_all(data)
                .map_err(|e| RenderError::Engine(format!("zip write {name}: {e}")))?;
        }
        let cursor = writer
            .finish()
            .map_err(|e| RenderError::Engine(format!("zip finish: {e}")))?;
        Ok(cursor.into_inner())
    }

    // ---- [Content_Types].xml -------------------------------------------------

    fn content_types(&self) -> (Vec<(String, String)>, Vec<(String, String)>) {
        let mut defaults = Vec::new();
        let mut overrides = Vec::new();
        let Some(xml) = self.get_str(CONTENT_TYPES) else {
            return (defaults, overrides);
        };
        for (name, attrs) in elements(&xml) {
            match local(&name) {
                "Default" => defaults.push((
                    attr(&attrs, "Extension")
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    attr(&attrs, "ContentType").unwrap_or_default(),
                )),
                "Override" => overrides.push((
                    attr(&attrs, "PartName")
                        .unwrap_or_default()
                        .trim_start_matches('/')
                        .to_string(),
                    attr(&attrs, "ContentType").unwrap_or_default(),
                )),
                _ => {}
            }
        }
        (defaults, overrides)
    }

    fn write_content_types(
        &mut self,
        defaults: &[(String, String)],
        overrides: &[(String, String)],
    ) {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
        );
        for (ext, ct) in defaults {
            xml.push_str(&format!(
                "<Default Extension=\"{}\" ContentType=\"{}\"/>",
                esc(ext),
                esc(ct)
            ));
        }
        for (part, ct) in overrides {
            xml.push_str(&format!(
                "<Override PartName=\"/{}\" ContentType=\"{}\"/>",
                esc(part),
                esc(ct)
            ));
        }
        xml.push_str("</Types>");
        self.put(CONTENT_TYPES, xml);
    }

    /// The content type of a part: its override, else its extension's default.
    pub fn content_type_of(&self, part: &str) -> Option<String> {
        let (defaults, overrides) = self.content_types();
        if let Some((_, ct)) = overrides.iter().find(|(p, _)| p == part) {
            return Some(ct.clone());
        }
        let ext = part.rsplit('.').next()?.to_ascii_lowercase();
        defaults
            .into_iter()
            .find(|(e, _)| *e == ext)
            .map(|(_, ct)| ct)
    }

    /// Sets (or replaces) the override of one part.
    pub fn set_override(&mut self, part: &str, content_type: &str) {
        let (defaults, mut overrides) = self.content_types();
        let part = part.trim_start_matches('/');
        overrides.retain(|(p, _)| p != part);
        overrides.push((part.to_string(), content_type.to_string()));
        self.write_content_types(&defaults, &overrides);
    }

    pub fn remove_override(&mut self, part: &str) {
        let (defaults, mut overrides) = self.content_types();
        let part = part.trim_start_matches('/');
        overrides.retain(|(p, _)| p != part);
        self.write_content_types(&defaults, &overrides);
    }

    /// Adds a default content type for an extension when there is none.
    pub fn ensure_default(&mut self, extension: &str, content_type: &str) {
        let (mut defaults, overrides) = self.content_types();
        let ext = extension.to_ascii_lowercase();
        if defaults.iter().any(|(e, _)| *e == ext) {
            return;
        }
        defaults.push((ext, content_type.to_string()));
        self.write_content_types(&defaults, &overrides);
    }

    // ---- Relationships -------------------------------------------------------

    pub fn relationships(&self, source_part: &str) -> Vec<Relationship> {
        let Some(xml) = self.get_str(&rels_part_for(source_part)) else {
            return Vec::new();
        };
        elements(&xml)
            .into_iter()
            .filter(|(name, _)| local(name) == "Relationship")
            .map(|(_, attrs)| Relationship {
                id: attr(&attrs, "Id").unwrap_or_default(),
                rel_type: attr(&attrs, "Type").unwrap_or_default(),
                target: attr(&attrs, "Target").unwrap_or_default(),
                external: attr(&attrs, "TargetMode").as_deref() == Some("External"),
            })
            .collect()
    }

    pub fn write_relationships(&mut self, source_part: &str, rels: &[Relationship]) {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        );
        for r in rels {
            xml.push_str(&format!(
                "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"{}/>",
                esc(&r.id),
                esc(&r.rel_type),
                esc(&r.target),
                if r.external {
                    " TargetMode=\"External\""
                } else {
                    ""
                }
            ));
        }
        xml.push_str("</Relationships>");
        self.put(&rels_part_for(source_part), xml);
    }

    /// Adds a relationship from `source_part` and returns its new id.
    pub fn add_relationship(&mut self, source_part: &str, rel_type: &str, target: &str) -> String {
        let mut rels = self.relationships(source_part);
        let mut n = rels.len() + 1;
        let id = loop {
            let candidate = format!("rId{n}");
            if !rels.iter().any(|r| r.id == candidate) {
                break candidate;
            }
            n += 1;
        };
        rels.push(Relationship {
            id: id.clone(),
            rel_type: rel_type.to_string(),
            target: target.to_string(),
            external: false,
        });
        self.write_relationships(source_part, &rels);
        id
    }

    /// The part a relationship of `source_part` points at (absolute part name).
    pub fn target_part(&self, source_part: &str, rel: &Relationship) -> String {
        resolve_target(source_part, &rel.target)
    }

    /// The first internal relationship of a type, resolved to a part name.
    pub fn related_part(&self, source_part: &str, rel_type: &str) -> Option<String> {
        self.relationships(source_part)
            .into_iter()
            .find(|r| r.rel_type == rel_type && !r.external)
            .map(|r| resolve_target(source_part, &r.target))
    }

    /// The main document part (`word/document.xml`, `ppt/presentation.xml`).
    pub fn main_part(&self) -> Option<String> {
        self.related_part("", REL_OFFICE_DOCUMENT)
    }

    /// A part name not used yet: `prefix1.ext`, `prefix2.ext`, ...
    pub fn free_name(&self, prefix: &str, extension: &str) -> String {
        (1..)
            .map(|n| format!("{prefix}{n}.{extension}"))
            .find(|name| !self.parts.contains_key(name))
            .expect("an unbounded counter always yields a free name")
    }

    /// Adds an image part under `folder` (e.g. `word/media`) and a relationship
    /// to it from `source_part`; returns the relationship id.
    pub fn add_image(&mut self, source_part: &str, folder: &str, png: &[u8]) -> String {
        self.ensure_default("png", "image/png");
        let name = self.free_name(&format!("{folder}/image"), "png");
        self.put(&name, png.to_vec());
        let target = relative_target(source_part, &name);
        self.add_relationship(source_part, REL_IMAGE, &target)
    }
}

/// Writes `docProps/core.xml` fresh: the template's own title, author and
/// dates describe the template, not the generated file.
pub fn write_core_props(pkg: &mut Package, spec: &DocumentSpec, ctx: &RenderContext) {
    let part = match pkg.related_part("", REL_CORE_PROPERTIES) {
        Some(p) => p,
        None => {
            pkg.add_relationship("", REL_CORE_PROPERTIES, "docProps/core.xml");
            "docProps/core.xml".to_string()
        }
    };
    let creator = spec
        .author
        .clone()
        .filter(|a| !a.trim().is_empty())
        .unwrap_or_else(|| ctx.brand.company_name.clone());
    let stamp = format!(
        "{}T00:00:00Z",
        spec.date.unwrap_or(ctx.today).format("%Y-%m-%d")
    );
    let subject = spec
        .subtitle
        .as_ref()
        .map(|s| format!("<dc:subject>{}</dc:subject>", esc(&plain(s))))
        .unwrap_or_default();
    let xml = format!(
        "{XML_DECL}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:dcmitype=\"http://purl.org/dc/dcmitype/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\
         <dc:title>{title}</dc:title>{subject}<dc:creator>{creator}</dc:creator>\
         <cp:lastModifiedBy>{creator}</cp:lastModifiedBy>\
         <dcterms:created xsi:type=\"dcterms:W3CDTF\">{stamp}</dcterms:created>\
         <dcterms:modified xsi:type=\"dcterms:W3CDTF\">{stamp}</dcterms:modified>\
         </cp:coreProperties>",
        title = esc(&plain(&spec.title)),
        creator = esc(&creator),
    );
    pkg.put(&part, xml);
    pkg.set_override(&part, CT_CORE);
}

/// `word/document.xml` -> `word/_rels/document.xml.rels`; the package root
/// (`""`) -> `_rels/.rels`.
pub fn rels_part_for(part: &str) -> String {
    let part = part.trim_start_matches('/');
    if part.is_empty() {
        return "_rels/.rels".into();
    }
    match part.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// Resolves a relationship target against the folder of its source part.
pub fn resolve_target(source_part: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_string();
    }
    let base = source_part
        .trim_start_matches('/')
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    let mut segments: Vec<&str> = if base.is_empty() {
        Vec::new()
    } else {
        base.split('/').collect()
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    segments.join("/")
}

/// The relative target from `source_part`'s folder to `part`.
pub fn relative_target(source_part: &str, part: &str) -> String {
    let base: Vec<&str> = source_part
        .trim_start_matches('/')
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').collect())
        .unwrap_or_default();
    let target: Vec<&str> = part.trim_start_matches('/').split('/').collect();
    let common = base
        .iter()
        .zip(target.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<&str> = std::iter::repeat_n("..", base.len() - common).collect();
    out.extend(&target[common..]);
    out.join("/")
}

/// XML-escapes text and attribute values; drops characters XML 1.0 cannot
/// hold (a model's stray control character must not corrupt the part).
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Every start/empty element of an XML text with its attributes - enough for
/// the flat parts (content types, relationships, style lists) the writers
/// read. Malformed XML yields what was read before the error.
pub fn elements(xml: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let attrs = e
                    .attributes()
                    .filter_map(Result::ok)
                    .map(|a| {
                        (
                            String::from_utf8_lossy(a.key.as_ref()).into_owned(),
                            a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .map(|v| v.into_owned())
                                .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).into_owned()),
                        )
                    })
                    .collect();
                out.push((name, attrs));
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// `w:style` -> `style`.
pub fn local(name: &str) -> &str {
    name.rsplit_once(':').map(|(_, l)| l).unwrap_or(name)
}

/// An attribute by name, matching with or without a namespace prefix.
pub fn attr(attrs: &[(String, String)], key: &str) -> Option<String> {
    attrs
        .iter()
        .find(|(k, _)| k == key || local(k) == key)
        .map(|(_, v)| v.clone())
}

/// Width and height of a PNG from its IHDR chunk.
pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationship_targets_resolve_and_relativize() {
        assert_eq!(
            resolve_target("ppt/slides/slide1.xml", "../slideLayouts/slideLayout2.xml"),
            "ppt/slideLayouts/slideLayout2.xml"
        );
        assert_eq!(resolve_target("", "word/document.xml"), "word/document.xml");
        assert_eq!(
            relative_target("ppt/slides/slide1.xml", "ppt/media/image1.png"),
            "../media/image1.png"
        );
        assert_eq!(
            relative_target("word/document.xml", "word/media/image1.png"),
            "media/image1.png"
        );
        assert_eq!(
            rels_part_for("word/document.xml"),
            "word/_rels/document.xml.rels"
        );
    }
}
