// =============================================================================
// File: documents/pptx.rs - PowerPoint decks on the client's slide master
// Purpose: a deck is built from slide ROLES, never from shapes a model
//          places: every role maps to a layout of the client's .potx/.pptx
//          (or of the brand package built here when there is no template)
//          and text goes into that layout's placeholders, so the client's
//          fonts, colors and positions apply. Tables become native
//          PowerPoint tables, charts are rendered pictures. `inspect` tells
//          the dashboard what a template offers and which layout each role
//          gets.
// =============================================================================

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde::{Deserialize, Serialize};

use super::brand::{ooxml_hex, BrandKit};
use super::charts;
use super::fonts;
use super::ooxml::{
    attr, elements, esc, local, relative_target, resolve_target, write_core_props, Package,
    Relationship, CONTENT_TYPES, CT_APP, CT_RELS, EMU_PER_PT, EMU_PER_PX, NS_A, NS_R,
    REL_EXTENDED_PROPERTIES, REL_FONT, REL_OFFICE_DOCUMENT, REL_THEME, XML_DECL,
};
use super::pdf;
use super::spec::{inline_runs, Block, Cell, Chart, DocumentSpec, Run, SlideRole, Table};
use super::{Logo, RenderContext, RenderError, TemplateCheck};

const NS: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"";

const CT_FONT_DATA: &str = "application/x-fontdata";
const REL_SLIDE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
const REL_SLIDE_LAYOUT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout";
const REL_SLIDE_MASTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster";
const REL_NOTES_SLIDE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";
const REL_NOTES_MASTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster";
const REL_PRES_PROPS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps";
const REL_VIEW_PROPS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps";
const REL_TABLE_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles";
const REL_VBA: &str = "http://schemas.microsoft.com/office/2006/relationships/vbaProject";
const REL_THUMBNAIL: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail";

const CT_PRESENTATION: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";
const CT_TEMPLATE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml";
const CT_SLIDESHOW: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml";
const CT_MACRO_PRESENTATION: &str =
    "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml";
const CT_MACRO_TEMPLATE: &str = "application/vnd.ms-powerpoint.template.macroEnabled.main+xml";
const CT_MACRO_SLIDESHOW: &str = "application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml";
const CT_SLIDE: &str = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const CT_SLIDE_LAYOUT: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml";
const CT_SLIDE_MASTER: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml";
const CT_NOTES_SLIDE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";
const CT_NOTES_MASTER: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml";
const CT_THEME: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
const CT_PRES_PROPS: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presProps+xml";
const CT_VIEW_PROPS: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml";
const CT_TABLE_STYLES: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml";

const INCH: i64 = 914_400;
/// PowerPoint's 16:9 slide.
const SLIDE_W: i64 = 12_192_000;
const SLIDE_H: i64 = 6_858_000;
/// 18 mm, the side margin of the PDF slides.
const MARGIN_X: i64 = 648_000;
/// 5 mm brand band at the bottom, as on the PDF slides.
const BAND_H: i64 = 180_000;
const MUTED: &str = "5B6672";
const RULE: &str = "D5DCE4";
const WHITE: &str = "FFFFFF";
const SLIDE_NUMBER_FIELD: &str = "{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}";

/// Data rows of a table per slide; the rest continues on the next slide.
const TABLE_ROWS: usize = 12;
/// Line budget of one text area before the text continues on a new slide.
const TEXT_UNITS: usize = 9;
/// Text allowed above a table or chart on the same slide.
const TEXT_UNITS_WITH_VISUAL: usize = 3;

// ---- Template description ---------------------------------------------------

/// One placeholder of a layout, with geometry resolved through the master.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaceholderBox {
    /// `title`, `subtitle`, `body`, `picture`, `chart`, `table` or `other`.
    pub kind: String,
    /// The OOXML placeholder type (`ctrTitle`, `obj`, `sldNum`, ...).
    pub ph_type: String,
    pub idx: Option<u32>,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutInfo {
    /// Part name, e.g. `ppt/slideLayouts/slideLayout2.xml`.
    pub id: String,
    /// Display name the template gives the layout.
    pub name: String,
    /// OOXML layout type (`title`, `obj`, `twoObj`, `cust`, ...).
    pub kind: String,
    /// Part name of the slide master the layout belongs to.
    pub master: String,
    pub placeholders: Vec<PlaceholderBox>,
    /// `#RRGGBB`, `scheme:<name>` or `image`; inherited from the master.
    pub background: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PptxTemplateInfo {
    pub slide_width_emu: i64,
    pub slide_height_emu: i64,
    pub layouts: Vec<LayoutInfo>,
    /// Role (`SlideRole::as_str`) -> layout part name used when the purpose
    /// does not pick one.
    pub auto_map: BTreeMap<String, String>,
    pub checks: Vec<TemplateCheck>,
}

impl PlaceholderBox {
    fn rect(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }

    fn holds_text(&self) -> bool {
        matches!(self.ph_type.as_str(), "obj" | "body")
    }

    fn is_content_area(&self) -> bool {
        matches!(self.kind.as_str(), "body" | "chart" | "table" | "picture")
            && self.w > 0
            && self.h > 0
    }
}

impl LayoutInfo {
    fn placeholder(&self, types: &[&str]) -> Option<&PlaceholderBox> {
        types
            .iter()
            .find_map(|t| self.placeholders.iter().find(|p| p.ph_type == *t))
    }

    fn has_kind(&self, kind: &str) -> bool {
        self.placeholders.iter().any(|p| p.kind == kind)
    }

    /// Content placeholders, the largest first.
    fn content_areas(&self) -> Vec<&PlaceholderBox> {
        let mut areas: Vec<&PlaceholderBox> = self
            .placeholders
            .iter()
            .filter(|p| p.is_content_area())
            .collect();
        areas.sort_by_key(|p| std::cmp::Reverse(p.w.saturating_mul(p.h)));
        areas
    }

    fn largest_text(&self) -> Option<&PlaceholderBox> {
        self.content_areas().into_iter().find(|p| p.holds_text())
    }

    /// Kind used for role matching: the layout type, or for a custom layout
    /// what its name says in English or Polish.
    fn effective_kind(&self) -> String {
        if self.kind != "cust" && !self.kind.is_empty() {
            return self.kind.clone();
        }
        let kind = match self.name.trim().to_lowercase().as_str() {
            "title slide" | "slajd tytułowy" => "title",
            "section header" | "nagłówek sekcji" => "secHead",
            "title and content" | "tytuł i zawartość" => "obj",
            "two content" | "dwie zawartości" => "twoObj",
            "comparison" | "porównanie" => "twoTxTwoObj",
            "title only" | "tylko tytuł" => "titleOnly",
            "blank" | "pusty" => "blank",
            _ => "cust",
        };
        kind.to_string()
    }
}

fn placeholder_kind(ph_type: &str) -> &'static str {
    match ph_type {
        "title" | "ctrTitle" => "title",
        "subTitle" => "subtitle",
        "obj" | "body" => "body",
        "pic" | "clipArt" => "picture",
        "chart" => "chart",
        "tbl" => "table",
        _ => "other",
    }
}

/// The master placeholder a layout placeholder inherits from.
fn master_slot(ph_type: &str) -> &str {
    match ph_type {
        "title" | "ctrTitle" => "title",
        "dt" | "ftr" | "sldNum" | "hdr" | "sldImg" => ph_type,
        _ => "body",
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

/// What the writer needs from a template besides the public description.
struct Template {
    info: PptxTemplateInfo,
    presentation: String,
    /// Body and title text size of the first master, for the overflow
    /// estimate.
    body_pt: f64,
    title_pt: f64,
}

/// Describes a .potx/.pptx: slide size, layouts with their placeholders,
/// the layout each role gets and what is missing.
pub fn inspect(template: &[u8]) -> Result<PptxTemplateInfo, RenderError> {
    let pkg = Package::open(template)?;
    Ok(read_template(&pkg)?.info)
}

fn read_template(pkg: &Package) -> Result<Template, RenderError> {
    let presentation = pkg.main_part().ok_or_else(|| {
        RenderError::Template("not a PowerPoint file: the package has no main part".into())
    })?;
    let main_type = pkg.content_type_of(&presentation).unwrap_or_default();
    let package_kind = match main_type.as_str() {
        CT_PRESENTATION => "presentation",
        CT_TEMPLATE => "template",
        CT_SLIDESHOW => "slideshow",
        CT_MACRO_PRESENTATION | CT_MACRO_TEMPLATE | CT_MACRO_SLIDESHOW => "macro_enabled",
        _ => {
            return Err(RenderError::Template(format!(
                "not a PowerPoint presentation or template ({main_type})"
            )))
        }
    };
    let xml = pkg
        .get_str(&presentation)
        .ok_or_else(|| RenderError::Template(format!("{presentation} is missing")))?;
    let pres = elements(&xml);
    let size = pres
        .iter()
        .find(|(n, _)| local(n) == "sldSz")
        .and_then(|(_, a)| {
            Some((
                xattr(a, "cx")?.parse::<i64>().ok()?,
                xattr(a, "cy")?.parse::<i64>().ok()?,
            ))
        })
        .filter(|(w, h)| *w > 0 && *h > 0);
    let (sw, sh) = size.unwrap_or((SLIDE_W, SLIDE_H));
    let pres_rels = pkg.relationships(&presentation);

    let mut layouts: Vec<LayoutInfo> = Vec::new();
    let mut fonts: (Option<String>, Option<String>) = (None, None);
    let mut body_pt = None;
    let mut title_pt = None;
    for master in ordered_targets(
        &presentation,
        &pres,
        "sldMasterId",
        &pres_rels,
        REL_SLIDE_MASTER,
    ) {
        let Some(mxml) = pkg.get_str(&master) else {
            continue;
        };
        let mels = elements(&mxml);
        let master_phs = placeholders_of(&mxml);
        let master_bg = background(&mels);
        if body_pt.is_none() {
            body_pt = style_size(&mels, "bodyStyle");
            title_pt = style_size(&mels, "titleStyle");
        }
        if fonts.0.is_none() {
            if let Some(theme) = pkg.related_part(&master, REL_THEME) {
                fonts = theme_fonts(&pkg.get_str(&theme).unwrap_or_default());
            }
        }
        let mrels = pkg.relationships(&master);
        for part in ordered_targets(&master, &mels, "sldLayoutId", &mrels, REL_SLIDE_LAYOUT) {
            if layouts.iter().any(|l| l.id == part) {
                continue;
            }
            let Some(lxml) = pkg.get_str(&part) else {
                continue;
            };
            layouts.push(read_layout(
                &part,
                &lxml,
                &master,
                &master_phs,
                master_bg.clone(),
            ));
        }
    }

    let roles = auto_roles(&layouts);
    let auto_map = roles
        .iter()
        .map(|(role, i, _)| (role.as_str().to_string(), layouts[*i].id.clone()))
        .collect();

    let existing = pres_rels.iter().filter(|r| r.rel_type == REL_SLIDE).count();
    let mut checks = vec![
        check("package", true, package_kind.to_string()),
        check("slide_size", size.is_some(), slide_size_text(sw, sh)),
        check(
            "layouts",
            !layouts.is_empty(),
            layouts
                .iter()
                .take(30)
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
    ];
    for role in SlideRole::ALL {
        let found = roles.iter().find(|(r, _, _)| *r == role);
        checks.push(check(
            &format!("role_{}", role.as_str()),
            found.is_some_and(|(_, _, dedicated)| *dedicated),
            found
                .map(|(_, i, _)| layouts[*i].name.clone())
                .unwrap_or_default(),
        ));
    }
    let (major, minor) = fonts;
    checks.push(check(
        "theme_fonts",
        major.is_some() && minor.is_some(),
        format!(
            "{} / {}",
            major.unwrap_or_default(),
            minor.unwrap_or_default()
        ),
    ));
    checks.push(check(
        "existing_slides",
        existing == 0,
        existing.to_string(),
    ));

    Ok(Template {
        info: PptxTemplateInfo {
            slide_width_emu: sw,
            slide_height_emu: sh,
            layouts,
            auto_map,
            checks,
        },
        presentation,
        body_pt: body_pt.unwrap_or(28.0).clamp(8.0, 60.0),
        title_pt: title_pt.unwrap_or(44.0).clamp(10.0, 96.0),
    })
}

fn check(key: &str, ok: bool, detail: String) -> TemplateCheck {
    TemplateCheck {
        key: key.to_string(),
        ok,
        detail,
    }
}

fn slide_size_text(w: i64, h: i64) -> String {
    let ratio = w as f64 / h as f64;
    let name = [
        (16.0 / 9.0, "16:9"),
        (4.0 / 3.0, "4:3"),
        (16.0 / 10.0, "16:10"),
    ]
    .iter()
    .find(|(r, _)| (ratio - r).abs() < 0.01)
    .map(|(_, n)| *n)
    .unwrap_or("custom");
    format!(
        "{:.2} x {:.2} cm ({name})",
        w as f64 / 360_000.0,
        h as f64 / 360_000.0
    )
}

/// Parts listed by `<id_element r:id=...>` in the order the XML gives,
/// or, when the list is missing, every relationship of the type.
fn ordered_targets(
    source: &str,
    els: &[(String, Vec<(String, String)>)],
    id_element: &str,
    rels: &[Relationship],
    rel_type: &str,
) -> Vec<String> {
    let mut out: Vec<String> = els
        .iter()
        .filter(|(n, _)| local(n) == id_element)
        .filter_map(|(_, a)| rel_id(a))
        .filter_map(|rid| rels.iter().find(|r| r.id == rid && !r.external))
        .map(|r| resolve_target(source, &r.target))
        .collect();
    if out.is_empty() {
        out = rels
            .iter()
            .filter(|r| r.rel_type == rel_type && !r.external)
            .map(|r| resolve_target(source, &r.target))
            .collect();
    }
    out
}

fn read_layout(
    part: &str,
    xml: &str,
    master: &str,
    master_phs: &[PlaceholderBox],
    master_bg: Option<String>,
) -> LayoutInfo {
    let els = elements(xml);
    let kind = els
        .first()
        .and_then(|(_, a)| xattr(a, "type"))
        .unwrap_or_else(|| "cust".into());
    let name = els
        .iter()
        .find(|(n, _)| local(n) == "cSld")
        .and_then(|(_, a)| xattr(a, "name"))
        .unwrap_or_default();
    let placeholders = placeholders_of(xml)
        .into_iter()
        .map(|mut p| {
            if p.w == 0 || p.h == 0 {
                if let Some(m) = master_phs
                    .iter()
                    .find(|m| master_slot(&m.ph_type) == master_slot(&p.ph_type))
                {
                    p.x = m.x;
                    p.y = m.y;
                    p.w = m.w;
                    p.h = m.h;
                }
            }
            p
        })
        .collect();
    LayoutInfo {
        id: part.to_string(),
        name,
        kind,
        master: master.to_string(),
        placeholders,
        background: background(&els).or(master_bg),
    }
}

/// Placeholders of an `spTree` with their own transform (zero when they
/// inherit one).
fn placeholders_of(xml: &str) -> Vec<PlaceholderBox> {
    const SHAPES: [&str; 4] = ["sp", "pic", "graphicFrame", "cxnSp"];
    struct Current {
        depth: usize,
        ph: Option<(String, Option<u32>)>,
        xfrm: [i64; 4],
    }
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<String> = Vec::new();
    let mut current: Option<Current> = None;
    let mut out = Vec::new();
    loop {
        let event = reader.read_event();
        let (e, empty) = match &event {
            Ok(Event::Start(e)) => (e, false),
            Ok(Event::Empty(e)) => (e, true),
            Ok(Event::End(_)) => {
                stack.pop();
                if current.as_ref().is_some_and(|c| c.depth == stack.len()) {
                    let c = current.take().expect("checked above");
                    if let Some((ph_type, idx)) = c.ph {
                        out.push(PlaceholderBox {
                            kind: placeholder_kind(&ph_type).to_string(),
                            ph_type,
                            idx,
                            x: c.xfrm[0],
                            y: c.xfrm[1],
                            w: c.xfrm[2],
                            h: c.xfrm[3],
                        });
                    }
                }
                continue;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => continue,
        };
        let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
        match current.as_mut() {
            None => {
                if !empty && SHAPES.contains(&name.as_str()) && stack.iter().any(|s| s == "spTree")
                {
                    current = Some(Current {
                        depth: stack.len(),
                        ph: None,
                        xfrm: [0; 4],
                    });
                }
            }
            Some(c) => match name.as_str() {
                "ph" if c.ph.is_none() => {
                    let a = attrs_of(e);
                    c.ph = Some((
                        xattr(&a, "type").unwrap_or_else(|| "obj".into()),
                        xattr(&a, "idx").and_then(|v| v.parse().ok()),
                    ));
                }
                "off" | "ext" => {
                    // Only the shape's own transform: spPr/xfrm or, for a
                    // graphic frame, its direct xfrm.
                    let own = stack.len() >= 2
                        && stack[stack.len() - 1] == "xfrm"
                        && (stack[stack.len() - 2] == "spPr" || stack.len() - 2 == c.depth);
                    if own {
                        let a = attrs_of(e);
                        let num = |k: &str| {
                            xattr(&a, k)
                                .and_then(|v| v.parse::<i64>().ok())
                                .unwrap_or(0)
                        };
                        if name == "off" {
                            c.xfrm[0] = num("x");
                            c.xfrm[1] = num("y");
                        } else {
                            c.xfrm[2] = num("cx");
                            c.xfrm[3] = num("cy");
                        }
                    }
                }
                _ => {}
            },
        }
        if !empty {
            stack.push(name);
        }
    }
    out
}

fn attrs_of(e: &BytesStart) -> Vec<(String, String)> {
    e.attributes()
        .filter_map(Result::ok)
        .map(|a| {
            (
                String::from_utf8_lossy(a.key.as_ref()).into_owned(),
                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map(|v| v.into_owned())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).into_owned()),
            )
        })
        .collect()
}

/// An attribute by its exact qualified name (`id` must not match `r:id`).
fn xattr(attrs: &[(String, String)], key: &str) -> Option<String> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

/// The relationship id attribute (`r:id` under whatever prefix).
fn rel_id(attrs: &[(String, String)]) -> Option<String> {
    attrs
        .iter()
        .find(|(k, _)| k.contains(':') && !k.starts_with("xmlns") && local(k) == "id")
        .map(|(_, v)| v.clone())
}

fn background(els: &[(String, Vec<(String, String)>)]) -> Option<String> {
    let mut inside = false;
    for (n, a) in els {
        match local(n) {
            "bg" => inside = true,
            "spTree" => return None,
            "srgbClr" if inside => return xattr(a, "val").map(|v| format!("#{v}")),
            "sysClr" if inside => return xattr(a, "lastClr").map(|v| format!("#{v}")),
            "schemeClr" if inside => return xattr(a, "val").map(|v| format!("scheme:{v}")),
            "blip" if inside => return Some("image".into()),
            _ => {}
        }
    }
    None
}

/// Level-1 text size (pt) of a master text style.
fn style_size(els: &[(String, Vec<(String, String)>)], style: &str) -> Option<f64> {
    let mut inside = false;
    let mut level1 = false;
    for (n, a) in els {
        let l = local(n);
        if l == style {
            inside = true;
        } else if matches!(l, "titleStyle" | "bodyStyle" | "otherStyle") {
            inside = false;
        } else if inside && l.ends_with("pPr") {
            level1 = l == "lvl1pPr";
        } else if inside && level1 && l == "defRPr" {
            return xattr(a, "sz")
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v / 100.0);
        }
    }
    None
}

fn theme_fonts(xml: &str) -> (Option<String>, Option<String>) {
    let mut which = 0;
    let (mut major, mut minor) = (None, None);
    for (n, a) in elements(xml) {
        match local(&n) {
            "majorFont" => which = 1,
            "minorFont" => which = 2,
            "latin" => {
                let face = xattr(&a, "typeface").filter(|f| !f.is_empty());
                if which == 1 && major.is_none() {
                    major = face;
                } else if which == 2 && minor.is_none() {
                    minor = face;
                }
            }
            _ => {}
        }
    }
    (major, minor)
}

/// (role, layout index, whether the layout is meant for the role). Empty
/// when there are no layouts.
fn auto_roles(layouts: &[LayoutInfo]) -> Vec<(SlideRole, usize, bool)> {
    if layouts.is_empty() {
        return Vec::new();
    }
    let kinds: Vec<String> = layouts.iter().map(LayoutInfo::effective_kind).collect();
    let find = |wanted: &[&str]| {
        wanted
            .iter()
            .find_map(|w| kinds.iter().position(|k| k == w))
    };
    let with_title = layouts.iter().position(|l| l.has_kind("title"));
    let content = find(&["obj", "tx"]).or_else(|| {
        layouts
            .iter()
            .position(|l| l.has_kind("title") && l.placeholders.iter().any(|p| p.holds_text()))
    });
    let title = find(&["title"]);
    let fallback = content.or(with_title).unwrap_or(0);
    SlideRole::ALL
        .iter()
        .map(|&role| {
            let dedicated = match role {
                SlideRole::Title => title,
                SlideRole::Section => find(&["secHead"]),
                SlideRole::Content => content,
                SlideRole::TwoColumns => find(&["twoObj", "twoTxTwoObj"]),
                SlideRole::Chart => find(&["obj", "chart", "titleOnly"]),
                SlideRole::Table => find(&["tbl", "titleOnly", "obj"]),
                SlideRole::Closing => find(&["title", "titleOnly"]),
            };
            match dedicated {
                Some(i) => (role, i, true),
                None => {
                    let i = match role {
                        SlideRole::Section | SlideRole::Closing => title.unwrap_or(fallback),
                        SlideRole::Title => with_title.unwrap_or(0),
                        SlideRole::Chart | SlideRole::Table => {
                            content.or_else(|| find(&["titleOnly"])).unwrap_or(fallback)
                        }
                        _ => fallback,
                    };
                    (role, i, false)
                }
            }
        })
        .collect()
}

fn role_slot(role: SlideRole) -> usize {
    SlideRole::ALL
        .iter()
        .position(|r| *r == role)
        .expect("ALL lists every role")
}

// ---- Writer -----------------------------------------------------------------

/// A deck from the spec's slides on `template` (the brand package when
/// `None`). `layout_map` picks a layout part per role; a role without one,
/// or with a part the template does not have, uses the automatic choice.
pub fn write(
    spec: &DocumentSpec,
    ctx: &RenderContext,
    template: Option<&[u8]>,
    layout_map: &BTreeMap<SlideRole, String>,
) -> Result<Vec<u8>, RenderError> {
    let mut pkg = match template {
        Some(bytes) => Package::open(bytes)?,
        None => default_package(ctx)?,
    };
    let tpl = read_template(&pkg)?;
    if tpl.info.layouts.is_empty() {
        return Err(RenderError::Template(
            "the template has no slide layouts".into(),
        ));
    }
    let mut layout_of = [0usize; 7];
    for role in SlideRole::ALL {
        let wanted = layout_map
            .iter()
            .find(|(r, _)| **r == role)
            .map(|(_, id)| id.as_str())
            .or_else(|| tpl.info.auto_map.get(role.as_str()).map(String::as_str));
        layout_of[role_slot(role)] = wanted
            .and_then(|id| tpl.info.layouts.iter().position(|l| l.id == id))
            .unwrap_or(0);
    }

    strip_template(&mut pkg, &tpl.presentation)?;
    let pages = paginate(spec, ctx, &tpl, &layout_of);
    let notes_master = if pages.iter().any(|p| p.notes.is_some()) {
        Some(ensure_notes_master(&mut pkg, &tpl)?)
    } else {
        None
    };

    let footer = footer_text(spec, ctx.brand);
    let mut slide_rids = Vec::with_capacity(pages.len());
    let mut notes_count = 0;
    for (i, page) in pages.iter().enumerate() {
        let part = pkg.free_name("ppt/slides/slide", "xml");
        let layout = &tpl.info.layouts[page.layout];
        pkg.add_relationship(&part, REL_SLIDE_LAYOUT, &relative_target(&part, &layout.id));
        let shapes = page_shapes(&mut pkg, &part, page, &tpl, ctx, &footer, i + 1)?;
        pkg.put(
            &part,
            format!(
                "{XML_DECL}<p:sld {NS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
            ),
        );
        pkg.set_override(&part, CT_SLIDE);
        if let (Some(notes), Some(master)) = (page.notes, notes_master.as_deref()) {
            add_notes_slide(&mut pkg, &part, master, notes, ctx);
            notes_count += 1;
        }
        slide_rids.push(pkg.add_relationship(
            &tpl.presentation,
            REL_SLIDE,
            &relative_target(&tpl.presentation, &part),
        ));
    }
    write_slide_list(&mut pkg, &tpl.presentation, &slide_rids)?;
    embed_fonts(&mut pkg, &tpl.presentation, ctx, template.is_none())?;
    write_doc_props(&mut pkg, spec, ctx, pages.len(), notes_count);
    pkg.to_bytes()
}

fn footer_text(spec: &DocumentSpec, brand: &BrandKit) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !brand.footer_text.trim().is_empty() {
        parts.push(brand.footer_text.trim());
    }
    if spec.confidential && !brand.confidential_text.trim().is_empty() {
        parts.push(brand.confidential_text.trim());
    }
    parts.join(" | ")
}

fn continued_word(locale: &str) -> &'static str {
    match locale {
        "en" | "es" => "(cont.)",
        "de" => "(Forts.)",
        "fr" => "(suite)",
        _ => "(cd.)",
    }
}

// ---- Template clean-up ------------------------------------------------------

/// Turns the uploaded file into an empty presentation: main part typed as a
/// presentation, every slide (with its notes, charts, media, comments)
/// gone, no macros, no thumbnail of the template's old first slide, and no
/// list in presentation.xml still naming a removed slide.
fn strip_template(pkg: &mut Package, presentation: &str) -> Result<(), RenderError> {
    pkg.set_override(presentation, CT_PRESENTATION);
    let rels: Vec<Relationship> = pkg
        .relationships(presentation)
        .into_iter()
        .filter(|r| r.rel_type != REL_SLIDE && r.rel_type != REL_VBA)
        .collect();
    pkg.write_relationships(presentation, &rels);
    let root: Vec<Relationship> = pkg
        .relationships("")
        .into_iter()
        .filter(|r| r.rel_type != REL_THUMBNAIL)
        .collect();
    pkg.write_relationships("", &root);
    prune_unreachable(pkg);

    let xml = pkg
        .get_str(presentation)
        .ok_or_else(|| RenderError::Template(format!("{presentation} is missing")))?;
    let ranges = matching_ranges(&xml, |name, text| {
        name == "sldIdLst"
            || name == "custShowLst"
            || (name == "ext" && text.contains("sectionLst"))
    });
    pkg.put(presentation, remove_ranges(&xml, &ranges));

    if let Some(props) = pkg.related_part(presentation, REL_PRES_PROPS) {
        if let Some(xml) = pkg.get_str(&props) {
            // A show range or custom show would name slides that are gone.
            let ranges = matching_ranges(&xml, |name, _| name == "custShow" || name == "sldRg");
            pkg.put(&props, remove_ranges(&xml, &ranges));
        }
    }
    Ok(())
}

/// Removes every part no relationship chain from the package root reaches,
/// with its relationships and content type override.
fn prune_unreachable(pkg: &mut Package) {
    let mut reachable: HashSet<String> = HashSet::new();
    let mut queue = vec![String::new()];
    while let Some(source) = queue.pop() {
        for rel in pkg.relationships(&source) {
            if rel.external {
                continue;
            }
            let target = resolve_target(&source, &rel.target);
            if pkg.contains(&target) && reachable.insert(target.clone()) {
                queue.push(target);
            }
        }
    }
    let names: Vec<String> = pkg.names().map(String::from).collect();
    for name in &names {
        if name == CONTENT_TYPES {
            continue;
        }
        match rels_source(name) {
            Some(source) => {
                if !source.is_empty() && !reachable.contains(&source) {
                    pkg.remove(name);
                }
            }
            None => {
                if !reachable.contains(name) {
                    pkg.remove(name);
                }
            }
        }
    }
    let types = pkg.get_str(CONTENT_TYPES).unwrap_or_default();
    for (n, a) in elements(&types) {
        if local(&n) != "Override" {
            continue;
        }
        if let Some(part) = attr(&a, "PartName") {
            let part = part.trim_start_matches('/');
            if !pkg.contains(part) {
                pkg.remove_override(part);
            }
        }
    }
}

/// `ppt/slides/_rels/slide1.xml.rels` -> `ppt/slides/slide1.xml`;
/// `_rels/.rels` -> `""`; anything else -> `None`.
fn rels_source(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".rels")?;
    let (dir, file) = stem.rsplit_once('/')?;
    let parent = dir.strip_suffix("_rels")?;
    Some(format!("{parent}{file}"))
}

/// Byte ranges of the outermost elements `pred(local name, element text)`
/// accepts, in document order.
fn matching_ranges(xml: &str, pred: impl Fn(&str, &str) -> bool) -> Vec<Range<usize>> {
    let mut reader = Reader::from_str(xml);
    let mut open: Vec<(String, usize)> = Vec::new();
    let mut found: Vec<Range<usize>> = Vec::new();
    loop {
        let before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open.push((
                    String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
                    before,
                ));
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let range = before..reader.buffer_position() as usize;
                if pred(&name, &xml[range.clone()]) {
                    found.push(range);
                }
            }
            Ok(Event::End(_)) => {
                if let Some((name, start)) = open.pop() {
                    let range = start..reader.buffer_position() as usize;
                    if pred(&name, &xml[range.clone()]) {
                        found.push(range);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    // Inner matches end before the outer one, so drop every range that
    // another found range contains.
    let mut outer: Vec<Range<usize>> = found
        .iter()
        .filter(|r| {
            !found
                .iter()
                .any(|o| *o != **r && o.start <= r.start && r.end <= o.end)
        })
        .cloned()
        .collect();
    outer.sort_by_key(|r| r.start);
    outer
}

fn remove_ranges(xml: &str, ranges: &[Range<usize>]) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut at = 0;
    for r in ranges {
        out.push_str(&xml[at..r.start]);
        at = r.end;
    }
    out.push_str(&xml[at..]);
    out
}

/// `(prefix of the PresentationML root, local xmlns declaration needed for
/// the relationship prefix, relationship prefix)`.
fn prefixes(xml: &str) -> (String, String, String) {
    let root = elements(xml).into_iter().next();
    let p = root
        .as_ref()
        .and_then(|(n, _)| n.split_once(':').map(|(p, _)| format!("{p}:")))
        .unwrap_or_default();
    let declared = root.as_ref().and_then(|(_, a)| {
        a.iter()
            .find(|(k, v)| k.starts_with("xmlns:") && v == NS_R)
            .map(|(k, _)| format!("{}:", &k["xmlns:".len()..]))
    });
    match declared {
        Some(r) => (p, String::new(), r),
        None => (p, format!(" xmlns:r=\"{NS_R}\""), "r:".into()),
    }
}

fn insert_after_first(xml: &str, names: &[&str], fragment: &str) -> Result<String, RenderError> {
    let at = names
        .iter()
        .find_map(|n| {
            matching_ranges(xml, |name, _| name == *n)
                .first()
                .map(|r| r.end)
        })
        .ok_or_else(|| {
            RenderError::Template(format!("the presentation has no {}", names.join(" or ")))
        })?;
    Ok(format!("{}{}{}", &xml[..at], fragment, &xml[at..]))
}

/// Sets an unprefixed attribute of the root element, keeping the others.
fn set_root_attr(xml: &str, name: &str, value: &str) -> String {
    let mut reader = Reader::from_str(xml);
    loop {
        let before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let end = reader.buffer_position() as usize;
                let attrs: String = e
                    .attributes()
                    .flatten()
                    .filter(|a| a.key.as_ref() != name.as_bytes())
                    .map(|a| {
                        format!(
                            " {}=\"{}\"",
                            String::from_utf8_lossy(a.key.as_ref()),
                            String::from_utf8_lossy(&a.value)
                        )
                    })
                    .collect();
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                return format!(
                    "{}<{tag}{attrs} {name}=\"{value}\">{}",
                    &xml[..before],
                    &xml[end..]
                );
            }
            Ok(Event::Eof) | Err(_) => return xml.to_string(),
            _ => {}
        }
    }
}

// ---- Embedded fonts ---------------------------------------------------------

/// Carries the brand fonts inside the deck (see `fonts::families_to_embed`).
/// PowerPoint reads an embedded font only as Embedded OpenType in an
/// `application/x-fontdata` part; Word's obfuscated form is not accepted
/// there. A family the template already embeds keeps the template's copy.
fn embed_fonts(
    pkg: &mut Package,
    presentation: &str,
    ctx: &RenderContext,
    with_default: bool,
) -> Result<(), RenderError> {
    let xml = pkg
        .get_str(presentation)
        .ok_or_else(|| RenderError::Template(format!("{presentation} is missing")))?;
    let present: Vec<String> = elements(&xml)
        .into_iter()
        .filter(|(n, _)| local(n) == "font")
        .filter_map(|(_, a)| xattr(&a, "typeface"))
        .collect();
    let (p, decl, r) = prefixes(&xml);
    let mut items = String::new();
    for family in fonts::families_to_embed(ctx, with_default) {
        if present
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&family.family))
        {
            continue;
        }
        let mut faces = String::new();
        for (tag, bold, italic) in [
            ("regular", false, false),
            ("bold", true, false),
            ("italic", false, true),
            ("boldItalic", true, true),
        ] {
            let Some(data) = family.face(bold, italic).and_then(fonts::eot) else {
                continue;
            };
            let part = pkg.free_name("ppt/fonts/font", "fntdata");
            pkg.put(&part, data);
            let rid = pkg.add_relationship(
                presentation,
                REL_FONT,
                &relative_target(presentation, &part),
            );
            faces.push_str(&format!("<{p}{tag} {r}id=\"{}\"/>", esc(&rid)));
        }
        if !faces.is_empty() {
            items.push_str(&format!(
                "<{p}embeddedFont{decl}><{p}font typeface=\"{}\"/>{faces}</{p}embeddedFont>",
                esc(&family.family)
            ));
        }
    }
    if items.is_empty() {
        return Ok(());
    }
    pkg.ensure_default("fntdata", CT_FONT_DATA);
    let xml = match matching_ranges(&xml, |name, _| name == "embeddedFontLst").first() {
        Some(list) if xml[..list.end].ends_with("/>") => {
            let tag = xml[list.start..list.end].trim_end_matches("/>");
            format!(
                "{}{tag}>{items}</{p}embeddedFontLst>{}",
                &xml[..list.start],
                &xml[list.end..]
            )
        }
        Some(list) => {
            let close = xml[..list.end].rfind("</").unwrap_or(list.end);
            format!("{}{items}{}", &xml[..close], &xml[close..])
        }
        // Schema order: ... sldSz, notesSz, smartTags, embeddedFontLst.
        None => insert_after_first(
            &xml,
            &["smartTags", "notesSz"],
            &format!("<{p}embeddedFontLst>{items}</{p}embeddedFontLst>"),
        )?,
    };
    pkg.put(presentation, set_root_attr(&xml, "embedTrueTypeFonts", "1"));
    Ok(())
}

fn write_slide_list(
    pkg: &mut Package,
    presentation: &str,
    rids: &[String],
) -> Result<(), RenderError> {
    let xml = pkg
        .get_str(presentation)
        .ok_or_else(|| RenderError::Template(format!("{presentation} is missing")))?;
    let (p, decl, r) = prefixes(&xml);
    let items: String = rids
        .iter()
        .enumerate()
        .map(|(i, rid)| format!("<{p}sldId id=\"{}\" {r}id=\"{}\"/>", 256 + i, esc(rid)))
        .collect();
    // Schema order: sldMasterIdLst, notesMasterIdLst, handoutMasterIdLst,
    // sldIdLst - the list goes after the last of the three present.
    let xml = insert_after_first(
        &xml,
        &["handoutMasterIdLst", "notesMasterIdLst", "sldMasterIdLst"],
        &format!("<{p}sldIdLst{decl}>{items}</{p}sldIdLst>"),
    )?;
    pkg.put(presentation, xml);
    Ok(())
}

// ---- Speaker notes ----------------------------------------------------------

/// The template's notes master, or a minimal one on a copy of the slide
/// master's theme: notes slides cannot exist without a notes master.
fn ensure_notes_master(pkg: &mut Package, tpl: &Template) -> Result<String, RenderError> {
    let presentation = &tpl.presentation;
    if let Some(existing) = pkg.related_part(presentation, REL_NOTES_MASTER) {
        if pkg.contains(&existing) {
            return Ok(existing);
        }
    }
    let theme = pkg
        .related_part(&tpl.info.layouts[0].master, REL_THEME)
        .and_then(|t| pkg.get(&t).map(<[u8]>::to_vec))
        .ok_or_else(|| RenderError::Template("the slide master has no theme".into()))?;
    let theme_part = pkg.free_name("ppt/theme/theme", "xml");
    pkg.put(&theme_part, theme);
    pkg.set_override(&theme_part, CT_THEME);

    let part = pkg.free_name("ppt/notesMasters/notesMaster", "xml");
    pkg.put(
        &part,
        notes_master_xml(tpl.info.slide_width_emu, tpl.info.slide_height_emu),
    );
    pkg.set_override(&part, CT_NOTES_MASTER);
    pkg.add_relationship(&part, REL_THEME, &relative_target(&part, &theme_part));
    let rid = pkg.add_relationship(
        presentation,
        REL_NOTES_MASTER,
        &relative_target(presentation, &part),
    );

    let xml = pkg
        .get_str(presentation)
        .ok_or_else(|| RenderError::Template(format!("{presentation} is missing")))?;
    let (p, decl, r) = prefixes(&xml);
    let xml = insert_after_first(
        &xml,
        &["sldMasterIdLst"],
        &format!(
            "<{p}notesMasterIdLst{decl}><{p}notesMasterId {r}id=\"{}\"/></{p}notesMasterIdLst>",
            esc(&rid)
        ),
    )?;
    pkg.put(presentation, xml);
    Ok(part)
}

fn notes_master_xml(sw: i64, sh: i64) -> String {
    let img_w: i64 = 5_486_400;
    let img_h = img_w * sh / sw.max(1);
    let img_y: i64 = 685_800;
    let body_y = img_y + img_h + 342_900;
    let body_h = (9_144_000 - body_y - 685_800).max(INCH);
    format!(
        "{XML_DECL}<p:notesMaster {NS}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>\
<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Slide Image Placeholder 1\"/><p:cNvSpPr><a:spLocks noGrp=\"1\" noRot=\"1\" noChangeAspect=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"sldImg\" idx=\"2\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"685800\" y=\"{img_y}\"/><a:ext cx=\"{img_w}\" cy=\"{img_h}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln w=\"12700\"><a:solidFill><a:prstClr val=\"black\"/></a:solidFill></a:ln></p:spPr></p:sp>\
<p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Notes Placeholder 2\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" sz=\"quarter\" idx=\"3\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"685800\" y=\"{body_y}\"/><a:ext cx=\"5486400\" cy=\"{body_h}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr vert=\"horz\" lIns=\"91440\" tIns=\"45720\" rIns=\"91440\" bIns=\"45720\" rtlCol=\"0\"/><a:lstStyle/><a:p><a:endParaRPr lang=\"pl-PL\"/></a:p></p:txBody></p:sp>\
</p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
<p:notesStyle><a:lvl1pPr marL=\"0\" algn=\"l\" defTabSz=\"914400\" rtl=\"0\" eaLnBrk=\"1\" latinLnBrk=\"0\" hangingPunct=\"1\"><a:defRPr sz=\"1200\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+mn-lt\"/><a:ea typeface=\"+mn-ea\"/><a:cs typeface=\"+mn-cs\"/></a:defRPr></a:lvl1pPr></p:notesStyle></p:notesMaster>"
    )
}

fn add_notes_slide(pkg: &mut Package, slide: &str, master: &str, notes: &str, ctx: &RenderContext) {
    let part = pkg.free_name("ppt/notesSlides/notesSlide", "xml");
    let lang = ctx.brand.lang_tag();
    let paras: String = notes
        .lines()
        .map(|line| {
            para_xml(
                &Para {
                    kind: ParaKind::Bare,
                    runs: inline_runs(line),
                },
                lang,
                &TextStyle::default(),
            )
        })
        .collect();
    pkg.put(
        &part,
        format!(
            "{XML_DECL}<p:notes {NS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>\
<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Slide Image Placeholder 1\"/><p:cNvSpPr><a:spLocks noGrp=\"1\" noRot=\"1\" noChangeAspect=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"sldImg\"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>\
<p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Notes Placeholder 2\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{}</p:txBody></p:sp>\
</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>",
            if paras.is_empty() { "<a:p/>".to_string() } else { paras }
        ),
    );
    pkg.set_override(&part, CT_NOTES_SLIDE);
    pkg.add_relationship(&part, REL_NOTES_MASTER, &relative_target(&part, master));
    pkg.add_relationship(&part, REL_SLIDE, &relative_target(&part, slide));
    pkg.add_relationship(slide, REL_NOTES_SLIDE, &relative_target(slide, &part));
}

// ---- Document properties ----------------------------------------------------

/// Fresh core and extended properties: the template's own carry its
/// author, its slide titles and counts, none of which describe this deck.
fn write_doc_props(
    pkg: &mut Package,
    spec: &DocumentSpec,
    ctx: &RenderContext,
    slides: usize,
    notes: usize,
) {
    write_core_props(pkg, spec, ctx);

    let app = match pkg.related_part("", REL_EXTENDED_PROPERTIES) {
        Some(part) => part,
        None => {
            pkg.add_relationship("", REL_EXTENDED_PROPERTIES, "docProps/app.xml");
            "docProps/app.xml".into()
        }
    };
    let company = if ctx.brand.company_name.trim().is_empty() {
        String::new()
    } else {
        format!("<Company>{}</Company>", esc(&ctx.brand.company_name))
    };
    pkg.put(
        &app,
        format!(
            "{XML_DECL}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\" xmlns:vt=\"http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes\">{company}<Slides>{slides}</Slides><Notes>{notes}</Notes><HiddenSlides>0</HiddenSlides><Application>TentaFlow</Application></Properties>"
        ),
    );
    pkg.set_override(&app, CT_APP);
}

// ---- Pagination -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum ParaKind {
    /// No paragraph properties: titles and notes inherit everything.
    Bare,
    Plain,
    Bullet,
    Numbered,
    Heading,
    Quote,
    Source,
    Kpi,
}

#[derive(Debug, Clone)]
struct Para {
    kind: ParaKind,
    runs: Vec<Run>,
}

impl Para {
    fn new(kind: ParaKind, text: &str) -> Self {
        Self {
            kind,
            runs: inline_runs(text),
        }
    }

    fn chars(&self) -> usize {
        self.runs.iter().map(|r| r.text.chars().count()).sum()
    }

    fn units(&self, chars_per_line: usize) -> usize {
        self.chars().div_ceil(chars_per_line.max(1)).max(1)
    }
}

fn paragraphs(block: &Block) -> Vec<Para> {
    let forced = |text: &str, kind: ParaKind, bold: bool, italic: bool| Para {
        kind,
        runs: inline_runs(text)
            .into_iter()
            .map(|r| Run {
                bold: r.bold || bold,
                italic: r.italic || italic,
                ..r
            })
            .collect(),
    };
    match block {
        Block::Heading { text, .. } => vec![forced(text, ParaKind::Heading, true, false)],
        Block::Paragraph { text } => text
            .split("\n\n")
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| Para::new(ParaKind::Plain, t))
            .collect(),
        Block::List { items, ordered } => items
            .iter()
            .map(|i| {
                Para::new(
                    if *ordered {
                        ParaKind::Numbered
                    } else {
                        ParaKind::Bullet
                    },
                    i,
                )
            })
            .collect(),
        Block::Kpis(kpis) => kpis
            .iter()
            .map(|k| {
                let mut runs = vec![
                    Run {
                        text: k.value.clone(),
                        bold: true,
                        italic: false,
                    },
                    Run {
                        text: format!(" - {}", k.label),
                        bold: false,
                        italic: false,
                    },
                ];
                if let Some(note) = k.note.as_ref().filter(|n| !n.trim().is_empty()) {
                    runs.push(Run {
                        text: format!(" ({note})"),
                        bold: false,
                        italic: true,
                    });
                }
                Para {
                    kind: ParaKind::Kpi,
                    runs,
                }
            })
            .collect(),
        Block::Quote { text, source } => {
            let mut out = vec![forced(text, ParaKind::Quote, false, true)];
            if let Some(source) = source.as_ref().filter(|s| !s.trim().is_empty()) {
                out.push(Para::new(ParaKind::Source, &format!("- {source}")));
            }
            out
        }
        Block::Table(_) | Block::Chart(_) | Block::PageBreak | Block::Toc => Vec::new(),
    }
}

enum Visual<'a> {
    Table {
        table: &'a Table,
        rows: Range<usize>,
        totals: bool,
    },
    Chart(&'a Chart),
}

impl Visual<'_> {
    fn caption(&self) -> Option<&str> {
        match self {
            Visual::Table { table, .. } => table.caption.as_deref(),
            Visual::Chart(chart) => chart.caption.as_deref(),
        }
        .filter(|c| !c.trim().is_empty())
    }
}

/// What one text area of a slide holds: text, then at most one table or
/// chart under it.
#[derive(Default)]
struct Column<'a> {
    paras: Vec<Para>,
    visual: Option<Visual<'a>>,
}

impl Column<'_> {
    fn is_empty(&self) -> bool {
        self.paras.is_empty() && self.visual.is_none()
    }
}

struct Page<'a> {
    role: SlideRole,
    layout: usize,
    title: String,
    subtitle: Option<String>,
    columns: Vec<Column<'a>>,
    notes: Option<&'a str>,
}

/// Cuts blocks into slide-sized columns: a text budget per slide, one
/// table or chart per slide, long tables in `TABLE_ROWS` slices (header on
/// each). Never empty.
fn chunk_blocks<'a>(
    blocks: impl IntoIterator<Item = &'a Block>,
    chars_per_line: usize,
) -> Vec<Column<'a>> {
    let mut out: Vec<Column<'a>> = Vec::new();
    let mut cur = Column::default();
    let mut units = 0usize;
    let flush = |cur: &mut Column<'a>, units: &mut usize, out: &mut Vec<Column<'a>>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
        *units = 0;
    };
    for block in blocks {
        match block {
            Block::Table(table) => {
                let total = table.rows.len();
                let mut start = 0;
                loop {
                    if cur.visual.is_some() || units > TEXT_UNITS_WITH_VISUAL {
                        flush(&mut cur, &mut units, &mut out);
                    }
                    let end = (start + TABLE_ROWS).min(total);
                    cur.visual = Some(Visual::Table {
                        table,
                        rows: start..end,
                        totals: table.totals && end == total,
                    });
                    start = end;
                    if start >= total {
                        break;
                    }
                }
            }
            Block::Chart(chart) => {
                if cur.visual.is_some() || units > TEXT_UNITS_WITH_VISUAL {
                    flush(&mut cur, &mut units, &mut out);
                }
                cur.visual = Some(Visual::Chart(chart));
            }
            Block::PageBreak => flush(&mut cur, &mut units, &mut out),
            Block::Toc => {}
            other => {
                for para in paragraphs(other) {
                    let u = para.units(chars_per_line);
                    if cur.visual.is_some() || (units + u > TEXT_UNITS && !cur.paras.is_empty()) {
                        flush(&mut cur, &mut units, &mut out);
                    }
                    units += u;
                    cur.paras.push(para);
                }
            }
        }
    }
    flush(&mut cur, &mut units, &mut out);
    if out.is_empty() {
        out.push(Column::default());
    }
    out
}

fn is_visual(block: &Block) -> bool {
    matches!(block, Block::Table(_) | Block::Chart(_))
}

fn paginate<'a>(
    spec: &'a DocumentSpec,
    ctx: &RenderContext,
    tpl: &Template,
    layout_of: &[usize; 7],
) -> Vec<Page<'a>> {
    let layouts = &tpl.info.layouts;
    let (sw, sh) = (tpl.info.slide_width_emu, tpl.info.slide_height_emu);
    let continued = continued_word(&ctx.brand.locale);
    let chars_per_line = |layout: usize, columns: usize| -> usize {
        let areas = layouts[layout].content_areas();
        let w = match (columns, areas.as_slice()) {
            (2, [a, b, ..]) => a.w.min(b.w),
            (_, [a, ..]) => a.w,
            _ => free_area(&layouts[layout], sw, sh).w,
        };
        ((w as f64 / EMU_PER_PT as f64 - 14.4) / (tpl.body_pt * 0.5)).max(12.0) as usize
    };
    let mut pages: Vec<Page<'a>> = Vec::new();
    let content_pages = |pages: &mut Vec<Page<'a>>,
                         role: SlideRole,
                         title: &str,
                         first_continued: bool,
                         blocks: Vec<&'a Block>,
                         lead: Option<Para>,
                         notes: Option<&'a str>| {
        let layout = layout_of[role_slot(role)];
        let mut cols = chunk_blocks(blocks, chars_per_line(layout, 1));
        if let Some(lead) = lead {
            cols[0].paras.insert(0, lead);
        }
        for (i, col) in cols.into_iter().enumerate() {
            pages.push(Page {
                role,
                layout,
                title: if i == 0 && !first_continued {
                    title.to_string()
                } else {
                    format!("{title} {continued}")
                },
                subtitle: None,
                columns: vec![col],
                notes: if i == 0 { notes } else { None },
            });
        }
    };

    if spec.slides.is_empty() {
        // A deck asked for with document blocks: a title slide, then one
        // slide per top-level heading.
        pages.push(Page {
            role: SlideRole::Title,
            layout: layout_of[role_slot(SlideRole::Title)],
            title: spec.title.clone(),
            subtitle: spec.subtitle.clone(),
            columns: Vec::new(),
            notes: None,
        });
        let mut title = spec.title.clone();
        let mut group: Vec<&'a Block> = Vec::new();
        for block in &spec.blocks {
            if let Block::Heading { level, text } = block {
                if *level <= 2 {
                    if !group.is_empty() {
                        content_pages(
                            &mut pages,
                            SlideRole::Content,
                            &title,
                            false,
                            std::mem::take(&mut group),
                            None,
                            None,
                        );
                    }
                    title = text.clone();
                    continue;
                }
            }
            group.push(block);
        }
        if !group.is_empty() {
            content_pages(
                &mut pages,
                SlideRole::Content,
                &title,
                false,
                group,
                None,
                None,
            );
        }
        return pages;
    }

    for slide in &spec.slides {
        let notes = slide.notes.as_deref().filter(|n| !n.trim().is_empty());
        let all: Vec<&'a Block> = slide.blocks.iter().chain(slide.right.iter()).collect();
        match slide.role {
            SlideRole::Title | SlideRole::Section | SlideRole::Closing => {
                let text: Vec<Para> = all
                    .iter()
                    .filter(|b| !is_visual(b))
                    .flat_map(|b| paragraphs(b))
                    .collect();
                pages.push(Page {
                    role: slide.role,
                    layout: layout_of[role_slot(slide.role)],
                    title: slide.title.clone(),
                    subtitle: slide.subtitle.clone(),
                    columns: vec![Column {
                        paras: text,
                        visual: None,
                    }],
                    notes,
                });
                let visuals: Vec<&'a Block> = all.into_iter().filter(|b| is_visual(b)).collect();
                if !visuals.is_empty() {
                    content_pages(
                        &mut pages,
                        SlideRole::Content,
                        &slide.title,
                        true,
                        visuals,
                        None,
                        None,
                    );
                }
            }
            SlideRole::Content | SlideRole::Chart | SlideRole::Table => {
                let lead = slide
                    .subtitle
                    .as_deref()
                    .map(|s| Para::new(ParaKind::Plain, s));
                content_pages(
                    &mut pages,
                    slide.role,
                    &slide.title,
                    false,
                    all,
                    lead,
                    notes,
                );
            }
            SlideRole::TwoColumns => {
                let layout = layout_of[role_slot(SlideRole::TwoColumns)];
                let lead = slide
                    .subtitle
                    .as_deref()
                    .map(|s| Para::new(ParaKind::Plain, s));
                if layouts[layout].content_areas().len() < 2 {
                    // No two-column layout: the columns stack in one area.
                    content_pages(
                        &mut pages,
                        SlideRole::TwoColumns,
                        &slide.title,
                        false,
                        all,
                        lead,
                        notes,
                    );
                    continue;
                }
                let cpl = chars_per_line(layout, 2);
                let mut left = chunk_blocks(&slide.blocks, cpl);
                let right = chunk_blocks(&slide.right, cpl);
                if let Some(lead) = lead {
                    left[0].paras.insert(0, lead);
                }
                let n = left.len().max(right.len());
                let mut left = left.into_iter();
                let mut right = right.into_iter();
                for i in 0..n {
                    pages.push(Page {
                        role: SlideRole::TwoColumns,
                        layout,
                        title: if i == 0 {
                            slide.title.clone()
                        } else {
                            format!("{} {continued}", slide.title)
                        },
                        subtitle: None,
                        columns: vec![
                            left.next().unwrap_or_default(),
                            right.next().unwrap_or_default(),
                        ],
                        notes: if i == 0 { notes } else { None },
                    });
                }
            }
        }
    }
    pages
}

/// Where content goes on a layout without a content placeholder: under the
/// title, above the footer placeholders.
fn free_area(layout: &LayoutInfo, sw: i64, sh: i64) -> Rect {
    let title = layout
        .placeholders
        .iter()
        .find(|p| p.kind == "title" && p.w > 0 && p.h > 0);
    let x = title.map(|t| t.x).unwrap_or(sw / 16);
    let w = title.map(|t| t.w).unwrap_or(sw - 2 * x);
    let top = title.map(|t| t.y + t.h + INCH / 10).unwrap_or(sh / 6);
    let bottom = layout
        .placeholders
        .iter()
        .filter(|p| matches!(p.ph_type.as_str(), "dt" | "ftr" | "sldNum") && p.h > 0 && p.y > top)
        .map(|p| p.y)
        .min()
        .unwrap_or(sh - sh / 12)
        - INCH / 10;
    Rect {
        x,
        y: top,
        w,
        h: (bottom - top).max(sh / 4),
    }
}

// ---- Slide content ----------------------------------------------------------

#[derive(Default)]
struct TextStyle<'s> {
    /// Hundredths of a point; `None` inherits.
    size: Option<u32>,
    color: Option<&'s str>,
    bold: bool,
    italic: bool,
}

fn page_shapes(
    pkg: &mut Package,
    part: &str,
    page: &Page,
    tpl: &Template,
    ctx: &RenderContext,
    footer: &str,
    number: usize,
) -> Result<String, RenderError> {
    let layout = &tpl.info.layouts[page.layout];
    let (sw, sh) = (tpl.info.slide_width_emu, tpl.info.slide_height_emu);
    let lang = ctx.brand.lang_tag();
    let mut out = String::new();
    let mut id = 2u32;

    let title = [Para::new(ParaKind::Bare, &page.title)];
    match layout.placeholder(&["ctrTitle", "title"]) {
        Some(ph) => {
            let scale = font_scale(&title, ph.rect(), tpl.title_pt);
            out.push_str(&placeholder_sp(
                next(&mut id),
                "Title",
                ph,
                None,
                &text_body(&title, lang, scale, &TextStyle::default(), false),
            ));
        }
        None => {
            let rect = Rect {
                x: sw / 16,
                y: sh / 18,
                w: sw - sw / 8,
                h: sh / 7,
            };
            let style = TextStyle {
                size: Some(2800),
                bold: true,
                ..TextStyle::default()
            };
            let scale = font_scale(&title, rect, 28.0);
            out.push_str(&text_box(
                next(&mut id),
                rect,
                &text_body(&title, lang, scale, &style, true),
            ));
        }
    }

    if matches!(
        page.role,
        SlideRole::Title | SlideRole::Section | SlideRole::Closing
    ) {
        let mut paras: Vec<Para> = page
            .subtitle
            .iter()
            .map(|s| Para::new(ParaKind::Plain, s))
            .collect();
        paras.extend(page.columns.iter().flat_map(|c| c.paras.iter().cloned()));
        if !paras.is_empty() {
            let ph = layout
                .placeholder(&["subTitle"])
                .or_else(|| layout.largest_text())
                .filter(|p| p.w > 0 && p.h > 0);
            match ph {
                Some(ph) => {
                    let scale = font_scale(&paras, ph.rect(), tpl.body_pt);
                    out.push_str(&placeholder_sp(
                        next(&mut id),
                        "Subtitle",
                        ph,
                        None,
                        &text_body(&paras, lang, scale, &TextStyle::default(), false),
                    ));
                }
                None => {
                    let rect = free_area(layout, sw, sh);
                    let style = TextStyle {
                        size: Some(2000),
                        ..TextStyle::default()
                    };
                    let scale = font_scale(&paras, rect, 20.0);
                    out.push_str(&text_box(
                        next(&mut id),
                        rect,
                        &text_body(&paras, lang, scale, &style, true),
                    ));
                }
            }
        }
    } else {
        let areas = layout.content_areas();
        let slots: Vec<(Rect, Option<&PlaceholderBox>)> =
            if page.columns.len() == 2 && areas.len() >= 2 {
                let mut two = vec![areas[0], areas[1]];
                two.sort_by_key(|p| p.x);
                two.into_iter()
                    .map(|p| (p.rect(), p.holds_text().then_some(p)))
                    .collect()
            } else {
                match areas.first() {
                    Some(p) => vec![(p.rect(), p.holds_text().then_some(*p))],
                    None => vec![(free_area(layout, sw, sh), None)],
                }
            };
        for (column, (rect, ph)) in page.columns.iter().zip(slots) {
            column_shapes(&mut out, &mut id, pkg, part, column, rect, ph, tpl, ctx)?;
        }
    }

    if page.role != SlideRole::Title {
        if !footer.is_empty() {
            if let Some(ph) = layout.placeholder(&["ftr"]) {
                let para = Para::new(ParaKind::Bare, footer);
                out.push_str(&placeholder_sp(
                    next(&mut id),
                    "Footer",
                    ph,
                    None,
                    &format!(
                        "<p:txBody><a:bodyPr/><a:lstStyle/>{}</p:txBody>",
                        para_xml(&para, lang, &TextStyle::default())
                    ),
                ));
            }
        }
        if let Some(ph) = layout.placeholder(&["sldNum"]) {
            out.push_str(&placeholder_sp(
                next(&mut id),
                "Slide Number",
                ph,
                None,
                &format!(
                    "<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:fld id=\"{SLIDE_NUMBER_FIELD}\" type=\"slidenum\"><a:rPr lang=\"{lang}\"/><a:t>{number}</a:t></a:fld></a:p></p:txBody>"
                ),
            ));
        }
    }
    Ok(out)
}

fn next(id: &mut u32) -> u32 {
    let current = *id;
    *id += 1;
    current
}

#[allow(clippy::too_many_arguments)]
fn column_shapes(
    out: &mut String,
    id: &mut u32,
    pkg: &mut Package,
    part: &str,
    column: &Column,
    rect: Rect,
    ph: Option<&PlaceholderBox>,
    tpl: &Template,
    ctx: &RenderContext,
) -> Result<(), RenderError> {
    let lang = ctx.brand.lang_tag();
    let text = |out: &mut String, id: &mut u32, rect: Rect, moved: bool| match ph {
        Some(ph) => {
            let scale = font_scale(&column.paras, rect, tpl.body_pt);
            out.push_str(&placeholder_sp(
                next(id),
                "Content",
                ph,
                moved.then_some(rect),
                &text_body(&column.paras, lang, scale, &TextStyle::default(), false),
            ));
        }
        None => {
            let style = TextStyle {
                size: Some(1800),
                ..TextStyle::default()
            };
            let scale = font_scale(&column.paras, rect, 18.0);
            out.push_str(&text_box(
                next(id),
                rect,
                &text_body(&column.paras, lang, scale, &style, true),
            ));
        }
    };
    match (&column.visual, column.paras.is_empty()) {
        (None, true) => {}
        (None, false) => text(out, id, rect, false),
        (Some(visual), true) => visual_shapes(out, id, pkg, part, visual, rect, ctx)?,
        (Some(visual), false) => {
            let size = if ph.is_some() { tpl.body_pt } else { 18.0 };
            let need = (text_height_pt(&column.paras, rect.w, size) * EMU_PER_PT as f64) as i64;
            let text_h = need.clamp(rect.h * 18 / 100, rect.h * 45 / 100);
            let gap = INCH / 8;
            text(out, id, Rect { h: text_h, ..rect }, true);
            visual_shapes(
                out,
                id,
                pkg,
                part,
                visual,
                Rect {
                    y: rect.y + text_h + gap,
                    h: rect.h - text_h - gap,
                    ..rect
                },
                ctx,
            )?;
        }
    }
    Ok(())
}

fn visual_shapes(
    out: &mut String,
    id: &mut u32,
    pkg: &mut Package,
    part: &str,
    visual: &Visual,
    rect: Rect,
    ctx: &RenderContext,
) -> Result<(), RenderError> {
    let caption = visual.caption();
    let caption_h = if caption.is_some() { INCH * 2 / 5 } else { 0 };
    let area = Rect {
        h: (rect.h - caption_h).max(INCH),
        ..rect
    };
    let used_h = match visual {
        Visual::Chart(chart) => {
            let png = charts::render_png(chart, ctx, emu_to_pt(area.w), emu_to_pt(area.h))?;
            let rid = pkg.add_image(part, "ppt/media", &png);
            let alt = chart.title.clone().unwrap_or_default();
            out.push_str(&pic_xml(next(id), &rid, area, &alt));
            area.h
        }
        Visual::Table {
            table,
            rows,
            totals,
        } => {
            let (xml, height) = table_xml(next(id), table, rows, *totals, area, ctx);
            out.push_str(&xml);
            height
        }
    };
    if let Some(caption) = caption {
        let para = Para {
            kind: ParaKind::Plain,
            runs: inline_runs(caption),
        };
        let style = TextStyle {
            size: Some(1200),
            color: Some(MUTED),
            italic: true,
            ..TextStyle::default()
        };
        let cap_rect = Rect {
            y: area.y + used_h + INCH / 20,
            h: caption_h,
            ..area
        };
        out.push_str(&text_box(
            next(id),
            cap_rect,
            &text_body(&[para], ctx.brand.lang_tag(), None, &style, true),
        ));
    }
    Ok(())
}

fn emu_to_pt(emu: i64) -> f64 {
    emu as f64 / EMU_PER_PT as f64
}

/// Estimated height (pt) of paragraphs at `size_pt` in a box `width` wide:
/// an average glyph of half an em, 1.2 line height, 6 pt between
/// paragraphs, default insets.
fn text_height_pt(paras: &[Para], width: i64, size_pt: f64) -> f64 {
    let usable = (emu_to_pt(width) - 14.4).max(36.0);
    let per_line = (usable / (size_pt * 0.5)).max(1.0);
    paras
        .iter()
        .map(|p| {
            let indent = match p.kind {
                ParaKind::Bullet | ParaKind::Numbered => 3.0,
                _ => 0.0,
            };
            let lines = ((p.chars() as f64 + indent) / per_line).ceil().max(1.0);
            lines * size_pt * 1.2 + 6.0
        })
        .sum::<f64>()
        + 7.2
}

/// The `normAutofit` font scale (1000ths of a percent) PowerPoint would
/// apply. PowerPoint computes it only while editing, so a deck that is just
/// opened shows overflowing text unless the file carries it.
fn font_scale(paras: &[Para], rect: Rect, size_pt: f64) -> Option<u32> {
    if rect.h <= 0 || rect.w <= 0 {
        return None;
    }
    let available = emu_to_pt(rect.h);
    if text_height_pt(paras, rect.w, size_pt) <= available {
        return None;
    }
    let mut scale = 1.0;
    while scale > 0.4 {
        scale -= 0.025;
        if text_height_pt(paras, rect.w, size_pt * scale) <= available {
            break;
        }
    }
    Some((scale.max(0.4) * 1000.0).round() as u32 * 100)
}

fn text_body(
    paras: &[Para],
    lang: &str,
    scale: Option<u32>,
    style: &TextStyle,
    text_box: bool,
) -> String {
    let autofit = match scale {
        Some(s) if s < 80_000 => {
            format!("<a:normAutofit fontScale=\"{s}\" lnSpcReduction=\"10000\"/>")
        }
        Some(s) => format!("<a:normAutofit fontScale=\"{s}\"/>"),
        None => "<a:normAutofit/>".into(),
    };
    let attrs = if text_box {
        " wrap=\"square\" rtlCol=\"0\""
    } else {
        ""
    };
    let mut body: String = paras.iter().map(|p| para_xml(p, lang, style)).collect();
    if body.is_empty() {
        body = "<a:p/>".into();
    }
    format!("<p:txBody><a:bodyPr{attrs}>{autofit}</a:bodyPr><a:lstStyle/>{body}</p:txBody>")
}

fn para_xml(p: &Para, lang: &str, style: &TextStyle) -> String {
    let ppr = match p.kind {
        ParaKind::Bare => "",
        ParaKind::Plain => "<a:pPr marL=\"0\" indent=\"0\"><a:buNone/></a:pPr>",
        ParaKind::Bullet => {
            "<a:pPr marL=\"285750\" indent=\"-285750\"><a:buFont typeface=\"Arial\"/><a:buChar char=\"&#8226;\"/></a:pPr>"
        }
        ParaKind::Numbered => {
            "<a:pPr marL=\"342900\" indent=\"-342900\"><a:buFont typeface=\"+mj-lt\"/><a:buAutoNum type=\"arabicPeriod\"/></a:pPr>"
        }
        ParaKind::Heading => {
            "<a:pPr marL=\"0\" indent=\"0\"><a:spcBef><a:spcPts val=\"1200\"/></a:spcBef><a:buNone/></a:pPr>"
        }
        ParaKind::Quote => "<a:pPr marL=\"457200\" indent=\"0\"><a:buNone/></a:pPr>",
        ParaKind::Source => "<a:pPr marL=\"457200\" indent=\"0\" algn=\"r\"><a:buNone/></a:pPr>",
        ParaKind::Kpi => {
            "<a:pPr marL=\"0\" indent=\"0\"><a:spcBef><a:spcPts val=\"900\"/></a:spcBef><a:buNone/></a:pPr>"
        }
    };
    let mut runs = String::new();
    for run in &p.runs {
        for (i, piece) in run.text.split('\n').enumerate() {
            if i > 0 {
                runs.push_str(&format!("<a:br><a:rPr lang=\"{lang}\"/></a:br>"));
            }
            if !piece.is_empty() {
                runs.push_str(&run_xml(
                    piece,
                    lang,
                    &TextStyle {
                        bold: style.bold || run.bold,
                        italic: style.italic || run.italic,
                        ..*style
                    },
                ));
            }
        }
    }
    let end = if runs.is_empty() {
        format!("<a:endParaRPr lang=\"{lang}\"{}/>", size_attr(style.size))
    } else {
        String::new()
    };
    format!("<a:p>{ppr}{runs}{end}</a:p>")
}

fn size_attr(size: Option<u32>) -> String {
    size.map(|s| format!(" sz=\"{s}\"")).unwrap_or_default()
}

fn run_xml(text: &str, lang: &str, style: &TextStyle) -> String {
    let fill = style
        .color
        .map(|c| format!("<a:solidFill><a:srgbClr val=\"{c}\"/></a:solidFill>"))
        .unwrap_or_default();
    format!(
        "<a:r><a:rPr lang=\"{lang}\"{}{}{} dirty=\"0\">{fill}</a:rPr><a:t>{}</a:t></a:r>",
        size_attr(style.size),
        if style.bold { " b=\"1\"" } else { "" },
        if style.italic { " i=\"1\"" } else { "" },
        esc(text)
    )
}

fn xfrm(rect: Rect) -> String {
    format!(
        "<a:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm>",
        rect.x,
        rect.y,
        rect.w.max(0),
        rect.h.max(0)
    )
}

/// A slide shape filling a layout placeholder; geometry is inherited unless
/// `moved` says otherwise.
fn placeholder_sp(
    id: u32,
    name: &str,
    ph: &PlaceholderBox,
    moved: Option<Rect>,
    body: &str,
) -> String {
    let mut tag = String::from("<p:ph");
    if ph.ph_type != "obj" {
        tag.push_str(&format!(" type=\"{}\"", esc(&ph.ph_type)));
    }
    if let Some(idx) = ph.idx.filter(|i| *i != 0) {
        tag.push_str(&format!(" idx=\"{idx}\""));
    }
    tag.push_str("/>");
    let sp_pr = moved.map(xfrm).unwrap_or_default();
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name} {id}\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr>{tag}</p:nvPr></p:nvSpPr><p:spPr>{sp_pr}</p:spPr>{body}</p:sp>"
    )
}

fn text_box(id: u32, rect: Rect, body: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"TextBox {id}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>{body}</p:sp>",
        xfrm(rect)
    )
}

fn pic_xml(id: u32, rid: &str, rect: Rect, alt: &str) -> String {
    format!(
        "<p:pic><p:nvPicPr><p:cNvPr id=\"{id}\" name=\"Picture {id}\" descr=\"{}\"/><p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
        esc(alt),
        esc(rid),
        xfrm(rect)
    )
}

fn rect_sp(id: u32, name: &str, rect: Rect, fill: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/><p:cNvSpPr/><p:nvPr userDrawn=\"1\"/></p:nvSpPr><p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val=\"{fill}\"/></a:solidFill><a:ln><a:noFill/></a:ln></p:spPr></p:sp>",
        xfrm(rect)
    )
}

fn line(tag: &str, color: Option<(&str, i64)>) -> String {
    match color {
        Some((c, w)) => format!(
            "<a:{tag} w=\"{w}\"><a:solidFill><a:srgbClr val=\"{c}\"/></a:solidFill></a:{tag}>"
        ),
        None => format!("<a:{tag}><a:noFill/></a:{tag}>"),
    }
}

/// A native table: header in the brand color, zebra rows, numbers right
/// aligned in the brand's number format, an optional sum row. Returns the
/// XML and the height it takes.
fn table_xml(
    id: u32,
    table: &Table,
    rows: &Range<usize>,
    with_totals: bool,
    rect: Rect,
    ctx: &RenderContext,
) -> (String, i64) {
    let b = ctx.brand;
    let lang = b.lang_tag();
    let primary = ooxml_hex(&b.colors.primary);
    let zebra = ooxml_hex(&b.colors.table_fill);
    let text_color = ooxml_hex(&b.colors.text);
    let negative = ooxml_hex(&b.colors.negative);

    let weights = pdf::column_weights(table, b);
    let total_weight: f64 = weights.iter().sum::<f64>().max(1.0);
    let mut widths: Vec<i64> = weights
        .iter()
        .map(|w| (rect.w as f64 * w / total_weight) as i64)
        .collect();
    let used: i64 = widths.iter().sum();
    if let Some(last) = widths.last_mut() {
        *last += rect.w - used;
    }
    let sums = with_totals.then(|| pdf::totals(table));
    let n_rows = 1 + rows.len() + usize::from(sums.is_some());
    let base: f64 = match table.columns.len() {
        0..=4 => 14.0,
        5..=6 => 12.0,
        7..=9 => 10.0,
        _ => 9.0,
    };
    let fit = emu_to_pt(rect.h) / n_rows as f64 / 1.9;
    let size = base.min(fit).max(7.0);
    let row_h = (size * 1.9 * EMU_PER_PT as f64) as i64;
    let sz = (size * 100.0).round() as u32;

    let cell = |text: &str,
                right: bool,
                bold: bool,
                color: &str,
                fill: &str,
                top: Option<(&str, i64)>,
                bottom: Option<(&str, i64)>| {
        let algn = if right { "r" } else { "l" };
        let run = if text.is_empty() {
            format!("<a:endParaRPr lang=\"{lang}\" sz=\"{sz}\"/>")
        } else {
            run_xml(
                text,
                lang,
                &TextStyle {
                    size: Some(sz),
                    color: Some(color),
                    bold,
                    italic: false,
                },
            )
        };
        format!(
            "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr algn=\"{algn}\"/>{run}</a:p></a:txBody><a:tcPr marL=\"91440\" marR=\"91440\" marT=\"45720\" marB=\"45720\" anchor=\"ctr\">{}{}{}{}<a:solidFill><a:srgbClr val=\"{fill}\"/></a:solidFill></a:tcPr></a:tc>",
            line("lnL", None),
            line("lnR", None),
            line("lnT", top),
            line("lnB", bottom)
        )
    };
    let thin = Some((RULE, 6350));
    let strong = Some((primary.as_str(), 12700));

    let mut xml = String::new();
    xml.push_str(&format!("<a:tr h=\"{row_h}\">"));
    for col in &table.columns {
        xml.push_str(&cell(
            &col.header,
            col.format.is_numeric(),
            true,
            WHITE,
            &primary,
            None,
            thin,
        ));
    }
    xml.push_str("</a:tr>");
    let last = rows.end;
    for r in rows.clone() {
        let row = &table.rows[r];
        let fill = if (r - rows.start) % 2 == 1 {
            zebra.as_str()
        } else {
            WHITE
        };
        let bottom = if sums.is_some() && r + 1 == last {
            strong
        } else {
            thin
        };
        xml.push_str(&format!("<a:tr h=\"{row_h}\">"));
        for (c, col) in table.columns.iter().enumerate() {
            let value = row.get(c).unwrap_or(&Cell::Empty);
            let color = match value {
                Cell::Number(n) if *n < 0.0 => negative.as_str(),
                _ => text_color.as_str(),
            };
            let right = matches!(value, Cell::Number(_)) || col.format.is_numeric();
            xml.push_str(&cell(
                &b.cell_text(value, col.format),
                right,
                false,
                color,
                fill,
                None,
                bottom,
            ));
        }
        xml.push_str("</a:tr>");
    }
    if let Some(sums) = &sums {
        xml.push_str(&format!("<a:tr h=\"{row_h}\">"));
        for (c, col) in table.columns.iter().enumerate() {
            let text = match sums.get(c).copied().flatten() {
                Some(v) => b.format_value(v, col.format),
                None if c == 0 => b.total_word().to_string(),
                None => String::new(),
            };
            xml.push_str(&cell(
                &text,
                col.format.is_numeric(),
                true,
                &text_color,
                WHITE,
                strong,
                thin,
            ));
        }
        xml.push_str("</a:tr>");
    }
    let grid: String = widths
        .iter()
        .map(|w| format!("<a:gridCol w=\"{w}\"/>"))
        .collect();
    let height = row_h * n_rows as i64;
    let frame = format!(
        "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{id}\" name=\"Table {id}\"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{height}\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr firstRow=\"1\" bandRow=\"1\"/><a:tblGrid>{grid}</a:tblGrid>{xml}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>",
        rect.x, rect.y, rect.w
    );
    (frame, height)
}

// ---- Brand package (no template) --------------------------------------------

const MASTER_ID: u64 = 2_147_483_648;
const TITLE_Y: i64 = 457_200;
const TITLE_H: i64 = 868_680;
const BODY_Y: i64 = 1_463_040;
const FOOTER_H: i64 = 320_040;
const FOOTER_Y: i64 = SLIDE_H - BAND_H - FOOTER_H - 91_440;
const BODY_H: i64 = FOOTER_Y - 91_440 - BODY_Y;
const CONTENT_W: i64 = SLIDE_W - 2 * MARGIN_X;

fn layout_names(locale: &str) -> [&'static str; 6] {
    match locale {
        "pl" => [
            "Slajd tytułowy",
            "Nagłówek sekcji",
            "Tytuł i zawartość",
            "Dwie zawartości",
            "Tylko tytuł",
            "Pusty",
        ],
        _ => [
            "Title Slide",
            "Section Header",
            "Title and Content",
            "Two Content",
            "Title Only",
            "Blank",
        ],
    }
}

/// An empty 16:9 presentation in the brand: theme colors and fonts from the
/// brand kit, a master with the bottom band, footer and slide number, and
/// the six layouts every role maps to. It looks like the PDF slides.
fn default_package(ctx: &RenderContext) -> Result<Package, RenderError> {
    let b = ctx.brand;
    let mut pkg = Package::new();
    pkg.ensure_default("rels", CT_RELS);
    pkg.ensure_default("xml", "application/xml");
    let presentation = "ppt/presentation.xml";
    pkg.add_relationship("", REL_OFFICE_DOCUMENT, presentation);
    pkg.put(
        presentation,
        format!(
            "{XML_DECL}<p:presentation {NS} saveSubsetFonts=\"1\"><p:sldMasterIdLst><p:sldMasterId id=\"{MASTER_ID}\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldSz cx=\"{SLIDE_W}\" cy=\"{SLIDE_H}\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/><p:defaultTextStyle><a:defPPr><a:defRPr lang=\"{lang}\"/></a:defPPr><a:lvl1pPr marL=\"0\" algn=\"l\" defTabSz=\"914400\" rtl=\"0\" eaLnBrk=\"1\" latinLnBrk=\"0\" hangingPunct=\"1\"><a:defRPr sz=\"1800\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+mn-lt\"/><a:ea typeface=\"+mn-ea\"/><a:cs typeface=\"+mn-cs\"/></a:defRPr></a:lvl1pPr></p:defaultTextStyle></p:presentation>",
            lang = b.lang_tag()
        ),
    );
    pkg.set_override(presentation, CT_PRESENTATION);

    let master = "ppt/slideMasters/slideMaster1.xml";
    let theme = "ppt/theme/theme1.xml";
    pkg.add_relationship(
        presentation,
        REL_SLIDE_MASTER,
        "slideMasters/slideMaster1.xml",
    );
    pkg.add_relationship(presentation, REL_THEME, "theme/theme1.xml");
    for (part, rel, ct, xml) in [
        ("ppt/presProps.xml", REL_PRES_PROPS, CT_PRES_PROPS, format!("{XML_DECL}<p:presentationPr {NS}/>")),
        (
            "ppt/viewProps.xml",
            REL_VIEW_PROPS,
            CT_VIEW_PROPS,
            format!("{XML_DECL}<p:viewPr {NS}><p:normalViewPr><p:restoredLeft sz=\"15620\"/><p:restoredTop sz=\"94660\"/></p:normalViewPr><p:gridSpacing cx=\"76200\" cy=\"76200\"/></p:viewPr>"),
        ),
        (
            "ppt/tableStyles.xml",
            REL_TABLE_STYLES,
            CT_TABLE_STYLES,
            format!("{XML_DECL}<a:tblStyleLst xmlns:a=\"{NS_A}\" def=\"{{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}}\"/>"),
        ),
    ] {
        pkg.put(part, xml);
        pkg.set_override(part, ct);
        pkg.add_relationship(presentation, rel, &relative_target(presentation, part));
    }
    pkg.put(theme, theme_xml(b));
    pkg.set_override(theme, CT_THEME);

    let names = layout_names(&b.locale);
    let mut layout_rids = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let part = format!("ppt/slideLayouts/slideLayout{}.xml", i + 1);
        pkg.add_relationship(&part, REL_SLIDE_MASTER, &relative_target(&part, master));
        let xml = layout_xml(i, name, &mut pkg, &part, ctx);
        pkg.put(&part, xml);
        pkg.set_override(&part, CT_SLIDE_LAYOUT);
        layout_rids.push(pkg.add_relationship(
            master,
            REL_SLIDE_LAYOUT,
            &relative_target(master, &part),
        ));
    }
    pkg.add_relationship(master, REL_THEME, &relative_target(master, theme));
    let logo = ctx.assets.logo_light.as_ref().map(|logo| {
        let (w, h) = logo_size(logo, 292_608, 1_645_920);
        let rid = pkg.add_image(master, "ppt/media", &logo.png);
        (rid, w, h)
    });
    pkg.put(master, master_xml(b, &layout_rids, logo));
    pkg.set_override(master, CT_SLIDE_MASTER);
    Ok(pkg)
}

/// Logo size in EMU within `max_h` x `max_w`, keeping its proportions.
fn logo_size(logo: &Logo, max_h: i64, max_w: i64) -> (i64, i64) {
    let (px_w, px_h) = if logo.width_px > 0 && logo.height_px > 0 {
        (logo.width_px, logo.height_px)
    } else {
        super::ooxml::png_size(&logo.png).unwrap_or((1, 1))
    };
    let ratio = px_w.max(1) as f64 / px_h.max(1) as f64;
    let mut h = max_h;
    let mut w = (h as f64 * ratio) as i64;
    if w > max_w {
        w = max_w;
        h = (w as f64 / ratio) as i64;
    }
    // Keep the size a whole number of pixels so viewers do not resample.
    (w - w % EMU_PER_PX, h - h % EMU_PER_PX)
}

fn theme_xml(b: &BrandKit) -> String {
    let c = |hex: &str| format!("<a:srgbClr val=\"{}\"/>", ooxml_hex(hex));
    let font = |face: &str| {
        format!(
            "<a:latin typeface=\"{}\" pitchFamily=\"34\" charset=\"0\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/>",
            esc(face)
        )
    };
    let fill = |mod_: &str| {
        format!("<a:solidFill><a:schemeClr val=\"phClr\">{mod_}</a:schemeClr></a:solidFill>")
    };
    format!(
        "{XML_DECL}<a:theme xmlns:a=\"{NS_A}\" name=\"{name}\"><a:themeElements><a:clrScheme name=\"{name}\">\
<a:dk1>{dk1}</a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1><a:dk2>{dk2}</a:dk2><a:lt2>{lt2}</a:lt2>\
<a:accent1>{a1}</a:accent1><a:accent2>{a2}</a:accent2><a:accent3>{a3}</a:accent3><a:accent4>{a4}</a:accent4><a:accent5>{a5}</a:accent5><a:accent6>{a6}</a:accent6>\
<a:hlink>{dk2}</a:hlink><a:folHlink>{a2}</a:folHlink></a:clrScheme>\
<a:fontScheme name=\"{name}\"><a:majorFont>{major}</a:majorFont><a:minorFont>{minor}</a:minorFont></a:fontScheme>\
<a:fmtScheme name=\"{name}\"><a:fillStyleLst>{f1}{f2}{f3}</a:fillStyleLst>\
<a:lnStyleLst><a:ln w=\"6350\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"12700\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst>\
<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
<a:bgFillStyleLst>{f1}{f2}{f3}</a:bgFillStyleLst></a:fmtScheme></a:themeElements><a:objectDefaults/><a:extraClrSchemeLst/></a:theme>",
        name = "Brand",
        dk1 = c(&b.colors.text),
        dk2 = c(&b.colors.primary),
        lt2 = c(&b.colors.table_fill),
        a1 = c(&b.colors.primary),
        a2 = c(&b.colors.accent),
        a3 = c(b.series_color(2)),
        a4 = c(b.series_color(3)),
        a5 = c(b.series_color(4)),
        a6 = c(b.series_color(5)),
        major = font(&b.heading_font),
        minor = font(&b.body_font),
        f1 = fill(""),
        f2 = fill("<a:tint val=\"50000\"/>"),
        f3 = fill("<a:shade val=\"80000\"/>"),
    )
}

/// A placeholder of a master or layout. `body_pr` is the whole `bodyPr`,
/// `lst_style` the inside of `lstStyle`, `text` the placeholder's sample
/// paragraph.
fn def_ph(
    id: u32,
    name: &str,
    ph: &str,
    rect: Option<Rect>,
    body_pr: &str,
    lst_style: &str,
    text: &str,
) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph {ph}/></p:nvPr></p:nvSpPr><p:spPr>{}</p:spPr><p:txBody>{body_pr}<a:lstStyle>{lst_style}</a:lstStyle>{text}</p:txBody></p:sp>",
        rect.map(|r| format!("{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>", xfrm(r)))
            .unwrap_or_default()
    )
}

fn level1(attrs: &str, run: &str) -> String {
    format!("<a:lvl1pPr{attrs}><a:buNone/><a:defRPr{run}</a:lvl1pPr>")
}

fn colored_run(attrs: &str, color: &str) -> String {
    format!("{attrs}><a:solidFill><a:srgbClr val=\"{color}\"/></a:solidFill></a:defRPr>")
}

fn empty_para(lang: &str) -> String {
    format!("<a:p><a:endParaRPr lang=\"{lang}\"/></a:p>")
}

fn footer_placeholders(first_id: u32, lang: &str) -> String {
    let body = "<a:bodyPr/>";
    format!(
        "{}{}{}",
        def_ph(first_id, "Date Placeholder", "type=\"dt\" sz=\"half\" idx=\"10\"", None, body, "", &empty_para(lang)),
        def_ph(first_id + 1, "Footer Placeholder", "type=\"ftr\" sz=\"quarter\" idx=\"11\"", None, body, "", &empty_para(lang)),
        def_ph(
            first_id + 2,
            "Slide Number Placeholder",
            "type=\"sldNum\" sz=\"quarter\" idx=\"12\"",
            None,
            body,
            "",
            &format!("<a:p><a:fld id=\"{SLIDE_NUMBER_FIELD}\" type=\"slidenum\"><a:rPr lang=\"{lang}\"/><a:t>&#8249;#&#8250;</a:t></a:fld></a:p>")
        ),
    )
}

fn layout_xml(
    index: usize,
    name: &str,
    pkg: &mut Package,
    part: &str,
    ctx: &RenderContext,
) -> String {
    let b = ctx.brand;
    let lang = b.lang_tag();
    let primary = ooxml_hex(&b.colors.primary);
    let accent = ooxml_hex(&b.colors.accent);
    let plain_body = "<a:bodyPr/>";
    let (kind, extra, shapes) = match index {
        0 => {
            let band_y: i64 = 1_874_520;
            let band_h: i64 = 2_651_760;
            let mut shapes = rect_sp(
                2,
                "Brand band",
                Rect {
                    x: 0,
                    y: band_y,
                    w: SLIDE_W,
                    h: band_h,
                },
                &primary,
            );
            shapes.push_str(&rect_sp(
                3,
                "Accent line",
                Rect {
                    x: MARGIN_X,
                    y: band_y + 320_040,
                    w: 1_440_000,
                    h: 50_800,
                },
                &accent,
            ));
            shapes.push_str(&rect_sp(
                4,
                "Bottom band",
                Rect {
                    x: 0,
                    y: SLIDE_H - BAND_H,
                    w: SLIDE_W,
                    h: BAND_H,
                },
                &primary,
            ));
            if let Some(logo) = ctx.assets.logo_light.as_ref() {
                let (w, h) = logo_size(logo, 640_080, 2_743_200);
                let rid = pkg.add_image(part, "ppt/media", &logo.png);
                shapes.push_str(&pic_xml(
                    5,
                    &rid,
                    Rect {
                        x: MARGIN_X,
                        y: (band_y - h) / 2,
                        w,
                        h,
                    },
                    &b.company_name,
                ));
            }
            shapes.push_str(&def_ph(
                6,
                "Title 1",
                "type=\"ctrTitle\"",
                Some(Rect {
                    x: MARGIN_X,
                    y: band_y + 457_200,
                    w: CONTENT_W,
                    h: 1_188_720,
                }),
                "<a:bodyPr anchor=\"b\"><a:normAutofit/></a:bodyPr>",
                &level1(" algn=\"l\"", &colored_run(" sz=\"4000\" b=\"1\"", WHITE)),
                &empty_para(lang),
            ));
            shapes.push_str(&def_ph(
                7,
                "Subtitle 2",
                "type=\"subTitle\" idx=\"1\"",
                Some(Rect {
                    x: MARGIN_X,
                    y: band_y + 1_737_360,
                    w: CONTENT_W,
                    h: 731_520,
                }),
                "<a:bodyPr anchor=\"t\"><a:normAutofit/></a:bodyPr>",
                &level1(
                    " marL=\"0\" indent=\"0\" algn=\"l\"",
                    &colored_run(" sz=\"2000\"", WHITE),
                ),
                &empty_para(lang),
            ));
            shapes.push_str(&footer_placeholders(8, lang));
            ("title", " showMasterSp=\"0\"", shapes)
        }
        1 => {
            let mut shapes = rect_sp(
                2,
                "Accent line",
                Rect {
                    x: MARGIN_X,
                    y: 2_286_000,
                    w: 1_440_000,
                    h: 50_800,
                },
                &accent,
            );
            shapes.push_str(&def_ph(
                3,
                "Title 1",
                "type=\"title\"",
                Some(Rect {
                    x: MARGIN_X,
                    y: 2_468_880,
                    w: CONTENT_W,
                    h: 1_188_720,
                }),
                "<a:bodyPr anchor=\"b\"><a:normAutofit/></a:bodyPr>",
                &level1("", " sz=\"3600\"/>"),
                &empty_para(lang),
            ));
            shapes.push_str(&def_ph(
                4,
                "Text Placeholder 2",
                "type=\"body\" idx=\"1\"",
                Some(Rect {
                    x: MARGIN_X,
                    y: 3_749_040,
                    w: CONTENT_W,
                    h: 914_400,
                }),
                "<a:bodyPr anchor=\"t\"><a:normAutofit/></a:bodyPr>",
                &level1(
                    " marL=\"0\" indent=\"0\"",
                    &colored_run(" sz=\"2000\"", MUTED),
                ),
                &empty_para(lang),
            ));
            shapes.push_str(&footer_placeholders(5, lang));
            ("secHead", "", shapes)
        }
        2 => {
            let mut shapes = def_ph(
                2,
                "Title 1",
                "type=\"title\"",
                None,
                plain_body,
                "",
                &empty_para(lang),
            );
            shapes.push_str(&def_ph(
                3,
                "Content Placeholder 2",
                "idx=\"1\"",
                None,
                plain_body,
                "",
                &empty_para(lang),
            ));
            shapes.push_str(&footer_placeholders(4, lang));
            ("obj", "", shapes)
        }
        3 => {
            let gap: i64 = 365_760;
            let half = (CONTENT_W - gap) / 2;
            let mut shapes = def_ph(
                2,
                "Title 1",
                "type=\"title\"",
                None,
                plain_body,
                "",
                &empty_para(lang),
            );
            shapes.push_str(&def_ph(
                3,
                "Content Placeholder 2",
                "sz=\"half\" idx=\"1\"",
                Some(Rect {
                    x: MARGIN_X,
                    y: BODY_Y,
                    w: half,
                    h: BODY_H,
                }),
                "<a:bodyPr><a:normAutofit/></a:bodyPr>",
                "",
                &empty_para(lang),
            ));
            shapes.push_str(&def_ph(
                4,
                "Content Placeholder 3",
                "sz=\"half\" idx=\"2\"",
                Some(Rect {
                    x: MARGIN_X + half + gap,
                    y: BODY_Y,
                    w: half,
                    h: BODY_H,
                }),
                "<a:bodyPr><a:normAutofit/></a:bodyPr>",
                "",
                &empty_para(lang),
            ));
            shapes.push_str(&footer_placeholders(5, lang));
            ("twoObj", "", shapes)
        }
        4 => {
            let mut shapes = def_ph(
                2,
                "Title 1",
                "type=\"title\"",
                None,
                plain_body,
                "",
                &empty_para(lang),
            );
            shapes.push_str(&footer_placeholders(3, lang));
            ("titleOnly", "", shapes)
        }
        _ => ("blank", "", footer_placeholders(2, lang)),
    };
    format!(
        "{XML_DECL}<p:sldLayout {NS} type=\"{kind}\" preserve=\"1\"{extra}><p:cSld name=\"{}\"><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>",
        esc(name)
    )
}

fn master_xml(b: &BrandKit, layout_rids: &[String], logo: Option<(String, i64, i64)>) -> String {
    let lang = b.lang_tag();
    let primary = ooxml_hex(&b.colors.primary);
    let mut shapes = rect_sp(
        2,
        "Bottom band",
        Rect {
            x: 0,
            y: SLIDE_H - BAND_H,
            w: SLIDE_W,
            h: BAND_H,
        },
        &primary,
    );
    if let Some((rid, w, h)) = &logo {
        shapes.push_str(&pic_xml(
            3,
            rid,
            Rect {
                x: SLIDE_W - MARGIN_X - w,
                y: 164_592,
                w: *w,
                h: *h,
            },
            &b.company_name,
        ));
    }
    shapes.push_str(&def_ph(
        4,
        "Title Placeholder 1",
        "type=\"title\"",
        Some(Rect { x: MARGIN_X, y: TITLE_Y, w: CONTENT_W, h: TITLE_H }),
        "<a:bodyPr vert=\"horz\" lIns=\"91440\" tIns=\"45720\" rIns=\"91440\" bIns=\"45720\" rtlCol=\"0\" anchor=\"b\"><a:normAutofit/></a:bodyPr>",
        "",
        &empty_para(lang),
    ));
    shapes.push_str(&def_ph(
        5,
        "Text Placeholder 2",
        "type=\"body\" idx=\"1\"",
        Some(Rect { x: MARGIN_X, y: BODY_Y, w: CONTENT_W, h: BODY_H }),
        "<a:bodyPr vert=\"horz\" lIns=\"91440\" tIns=\"45720\" rIns=\"91440\" bIns=\"45720\" rtlCol=\"0\"><a:normAutofit/></a:bodyPr>",
        "",
        &empty_para(lang),
    ));
    let small = |algn: &str| {
        level1(
            &format!(" algn=\"{algn}\""),
            &colored_run(" sz=\"900\"", MUTED),
        )
    };
    let footer_body = "<a:bodyPr vert=\"horz\" lIns=\"91440\" tIns=\"45720\" rIns=\"91440\" bIns=\"45720\" rtlCol=\"0\" anchor=\"ctr\"/>";
    shapes.push_str(&def_ph(
        6,
        "Date Placeholder 3",
        "type=\"dt\" sz=\"half\" idx=\"2\"",
        Some(Rect {
            x: 7_315_200,
            y: FOOTER_Y,
            w: 2_286_000,
            h: FOOTER_H,
        }),
        footer_body,
        &small("r"),
        &empty_para(lang),
    ));
    shapes.push_str(&def_ph(
        7,
        "Footer Placeholder 4",
        "type=\"ftr\" sz=\"quarter\" idx=\"3\"",
        Some(Rect {
            x: MARGIN_X,
            y: FOOTER_Y,
            w: 6_400_800,
            h: FOOTER_H,
        }),
        footer_body,
        &small("l"),
        &empty_para(lang),
    ));
    shapes.push_str(&def_ph(
        8,
        "Slide Number Placeholder 5",
        "type=\"sldNum\" sz=\"quarter\" idx=\"4\"",
        Some(Rect { x: SLIDE_W - MARGIN_X - 1_371_600, y: FOOTER_Y, w: 1_371_600, h: FOOTER_H }),
        footer_body,
        &small("r"),
        &format!("<a:p><a:fld id=\"{SLIDE_NUMBER_FIELD}\" type=\"slidenum\"><a:rPr lang=\"{lang}\"/><a:t>&#8249;#&#8250;</a:t></a:fld></a:p>"),
    ));
    let layout_ids: String = layout_rids
        .iter()
        .enumerate()
        .map(|(i, rid)| {
            format!(
                "<p:sldLayoutId id=\"{}\" r:id=\"{}\"/>",
                MASTER_ID + 1 + i as u64,
                esc(rid)
            )
        })
        .collect();
    let fonts = |major: bool| {
        let m = if major { "mj" } else { "mn" };
        format!("<a:latin typeface=\"+{m}-lt\"/><a:ea typeface=\"+{m}-ea\"/><a:cs typeface=\"+{m}-cs\"/>")
    };
    let body_level = |level: u8, mar: i64, size: u32| {
        format!(
            "<a:lvl{level}pPr marL=\"{mar}\" indent=\"-285750\" algn=\"l\" defTabSz=\"914400\" rtl=\"0\" eaLnBrk=\"1\" latinLnBrk=\"0\" hangingPunct=\"1\"><a:lnSpc><a:spcPct val=\"100000\"/></a:lnSpc><a:spcBef><a:spcPts val=\"600\"/></a:spcBef><a:buFont typeface=\"Arial\"/><a:buChar char=\"&#8226;\"/><a:defRPr sz=\"{size}\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill>{}</a:defRPr></a:lvl{level}pPr>",
            fonts(false)
        )
    };
    format!(
        "{XML_DECL}<p:sldMaster {NS}><p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"FFFFFF\"/></a:solidFill><a:effectLst/></p:bgPr></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld>\
<p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
<p:sldLayoutIdLst>{layout_ids}</p:sldLayoutIdLst><p:txStyles>\
<p:titleStyle><a:lvl1pPr algn=\"l\" defTabSz=\"914400\" rtl=\"0\" eaLnBrk=\"1\" latinLnBrk=\"0\" hangingPunct=\"1\"><a:lnSpc><a:spcPct val=\"90000\"/></a:lnSpc><a:spcBef><a:spcPct val=\"0\"/></a:spcBef><a:buNone/><a:defRPr sz=\"2800\" b=\"1\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"accent1\"/></a:solidFill>{title_fonts}</a:defRPr></a:lvl1pPr></p:titleStyle>\
<p:bodyStyle>{l1}{l2}</p:bodyStyle>\
<p:otherStyle><a:defPPr><a:defRPr lang=\"{lang}\"/></a:defPPr><a:lvl1pPr marL=\"0\" algn=\"l\" defTabSz=\"914400\" rtl=\"0\" eaLnBrk=\"1\" latinLnBrk=\"0\" hangingPunct=\"1\"><a:defRPr sz=\"1800\" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill>{body_fonts}</a:defRPr></a:lvl1pPr></p:otherStyle>\
</p:txStyles></p:sldMaster>",
        title_fonts = fonts(true),
        body_fonts = fonts(false),
        l1 = body_level(1, 285_750, 2000),
        l2 = body_level(2, 742_950, 1800),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::spec::{parse, Format};
    use crate::documents::Assets;
    use serde_json::json;

    fn sample_spec() -> DocumentSpec {
        let rows: Vec<serde_json::Value> = (1..=30)
            .map(|i| json!([format!("Oddział {i}"), 1000.0 * i as f64 - 4500.0, i * 3]))
            .collect();
        parse(
            &json!({
                "title": "Wyniki Bałtyk Logistics",
                "author": "Zespół analiz",
                "slides": [
                    {"role": "title", "title": "Wyniki kwartalne 2026", "subtitle": "Zarząd, grudzień 2026", "notes": "Powitanie i cel spotkania."},
                    {"role": "section", "title": "Sprzedaż", "subtitle": "Gdańsk, Gdynia, Szczecin"},
                    {"role": "content", "title": "Najważniejsze wnioski", "blocks": [
                        {"type": "paragraph", "text": "Przychody wzrosły o **12%** rok do roku, a koszty *spadły*."},
                        {"type": "list", "items": ["Żółć & gęś <znaczniki>", "Nowe magazyny w Łodzi"]},
                        {"type": "list", "ordered": true, "items": ["Pierwszy krok", "Drugi krok"]},
                        {"type": "kpis", "items": [{"label": "Przychód", "value": "4,1 mln zł"}, {"label": "Marża", "value": "18%", "note": "plan 16%"}]},
                        {"type": "quote", "text": "Logistyka to obietnica dotrzymana.", "source": "Prezes"}
                    ], "notes": "Podkreślić wzrost."},
                    {"role": "two_columns", "title": "Plan i wykonanie", "blocks": [
                        {"type": "heading", "text": "Plan"}, {"type": "list", "items": ["A", "B"]}
                    ], "right": [
                        {"type": "heading", "text": "Wykonanie"}, {"type": "paragraph", "text": "Zgodnie z planem."}
                    ]},
                    {"role": "chart", "title": "Przychód miesięcznie", "blocks": [
                        {"type": "chart", "chart": "bar", "title": "Przychód", "categories": ["sty", "lut", "mar"],
                         "series": [{"name": "2025", "values": [1, 2, 3]}, {"name": "2026", "values": [2, 3, 4]}],
                         "caption": "Źródło: system ERP"}
                    ]},
                    {"role": "table", "title": "Oddziały", "blocks": [
                        {"type": "table", "columns": ["Oddział", {"header": "Wynik", "format": "currency"}, {"header": "Zlecenia", "format": "integer"}],
                         "rows": rows, "totals": true}
                    ]},
                    {"role": "closing", "title": "Dziękujemy", "subtitle": "Pytania?"}
                ]
            }),
            Format::Pptx,
        )
        .expect("sample spec is valid")
    }

    /// Every relationship target exists, every part has a content type and
    /// slide ids are unique - the conditions under which PowerPoint opens a
    /// file without offering to repair it.
    fn assert_consistent(bytes: &[u8]) {
        let pkg = Package::open(bytes).expect("zip");
        let names: Vec<String> = pkg.names().map(String::from).collect();
        for name in &names {
            if name == CONTENT_TYPES {
                continue;
            }
            if let Some(source) = rels_source(name) {
                for rel in pkg.relationships(&source) {
                    if !rel.external {
                        let target = resolve_target(&source, &rel.target);
                        assert!(pkg.contains(&target), "{name}: {target} missing");
                    }
                }
                continue;
            }
            assert!(
                pkg.content_type_of(name).is_some(),
                "{name} has no content type"
            );
        }
        let presentation = pkg.main_part().expect("main part");
        assert_eq!(
            pkg.content_type_of(&presentation).as_deref(),
            Some(CT_PRESENTATION)
        );
        let xml = pkg.get_str(&presentation).unwrap();
        let ids: Vec<String> = elements(&xml)
            .into_iter()
            .filter(|(n, _)| local(n) == "sldId")
            .filter_map(|(_, a)| xattr(&a, "id"))
            .collect();
        let unique: HashSet<&String> = ids.iter().collect();
        assert!(!ids.is_empty());
        assert_eq!(unique.len(), ids.len());
    }

    #[test]
    fn decks_with_and_without_template_are_consistent() {
        let brand = BrandKit::default();
        let assets = Assets::default();
        let ctx = RenderContext {
            brand: &brand,
            assets: &assets,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        };
        let spec = sample_spec();
        let plain = write(&spec, &ctx, None, &BTreeMap::new()).expect("default deck");
        assert_consistent(&plain);
        // The deck carries its default font, in the EOT form PowerPoint reads.
        let pkg = Package::open(&plain).unwrap();
        let fonts: Vec<String> = pkg
            .names()
            .filter(|n| n.starts_with("ppt/fonts/"))
            .map(String::from)
            .collect();
        assert_eq!(fonts.len(), 4);
        for font in &fonts {
            assert_eq!(pkg.content_type_of(font).as_deref(), Some(CT_FONT_DATA));
            assert_eq!(&pkg.get(font).unwrap()[34..36], &0x504Cu16.to_le_bytes());
        }
        let info = inspect(&plain).expect("inspect");
        for role in SlideRole::ALL {
            assert!(
                info.auto_map.contains_key(role.as_str()),
                "{role:?} unmapped"
            );
            let check = info
                .checks
                .iter()
                .find(|c| c.key == format!("role_{}", role.as_str()))
                .unwrap();
            assert!(check.ok, "{role:?} has no layout of its own");
        }
        let templated = write(&spec, &ctx, Some(&plain), &BTreeMap::new()).expect("templated deck");
        assert_consistent(&templated);
    }
}
