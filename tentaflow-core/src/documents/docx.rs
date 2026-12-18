// =============================================================================
// File: documents/docx.rs - Word documents written into the client's template
// Purpose: a spec becomes WordprocessingML. With a template (.dotx/.docx) the
//          client's file is kept whole - styles, theme, headers, cover page -
//          and only the body content (or the `{tresc}` paragraph) is replaced,
//          with the cover placeholders filled in body, headers and footers.
//          Without one a complete package is built in code that looks like
//          the PDF writer's output in the brand colors. Every block maps to
//          the template's own styles when they exist and to direct brand
//          formatting when they do not, so a missing style never becomes a
//          reference Word would have to repair.
// =============================================================================

use std::ops::Range;

use quick_xml::events::Event;
use quick_xml::Reader;

use super::brand::{ooxml_hex, BrandKit, PageSize};
use super::fonts;
use super::ooxml::{
    attr, elements, esc, local, relative_target, write_core_props, Package, Relationship, CT_APP,
    CT_CORE, CT_RELS, EMU_PER_PT, NS_A, NS_R, REL_CORE_PROPERTIES, REL_EXTENDED_PROPERTIES,
    REL_FONT, REL_OFFICE_DOCUMENT, REL_THEME, XML_DECL,
};
use super::pdf::{column_weights, totals};
use super::spec::{inline_runs, plain, Block, Cell, Chart, DocumentSpec, Kpi, Table};
use super::{charts, RenderContext, RenderError, TemplateCheck};

const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const NS_WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const NS_PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";

const CT_DOCUMENT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const CT_TEMPLATE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml";
const CT_DOCUMENT_MACRO: &str = "application/vnd.ms-word.document.macroEnabled.main+xml";
const CT_TEMPLATE_MACRO: &str = "application/vnd.ms-word.template.macroEnabledTemplate.main+xml";
const CT_STYLES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
const CT_SETTINGS: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
const CT_FONT_TABLE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml";
const CT_NUMBERING: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const CT_HEADER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml";
const CT_FOOTER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml";
const CT_ODTTF: &str = "application/vnd.openxmlformats-officedocument.obfuscatedFont";

const REL_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const REL_SETTINGS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings";
const REL_FONT_TABLE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable";
const REL_NUMBERING: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
const REL_HEADER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header";
const REL_FOOTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer";
/// Parts only a macro-enabled file may carry; a .docx holding them does not
/// open.
const MACRO_RELS: [&str; 3] = [
    "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
    "http://schemas.microsoft.com/office/2006/relationships/keyMapCustomizations",
    "http://schemas.microsoft.com/office/2006/relationships/attachedToolbars",
];

/// Secondary text (subtitle, meta line, captions), as the PDF writer uses it.
const GRAY: &str = "5B6672";
/// Thin horizontal rules of a table drawn without a table style.
const RULE: &str = "D5DDE5";

const TITLE_TOKENS: [&str; 2] = ["{tytul}", "{title}"];
const CONTENT_SLOTS: [&str; 2] = ["{tresc}", "{content}"];
const PLACEHOLDERS: [&str; 10] = [
    "{tytul}",
    "{title}",
    "{podtytul}",
    "{subtitle}",
    "{data}",
    "{date}",
    "{autor}",
    "{author}",
    "{firma}",
    "{company}",
];

/// Order of the children of `w:settings` (CT_Settings); an element added out
/// of order makes Word report the file as corrupt.
const SETTINGS_ORDER: &[&str] = &[
    "writeProtection",
    "view",
    "zoom",
    "removePersonalInformation",
    "removeDateAndTime",
    "doNotDisplayPageBoundaries",
    "displayBackgroundShape",
    "printPostScriptOverText",
    "printFractionalCharacterWidth",
    "printFormsData",
    "embedTrueTypeFonts",
    "embedSystemFonts",
    "saveSubsetFonts",
    "saveFormsData",
    "mirrorMargins",
    "alignBordersAndEdges",
    "bordersDoNotSurroundHeader",
    "bordersDoNotSurroundFooter",
    "gutterAtTop",
    "hideSpellingErrors",
    "hideGrammaticalErrors",
    "activeWritingStyle",
    "proofState",
    "formsDesign",
    "attachedTemplate",
    "linkStyles",
    "stylePaneFormatFilter",
    "stylePaneSortMethod",
    "documentType",
    "mailMerge",
    "revisionView",
    "trackRevisions",
    "doNotTrackMoves",
    "doNotTrackFormatting",
    "documentProtection",
    "autoFormatOverride",
    "styleLockTheme",
    "styleLockQFSet",
    "defaultTabStop",
    "autoHyphenation",
    "consecutiveHyphenLimit",
    "hyphenationZone",
    "doNotHyphenateCaps",
    "showEnvelope",
    "summaryLength",
    "clickAndTypeStyle",
    "defaultTableStyle",
    "evenAndOddHeaders",
    "bookFoldRevPrinting",
    "bookFoldPrinting",
    "bookFoldPrintingSheets",
    "drawingGridHorizontalSpacing",
    "drawingGridVerticalSpacing",
    "displayHorizontalDrawingGridEvery",
    "displayVerticalDrawingGridEvery",
    "doNotUseMarginsForDrawingGridOrigin",
    "drawingGridHorizontalOrigin",
    "drawingGridVerticalOrigin",
    "doNotShadeFormData",
    "noPunctuationKerning",
    "characterSpacingControl",
    "printTwoOnOne",
    "strictFirstAndLastChars",
    "noLineBreaksAfter",
    "noLineBreaksBefore",
    "savePreviewPicture",
    "doNotValidateAgainstSchema",
    "saveInvalidXml",
    "ignoreMixedContent",
    "alwaysShowPlaceholderText",
    "doNotDemarcateInvalidXml",
    "saveXmlDataOnly",
    "useXSLTWhenSaving",
    "saveThroughXslt",
    "showXMLTags",
    "alwaysMergeEmptyNamespace",
    "updateFields",
    "hdrShapeDefaults",
    "footnotePr",
    "endnotePr",
    "compat",
    "docVars",
    "rsids",
    "mathPr",
    "attachedSchema",
    "themeFontLang",
    "clrSchemeMapping",
    "doNotIncludeSubdocsInStats",
    "doNotAutoCompressPictures",
    "forceUpgrade",
    "captions",
    "readModeInkLockDown",
    "smartTagType",
    "schemaLibrary",
    "shapeDefaults",
    "doNotEmbedSmartTags",
    "decimalSymbol",
    "listSeparator",
];

pub fn write(
    spec: &DocumentSpec,
    ctx: &RenderContext,
    template: Option<&[u8]>,
) -> Result<Vec<u8>, RenderError> {
    let from_template = template.is_some();
    let mut pkg = match template {
        Some(bytes) => Package::open(bytes)?,
        None => default_package(spec, ctx),
    };
    let main = word_main(&pkg)?;
    if from_template {
        as_document(&mut pkg, &main);
    }
    let styles = Styles::read(&pkg, &main);
    let tokens = tokens(spec, ctx);
    let side_parts = header_footer_parts(&pkg, &main);

    let original = pkg
        .get_str(&main)
        .ok_or_else(|| RenderError::Template("the main document part is missing".into()))?;
    let layout = Layout::find(&original)?;
    // The title block repeats what a cover placeholder already shows, so it
    // is left out when a kept part of the template names the title.
    let title_in_template = from_template
        && (has_title_token(&original, Some(layout.replaced()))
            || side_parts
                .iter()
                .any(|p| pkg.get_str(p).is_some_and(|x| has_title_token(&x, None))));

    let mut doc_pr = 0;
    for part in &side_parts {
        if let Some(xml) = pkg.get_str(part) {
            doc_pr = doc_pr.max(max_doc_pr(&xml));
            pkg.put(part, fill_placeholders(&xml, &tokens));
        }
    }
    let doc = fill_placeholders(&original, &tokens);
    let layout = Layout::find(&doc)?;
    let width = layout.text_width(&doc, ctx.brand);
    doc_pr = doc_pr.max(max_doc_pr(&doc));

    let numbering_xml = pkg
        .related_part(&main, REL_NUMBERING)
        .and_then(|p| pkg.get_str(&p));
    let mut numbering = Numbering::read(numbering_xml);
    let mut body = Body {
        ctx,
        styles: &styles,
        numbering: &mut numbering,
        pkg: &mut pkg,
        main: &main,
        direct: !from_template,
        width,
        doc_pr,
        tables: 0,
        figures: 0,
        headings: spec
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Heading { level, text } if *level <= 3 => Some((*level, plain(text))),
                _ => None,
            })
            .collect(),
        has_toc: false,
        out: String::new(),
    };
    if !title_in_template {
        body.title_block(spec);
    }
    body.confidential(spec);
    for block in &spec.blocks {
        body.block(block)?;
    }
    let has_toc = body.has_toc;
    let mut generated = body.out;
    if generated.is_empty() {
        generated.push_str("<w:p/>");
    }
    if let Some(sect) = &layout.slot_section {
        // The `{tresc}` paragraph ended a section; its break must survive.
        generated.push_str(&format!("<w:p><w:pPr>{sect}</w:pPr></w:p>"));
    }
    let doc = splice(&doc, vec![(layout.replaced(), generated)]);
    let doc = ensure_ns(&ensure_ns(&doc, "r", NS_R), "wp", NS_WP);
    pkg.put(&main, doc);

    numbering.finish(&mut pkg, &main);
    let embedded = embed_fonts(&mut pkg, &main, ctx, !from_template);
    update_settings(&mut pkg, &main, from_template, has_toc, embedded);
    write_core_props(&mut pkg, spec, ctx);
    pkg.to_bytes()
}

pub fn inspect(template: &[u8]) -> Result<Vec<TemplateCheck>, RenderError> {
    let pkg = Package::open(template)?;
    let main = word_main(&pkg)?;
    let doc = pkg.get_str(&main).unwrap_or_default();
    let styles = Styles::read(&pkg, &main);
    let check = |key: &str, ok: bool, detail: String| TemplateCheck {
        key: key.into(),
        ok,
        detail,
    };
    let mut checks = Vec::new();

    let kind = match pkg.content_type_of(&main).as_deref() {
        Some(CT_TEMPLATE) => "Word template (.dotx)".to_string(),
        Some(CT_DOCUMENT_MACRO) | Some(CT_TEMPLATE_MACRO) => {
            "macro-enabled Word file: macros are dropped from documents".to_string()
        }
        _ => "Word document (.docx)".to_string(),
    };
    checks.push(check("package", true, kind));

    checks.push(match &styles.title {
        Some(id) => check("title_style", true, id.clone()),
        None => check(
            "title_style",
            false,
            "no Title style: heading font 24 pt bold in the brand primary color".into(),
        ),
    });

    let found: Vec<&str> = styles
        .headings
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let missing: Vec<String> = styles
        .headings
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_none())
        .map(|(i, _)| format!("Heading{}", i + 1))
        .collect();
    checks.push(if missing.is_empty() {
        check("heading_styles", true, found.join(", "))
    } else {
        let have = if found.is_empty() {
            String::new()
        } else {
            format!("found {}; ", found.join(", "))
        };
        check(
            "heading_styles",
            false,
            format!(
                "{have}missing {}: brand heading font and primary color",
                missing.join(", ")
            ),
        )
    });

    let list_detail = |def: &Option<StyleDef>, what: &str| match def {
        Some(d) if d.num_id.is_some() => format!("{} ({what})", d.id),
        Some(d) => format!("{} without numbering: own {what} numbering", d.id),
        None => format!("own {what} numbering"),
    };
    let mut body = vec![styles
        .normal
        .clone()
        .unwrap_or_else(|| "no Normal style: Word defaults for body text".into())];
    if let Some(id) = &styles.list_paragraph {
        body.push(id.clone());
    }
    body.push(list_detail(&styles.list_bullet, "bullets"));
    body.push(list_detail(&styles.list_number, "numbers"));
    checks.push(check(
        "body_styles",
        styles.normal.is_some(),
        body.join(", "),
    ));

    checks.push(match &styles.table {
        TableStyle::Custom(id) => check("table_style", true, id.clone()),
        TableStyle::Grid(id) => check(
            "table_style",
            true,
            format!("{id} (no custom table style, bold header row)"),
        ),
        TableStyle::Missing => check(
            "table_style",
            false,
            "no table style: brand header fill, zebra rows and thin rules".into(),
        ),
    });

    let rels = pkg.relationships(&main);
    let headers = rels.iter().filter(|r| r.rel_type == REL_HEADER).count();
    let footers = rels.iter().filter(|r| r.rel_type == REL_FOOTER).count();
    checks.push(check(
        "header_footer",
        headers + footers > 0,
        if headers + footers > 0 {
            format!("{headers} header(s), {footers} footer(s)")
        } else {
            "no header or footer: documents have none".into()
        },
    ));

    let mut texts = paragraph_texts(&doc);
    for part in header_footer_parts(&pkg, &main) {
        texts.extend(paragraph_texts(&pkg.get_str(&part).unwrap_or_default()));
    }
    let found: Vec<&str> = PLACEHOLDERS
        .iter()
        .copied()
        .filter(|t| texts.iter().any(|x| x.contains(t)))
        .collect();
    let slot = texts.iter().any(|t| CONTENT_SLOTS.contains(&t.trim()));
    let mut detail = if found.is_empty() {
        "no placeholders: a title block opens the content".to_string()
    } else {
        format!("found {}", found.join(", "))
    };
    detail.push_str(if slot {
        "; {tresc} present: content goes there"
    } else {
        "; no {tresc}: content replaces the body, final section kept"
    });
    checks.push(check(
        "cover_placeholders",
        !found.is_empty() || slot,
        detail,
    ));

    checks.push(match pkg.related_part(&main, REL_THEME) {
        Some(part) => {
            let name = pkg
                .get_str(&part)
                .and_then(|x| elements(&x).into_iter().next())
                .and_then(|(_, a)| attr(&a, "name"))
                .unwrap_or_else(|| part.clone());
            check("theme", true, name)
        }
        None => check(
            "theme",
            false,
            "no theme: Word default theme fonts and colors".into(),
        ),
    });

    let has_toc = elements(&doc).iter().any(|(n, a)| {
        local(n) == "fldSimple" && attr(a, "instr").is_some_and(|i| i.contains("TOC"))
    }) || doc.contains(" TOC ");
    checks.push(check(
        "toc",
        true,
        if has_toc {
            "template has a table of contents field".into()
        } else {
            "no table of contents; a toc block inserts one".into()
        },
    ));

    checks.push(match &styles.caption {
        Some(id) => check("caption_style", true, id.clone()),
        None => check(
            "caption_style",
            false,
            "no Caption style: 8.5 pt gray text".into(),
        ),
    });
    checks.push(match &styles.quote {
        Some(id) => check("quote_style", true, id.clone()),
        None => check(
            "quote_style",
            false,
            "no Quote style: indented italic with an accent left border".into(),
        ),
    });
    Ok(checks)
}

// ---- Package level -----------------------------------------------------------

/// The main part of a Word file, refusing anything else (a .pptx, a zip).
fn word_main(pkg: &Package) -> Result<String, RenderError> {
    let main = pkg
        .main_part()
        .ok_or_else(|| RenderError::Template("not a Word file: no main document part".into()))?;
    let ct = pkg.content_type_of(&main).unwrap_or_default();
    if ![
        CT_DOCUMENT,
        CT_TEMPLATE,
        CT_DOCUMENT_MACRO,
        CT_TEMPLATE_MACRO,
    ]
    .contains(&ct.as_str())
    {
        return Err(RenderError::Template(format!(
            "not a Word file (main part is {})",
            if ct.is_empty() {
                "untyped"
            } else {
                ct.as_str()
            }
        )));
    }
    if !pkg.contains(&main) {
        return Err(RenderError::Template(format!("{main} is missing")));
    }
    Ok(main)
}

/// A template (or macro-enabled file) becomes a plain document: Word refuses
/// a .docx whose main part says template, and macros never travel with a
/// generated document.
fn as_document(pkg: &mut Package, main: &str) {
    let ct = pkg.content_type_of(main).unwrap_or_default();
    if ct != CT_DOCUMENT {
        pkg.set_override(main, CT_DOCUMENT);
    }
    let rels = pkg.relationships(main);
    let (dropped, kept): (Vec<Relationship>, Vec<Relationship>) = rels
        .into_iter()
        .partition(|r| MACRO_RELS.contains(&r.rel_type.as_str()) && !r.external);
    if dropped.is_empty() {
        return;
    }
    for rel in &dropped {
        let part = pkg.target_part(main, rel);
        for inner in pkg.relationships(&part) {
            if !inner.external {
                let target = pkg.target_part(&part, &inner);
                pkg.remove(&target);
                pkg.remove_override(&target);
            }
        }
        pkg.remove(&super::ooxml::rels_part_for(&part));
        pkg.remove(&part);
        pkg.remove_override(&part);
    }
    pkg.write_relationships(main, &kept);
}

fn header_footer_parts(pkg: &Package, main: &str) -> Vec<String> {
    pkg.relationships(main)
        .into_iter()
        .filter(|r| (r.rel_type == REL_HEADER || r.rel_type == REL_FOOTER) && !r.external)
        .map(|r| pkg.target_part(main, &r))
        .filter(|p| pkg.contains(p))
        .collect()
}

/// Adds a part with its relationship from `source` and its content type.
fn add_part(pkg: &mut Package, source: &str, rel_type: &str, name: &str, ct: &str, xml: String) {
    pkg.put(name, xml);
    pkg.set_override(name, ct);
    pkg.add_relationship(source, rel_type, &relative_target(source, name));
}

/// The part a relationship of `main` names, created empty when the template
/// has none.
fn ensure_part(
    pkg: &mut Package,
    main: &str,
    rel_type: &str,
    prefix: &str,
    ct: &str,
    root: &str,
) -> String {
    if let Some(part) = pkg.related_part(main, rel_type) {
        if !pkg.contains(&part) {
            pkg.put(&part, root.to_string());
        }
        if pkg.content_type_of(&part).is_none() {
            pkg.set_override(&part, ct);
        }
        return part;
    }
    let name = if pkg.contains(&format!("{prefix}.xml")) {
        pkg.free_name(prefix, "xml")
    } else {
        format!("{prefix}.xml")
    };
    add_part(pkg, main, rel_type, &name, ct, root.to_string());
    name
}

fn tokens(spec: &DocumentSpec, ctx: &RenderContext) -> Vec<(&'static str, String)> {
    let title = plain(&spec.title);
    let subtitle = spec.subtitle.as_deref().map(plain).unwrap_or_default();
    let date = ctx.document_date(spec);
    let author = spec.author.clone().unwrap_or_default();
    let company = ctx.brand.company_name.clone();
    PLACEHOLDERS
        .iter()
        .zip([
            &title, &title, &subtitle, &subtitle, &date, &date, &author, &author, &company,
            &company,
        ])
        .map(|(t, v)| (*t, v.clone()))
        .collect()
}

// ---- XML ranges --------------------------------------------------------------

/// One element of a part with its byte range: `start..end` is the whole
/// element, `inner` its content (empty for `<x/>`).
#[derive(Debug, Clone)]
struct Node {
    name: String,
    depth: usize,
    start: usize,
    inner: Range<usize>,
    end: usize,
    empty: bool,
}

impl Node {
    fn tag(&self) -> Range<usize> {
        if self.empty {
            self.start..self.end
        } else {
            self.start..self.inner.start
        }
    }
}

/// Every element of an XML text, in document order. `None` for malformed
/// XML: a part that cannot be read is left as it is, never half-edited.
fn scan(xml: &str) -> Option<Vec<Node>> {
    let mut reader = Reader::from_str(xml);
    let mut open: Vec<(String, usize, usize)> = Vec::new();
    let mut nodes = Vec::new();
    loop {
        let before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(e)) => open.push((
                String::from_utf8_lossy(e.name().as_ref()).into_owned(),
                before,
                reader.buffer_position() as usize,
            )),
            Ok(Event::Empty(e)) => {
                let end = reader.buffer_position() as usize;
                nodes.push(Node {
                    name: String::from_utf8_lossy(e.name().as_ref()).into_owned(),
                    depth: open.len(),
                    start: before,
                    inner: end..end,
                    end,
                    empty: true,
                });
            }
            Ok(Event::End(_)) => {
                let (name, start, inner_start) = open.pop()?;
                nodes.push(Node {
                    name,
                    depth: open.len(),
                    start,
                    inner: inner_start..before,
                    end: reader.buffer_position() as usize,
                    empty: false,
                });
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
    }
    if !open.is_empty() {
        return None;
    }
    nodes.sort_by_key(|n| n.start);
    Some(nodes)
}

/// The elements inside `parent` (nodes are sorted by start).
fn descendants<'n>(nodes: &'n [Node], parent: &Node) -> &'n [Node] {
    let from = nodes.partition_point(|n| n.start <= parent.start);
    let to = nodes.partition_point(|n| n.start < parent.end).max(from);
    &nodes[from..to]
}

fn children<'n>(nodes: &'n [Node], parent: &'n Node) -> impl Iterator<Item = &'n Node> {
    descendants(nodes, parent)
        .iter()
        .filter(move |n| n.depth == parent.depth + 1)
}

fn node_attr(xml: &str, node: &Node, key: &str) -> Option<String> {
    elements(&xml[node.tag()])
        .into_iter()
        .next()
        .and_then(|(_, a)| attr(&a, key))
}

fn unescape(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.to_string())
}

/// Text of the `w:t` elements inside a node.
fn text_of(xml: &str, nodes: &[Node], node: &Node) -> String {
    descendants(nodes, node)
        .iter()
        .filter(|n| n.name == "w:t")
        .map(|n| unescape(&xml[n.inner.clone()]))
        .collect()
}

fn paragraph_texts(xml: &str) -> Vec<String> {
    let Some(nodes) = scan(xml) else {
        return Vec::new();
    };
    nodes
        .iter()
        .filter(|n| n.name == "w:p")
        .map(|p| text_of(xml, &nodes, p))
        .collect()
}

/// Applies non-overlapping replacements of byte ranges.
fn splice(xml: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(xml.len() + edits.iter().map(|e| e.1.len()).sum::<usize>());
    let mut pos = 0;
    for (range, text) in edits {
        if range.start < pos {
            continue;
        }
        out.push_str(&xml[pos..range.start]);
        out.push_str(&text);
        pos = range.end;
    }
    out.push_str(&xml[pos..]);
    out
}

/// The root element's start tag: (start, end of the tag, self-closing).
fn root_tag(xml: &str) -> Option<(usize, usize, bool)> {
    let mut reader = Reader::from_str(xml);
    loop {
        let before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(_)) => return Some((before, reader.buffer_position() as usize, false)),
            Ok(Event::Empty(_)) => return Some((before, reader.buffer_position() as usize, true)),
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// Declares a namespace prefix on the root element when it is missing; the
/// generated content uses `r:` and `wp:` and a hand-made template may lack
/// them.
fn ensure_ns(xml: &str, prefix: &str, uri: &str) -> String {
    let Some((start, end, empty)) = root_tag(xml) else {
        return xml.to_string();
    };
    if xml[start..end].contains(&format!("xmlns:{prefix}=")) {
        return xml.to_string();
    }
    let at = if empty { end - 2 } else { end - 1 };
    format!("{} xmlns:{prefix}=\"{uri}\"{}", &xml[..at], &xml[at..])
}

/// `<root a="b"/>` -> `<root a="b"></root>`, so children can be inserted.
fn open_root(xml: &str) -> String {
    let Some((start, end, true)) = root_tag(xml) else {
        return xml.to_string();
    };
    let tag = xml[start..end]
        .trim_end_matches('>')
        .trim_end_matches('/')
        .trim_end();
    let name = tag[1..]
        .split(|c: char| c.is_whitespace())
        .next()
        .unwrap_or_default();
    format!("{}{tag}></{name}>{}", &xml[..start], &xml[end..])
}

fn max_doc_pr(xml: &str) -> u32 {
    elements(xml)
        .iter()
        .filter(|(n, _)| local(n) == "docPr")
        .filter_map(|(_, a)| attr(a, "id")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

// ---- Placeholders ------------------------------------------------------------

fn replace_tokens(text: &str, tokens: &[(&str, String)]) -> String {
    tokens
        .iter()
        .fold(text.to_string(), |acc, (t, v)| acc.replace(t, v))
}

fn has_title_token(xml: &str, skip: Option<Range<usize>>) -> bool {
    let Some(nodes) = scan(xml) else {
        return false;
    };
    nodes
        .iter()
        .filter(|n| n.name == "w:p")
        .filter(|n| !skip.as_ref().is_some_and(|s| s.contains(&n.start)))
        .any(|p| {
            let text = text_of(xml, &nodes, p);
            TITLE_TOKENS.iter().any(|t| text.contains(t))
        })
}

/// A run holding nothing but formatting and text - the only kind whose
/// pieces may be merged without losing a field, a drawing or a break.
fn is_text_run(nodes: &[Node], run: &Node) -> bool {
    !run.empty
        && children(nodes, run)
            .all(|c| matches!(c.name.as_str(), "w:rPr" | "w:t" | "w:lastRenderedPageBreak"))
}

/// Fills cover placeholders. Word splits text into runs at every edit,
/// spell-check mark or rsid, so a token may straddle runs: those runs are
/// merged into the first one, which keeps its formatting.
fn fill_placeholders(xml: &str, tokens: &[(&str, String)]) -> String {
    let Some(nodes) = scan(xml) else {
        return xml.to_string();
    };
    let mut edits = Vec::new();
    for t in nodes.iter().filter(|n| n.name == "w:t" && !n.empty) {
        let raw = &xml[t.inner.clone()];
        if !raw.contains('{') {
            continue;
        }
        let text = unescape(raw);
        let filled = replace_tokens(&text, tokens);
        if filled != text {
            edits.push((
                t.start..t.end,
                format!("<w:t xml:space=\"preserve\">{}</w:t>", esc(&filled)),
            ));
        }
    }
    let xml = splice(xml, edits);

    let Some(nodes) = scan(&xml) else {
        return xml;
    };
    let mut edits = Vec::new();
    for p in nodes.iter().filter(|n| n.name == "w:p") {
        let inside = descendants(&nodes, p);
        if inside.iter().any(|n| n.name == "w:p") {
            continue;
        }
        let runs: Vec<&Node> = children(&nodes, p)
            .filter(|n| n.name == "w:r" && is_text_run(&nodes, n))
            .collect();
        if runs.len() < 2 {
            continue;
        }
        let texts: Vec<String> = runs.iter().map(|r| text_of(&xml, &nodes, r)).collect();
        let full: String = texts.concat();
        if !full.contains('{') {
            continue;
        }
        let mut starts = Vec::with_capacity(texts.len());
        let mut offset = 0;
        for t in &texts {
            starts.push(offset);
            offset += t.len();
        }
        let run_at = |pos: usize| {
            (0..texts.len())
                .rev()
                .find(|&i| starts[i] <= pos && pos < starts[i] + texts[i].len())
                .unwrap_or(0)
        };
        let mut groups: Vec<(usize, usize)> = Vec::new();
        for (token, _) in tokens {
            for (pos, _) in full.match_indices(token) {
                let (a, b) = (run_at(pos), run_at(pos + token.len() - 1));
                if a != b {
                    groups.push((a, b));
                }
            }
        }
        groups.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (a, b) in groups {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        for (a, b) in merged {
            let first = runs[a];
            let rpr = children(&nodes, first)
                .find(|n| n.name == "w:rPr")
                .map(|n| &xml[n.start..n.end])
                .unwrap_or("");
            let text = replace_tokens(&texts[a..=b].concat(), tokens);
            edits.push((
                first.start..first.end,
                format!(
                    "<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                    esc(&text)
                ),
            ));
            for r in &runs[a + 1..=b] {
                edits.push((r.start..r.end, String::new()));
            }
        }
    }
    splice(&xml, edits)
}

// ---- Body layout -------------------------------------------------------------

/// Where generated content goes: the `{tresc}` paragraph, or the whole body
/// before its final section properties.
struct Layout {
    body: Range<usize>,
    sect: Option<Range<usize>>,
    slot: Option<Range<usize>>,
    slot_section: Option<String>,
}

impl Layout {
    fn find(xml: &str) -> Result<Self, RenderError> {
        let nodes = scan(xml).ok_or_else(|| {
            RenderError::Template("the main document part is not well-formed XML".into())
        })?;
        let body = nodes
            .iter()
            .find(|n| n.name == "w:body" && !n.empty)
            .ok_or_else(|| RenderError::Template("the document has no body".into()))?;
        let top: Vec<&Node> = children(&nodes, body).collect();
        let sect = top
            .last()
            .filter(|n| n.name == "w:sectPr")
            .map(|n| n.start..n.end);
        let slot = top
            .iter()
            .filter(|n| n.name == "w:p")
            .find(|p| CONTENT_SLOTS.contains(&text_of(xml, &nodes, p).trim()));
        let slot_section = slot.and_then(|p| {
            descendants(&nodes, p)
                .iter()
                .find(|n| n.name == "w:sectPr")
                .map(|n| xml[n.start..n.end].to_string())
        });
        Ok(Self {
            body: body.inner.clone(),
            sect,
            slot: slot.map(|p| p.start..p.end),
            slot_section,
        })
    }

    fn replaced(&self) -> Range<usize> {
        match &self.slot {
            Some(r) => r.clone(),
            None => self.body.start..self.sect.as_ref().map_or(self.body.end, |s| s.start),
        }
    }

    /// Text width in twips from the final section, else from the brand kit.
    fn text_width(&self, xml: &str, brand: &BrandKit) -> i64 {
        let fallback = PageSetup::of(brand).text_width();
        let Some(sect) = &self.sect else {
            return fallback;
        };
        let els = elements(&xml[sect.clone()]);
        let num = |el: &str, key: &str| {
            els.iter()
                .find(|(n, _)| local(n) == el)
                .and_then(|(_, a)| attr(a, key))
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v as i64)
        };
        match (
            num("pgSz", "w"),
            num("pgMar", "left"),
            num("pgMar", "right"),
        ) {
            (Some(w), Some(l), Some(r)) => {
                (w - l - r - num("pgMar", "gutter").unwrap_or(0)).max(2000)
            }
            _ => fallback,
        }
    }
}

// ---- Styles ------------------------------------------------------------------

#[derive(Debug, Clone)]
struct StyleDef {
    id: String,
    name: String,
    kind: String,
    custom: bool,
    num_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
enum TableStyle {
    Custom(String),
    Grid(String),
    Missing,
}

/// The template's styles each block maps to, by style id.
#[derive(Debug, Clone)]
struct Styles {
    normal: Option<String>,
    title: Option<String>,
    subtitle: Option<String>,
    headings: [Option<String>; 3],
    caption: Option<String>,
    quote: Option<String>,
    list_paragraph: Option<String>,
    list_bullet: Option<StyleDef>,
    list_number: Option<StyleDef>,
    toc_heading: Option<String>,
    toc: [Option<String>; 3],
    table: TableStyle,
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Styles {
    fn read(pkg: &Package, main: &str) -> Self {
        let xml = pkg
            .related_part(main, REL_STYLES)
            .and_then(|p| pkg.get_str(&p))
            .unwrap_or_default();
        let defs = parse_styles(&xml);
        // By style id and by w:name, English built-in names and the names a
        // Polish Word gives the same styles.
        let find = |kind: &str, names: &[&str]| -> Option<StyleDef> {
            names.iter().find_map(|want| {
                defs.iter()
                    .find(|d| d.kind == kind && (same(&d.id, want) || same(&d.name, want)))
                    .cloned()
            })
        };
        let para = |names: &[&str]| find("paragraph", names).map(|d| d.id);
        let heading = |n: u8| {
            para(&[
                &format!("Heading{n}"),
                &format!("heading {n}"),
                &format!("Nagłówek {n}"),
            ])
        };
        let toc = |n: u8| {
            para(&[
                &format!("TOC{n}"),
                &format!("toc {n}"),
                &format!("Spis treści {n}"),
            ])
        };
        let is_normal_table =
            |d: &StyleDef| same(&d.id, "TableNormal") || same(&d.name, "Normal Table");
        let is_grid = |d: &StyleDef| {
            same(&d.id, "TableGrid")
                || same(&d.name, "Table Grid")
                || same(&d.name, "Tabela - Siatka")
        };
        let tables: Vec<&StyleDef> = defs
            .iter()
            .filter(|d| d.kind == "table" && !is_normal_table(d))
            .collect();
        let table = tables
            .iter()
            .find(|d| d.custom && !is_grid(d))
            .or_else(|| tables.iter().find(|d| !is_grid(d)))
            .map(|d| TableStyle::Custom(d.id.clone()))
            .or_else(|| {
                tables
                    .iter()
                    .find(|d| is_grid(d))
                    .map(|d| TableStyle::Grid(d.id.clone()))
            })
            .unwrap_or(TableStyle::Missing);
        Self {
            normal: para(&["Normal"]),
            title: para(&["Title", "Tytuł"]),
            subtitle: para(&["Subtitle", "Podtytuł"]),
            headings: [heading(1), heading(2), heading(3)],
            caption: para(&["Caption", "Legenda"]),
            quote: para(&["Quote", "Cytat"]),
            list_paragraph: para(&["ListParagraph", "List Paragraph", "Akapit z listą"]),
            list_bullet: find(
                "paragraph",
                &["ListBullet", "List Bullet", "Lista punktowana"],
            ),
            list_number: find(
                "paragraph",
                &["ListNumber", "List Number", "Lista numerowana"],
            ),
            toc_heading: para(&["TOCHeading", "TOC Heading", "Nagłówek spisu treści"]),
            toc: [toc(1), toc(2), toc(3)],
            table,
        }
    }
}

fn parse_styles(xml: &str) -> Vec<StyleDef> {
    let Some(nodes) = scan(xml) else {
        return Vec::new();
    };
    nodes
        .iter()
        .filter(|n| n.name == "w:style")
        .filter_map(|n| {
            let els = elements(&xml[n.start..n.end]);
            let (_, attrs) = els.first()?;
            let mut def = StyleDef {
                id: attr(attrs, "styleId")?,
                name: String::new(),
                kind: attr(attrs, "type").unwrap_or_else(|| "paragraph".into()),
                custom: matches!(
                    attr(attrs, "customStyle").as_deref(),
                    Some("1" | "true" | "on")
                ),
                num_id: None,
            };
            for (name, a) in &els[1..] {
                match local(name) {
                    "name" => def.name = attr(a, "val").unwrap_or_default(),
                    "numId" => {
                        def.num_id = attr(a, "val")
                            .and_then(|v| v.parse::<u32>().ok())
                            .filter(|n| *n != 0)
                    }
                    _ => {}
                }
            }
            Some(def)
        })
        .collect()
}

// ---- Numbering ---------------------------------------------------------------

/// List definitions added to the document's numbering part, with ids that do
/// not collide with the template's.
struct Numbering {
    existing: Option<String>,
    num_to_abstract: Vec<(u32, u32)>,
    next_abstract: u32,
    next_num: u32,
    abstracts: String,
    nums: String,
    bullet: Option<u32>,
    decimal: Option<u32>,
}

impl Numbering {
    fn read(xml: Option<String>) -> Self {
        let mut n = Self {
            existing: None,
            num_to_abstract: Vec::new(),
            next_abstract: 0,
            next_num: 1,
            abstracts: String::new(),
            nums: String::new(),
            bullet: None,
            decimal: None,
        };
        if let Some(xml) = &xml {
            let mut current = None;
            for (name, a) in elements(xml) {
                let val = |key: &str| attr(&a, key).and_then(|v| v.parse::<u32>().ok());
                match local(&name) {
                    "abstractNum" => {
                        if let Some(id) = val("abstractNumId") {
                            n.next_abstract = n.next_abstract.max(id + 1);
                        }
                    }
                    "num" => {
                        current = val("numId");
                        if let Some(id) = current {
                            n.next_num = n.next_num.max(id + 1);
                        }
                    }
                    "abstractNumId" => {
                        if let (Some(num), Some(abs)) = (current, val("val")) {
                            n.num_to_abstract.push((num, abs));
                        }
                    }
                    _ => {}
                }
            }
        }
        n.existing = xml;
        n
    }

    fn add_abstract(&mut self, level: String) -> u32 {
        let id = self.next_abstract;
        self.next_abstract += 1;
        self.abstracts.push_str(&format!(
            "<w:abstractNum w:abstractNumId=\"{id}\"><w:multiLevelType w:val=\"singleLevel\"/>{level}</w:abstractNum>"
        ));
        id
    }

    /// A new list instance; `restart` makes it count from 1 again instead of
    /// continuing an earlier list of the same definition.
    fn add_num(&mut self, abstract_id: u32, restart: bool) -> u32 {
        let id = self.next_num;
        self.next_num += 1;
        let reset = if restart {
            "<w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"1\"/></w:lvlOverride>"
        } else {
            ""
        };
        self.nums.push_str(&format!(
            "<w:num w:numId=\"{id}\"><w:abstractNumId w:val=\"{abstract_id}\"/>{reset}</w:num>"
        ));
        self.num_to_abstract.push((id, abstract_id));
        id
    }

    fn bullet(&mut self, brand: &BrandKit) -> u32 {
        if let Some(id) = self.bullet {
            return id;
        }
        let level = format!(
            "<w:lvl w:ilvl=\"0\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"\u{2022}\"/>\
             <w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"720\" w:hanging=\"360\"/></w:pPr>\
             <w:rPr><w:color w:val=\"{}\"/></w:rPr></w:lvl>",
            ooxml_hex(&brand.colors.accent)
        );
        let abs = self.add_abstract(level);
        let id = self.add_num(abs, false);
        self.bullet = Some(id);
        id
    }

    fn ordered(&mut self) -> u32 {
        let abs = match self.decimal {
            Some(a) => a,
            None => {
                let a = self.add_abstract(
                    "<w:lvl w:ilvl=\"0\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%1.\"/>\
                     <w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"720\" w:hanging=\"360\"/></w:pPr></w:lvl>"
                        .into(),
                );
                self.decimal = Some(a);
                a
            }
        };
        self.add_num(abs, true)
    }

    /// A restarted instance of the list a template style numbers with.
    fn restart(&mut self, num_id: u32) -> Option<u32> {
        let abs = self.num_to_abstract.iter().find(|(n, _)| *n == num_id)?.1;
        Some(self.add_num(abs, true))
    }

    fn finish(self, pkg: &mut Package, main: &str) {
        if self.abstracts.is_empty() && self.nums.is_empty() {
            return;
        }
        let root = format!("{}<w:numbering xmlns:w=\"{NS_W}\"></w:numbering>", XML_DECL);
        let part = ensure_part(
            pkg,
            main,
            REL_NUMBERING,
            "word/numbering",
            CT_NUMBERING,
            &root,
        );
        let xml = open_root(&self.existing.unwrap_or(root));
        let Some(nodes) = scan(&xml) else {
            return;
        };
        let Some(top) = nodes.iter().find(|n| n.depth == 0) else {
            return;
        };
        let kids: Vec<&Node> = children(&nodes, top).collect();
        let cleanup = kids
            .iter()
            .find(|n| local(&n.name) == "numIdMacAtCleanup")
            .map(|n| n.start);
        // abstractNum elements precede every num (CT_Numbering).
        let first_num = kids
            .iter()
            .find(|n| local(&n.name) == "num")
            .map(|n| n.start);
        let num_at = cleanup.unwrap_or(top.inner.end);
        let abstract_at = first_num.unwrap_or(num_at);
        let edits = if abstract_at == num_at {
            vec![(num_at..num_at, format!("{}{}", self.abstracts, self.nums))]
        } else {
            vec![
                (abstract_at..abstract_at, self.abstracts),
                (num_at..num_at, self.nums),
            ]
        };
        pkg.put(&part, splice(&xml, edits));
    }
}

// ---- Settings ----------------------------------------------------------------

/// Puts a `w:settings` child in its schema position, replacing an existing
/// one of the same name.
fn settings_put(xml: &str, element: &str, fragment: &str) -> String {
    let xml = open_root(xml);
    let Some(nodes) = scan(&xml) else {
        return xml;
    };
    let Some(top) = nodes.iter().find(|n| n.depth == 0) else {
        return xml;
    };
    let kids: Vec<&Node> = children(&nodes, top).collect();
    if let Some(existing) = kids.iter().find(|n| local(&n.name) == element) {
        return splice(
            &xml,
            vec![(existing.start..existing.end, fragment.to_string())],
        );
    }
    let rank = |name: &str| {
        SETTINGS_ORDER
            .iter()
            .position(|e| *e == local(name))
            .unwrap_or(SETTINGS_ORDER.len())
    };
    let mine = rank(element);
    let at = kids
        .iter()
        .find(|n| rank(&n.name) > mine)
        .map_or(top.inner.end, |n| n.start);
    splice(&xml, vec![(at..at, fragment.to_string())])
}

fn update_settings(
    pkg: &mut Package,
    main: &str,
    from_template: bool,
    has_toc: bool,
    embedded: bool,
) {
    if !(from_template || has_toc || embedded) {
        return;
    }
    let root = format!(
        "{}<w:settings xmlns:w=\"{NS_W}\" xmlns:r=\"{NS_R}\"></w:settings>",
        XML_DECL
    );
    let part = ensure_part(pkg, main, REL_SETTINGS, "word/settings", CT_SETTINGS, &root);
    let mut xml = pkg.get_str(&part).unwrap_or(root);
    if from_template {
        // The template link points at a file on the author's disk; Word would
        // look for it on every open.
        if let Some(nodes) = scan(&xml) {
            if let Some(n) = nodes
                .iter()
                .find(|n| n.depth == 1 && local(&n.name) == "attachedTemplate")
            {
                if let Some(rid) = node_attr(&xml, n, "id") {
                    let rels: Vec<Relationship> = pkg
                        .relationships(&part)
                        .into_iter()
                        .filter(|r| r.id != rid)
                        .collect();
                    pkg.write_relationships(&part, &rels);
                }
                xml = splice(&xml, vec![(n.start..n.end, String::new())]);
            }
        }
    }
    if has_toc {
        xml = settings_put(&xml, "updateFields", "<w:updateFields w:val=\"true\"/>");
    }
    if embedded {
        xml = settings_put(&xml, "embedTrueTypeFonts", "<w:embedTrueTypeFonts/>");
    }
    pkg.put(&part, xml);
}

// ---- Fonts -------------------------------------------------------------------

/// A deterministic font key, so equal input gives an equal file.
fn font_guid(bytes: &[u8]) -> String {
    let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, bytes);
    format!("{{{}}}", id.hyphenated().to_string().to_uppercase())
}

/// ECMA-376 font obfuscation: the first 32 bytes are XORed with the 16
/// bytes of the key GUID, read from its last hex pair to its first.
fn obfuscate(bytes: &[u8], guid: &str) -> Vec<u8> {
    let hex: Vec<u8> = guid
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .as_bytes()
        .chunks(2)
        .filter_map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok())
        .collect();
    let mut out = bytes.to_vec();
    if hex.len() != 16 || out.len() < 32 {
        return out;
    }
    for i in 0..16 {
        let k = hex[15 - i];
        out[i] ^= k;
        out[i + 16] ^= k;
    }
    out
}

/// Embeds the brand fonts into the font table (see `fonts::families_to_embed`).
fn embed_fonts(pkg: &mut Package, main: &str, ctx: &RenderContext, default_mode: bool) -> bool {
    let families = fonts::families_to_embed(ctx, default_mode);
    if families.is_empty() {
        return false;
    }
    let root = format!(
        "{}<w:fonts xmlns:w=\"{NS_W}\" xmlns:r=\"{NS_R}\"></w:fonts>",
        XML_DECL
    );
    let table = ensure_part(
        pkg,
        main,
        REL_FONT_TABLE,
        "word/fontTable",
        CT_FONT_TABLE,
        &root,
    );
    let mut xml = ensure_ns(&pkg.get_str(&table).unwrap_or(root), "r", NS_R);
    pkg.ensure_default("odttf", CT_ODTTF);
    for family in families {
        let mut embeds = String::new();
        for (tag, bold, italic) in [
            ("embedRegular", false, false),
            ("embedBold", true, false),
            ("embedItalic", false, true),
            ("embedBoldItalic", true, true),
        ] {
            let Some(bytes) = family.face(bold, italic) else {
                continue;
            };
            let guid = font_guid(bytes);
            let name = pkg.free_name("word/fonts/font", "odttf");
            pkg.put(&name, obfuscate(bytes, &guid));
            let rid = pkg.add_relationship(&table, REL_FONT, &relative_target(&table, &name));
            embeds.push_str(&format!("<w:{tag} r:id=\"{rid}\" w:fontKey=\"{guid}\"/>"));
        }
        xml = set_font_embeds(&xml, &family.family, &embeds);
    }
    pkg.put(&table, xml);
    true
}

/// Replaces the embed references of one `w:font` (they close CT_Font), or
/// adds the font when the table does not list it.
fn set_font_embeds(xml: &str, family: &str, embeds: &str) -> String {
    let xml = open_root(xml);
    let Some(nodes) = scan(&xml) else {
        return xml;
    };
    let Some(top) = nodes.iter().find(|n| n.depth == 0) else {
        return xml;
    };
    let font = nodes.iter().find(|n| {
        n.name == "w:font" && node_attr(&xml, n, "name").is_some_and(|v| same(&v, family))
    });
    match font {
        Some(n) if n.empty => {
            let tag = xml[n.start..n.end]
                .trim_end_matches('>')
                .trim_end_matches('/')
                .trim_end();
            splice(
                &xml,
                vec![(n.start..n.end, format!("{tag}>{embeds}</w:font>"))],
            )
        }
        Some(n) => {
            let mut edits: Vec<(Range<usize>, String)> = children(&nodes, n)
                .filter(|c| local(&c.name).starts_with("embed"))
                .map(|c| (c.start..c.end, String::new()))
                .collect();
            edits.push((n.inner.end..n.inner.end, embeds.to_string()));
            splice(&xml, edits)
        }
        None => splice(
            &xml,
            vec![(
                top.inner.end..top.inner.end,
                format!(
                    "<w:font w:name=\"{}\"><w:family w:val=\"swiss\"/><w:pitch w:val=\"variable\"/>{embeds}</w:font>",
                    esc(family)
                ),
            )],
        ),
    }
}

// ---- Formatting --------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct RunFmt {
    font: Option<String>,
    bold: bool,
    italic: bool,
    color: Option<String>,
    /// Half-points.
    size: Option<u32>,
}

impl RunFmt {
    /// `w:rPr` in CT_RPr order.
    fn xml(&self) -> String {
        let mut s = String::new();
        if let Some(f) = &self.font {
            let f = esc(f);
            s.push_str(&format!(
                "<w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:eastAsia=\"{f}\" w:cs=\"{f}\"/>"
            ));
        }
        if self.bold {
            s.push_str("<w:b/><w:bCs/>");
        }
        if self.italic {
            s.push_str("<w:i/><w:iCs/>");
        }
        if let Some(c) = &self.color {
            s.push_str(&format!("<w:color w:val=\"{c}\"/>"));
        }
        if let Some(sz) = self.size {
            s.push_str(&format!("<w:sz w:val=\"{sz}\"/><w:szCs w:val=\"{sz}\"/>"));
        }
        if s.is_empty() {
            s
        } else {
            format!("<w:rPr>{s}</w:rPr>")
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ParFmt {
    style: Option<String>,
    keep_next: bool,
    keep_lines: bool,
    num: Option<u32>,
    /// (eighths of a point, color, space in points)
    border_left: Option<(u32, String, u32)>,
    border_bottom: Option<(u32, String, u32)>,
    tab_right: Option<i64>,
    before: Option<i64>,
    after: Option<i64>,
    /// (value, rule): `auto` in 240ths of a line, `exact` in twips.
    line: Option<(i64, &'static str)>,
    ind_left: Option<i64>,
    ind_right: Option<i64>,
    jc: Option<&'static str>,
    outline: Option<u8>,
    mark: Option<RunFmt>,
}

fn border(side: &str, (sz, color, space): &(u32, String, u32)) -> String {
    format!("<w:{side} w:val=\"single\" w:sz=\"{sz}\" w:space=\"{space}\" w:color=\"{color}\"/>")
}

impl ParFmt {
    /// `w:pPr` in CT_PPr order.
    fn xml(&self) -> String {
        let mut s = String::new();
        if let Some(id) = &self.style {
            s.push_str(&format!("<w:pStyle w:val=\"{}\"/>", esc(id)));
        }
        if self.keep_next {
            s.push_str("<w:keepNext/>");
        }
        if self.keep_lines {
            s.push_str("<w:keepLines/>");
        }
        if let Some(n) = self.num {
            s.push_str(&format!(
                "<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"{n}\"/></w:numPr>"
            ));
        }
        if self.border_left.is_some() || self.border_bottom.is_some() {
            s.push_str("<w:pBdr>");
            if let Some(b) = &self.border_left {
                s.push_str(&border("left", b));
            }
            if let Some(b) = &self.border_bottom {
                s.push_str(&border("bottom", b));
            }
            s.push_str("</w:pBdr>");
        }
        if let Some(pos) = self.tab_right {
            s.push_str(&format!(
                "<w:tabs><w:tab w:val=\"right\" w:pos=\"{pos}\"/></w:tabs>"
            ));
        }
        if self.before.is_some() || self.after.is_some() || self.line.is_some() {
            s.push_str("<w:spacing");
            if let Some(v) = self.before {
                s.push_str(&format!(" w:before=\"{v}\""));
            }
            if let Some(v) = self.after {
                s.push_str(&format!(" w:after=\"{v}\""));
            }
            if let Some((v, rule)) = self.line {
                s.push_str(&format!(" w:line=\"{v}\" w:lineRule=\"{rule}\""));
            }
            s.push_str("/>");
        }
        if self.ind_left.is_some() || self.ind_right.is_some() {
            s.push_str("<w:ind");
            if let Some(v) = self.ind_left {
                s.push_str(&format!(" w:left=\"{v}\""));
            }
            if let Some(v) = self.ind_right {
                s.push_str(&format!(" w:right=\"{v}\""));
            }
            s.push_str("/>");
        }
        if let Some(jc) = self.jc {
            s.push_str(&format!("<w:jc w:val=\"{jc}\"/>"));
        }
        if let Some(level) = self.outline {
            s.push_str(&format!("<w:outlineLvl w:val=\"{level}\"/>"));
        }
        if let Some(mark) = &self.mark {
            s.push_str(&mark.xml());
        }
        if s.is_empty() {
            s
        } else {
            format!("<w:pPr>{s}</w:pPr>")
        }
    }
}

/// One run; line breaks and tabs of the text become Word's own elements.
fn run(text: &str, fmt: &RunFmt) -> String {
    let mut inner = String::new();
    for (i, line) in text.replace('\r', "").split('\n').enumerate() {
        if i > 0 {
            inner.push_str("<w:br/>");
        }
        for (j, part) in line.split('\t').enumerate() {
            if j > 0 {
                inner.push_str("<w:tab/>");
            }
            if !part.is_empty() {
                inner.push_str(&format!("<w:t xml:space=\"preserve\">{}</w:t>", esc(part)));
            }
        }
    }
    if inner.is_empty() {
        return inner;
    }
    format!("<w:r>{}{inner}</w:r>", fmt.xml())
}

/// Inline-marked text (`**bold**`, `*italic*`) as runs over a base format.
fn inline(text: &str, base: &RunFmt) -> String {
    inline_runs(text)
        .iter()
        .map(|r| {
            run(
                &r.text,
                &RunFmt {
                    bold: base.bold || r.bold,
                    italic: base.italic || r.italic,
                    ..base.clone()
                },
            )
        })
        .collect()
}

fn field(instr: &str, shown: &str, fmt: &RunFmt) -> String {
    format!(
        "<w:fldSimple w:instr=\"{}\">{}</w:fldSimple>",
        esc(instr),
        run(shown, fmt)
    )
}

/// An inline picture (DrawingML) of `cx` x `cy` EMU.
fn picture(rid: &str, cx: i64, cy: i64, id: u32, descr: &str) -> String {
    format!(
        "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
         <wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/>\
         <wp:docPr id=\"{id}\" name=\"Picture {id}\" descr=\"{descr}\"/>\
         <wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"{NS_A}\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>\
         <a:graphic xmlns:a=\"{NS_A}\"><a:graphicData uri=\"{NS_PIC}\"><pic:pic xmlns:pic=\"{NS_PIC}\">\
         <pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"image{id}.png\"/><pic:cNvPicPr/></pic:nvPicPr>\
         <pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
         <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
         <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>\
         </wp:inline></w:drawing></w:r>",
        descr = esc(descr)
    )
}

fn pt_emu(pt: f64) -> i64 {
    (pt * EMU_PER_PT as f64).round() as i64
}

/// Table cell properties in CT_TcPr order.
#[derive(Default)]
struct CellFmt<'s> {
    width: i64,
    fill: Option<&'s str>,
    top: Option<(u32, &'s str)>,
    left: Option<(u32, &'s str)>,
    flush: bool,
}

fn tc(f: &CellFmt, content: &str) -> String {
    let mut p = format!("<w:tcW w:w=\"{}\" w:type=\"dxa\"/>", f.width);
    if f.top.is_some() || f.left.is_some() {
        p.push_str("<w:tcBorders>");
        if let Some((sz, c)) = f.top {
            p.push_str(&format!(
                "<w:top w:val=\"single\" w:sz=\"{sz}\" w:space=\"0\" w:color=\"{c}\"/>"
            ));
        }
        if let Some((sz, c)) = f.left {
            p.push_str(&format!(
                "<w:left w:val=\"single\" w:sz=\"{sz}\" w:space=\"0\" w:color=\"{c}\"/>"
            ));
        }
        p.push_str("</w:tcBorders>");
    }
    if let Some(fill) = f.fill {
        p.push_str(&format!(
            "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{fill}\"/>"
        ));
    }
    if f.flush {
        p.push_str("<w:tcMar><w:left w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"0\" w:type=\"dxa\"/></w:tcMar>");
    }
    format!("<w:tc><w:tcPr>{p}</w:tcPr>{content}</w:tc>")
}

// ---- Body --------------------------------------------------------------------

struct Body<'a> {
    ctx: &'a RenderContext<'a>,
    styles: &'a Styles,
    numbering: &'a mut Numbering,
    pkg: &'a mut Package,
    main: &'a str,
    /// The default package: the brand look is also written as direct
    /// formatting where viewers ignore table styles.
    direct: bool,
    /// Text width in twips.
    width: i64,
    doc_pr: u32,
    tables: u32,
    figures: u32,
    headings: Vec<(u8, String)>,
    has_toc: bool,
    out: String,
}

impl Body<'_> {
    fn par(&mut self, fmt: &ParFmt, content: &str) {
        self.out
            .push_str(&format!("<w:p>{}{content}</w:p>", fmt.xml()));
    }

    /// The template's style when it has one, else direct brand formatting.
    fn styled(
        style: &Option<String>,
        fallback: impl FnOnce() -> (ParFmt, RunFmt),
    ) -> (ParFmt, RunFmt) {
        match style {
            Some(id) => (
                ParFmt {
                    style: Some(id.clone()),
                    ..Default::default()
                },
                RunFmt::default(),
            ),
            None => fallback(),
        }
    }

    /// A small fixed gap, after tables and KPI rows so two never merge and
    /// the body never ends in a table.
    fn spacer(&mut self) {
        self.par(
            &ParFmt {
                before: Some(0),
                after: Some(0),
                line: Some((160, "exact")),
                mark: Some(RunFmt {
                    size: Some(8),
                    ..Default::default()
                }),
                ..Default::default()
            },
            "",
        );
    }

    fn title_block(&mut self, spec: &DocumentSpec) {
        let b = self.ctx.brand;
        let primary = ooxml_hex(&b.colors.primary);
        let (p, r) = Self::styled(&self.styles.title, || {
            (
                ParFmt {
                    keep_next: true,
                    after: Some(40),
                    line: Some((240, "auto")),
                    jc: Some("left"),
                    ..Default::default()
                },
                RunFmt {
                    font: Some(b.heading_font.clone()),
                    bold: true,
                    color: Some(primary.clone()),
                    size: Some(48),
                    ..Default::default()
                },
            )
        });
        self.par(&p, &inline(&spec.title, &r));
        if let Some(sub) = &spec.subtitle {
            let (p, r) = Self::styled(&self.styles.subtitle, || {
                (
                    ParFmt {
                        keep_next: true,
                        before: Some(0),
                        after: Some(40),
                        jc: Some("left"),
                        ..Default::default()
                    },
                    RunFmt {
                        color: Some(GRAY.into()),
                        size: Some(26),
                        ..Default::default()
                    },
                )
            });
            self.par(&p, &inline(sub, &r));
        }
        let mut meta = vec![self.ctx.document_date(spec)];
        if let Some(author) = spec.author.as_ref().filter(|a| !a.trim().is_empty()) {
            meta.push(author.clone());
        }
        self.par(
            &ParFmt {
                keep_next: true,
                before: Some(40),
                after: Some(60),
                jc: Some("left"),
                ..Default::default()
            },
            &run(
                &meta.join(" \u{b7} "),
                &RunFmt {
                    color: Some(GRAY.into()),
                    size: Some(18),
                    ..Default::default()
                },
            ),
        );
        // The 42 pt accent bar under the title: the bottom border of an
        // empty paragraph narrowed by its right indent.
        self.par(
            &ParFmt {
                border_bottom: Some((24, ooxml_hex(&b.colors.accent), 1)),
                before: Some(0),
                after: Some(320),
                line: Some((60, "exact")),
                ind_right: Some((self.width - 840).max(0)),
                mark: Some(RunFmt {
                    size: Some(4),
                    ..Default::default()
                }),
                ..Default::default()
            },
            "",
        );
    }

    fn confidential(&mut self, spec: &DocumentSpec) {
        let b = self.ctx.brand;
        if !spec.confidential || b.confidential_text.trim().is_empty() {
            return;
        }
        self.par(
            &ParFmt {
                after: Some(240),
                jc: Some("left"),
                ..Default::default()
            },
            &run(
                &b.confidential_text,
                &RunFmt {
                    bold: true,
                    color: Some(ooxml_hex(&b.colors.negative)),
                    size: Some(16),
                    ..Default::default()
                },
            ),
        );
    }

    fn block(&mut self, block: &Block) -> Result<(), RenderError> {
        match block {
            Block::Heading { level, text } => self.heading(*level, text),
            Block::Paragraph { text } => {
                let runs = inline(text, &RunFmt::default());
                self.par(&ParFmt::default(), &runs);
            }
            Block::List { items, ordered } => self.list(items, *ordered),
            Block::Table(table) => self.table(table),
            Block::Chart(chart) => self.chart(chart)?,
            Block::Kpis(kpis) => self.kpis(kpis),
            Block::Quote { text, source } => self.quote(text, source.as_deref()),
            Block::PageBreak => self
                .out
                .push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>"),
            Block::Toc => self.toc(),
        }
        Ok(())
    }

    fn heading(&mut self, level: u8, text: &str) {
        let b = self.ctx.brand;
        let i = (level.clamp(1, 3) - 1) as usize;
        let (p, r) = Self::styled(&self.styles.headings[i], || {
            (
                ParFmt {
                    keep_next: true,
                    keep_lines: true,
                    before: Some([360, 300, 240][i]),
                    after: Some([140, 120, 100][i]),
                    jc: Some("left"),
                    outline: Some(i as u8),
                    ..Default::default()
                },
                RunFmt {
                    font: Some(b.heading_font.clone()),
                    bold: true,
                    color: Some(ooxml_hex(&b.colors.primary)),
                    size: Some([30, 25, 22][i]),
                    ..Default::default()
                },
            )
        });
        self.par(&p, &inline(text, &r));
    }

    fn list(&mut self, items: &[String], ordered: bool) {
        let template = if ordered {
            self.styles.list_number.clone()
        } else {
            self.styles.list_bullet.clone()
        };
        let (style, num) = match template {
            // The template's list style numbers by itself; an ordered list
            // only needs a restarted instance so it counts from 1.
            Some(def) if def.num_id.is_some() => {
                let num = if ordered {
                    def.num_id.and_then(|n| self.numbering.restart(n))
                } else {
                    None
                };
                (Some(def.id), num)
            }
            other => {
                let num = if ordered {
                    self.numbering.ordered()
                } else {
                    self.numbering.bullet(self.ctx.brand)
                };
                let style = other
                    .map(|d| d.id)
                    .or_else(|| self.styles.list_paragraph.clone());
                (style, Some(num))
            }
        };
        let after = if style.is_none() { Some(60) } else { None };
        for item in items {
            let fmt = ParFmt {
                style: style.clone(),
                num,
                after,
                ..Default::default()
            };
            self.par(&fmt, &inline(item, &RunFmt::default()));
        }
    }

    fn caption(&mut self, word: &str, n: u32, text: &str, above: bool) {
        let (mut p, r) = Self::styled(&self.styles.caption, || {
            (
                ParFmt {
                    before: Some(if above { 120 } else { 40 }),
                    after: Some(if above { 60 } else { 200 }),
                    jc: Some("left"),
                    ..Default::default()
                },
                RunFmt {
                    color: Some(GRAY.into()),
                    size: Some(17),
                    ..Default::default()
                },
            )
        });
        p.keep_next = above;
        let content = format!(
            "{}{}{}{}",
            run(&format!("{word} "), &r),
            field(&format!(" SEQ {word} \\* ARABIC "), &n.to_string(), &r),
            run(": ", &r),
            inline(text, &r)
        );
        self.par(&p, &content);
    }

    fn table(&mut self, t: &Table) {
        let b = self.ctx.brand;
        let (_, table_word) = b.caption_words();
        if let Some(caption) = &t.caption {
            self.tables += 1;
            let n = self.tables;
            self.caption(table_word, n, caption, true);
        }
        let style = match &self.styles.table {
            TableStyle::Custom(id) | TableStyle::Grid(id) => Some(id.clone()),
            TableStyle::Missing => None,
        };
        let direct = self.direct || style.is_none();
        let grid_only = matches!(self.styles.table, TableStyle::Grid(_));
        let primary = ooxml_hex(&b.colors.primary);
        let zebra = ooxml_hex(&b.colors.table_fill);
        let negative = ooxml_hex(&b.colors.negative);
        let weights = column_weights(t, b);
        let sum = weights.iter().sum::<f64>().max(1.0);
        let widths: Vec<i64> = weights
            .iter()
            .map(|w| (w / sum * self.width as f64).round() as i64)
            .collect();

        let mut x = String::from("<w:tbl><w:tblPr>");
        if let Some(id) = &style {
            x.push_str(&format!("<w:tblStyle w:val=\"{}\"/>", esc(id)));
        }
        x.push_str(&format!("<w:tblW w:w=\"{}\" w:type=\"dxa\"/>", self.width));
        if direct {
            let rule = format!("w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"{RULE}\"");
            x.push_str(&format!(
                "<w:tblBorders><w:top {rule}/><w:left w:val=\"nil\"/><w:bottom {rule}/><w:right w:val=\"nil\"/>\
                 <w:insideH {rule}/><w:insideV w:val=\"nil\"/></w:tblBorders>"
            ));
        }
        x.push_str("<w:tblLayout w:type=\"fixed\"/>");
        if direct {
            x.push_str(
                "<w:tblCellMar><w:top w:w=\"90\" w:type=\"dxa\"/><w:left w:w=\"120\" w:type=\"dxa\"/>\
                 <w:bottom w:w=\"90\" w:type=\"dxa\"/><w:right w:w=\"120\" w:type=\"dxa\"/></w:tblCellMar>",
            );
        }
        let look = 0x0020 | 0x0400 | if t.totals { 0x0040 } else { 0 };
        x.push_str(&format!(
            "<w:tblLook w:val=\"{look:04X}\" w:firstRow=\"1\" w:lastRow=\"{}\" w:firstColumn=\"0\" \
             w:lastColumn=\"0\" w:noHBand=\"0\" w:noVBand=\"1\"/></w:tblPr><w:tblGrid>",
            u8::from(t.totals)
        ));
        for w in &widths {
            x.push_str(&format!("<w:gridCol w:w=\"{w}\"/>"));
        }
        x.push_str("</w:tblGrid>");

        let size = direct.then_some(18);
        let cell_par = |numeric: bool, runs: &str| {
            let f = ParFmt {
                before: direct.then_some(0),
                after: direct.then_some(0),
                line: direct.then_some((240, "auto")),
                jc: Some(if numeric { "right" } else { "left" }),
                ..Default::default()
            };
            format!("<w:p>{}{runs}</w:p>", f.xml())
        };

        x.push_str("<w:tr><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>");
        for (c, col) in t.columns.iter().enumerate() {
            let fmt = RunFmt {
                bold: direct || grid_only,
                color: direct.then(|| "FFFFFF".to_string()),
                size,
                ..Default::default()
            };
            x.push_str(&tc(
                &CellFmt {
                    width: widths[c],
                    fill: direct.then_some(primary.as_str()),
                    ..Default::default()
                },
                &cell_par(col.format.is_numeric(), &run(&col.header, &fmt)),
            ));
        }
        x.push_str("</w:tr>");

        for (i, row) in t.rows.iter().enumerate() {
            x.push_str("<w:tr><w:trPr><w:cantSplit/></w:trPr>");
            for (c, col) in t.columns.iter().enumerate() {
                let cell = row.get(c).unwrap_or(&Cell::Empty);
                let is_negative =
                    col.format.is_numeric() && matches!(cell, Cell::Number(n) if *n < 0.0);
                let fmt = RunFmt {
                    color: is_negative.then(|| negative.clone()),
                    size,
                    ..Default::default()
                };
                x.push_str(&tc(
                    &CellFmt {
                        width: widths[c],
                        fill: (direct && i % 2 == 1).then_some(zebra.as_str()),
                        ..Default::default()
                    },
                    &cell_par(
                        col.format.is_numeric(),
                        &run(&b.cell_text(cell, col.format), &fmt),
                    ),
                ));
            }
            x.push_str("</w:tr>");
        }

        if t.totals {
            let sums = totals(t);
            x.push_str("<w:tr><w:trPr><w:cantSplit/></w:trPr>");
            for (c, col) in t.columns.iter().enumerate() {
                let (text, is_negative) = match (c, sums.get(c).copied().flatten()) {
                    (_, Some(s)) => (b.format_value(s, col.format), s < 0.0),
                    (0, None) => (b.total_word().to_string(), false),
                    _ => (String::new(), false),
                };
                let fmt = RunFmt {
                    bold: true,
                    color: is_negative.then(|| negative.clone()),
                    size,
                    ..Default::default()
                };
                x.push_str(&tc(
                    &CellFmt {
                        width: widths[c],
                        top: direct.then_some((6, primary.as_str())),
                        ..Default::default()
                    },
                    &cell_par(col.format.is_numeric(), &run(&text, &fmt)),
                ));
            }
            x.push_str("</w:tr>");
        }
        x.push_str("</w:tbl>");
        self.out.push_str(&x);
        self.spacer();
    }

    fn chart(&mut self, chart: &Chart) -> Result<(), RenderError> {
        let width_pt = self.width as f64 / 20.0;
        let height_pt = (width_pt * 0.5).clamp(140.0, 300.0);
        let png = charts::render_png(chart, self.ctx, width_pt, height_pt)?;
        let rid = self.pkg.add_image(self.main, "word/media", &png);
        self.doc_pr += 1;
        let descr = chart
            .title
            .as_deref()
            .or(chart.caption.as_deref())
            .map(plain)
            .unwrap_or_default();
        let pic = picture(
            &rid,
            pt_emu(width_pt),
            pt_emu(height_pt),
            self.doc_pr,
            &descr,
        );
        self.par(
            &ParFmt {
                keep_next: chart.caption.is_some(),
                before: Some(120),
                after: Some(if chart.caption.is_some() { 0 } else { 200 }),
                line: Some((240, "auto")),
                jc: Some("center"),
                ..Default::default()
            },
            &pic,
        );
        if let Some(caption) = &chart.caption {
            self.figures += 1;
            let n = self.figures;
            let (figure_word, _) = self.ctx.brand.caption_words();
            self.caption(figure_word, n, caption, false);
        }
        Ok(())
    }

    fn kpis(&mut self, kpis: &[Kpi]) {
        if kpis.is_empty() {
            return;
        }
        let b = self.ctx.brand;
        let primary = ooxml_hex(&b.colors.primary);
        let fill = ooxml_hex(&b.colors.table_fill);
        let per_row = kpis.len().min(4);
        let gap = 160;
        let card = (self.width - gap * (per_row as i64 - 1)) / per_row as i64;
        let tight = |after: i64| ParFmt {
            before: Some(0),
            after: Some(after),
            line: Some((240, "auto")),
            jc: Some("left"),
            ..Default::default()
        };
        for chunk in kpis.chunks(per_row) {
            let mut x = format!(
                "<w:tbl><w:tblPr><w:tblW w:w=\"{}\" w:type=\"dxa\"/><w:tblBorders><w:top w:val=\"nil\"/>\
                 <w:left w:val=\"nil\"/><w:bottom w:val=\"nil\"/><w:right w:val=\"nil\"/><w:insideH w:val=\"nil\"/>\
                 <w:insideV w:val=\"nil\"/></w:tblBorders><w:tblLayout w:type=\"fixed\"/><w:tblCellMar>\
                 <w:top w:w=\"140\" w:type=\"dxa\"/><w:left w:w=\"180\" w:type=\"dxa\"/><w:bottom w:w=\"140\" w:type=\"dxa\"/>\
                 <w:right w:w=\"180\" w:type=\"dxa\"/></w:tblCellMar><w:tblLook w:val=\"0600\" w:firstRow=\"0\" w:lastRow=\"0\" \
                 w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"1\" w:noVBand=\"1\"/></w:tblPr><w:tblGrid>",
                self.width
            );
            for slot in 0..per_row {
                if slot > 0 {
                    x.push_str(&format!("<w:gridCol w:w=\"{gap}\"/>"));
                }
                x.push_str(&format!("<w:gridCol w:w=\"{card}\"/>"));
            }
            x.push_str("</w:tblGrid><w:tr><w:trPr><w:cantSplit/></w:trPr>");
            let empty_par = format!("<w:p>{}</w:p>", tight(0).xml());
            for slot in 0..per_row {
                if slot > 0 {
                    x.push_str(&tc(
                        &CellFmt {
                            width: gap,
                            flush: true,
                            ..Default::default()
                        },
                        &empty_par,
                    ));
                }
                let Some(kpi) = chunk.get(slot) else {
                    x.push_str(&tc(
                        &CellFmt {
                            width: card,
                            ..Default::default()
                        },
                        &empty_par,
                    ));
                    continue;
                };
                let mut content = format!(
                    "<w:p>{}{}</w:p><w:p>{}{}</w:p>",
                    tight(20).xml(),
                    run(
                        &kpi.value,
                        &RunFmt {
                            font: Some(b.heading_font.clone()),
                            bold: true,
                            color: Some(primary.clone()),
                            size: Some(30),
                            ..Default::default()
                        }
                    ),
                    tight(0).xml(),
                    run(
                        &kpi.label,
                        &RunFmt {
                            size: Some(17),
                            ..Default::default()
                        }
                    ),
                );
                if let Some(note) = &kpi.note {
                    content.push_str(&format!(
                        "<w:p>{}{}</w:p>",
                        tight(0).xml(),
                        run(
                            note,
                            &RunFmt {
                                color: Some(GRAY.into()),
                                size: Some(15),
                                ..Default::default()
                            }
                        )
                    ));
                }
                x.push_str(&tc(
                    &CellFmt {
                        width: card,
                        fill: Some(fill.as_str()),
                        left: Some((24, primary.as_str())),
                        ..Default::default()
                    },
                    &content,
                ));
            }
            x.push_str("</w:tr></w:tbl>");
            self.out.push_str(&x);
            self.spacer();
        }
    }

    fn quote(&mut self, text: &str, source: Option<&str>) {
        let accent = ooxml_hex(&self.ctx.brand.colors.accent);
        let (p, r) = Self::styled(&self.styles.quote, || {
            (
                ParFmt {
                    border_left: Some((20, accent, 10)),
                    before: Some(120),
                    after: Some(200),
                    ind_left: Some(240),
                    jc: Some("left"),
                    ..Default::default()
                },
                RunFmt {
                    italic: true,
                    ..Default::default()
                },
            )
        });
        let mut content = inline(text, &r);
        if let Some(source) = source.filter(|s| !s.trim().is_empty()) {
            content.push_str("<w:r><w:br/></w:r>");
            content.push_str(&run(
                &format!("- {source}"),
                &RunFmt {
                    color: Some(GRAY.into()),
                    size: Some(17),
                    ..r.clone()
                },
            ));
        }
        self.par(&p, &content);
    }

    /// A TOC field Word fills on open (`updateFields`); until then it lists
    /// the spec's headings, so viewers that never update fields still show
    /// the contents.
    fn toc(&mut self) {
        self.has_toc = true;
        let b = self.ctx.brand;
        let (p, r) = Self::styled(&self.styles.toc_heading, || {
            (
                ParFmt {
                    keep_next: true,
                    before: Some(240),
                    after: Some(160),
                    jc: Some("left"),
                    ..Default::default()
                },
                RunFmt {
                    font: Some(b.heading_font.clone()),
                    bold: true,
                    color: Some(ooxml_hex(&b.colors.primary)),
                    size: Some(30),
                    ..Default::default()
                },
            )
        });
        self.par(&p, &run(b.toc_word(), &r));
        let begin = "<w:r><w:fldChar w:fldCharType=\"begin\" w:dirty=\"true\"/></w:r>\
                     <w:r><w:instrText xml:space=\"preserve\"> TOC \\o \"1-3\" \\h \\z \\u </w:instrText></w:r>\
                     <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>";
        let end = "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>";
        let headings = self.headings.clone();
        if headings.is_empty() {
            self.par(&ParFmt::default(), &format!("{begin}{end}"));
            return;
        }
        let last = headings.len() - 1;
        for (k, (level, text)) in headings.iter().enumerate() {
            let i = (level.clamp(&1, &3) - 1) as usize;
            let (p, _) = Self::styled(&self.styles.toc[i], || {
                (
                    ParFmt {
                        after: Some(60),
                        ind_left: Some(i as i64 * 240),
                        jc: Some("left"),
                        ..Default::default()
                    },
                    RunFmt::default(),
                )
            });
            let content = format!(
                "{}{}{}",
                if k == 0 { begin } else { "" },
                run(text, &RunFmt::default()),
                if k == last { end } else { "" }
            );
            self.par(&p, &content);
        }
    }
}

// ---- Default package ---------------------------------------------------------

struct PageSetup {
    width: i64,
    height: i64,
    margin: i64,
    top: i64,
    bottom: i64,
    header: i64,
    footer: i64,
}

fn twips_mm(mm: f64) -> i64 {
    (mm * 1440.0 / 25.4).round() as i64
}

impl PageSetup {
    /// The PDF writer's page: side margins from the brand kit, a little more
    /// at the top and bottom for the header and footer.
    fn of(b: &BrandKit) -> Self {
        let (width, height) = match b.page_size {
            PageSize::A4 => (11906, 16838),
            PageSize::Letter => (12240, 15840),
        };
        let m = b.margin_mm as f64;
        Self {
            width,
            height,
            margin: twips_mm(m),
            top: twips_mm(m + 6.0),
            bottom: twips_mm(m + 4.0),
            header: twips_mm((m * 0.5).max(6.0)),
            footer: twips_mm((m * 0.45).max(6.0)),
        }
    }

    fn text_width(&self) -> i64 {
        (self.width - 2 * self.margin).max(2000)
    }
}

fn relationship(id: &str, rel_type: &str, target: &str) -> Relationship {
    Relationship {
        id: id.into(),
        rel_type: rel_type.into(),
        target: target.into(),
        external: false,
    }
}

/// A complete Word package in the brand look, used when the purpose has no
/// template. The body holds one empty paragraph; `write` fills it like any
/// template without a `{tresc}` slot.
fn default_package(spec: &DocumentSpec, ctx: &RenderContext) -> Package {
    let b = ctx.brand;
    let page = PageSetup::of(b);
    let mut pkg = Package::new();
    pkg.ensure_default("rels", CT_RELS);
    pkg.ensure_default("xml", "application/xml");
    let main = "word/document.xml";
    pkg.write_relationships(
        "",
        &[
            relationship("rId1", REL_OFFICE_DOCUMENT, main),
            relationship("rId2", REL_CORE_PROPERTIES, "docProps/core.xml"),
            relationship("rId3", REL_EXTENDED_PROPERTIES, "docProps/app.xml"),
        ],
    );
    pkg.write_relationships(
        main,
        &[
            relationship("rId1", REL_STYLES, "styles.xml"),
            relationship("rId2", REL_SETTINGS, "settings.xml"),
            relationship("rId3", REL_FONT_TABLE, "fontTable.xml"),
            relationship("rId4", REL_NUMBERING, "numbering.xml"),
            relationship("rId5", REL_HEADER, "header1.xml"),
            relationship("rId6", REL_FOOTER, "footer1.xml"),
        ],
    );
    for (part, ct) in [
        (main, CT_DOCUMENT),
        ("word/styles.xml", CT_STYLES),
        ("word/settings.xml", CT_SETTINGS),
        ("word/fontTable.xml", CT_FONT_TABLE),
        ("word/numbering.xml", CT_NUMBERING),
        ("word/header1.xml", CT_HEADER),
        ("word/footer1.xml", CT_FOOTER),
        ("docProps/core.xml", CT_CORE),
        ("docProps/app.xml", CT_APP),
    ] {
        pkg.set_override(part, ct);
    }
    let roots = format!("xmlns:w=\"{NS_W}\" xmlns:r=\"{NS_R}\" xmlns:wp=\"{NS_WP}\"");
    pkg.put(
        main,
        format!(
            "{}<w:document {roots}><w:body><w:p/><w:sectPr>\
             <w:headerReference w:type=\"default\" r:id=\"rId5\"/><w:footerReference w:type=\"default\" r:id=\"rId6\"/>\
             <w:pgSz w:w=\"{}\" w:h=\"{}\"/><w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" \
             w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/><w:cols w:space=\"708\"/><w:docGrid w:linePitch=\"360\"/>\
             </w:sectPr></w:body></w:document>",
            XML_DECL,
            page.width,
            page.height,
            page.top,
            page.margin,
            page.bottom,
            page.margin,
            page.header,
            page.footer
        ),
    );

    let text_width = page.text_width();
    let primary = ooxml_hex(&b.colors.primary);
    let small_gray = |size: u32| RunFmt {
        color: Some(GRAY.into()),
        size: Some(size),
        ..Default::default()
    };
    let line = ParFmt {
        tab_right: Some(text_width),
        before: Some(0),
        after: Some(0),
        line: Some((240, "auto")),
        jc: Some("left"),
        ..Default::default()
    };

    let header_part = "word/header1.xml";
    let mark = match &ctx.assets.logo_light {
        Some(logo) if logo.height_px > 0 => {
            let rid = pkg.add_image(header_part, "word/media", &logo.png);
            // 8 mm tall like the PDF header, never wider than 50 mm.
            let cy = 8 * 36_000_i64;
            let cx = (cy * logo.width_px as i64 / logo.height_px as i64).min(50 * 36_000);
            picture(&rid, cx, cy, 1, &b.company_name)
        }
        _ => run(
            &b.company_name,
            &RunFmt {
                font: Some(b.heading_font.clone()),
                bold: true,
                color: Some(primary.clone()),
                size: Some(20),
                ..Default::default()
            },
        ),
    };
    let header_fmt = ParFmt {
        border_bottom: Some((5, primary.clone(), 4)),
        ..line.clone()
    };
    pkg.put(
        header_part,
        format!(
            "{}<w:hdr {roots}><w:p>{}{mark}<w:r><w:tab/></w:r>{}</w:p></w:hdr>",
            XML_DECL,
            header_fmt.xml(),
            run(&plain(&spec.title), &small_gray(16))
        ),
    );

    let (page_word, of_word) = b.page_words();
    let gray = small_gray(15);
    pkg.put(
        "word/footer1.xml",
        format!(
            "{}<w:ftr {roots}><w:p>{}{}<w:r><w:tab/></w:r>{}{}{}{}</w:p></w:ftr>",
            XML_DECL,
            line.xml(),
            run(&b.footer_text, &gray),
            run(&format!("{page_word} "), &gray),
            field(" PAGE ", "1", &gray),
            run(&format!(" {of_word} "), &gray),
            field(" NUMPAGES ", "1", &gray),
        ),
    );

    pkg.put("word/styles.xml", default_styles(b));
    pkg.put(
        "word/numbering.xml",
        format!("{}<w:numbering xmlns:w=\"{NS_W}\"></w:numbering>", XML_DECL),
    );
    let (decimal, list) = if b.locale == "en" {
        (".", ",")
    } else {
        (",", ";")
    };
    pkg.put(
        "word/settings.xml",
        format!(
            "{}<w:settings xmlns:w=\"{NS_W}\" xmlns:r=\"{NS_R}\"><w:zoom w:percent=\"100\"/>\
             <w:defaultTabStop w:val=\"708\"/><w:characterSpacingControl w:val=\"doNotCompress\"/>\
             <w:compat><w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/></w:compat>\
             <w:themeFontLang w:val=\"{}\"/><w:decimalSymbol w:val=\"{decimal}\"/><w:listSeparator w:val=\"{list}\"/></w:settings>",
            XML_DECL,
            b.lang_tag()
        ),
    );
    let mut font_table = format!(
        "{}<w:fonts xmlns:w=\"{NS_W}\" xmlns:r=\"{NS_R}\">",
        XML_DECL
    );
    let mut families = vec![b.body_font.clone()];
    if !same(&b.heading_font, &b.body_font) {
        families.push(b.heading_font.clone());
    }
    for f in families {
        font_table.push_str(&format!(
            "<w:font w:name=\"{}\"><w:family w:val=\"swiss\"/><w:pitch w:val=\"variable\"/></w:font>",
            esc(&f)
        ));
    }
    font_table.push_str("</w:fonts>");
    pkg.put("word/fontTable.xml", font_table);
    pkg.put(
        "docProps/app.xml",
        format!(
            "{}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\" \
             xmlns:vt=\"http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes\">\
             <Application>TentaFlow</Application><DocSecurity>0</DocSecurity></Properties>",
            XML_DECL
        ),
    );
    pkg
}

/// The brand look as Word styles, so a user editing the document keeps it:
/// the same sizes and colors the PDF writer uses.
fn default_styles(b: &BrandKit) -> String {
    let fonts = |f: &str| {
        let f = esc(f);
        format!("<w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:eastAsia=\"{f}\" w:cs=\"{f}\"/>")
    };
    let body = fonts(&b.body_font);
    let head = fonts(&b.heading_font);
    let text = ooxml_hex(&b.colors.text);
    let primary = ooxml_hex(&b.colors.primary);
    let accent = ooxml_hex(&b.colors.accent);
    let fill = ooxml_hex(&b.colors.table_fill);
    let lang = b.lang_tag();
    let heading = |id: &str, name: &str, level: u8, size: u32, before: u32, after: u32| {
        format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/><w:basedOn w:val=\"Normal\"/>\
             <w:next w:val=\"Normal\"/><w:uiPriority w:val=\"9\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/>\
             <w:spacing w:before=\"{before}\" w:after=\"{after}\"/><w:jc w:val=\"left\"/><w:outlineLvl w:val=\"{level}\"/></w:pPr>\
             <w:rPr>{head}<w:b/><w:bCs/><w:color w:val=\"{primary}\"/><w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:style>"
        )
    };
    let rule = format!("w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"{RULE}\"");
    let mut x = format!(
        "{decl}<w:styles xmlns:w=\"{NS_W}\" xmlns:r=\"{NS_R}\"><w:docDefaults><w:rPrDefault><w:rPr>{body}\
         <w:color w:val=\"{text}\"/><w:sz w:val=\"21\"/><w:szCs w:val=\"21\"/><w:lang w:val=\"{lang}\" w:eastAsia=\"en-US\" w:bidi=\"ar-SA\"/>\
         </w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"200\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr>\
         </w:pPrDefault></w:docDefaults>\
         <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/>\
         <w:pPr><w:jc w:val=\"both\"/></w:pPr></w:style>\
         <w:style w:type=\"character\" w:default=\"1\" w:styleId=\"DefaultParagraphFont\"><w:name w:val=\"Default Paragraph Font\"/>\
         <w:uiPriority w:val=\"1\"/><w:semiHidden/><w:unhideWhenUsed/></w:style>\
         <w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:uiPriority w:val=\"99\"/>\
         <w:semiHidden/><w:unhideWhenUsed/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/>\
         <w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar>\
         </w:tblPr></w:style>\
         <w:style w:type=\"numbering\" w:default=\"1\" w:styleId=\"NoList\"><w:name w:val=\"No List\"/><w:uiPriority w:val=\"99\"/>\
         <w:semiHidden/><w:unhideWhenUsed/></w:style>\
         <w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/>\
         <w:uiPriority w:val=\"10\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:after=\"40\" w:line=\"240\" w:lineRule=\"auto\"/>\
         <w:jc w:val=\"left\"/></w:pPr><w:rPr>{head}<w:b/><w:bCs/><w:color w:val=\"{primary}\"/><w:kern w:val=\"28\"/>\
         <w:sz w:val=\"48\"/><w:szCs w:val=\"48\"/></w:rPr></w:style>\
         <w:style w:type=\"paragraph\" w:styleId=\"Subtitle\"><w:name w:val=\"Subtitle\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/>\
         <w:uiPriority w:val=\"11\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:after=\"40\"/><w:jc w:val=\"left\"/></w:pPr>\
         <w:rPr><w:color w:val=\"{GRAY}\"/><w:sz w:val=\"26\"/><w:szCs w:val=\"26\"/></w:rPr></w:style>",
        decl = XML_DECL,
    );
    x.push_str(&heading("Heading1", "heading 1", 0, 30, 360, 140));
    x.push_str(&heading("Heading2", "heading 2", 1, 25, 300, 120));
    x.push_str(&heading("Heading3", "heading 3", 2, 22, 240, 100));
    x.push_str(&format!(
        "<w:style w:type=\"paragraph\" w:styleId=\"Caption\"><w:name w:val=\"caption\"/><w:basedOn w:val=\"Normal\"/>\
         <w:next w:val=\"Normal\"/><w:uiPriority w:val=\"35\"/><w:unhideWhenUsed/><w:qFormat/><w:pPr>\
         <w:spacing w:before=\"60\" w:after=\"120\"/><w:jc w:val=\"left\"/></w:pPr><w:rPr><w:color w:val=\"{GRAY}\"/>\
         <w:sz w:val=\"17\"/><w:szCs w:val=\"17\"/></w:rPr></w:style>\
         <w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/>\
         <w:next w:val=\"Normal\"/><w:uiPriority w:val=\"29\"/><w:qFormat/><w:pPr><w:pBdr><w:left w:val=\"single\" w:sz=\"20\" \
         w:space=\"10\" w:color=\"{accent}\"/></w:pBdr><w:spacing w:before=\"120\" w:after=\"200\"/><w:ind w:left=\"240\"/>\
         <w:jc w:val=\"left\"/></w:pPr><w:rPr><w:i/><w:iCs/></w:rPr></w:style>\
         <w:style w:type=\"paragraph\" w:styleId=\"ListParagraph\"><w:name w:val=\"List Paragraph\"/><w:basedOn w:val=\"Normal\"/>\
         <w:uiPriority w:val=\"34\"/><w:qFormat/><w:pPr><w:spacing w:after=\"60\"/><w:ind w:left=\"720\"/><w:contextualSpacing/></w:pPr></w:style>\
         <w:style w:type=\"paragraph\" w:styleId=\"TOCHeading\"><w:name w:val=\"TOC Heading\"/><w:basedOn w:val=\"Heading1\"/>\
         <w:next w:val=\"Normal\"/><w:uiPriority w:val=\"39\"/><w:unhideWhenUsed/><w:qFormat/><w:pPr><w:spacing w:before=\"240\" w:after=\"160\"/>\
         <w:outlineLvl w:val=\"9\"/></w:pPr></w:style>\
         <w:style w:type=\"table\" w:customStyle=\"1\" w:styleId=\"TentaFlowTable\"><w:name w:val=\"TentaFlow Table\"/>\
         <w:basedOn w:val=\"TableNormal\"/><w:uiPriority w:val=\"59\"/><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>\
         <w:jc w:val=\"left\"/></w:pPr><w:rPr><w:sz w:val=\"18\"/><w:szCs w:val=\"18\"/></w:rPr><w:tblPr>\
         <w:tblStyleRowBandSize w:val=\"1\"/><w:tblBorders><w:top {rule}/><w:bottom {rule}/><w:insideH {rule}/></w:tblBorders>\
         <w:tblCellMar><w:top w:w=\"90\" w:type=\"dxa\"/><w:left w:w=\"120\" w:type=\"dxa\"/><w:bottom w:w=\"90\" w:type=\"dxa\"/>\
         <w:right w:w=\"120\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr>\
         <w:tblStylePr w:type=\"band2Horz\"><w:tblPr/><w:tcPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{fill}\"/></w:tcPr></w:tblStylePr>\
         <w:tblStylePr w:type=\"firstRow\"><w:rPr><w:b/><w:bCs/><w:color w:val=\"FFFFFF\"/></w:rPr><w:tblPr/><w:trPr><w:tblHeader/></w:trPr>\
         <w:tcPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{primary}\"/></w:tcPr></w:tblStylePr>\
         <w:tblStylePr w:type=\"lastRow\"><w:rPr><w:b/><w:bCs/></w:rPr><w:tblPr/><w:tcPr><w:tcBorders>\
         <w:top w:val=\"single\" w:sz=\"6\" w:space=\"0\" w:color=\"{primary}\"/></w:tcBorders></w:tcPr></w:tblStylePr></w:style>\
         </w:styles>"
    ));
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::brand::BrandKit;
    use crate::documents::spec::{CellFormat, ChartKind, Column, Series};
    use crate::documents::Assets;

    fn sample() -> DocumentSpec {
        DocumentSpec {
            title: "Raport **kwartalny**".into(),
            subtitle: Some("Gdańsk i Gdynia".into()),
            author: Some("Zespół analiz".into()),
            confidential: true,
            blocks: vec![
                Block::Toc,
                Block::Heading {
                    level: 1,
                    text: "Wyniki".into(),
                },
                Block::Paragraph {
                    text: "Przychód *wzrósł* o **5%**.".into(),
                },
                Block::List {
                    items: vec!["jeden".into(), "dwa".into()],
                    ordered: false,
                },
                Block::List {
                    items: vec!["pierwszy".into(), "drugi".into()],
                    ordered: true,
                },
                Block::Table(Table {
                    columns: vec![
                        Column {
                            header: "Oddział".into(),
                            format: CellFormat::Text,
                        },
                        Column {
                            header: "Wynik".into(),
                            format: CellFormat::Currency,
                        },
                    ],
                    rows: vec![
                        vec![Cell::Text("Gdańsk".into()), Cell::Number(1200.5)],
                        vec![Cell::Text("Gdynia".into()), Cell::Number(-80.0)],
                    ],
                    caption: Some("Wyniki oddziałów".into()),
                    totals: true,
                }),
                Block::Chart(Chart {
                    kind: ChartKind::Bar,
                    title: Some("Sprzedaż".into()),
                    categories: vec!["Q1".into(), "Q2".into()],
                    series: vec![Series {
                        name: "2026".into(),
                        values: vec![3.0, 4.0],
                    }],
                    caption: Some("Sprzedaż kwartalna".into()),
                    format: CellFormat::Number,
                }),
                Block::Kpis(vec![Kpi {
                    label: "Marża".into(),
                    value: "12%".into(),
                    note: None,
                }]),
                Block::Quote {
                    text: "Cytat".into(),
                    source: Some("Zarząd".into()),
                },
                Block::PageBreak,
                Block::Heading {
                    level: 2,
                    text: "Wnioski".into(),
                },
            ],
            ..Default::default()
        }
    }

    /// Every internal relationship target exists and every part has a
    /// content type - the two things Word checks before it offers a repair.
    fn assert_consistent(bytes: &[u8]) {
        let pkg = Package::open(bytes).unwrap();
        let names: Vec<String> = pkg.names().map(str::to_string).collect();
        for part in &names {
            if part == super::super::ooxml::CONTENT_TYPES {
                continue;
            }
            assert!(
                pkg.content_type_of(part).is_some(),
                "{part} has no content type"
            );
            let Some(rels_of) = part.strip_suffix(".rels") else {
                continue;
            };
            let source = rels_of
                .replace("_rels/", "")
                .trim_start_matches('/')
                .to_string();
            let source = if source == "." || source.is_empty() {
                String::new()
            } else {
                source
            };
            for rel in pkg.relationships(&source) {
                if !rel.external {
                    let target = pkg.target_part(&source, &rel);
                    assert!(
                        pkg.contains(&target),
                        "{part}: {} -> {target} missing",
                        rel.id
                    );
                }
            }
        }
    }

    #[test]
    fn packages_with_and_without_a_template_stay_consistent() {
        let brand = BrandKit {
            company_name: "Bałtyk Logistics S.A.".into(),
            confidential_text: "Poufne".into(),
            ..Default::default()
        };
        let assets = Assets::default();
        let ctx = RenderContext {
            brand: &brand,
            assets: &assets,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        };
        let spec = sample();
        let plain_doc = write(&spec, &ctx, None).unwrap();
        assert_consistent(&plain_doc);

        // A template: the default output with a cover placeholder and a
        // `{tresc}` slot split across runs, typed as .dotx.
        let mut pkg = Package::open(&plain_doc).unwrap();
        let doc = pkg.get_str("word/document.xml").unwrap();
        let layout = Layout::find(&doc).unwrap();
        let cover = "<w:p><w:r><w:t>{ty</w:t></w:r><w:r><w:t>tul}</w:t></w:r></w:p>\
                     <w:p><w:r><w:t>{tre</w:t></w:r><w:r><w:t>sc}</w:t></w:r></w:p>";
        pkg.put(
            "word/document.xml",
            splice(&doc, vec![(layout.replaced(), cover.into())]),
        );
        pkg.set_override("word/document.xml", CT_TEMPLATE);
        let from_template = write(&spec, &ctx, Some(&pkg.to_bytes().unwrap())).unwrap();
        assert_consistent(&from_template);
        let out = Package::open(&from_template).unwrap();
        assert_eq!(
            out.content_type_of("word/document.xml").as_deref(),
            Some(CT_DOCUMENT)
        );
        let texts = paragraph_texts(&out.get_str("word/document.xml").unwrap());
        assert!(texts.iter().any(|t| t == "Raport kwartalny"));
        assert!(!texts.iter().any(|t| t.contains('{')));
    }
}
