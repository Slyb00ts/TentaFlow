// =============================================================================
// File: documents/markdown.rs - a document written as Markdown
// Purpose: a small model fills a nested JSON spec badly (an e4b Gemma broke
//          the nesting of a three-row table) but writes Markdown reliably.
//          This turns Markdown into the same JSON spec `spec::parse` checks,
//          so both inputs share one validation and one renderer:
//          headings, paragraphs, lists, quotes and pipe tables map directly;
//          a ```chart fence holds a chart, a ```kpi fence a row of KPIs.
//          A presentation gets a slide per top-level section and a role from
//          what the slide holds; a workbook gets a sheet per table. A problem
//          `parse` finds is reported against the Markdown element, not a JSON
//          path the model never wrote.
// =============================================================================

use serde_json::{json, Map, Value};

use super::spec::{parse_number, plain, Format, SpecIssue};

/// A spec built from Markdown, with what each block, slide and sheet was in
/// the Markdown, to word an issue in the model's own terms.
pub struct Converted {
    pub spec: Value,
    blocks: Vec<String>,
    slides: Vec<String>,
    sheets: Vec<String>,
}

impl Converted {
    /// The issue with its JSON path replaced by the Markdown element.
    pub fn describe(&self, issue: &SpecIssue) -> String {
        for (prefix, labels) in [
            ("blocks[", &self.blocks),
            ("slides[", &self.slides),
            ("sheets[", &self.sheets),
        ] {
            let Some(rest) = issue.path.strip_prefix(prefix) else {
                continue;
            };
            let Some(close) = rest.find(']') else {
                continue;
            };
            let Some(label) = rest[..close]
                .parse::<usize>()
                .ok()
                .and_then(|i| labels.get(i))
            else {
                continue;
            };
            let detail = rest[close + 1..].trim_start_matches('.');
            return if detail.is_empty() {
                format!("{label}: {}", issue.message)
            } else {
                format!("{label} ({detail}): {}", issue.message)
            };
        }
        match issue.path.as_str() {
            "spec.title" => format!("title: {}", issue.message),
            "blocks" | "slides" | "sheets" => match issue.path.as_str() {
                "sheets" => "a workbook needs at least one Markdown pipe table".to_string(),
                "slides" => "a presentation needs at least one `## ` section".to_string(),
                _ => "the document needs some content".to_string(),
            },
            _ => issue.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
enum El {
    Heading(usize, String),
    Para(String),
    List {
        items: Vec<String>,
        ordered: bool,
    },
    Table(TableMd),
    Chart(Map<String, Value>),
    Kpis(Vec<Value>),
    Quote {
        text: String,
        source: Option<String>,
    },
    /// A `---` line: a slide break in a presentation, nothing in a document.
    Rule,
    PageBreak,
    Toc,
    Notes(String),
}

#[derive(Debug, Clone)]
struct TableMd {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    caption: Option<String>,
}

/// Words a closing total row starts with; the writers compute the sum
/// themselves, so the model's own total row is dropped for `totals: true`.
const TOTAL_WORDS: [&str; 9] = [
    "razem",
    "suma",
    "ogółem",
    "łącznie",
    "w sumie",
    "total",
    "sum",
    "gesamt",
    "summe",
];

/// Titles that make the last slide a closing slide.
const CLOSING_WORDS: [&str; 10] = [
    "dziękuj",
    "pytania",
    "kontakt",
    "kolejne kroki",
    "następne kroki",
    "thank",
    "questions",
    "next steps",
    "contact",
    "danke",
];

/// Converts `markdown` to a spec for `format`. `title` wins over the first
/// `# ` heading; without either the first heading of any level is the title.
pub fn to_spec(
    markdown: &str,
    title: Option<&str>,
    subtitle: Option<&str>,
    format: Format,
) -> Converted {
    let mut els = scan(markdown);
    let title = resolve_title(&mut els, title);
    // Headings are shifted so the top level the model used becomes level 1:
    // under a `# Title` the sections are usually `## `.
    let top = els
        .iter()
        .filter_map(|e| match e {
            El::Heading(level, _) => Some(*level),
            _ => None,
        })
        .min()
        .unwrap_or(1);
    for el in &mut els {
        if let El::Heading(level, _) = el {
            *level = *level + 1 - top;
        }
    }
    let mut root = Map::new();
    root.insert("title".into(), json!(title));
    if let Some(s) = subtitle.map(str::trim).filter(|s| !s.is_empty()) {
        root.insert("subtitle".into(), json!(s));
    }
    let mut out = Converted {
        spec: Value::Null,
        blocks: Vec::new(),
        slides: Vec::new(),
        sheets: Vec::new(),
    };
    match format {
        Format::Docx | Format::Pdf => {
            let blocks = document_blocks(&els, &mut out.blocks);
            root.insert("blocks".into(), Value::Array(blocks));
        }
        Format::Pptx => {
            let (mut slides, intro) = slides(&els, &title, &mut out.slides);
            if let (Some(intro), None) = (intro, root.get("subtitle")) {
                root.insert("subtitle".into(), json!(intro));
            }
            // The title slide shows its own subtitle, not the spec's.
            if let (Some(sub), Some(first)) = (root.get("subtitle"), slides.first_mut()) {
                first["subtitle"] = sub.clone();
            }
            root.insert("slides".into(), Value::Array(slides));
        }
        Format::Xlsx => {
            let sheets = sheets(&els, &mut out.sheets);
            root.insert("sheets".into(), Value::Array(sheets));
        }
    }
    out.spec = Value::Object(root);
    out
}

fn resolve_title(els: &mut Vec<El>, given: Option<&str>) -> String {
    let given = given.map(str::trim).filter(|s| !s.is_empty());
    let first_h1 = matches!(els.first(), Some(El::Heading(1, _)));
    match given {
        Some(t) => {
            // The same title written again as the first heading is dropped.
            if let Some(El::Heading(1, h)) = els.first() {
                if plain(h).trim().eq_ignore_ascii_case(t) {
                    els.remove(0);
                }
            }
            t.to_string()
        }
        None if first_h1 => match els.remove(0) {
            El::Heading(_, h) => plain(&h),
            _ => unreachable!("checked to be a heading"),
        },
        None => els
            .iter()
            .find_map(|e| match e {
                El::Heading(_, h) => Some(plain(h)),
                _ => None,
            })
            .unwrap_or_else(|| "Dokument".to_string()),
    }
}

// ---- Scanning ------------------------------------------------------------

fn scan(markdown: &str) -> Vec<El> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut els = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut i = 0;
    let flush = |para: &mut Vec<&str>, els: &mut Vec<El>| {
        if para.is_empty() {
            return;
        }
        let text = para.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
        para.clear();
        push_paragraph(els, text);
    };
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim();
        if t.is_empty() {
            flush(&mut para, &mut els);
            i += 1;
            continue;
        }
        if let Some(info) = t.strip_prefix("```") {
            flush(&mut para, &mut els);
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                body.push(lines[i]);
                i += 1;
            }
            i += 1;
            els.push(fence(info.trim(), &body));
            continue;
        }
        if let Some((level, text)) = heading(t) {
            flush(&mut para, &mut els);
            els.push(El::Heading(level, text));
            i += 1;
            continue;
        }
        if t.starts_with('|') && i + 1 < lines.len() && is_separator(lines[i + 1]) {
            flush(&mut para, &mut els);
            let header = cells(t);
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(cells(lines[i].trim()));
                i += 1;
            }
            els.push(El::Table(TableMd {
                header,
                rows,
                caption: None,
            }));
            continue;
        }
        if list_item(t).is_some() {
            flush(&mut para, &mut els);
            let ordered = list_item(t).map(|(o, _)| o).unwrap_or(false);
            let mut items: Vec<String> = Vec::new();
            while i < lines.len() {
                let l = lines[i].trim();
                if let Some((_, text)) = list_item(l) {
                    items.push(text.to_string());
                } else if !l.is_empty() && lines[i].starts_with([' ', '\t']) && !items.is_empty() {
                    // An indented continuation line belongs to the item above.
                    let last = items.last_mut().expect("checked non-empty");
                    last.push(' ');
                    last.push_str(l);
                } else {
                    break;
                }
                i += 1;
            }
            els.push(El::List { items, ordered });
            continue;
        }
        if t.starts_with('>') {
            flush(&mut para, &mut els);
            let mut quoted = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                quoted.push(lines[i].trim().trim_start_matches('>').trim().to_string());
                i += 1;
            }
            let source = quoted
                .last()
                .and_then(|l| {
                    ["- ", "\u{2013} ", "\u{2014} ", "-- "]
                        .iter()
                        .find_map(|p| l.strip_prefix(p))
                        .map(|s| s.trim().to_string())
                })
                .filter(|s| !s.is_empty());
            if source.is_some() {
                quoted.pop();
            }
            let text = quoted.join(" ").trim().to_string();
            if !text.is_empty() {
                els.push(El::Quote { text, source });
            }
            continue;
        }
        if is_rule(t) {
            flush(&mut para, &mut els);
            els.push(El::Rule);
            i += 1;
            continue;
        }
        let lower = t.to_lowercase();
        if matches!(
            lower.as_str(),
            "[toc]" | "[[toc]]" | "[spis treści]" | "[spis tresci]"
        ) {
            flush(&mut para, &mut els);
            els.push(El::Toc);
            i += 1;
            continue;
        }
        if matches!(
            lower.as_str(),
            "[page break]" | "[nowa strona]" | "\\pagebreak" | "\\newpage"
        ) {
            flush(&mut para, &mut els);
            els.push(El::PageBreak);
            i += 1;
            continue;
        }
        para.push(line);
        i += 1;
    }
    flush(&mut para, &mut els);
    els
}

/// A paragraph, or the caption of the table or chart right before it when it
/// is wholly in italics, or the speaker notes of a slide.
fn push_paragraph(els: &mut Vec<El>, text: String) {
    for prefix in ["Notatki:", "Notatka:", "Notes:", "Speaker notes:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            els.push(El::Notes(rest.trim().to_string()));
            return;
        }
    }
    let italic = ["*", "_"].iter().find_map(|m| {
        text.strip_prefix(m)
            .and_then(|r| r.strip_suffix(m))
            .filter(|inner| !inner.is_empty() && !inner.starts_with(m))
    });
    if let Some(caption) = italic {
        match els.last_mut() {
            Some(El::Table(t)) if t.caption.is_none() => {
                t.caption = Some(caption.trim().to_string());
                return;
            }
            Some(El::Chart(c)) if !c.contains_key("caption") => {
                c.insert("caption".into(), json!(caption.trim()));
                return;
            }
            _ => {}
        }
    }
    els.push(El::Para(text));
}

fn heading(t: &str) -> Option<(usize, String)> {
    let level = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &t[level..];
    if !rest.starts_with(' ') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    (!text.is_empty()).then(|| (level, text.to_string()))
}

fn list_item(t: &str) -> Option<(bool, &str)> {
    for bullet in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = t.strip_prefix(bullet) {
            return Some((false, rest.trim()));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits < 4 {
        let rest = &t[digits..];
        for marker in [". ", ") "] {
            if let Some(text) = rest.strip_prefix(marker) {
                return Some((true, text.trim()));
            }
        }
    }
    None
}

fn is_separator(line: &str) -> bool {
    let t = line.trim();
    t.contains('-')
        && t.contains('|')
        && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn is_rule(t: &str) -> bool {
    let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|c| c == '-')
            || compact.chars().all(|c| c == '*')
            || compact.chars().all(|c| c == '_'))
}

fn cells(row: &str) -> Vec<String> {
    let inner = row.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    inner.split('|').map(|c| c.trim().to_string()).collect()
}

fn fence(info: &str, body: &[&str]) -> El {
    let mut words = info.split_whitespace();
    let lang = words.next().unwrap_or("").to_lowercase();
    match lang.as_str() {
        "chart" | "wykres" | "graph" => El::Chart(chart(words.next(), body)),
        "kpi" | "kpis" | "wskaźniki" | "wskazniki" => El::Kpis(kpis(body)),
        _ => El::Para(
            body.iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

// ---- Charts and KPIs -----------------------------------------------------

fn chart_kind(word: &str) -> String {
    let w = word.trim().to_lowercase();
    let kind = match w.as_str() {
        "bar" | "column" | "słupkowy" | "slupkowy" | "kolumnowy" | "bars" => "bar",
        "stacked" | "stacked_bar" | "skumulowany" | "warstwowy" => "stacked_bar",
        "line" | "liniowy" | "trend" => "line",
        "pie" | "kołowy" | "kolowy" | "donut" | "kolo" | "koło" => "pie",
        // An unknown word is passed through: `parse` names the valid kinds.
        other => return other.to_string(),
    };
    kind.to_string()
}

fn format_word(word: &str) -> Option<&'static str> {
    match word.trim().to_lowercase().as_str() {
        "currency" | "waluta" | "kwota" | "zł" | "pln" => Some("currency"),
        "percent" | "procent" | "%" => Some("percent"),
        "integer" | "liczba całkowita" | "sztuki" => Some("integer"),
        "number" | "liczba" => Some("number"),
        _ => None,
    }
}

/// `a; b; c`, `a | b | c` or `a, b, c` (a comma followed by a space: `4,1`
/// is a Polish decimal, not two values).
fn split_values(raw: &str) -> Vec<String> {
    let raw = raw.trim().trim_start_matches('[').trim_end_matches(']');
    let parts: Vec<&str> = if raw.contains(';') {
        raw.split(';').collect()
    } else if raw.contains('|') {
        raw.split('|').collect()
    } else {
        raw.split(", ").collect()
    };
    parts
        .into_iter()
        .map(|p| p.trim().trim_matches('"').to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// The format numbers are written in: currency when they carry a currency,
/// percent when every one ends with `%`.
fn sniff_format(values: &[String]) -> Option<&'static str> {
    let has_currency = values.iter().any(|v| {
        ["zł", "PLN", "EUR", "€", "$", "USD"]
            .iter()
            .any(|c| v.contains(c))
    });
    if has_currency {
        return Some("currency");
    }
    (!values.is_empty() && values.iter().all(|v| v.trim_end().ends_with('%'))).then_some("percent")
}

fn chart(kind_hint: Option<&str>, body: &[&str]) -> Map<String, Value> {
    let mut chart = Map::new();
    chart.insert("type".into(), json!("chart"));
    if let Some(kind) = kind_hint {
        chart.insert("chart".into(), json!(chart_kind(kind)));
    }
    let mut categories: Vec<String> = Vec::new();
    let mut series: Vec<Value> = Vec::new();
    let mut seen_values: Vec<String> = Vec::new();
    let mut format: Option<&str> = None;

    // A pipe table inside the fence: first column categories, the rest series.
    let table_lines: Vec<&str> = body
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.starts_with('|') && !is_separator(l))
        .collect();
    if table_lines.len() >= 2 {
        let header = cells(table_lines[0]);
        let rows: Vec<Vec<String>> = table_lines[1..].iter().map(|l| cells(l)).collect();
        categories = rows
            .iter()
            .map(|r| plain(r.first().map_or("", String::as_str)))
            .collect();
        for (c, name) in header.iter().enumerate().skip(1) {
            let values: Vec<String> = rows
                .iter()
                .map(|r| plain(r.get(c).map_or("", String::as_str)))
                .collect();
            seen_values.extend(values.iter().cloned());
            series.push(json!({"name": plain(name), "values": values}));
        }
    }
    for line in body.iter().map(|l| l.trim()) {
        if line.is_empty() || line.starts_with('|') {
            continue;
        }
        let line = line.trim_start_matches("- ");
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key.to_lowercase().as_str() {
            "type" | "typ" | "kind" | "rodzaj" | "chart" | "wykres" => {
                chart.insert("chart".into(), json!(chart_kind(value)));
            }
            "title" | "tytuł" | "tytul" => {
                chart.insert("title".into(), json!(value));
            }
            "caption" | "podpis" | "źródło" | "zrodlo" | "source" => {
                chart.insert("caption".into(), json!(value));
            }
            "format" => format = format_word(value),
            "categories" | "kategorie" | "labels" | "etykiety" | "oś x" | "x" => {
                categories = split_values(value);
            }
            _ => {
                let values = split_values(value);
                if values.iter().any(|v| parse_number(v).is_some()) {
                    seen_values.extend(values.iter().cloned());
                    series.push(json!({"name": key, "values": values}));
                }
            }
        }
    }
    // A chart without a kind is the common case: bars read for any data.
    chart.entry("chart").or_insert_with(|| json!("bar"));
    let format = format.or_else(|| sniff_format(&seen_values));
    if let Some(f) = format {
        chart.insert("format".into(), json!(f));
    }
    chart.insert("categories".into(), json!(categories));
    chart.insert("series".into(), Value::Array(series));
    chart
}

/// `Label: value | note` per line (also `Label: value (note)`).
fn kpis(body: &[&str]) -> Vec<Value> {
    body.iter()
        .map(|l| l.trim().trim_start_matches("- ").trim())
        .filter_map(|l| {
            let (label, rest) = l.split_once(':')?;
            let (value, note) = match rest.split_once('|') {
                Some((v, n)) => (v.trim(), Some(n.trim())),
                None => match (rest.find('('), rest.rfind(')')) {
                    (Some(o), Some(c)) if c > o => (rest[..o].trim(), Some(rest[o + 1..c].trim())),
                    _ => (rest.trim(), None),
                },
            };
            let mut kpi = json!({"label": plain(label.trim()), "value": plain(value)});
            if let Some(n) = note.filter(|n| !n.is_empty()) {
                kpi["note"] = json!(plain(n));
            }
            (!value.is_empty()).then_some(kpi)
        })
        .collect()
}

// ---- Tables --------------------------------------------------------------

/// Columns with formats read from the values, rows padded to the header and
/// a closing total row turned into `totals`.
fn table_value(t: &TableMd) -> Value {
    let width = t.header.len();
    let mut rows: Vec<Vec<String>> = t
        .rows
        .iter()
        .map(|r| {
            let mut row: Vec<String> = r.iter().map(|c| plain(c).trim().to_string()).collect();
            // A model often leaves a trailing cell off, or adds an empty one.
            while row.len() > width && row.last().is_some_and(String::is_empty) {
                row.pop();
            }
            while row.len() < width {
                row.push(String::new());
            }
            row
        })
        .collect();
    let totals = rows.last().is_some_and(|last| {
        let first = last.first().map(|c| c.to_lowercase()).unwrap_or_default();
        let first = first.trim_end_matches(':').trim();
        TOTAL_WORDS
            .iter()
            .any(|w| first == *w || first.strip_prefix(w).is_some_and(|r| r.starts_with(' ')))
    });
    if totals {
        rows.pop();
    }
    let columns: Vec<Value> = (0..width)
        .map(|c| {
            let values: Vec<String> = rows
                .iter()
                .filter_map(|r| r.get(c))
                .filter(|v| !v.is_empty())
                .cloned()
                .collect();
            json!({"header": plain(&t.header[c]), "format": column_format(&values)})
        })
        .collect();
    let mut table = json!({
        "type": "table",
        "columns": columns,
        "rows": rows,
        "totals": totals,
    });
    if let Some(c) = &t.caption {
        table["caption"] = json!(c);
    }
    table
}

fn column_format(values: &[String]) -> &'static str {
    if values.is_empty() || !values.iter().all(|v| parse_number(v).is_some()) {
        return "text";
    }
    let percents = values
        .iter()
        .filter(|v| v.trim_end().ends_with('%'))
        .count();
    if percents == values.len() {
        return "percent";
    }
    if percents > 0 {
        // Some with `%`, some without: reading them as one scale would be a guess.
        return "text";
    }
    if sniff_format(values) == Some("currency") {
        return "currency";
    }
    let numbers: Vec<f64> = values.iter().filter_map(|v| parse_number(v)).collect();
    if numbers.iter().all(|n| n.fract() == 0.0) {
        // Years read as text: an integer format would print 2 026.
        if numbers.iter().all(|n| (1900.0..=2100.0).contains(n)) {
            return "text";
        }
        return "integer";
    }
    "number"
}

// ---- Documents -----------------------------------------------------------

fn snippet(text: &str) -> String {
    let p = plain(text);
    let short: String = p.chars().take(40).collect();
    if p.chars().count() > 40 {
        format!("'{short}...'")
    } else {
        format!("'{short}'")
    }
}

/// What an element is, for an issue: `table under 'Wyniki'`.
fn label(el: &El, under: Option<&str>) -> String {
    let what = match el {
        El::Heading(_, h) => return format!("heading {}", snippet(h)),
        El::Para(p) | El::Notes(p) => return format!("paragraph {}", snippet(p)),
        El::List { .. } => "list",
        El::Table(_) => "table",
        El::Chart(_) => "chart",
        El::Kpis(_) => "kpi block",
        El::Quote { .. } => "quote",
        El::Rule | El::PageBreak | El::Toc => "marker",
    };
    match under {
        Some(h) => format!("{what} under {}", snippet(h)),
        None => format!("{what} at the start"),
    }
}

fn block_value(el: &El) -> Option<Value> {
    Some(match el {
        El::Heading(level, text) => {
            json!({"type": "heading", "level": (*level).min(3), "text": text})
        }
        El::Para(text) | El::Notes(text) => json!({"type": "paragraph", "text": text}),
        El::List { items, ordered } => json!({"type": "list", "items": items, "ordered": ordered}),
        El::Table(t) => table_value(t),
        El::Chart(c) => Value::Object(c.clone()),
        El::Kpis(items) => json!({"type": "kpis", "items": items}),
        El::Quote { text, source } => match source {
            Some(s) => json!({"type": "quote", "text": text, "source": s}),
            None => json!({"type": "quote", "text": text}),
        },
        El::PageBreak => json!({"type": "page_break"}),
        El::Toc => json!({"type": "toc"}),
        El::Rule => return None,
    })
}

fn document_blocks(els: &[El], labels: &mut Vec<String>) -> Vec<Value> {
    let mut under: Option<&str> = None;
    let mut blocks = Vec::new();
    for el in els {
        if let Some(block) = block_value(el) {
            labels.push(label(el, under));
            blocks.push(block);
        }
        if let El::Heading(_, h) = el {
            under = Some(h);
        }
    }
    blocks
}

// ---- Presentations -------------------------------------------------------

struct SlideMd<'a> {
    title: String,
    section: bool,
    body: Vec<&'a El>,
}

/// Slides from top-level sections (and `---` breaks), led by a title slide.
/// The text before the first section, when it is one short paragraph, is the
/// title slide's subtitle (returned to fill `spec.subtitle`).
fn slides(els: &[El], title: &str, labels: &mut Vec<String>) -> (Vec<Value>, Option<String>) {
    let mut parts: Vec<SlideMd> = Vec::new();
    let mut intro: Vec<&El> = Vec::new();
    for el in els {
        match el {
            El::Heading(1, h) => parts.push(SlideMd {
                title: plain(h),
                section: false,
                body: Vec::new(),
            }),
            El::Rule => {
                let title = parts
                    .last()
                    .map(|s| s.title.clone())
                    .unwrap_or_else(|| title.to_string());
                parts.push(SlideMd {
                    title,
                    section: false,
                    body: Vec::new(),
                });
            }
            _ => match parts.last_mut() {
                Some(slide) => slide.body.push(el),
                None => intro.push(el),
            },
        }
    }
    // A heading slide with nothing under it, followed by more slides, opens a
    // section; one at the very end keeps the content role (a closing word may
    // still make it the closing slide).
    let count = parts.len();
    for (i, slide) in parts.iter_mut().enumerate() {
        slide.section = slide.body.is_empty() && i + 1 < count;
    }

    let mut subtitle = None;
    if let [El::Para(p)] = intro.as_slice() {
        if p.chars().count() <= 160 {
            subtitle = Some(plain(p));
            intro.clear();
        }
    }
    let mut out = vec![json!({"role": "title", "title": title})];
    labels.push("title slide".to_string());
    if !intro.is_empty() {
        out.push(slide_value(title, &intro, false, false));
        labels.push("slide with the text before the first section".to_string());
    }
    for (i, slide) in parts.iter().enumerate() {
        let last = i + 1 == count;
        out.push(slide_value(&slide.title, &slide.body, slide.section, last));
        labels.push(format!("slide '{}'", slide.title));
    }
    (out, subtitle)
}

fn slide_value(title: &str, body: &[&El], section: bool, last: bool) -> Value {
    let notes: Vec<&str> = body
        .iter()
        .filter_map(|e| match e {
            El::Notes(n) => Some(n.as_str()),
            _ => None,
        })
        .collect();
    let content: Vec<&El> = body
        .iter()
        .copied()
        .filter(|e| !matches!(e, El::Notes(_)))
        .collect();
    let mut slide = Map::new();
    slide.insert("title".into(), json!(title));
    if !notes.is_empty() {
        slide.insert("notes".into(), json!(notes.join("\n")));
    }
    let lower = title.to_lowercase();
    if section {
        slide.insert("role".into(), json!("section"));
        return Value::Object(slide);
    }
    if last && CLOSING_WORDS.iter().any(|w| lower.contains(w)) {
        slide.insert("role".into(), json!("closing"));
        slide.insert(
            "blocks".into(),
            Value::Array(content.iter().filter_map(|e| block_value(e)).collect()),
        );
        return Value::Object(slide);
    }
    // Two sub-sections and nothing before them: two columns.
    let subs: Vec<usize> = content
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, El::Heading(_, _)))
        .map(|(i, _)| i)
        .collect();
    if subs.len() == 2 && subs[0] == 0 {
        let (left, right) = content.split_at(subs[1]);
        slide.insert("role".into(), json!("two_columns"));
        slide.insert(
            "blocks".into(),
            Value::Array(left.iter().filter_map(|e| column_block(e)).collect()),
        );
        slide.insert(
            "right".into(),
            Value::Array(right.iter().filter_map(|e| column_block(e)).collect()),
        );
        return Value::Object(slide);
    }
    let charts = content.iter().filter(|e| matches!(e, El::Chart(_))).count();
    let tables = content.iter().filter(|e| matches!(e, El::Table(_))).count();
    let prose = content.len() - charts - tables;
    let role = match (charts, tables) {
        (1, 0) if prose <= 1 => "chart",
        (0, 1) if prose <= 1 => "table",
        _ => "content",
    };
    slide.insert("role".into(), json!(role));
    slide.insert(
        "blocks".into(),
        Value::Array(content.iter().filter_map(|e| block_value(e)).collect()),
    );
    Value::Object(slide)
}

/// A column's sub-heading is a level-2 heading on the slide.
fn column_block(el: &El) -> Option<Value> {
    match el {
        El::Heading(_, h) => Some(json!({"type": "heading", "level": 2, "text": h})),
        other => block_value(other),
    }
}

// ---- Workbooks -----------------------------------------------------------

/// A sheet per table, named after the heading above it, with the chart that
/// follows the table (before the next table) on the same sheet.
fn sheets(els: &[El], labels: &mut Vec<String>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut heading: Option<&str> = None;
    for el in els {
        match el {
            El::Heading(_, h) => heading = Some(h),
            El::Table(t) => {
                let mut sheet = table_value(t);
                let obj = sheet.as_object_mut().expect("table_value builds an object");
                obj.remove("type");
                let name = heading
                    .map(plain)
                    .or_else(|| t.caption.clone())
                    .unwrap_or_else(|| format!("Tabela{}", out.len() + 1));
                obj.insert("name".into(), json!(name));
                labels.push(label(el, heading));
                out.push(sheet);
            }
            El::Chart(c) => {
                if let Some(last) = out.last_mut().and_then(Value::as_object_mut) {
                    if !last.contains_key("chart") {
                        let mut chart = c.clone();
                        chart.remove("type");
                        last.insert("chart".into(), Value::Object(chart));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::spec::{self, Block, Cell, CellFormat, SlideRole};

    const REPORT: &str = "# Sprzedaż III kwartał\n\n\
        Krótkie podsumowanie wyników.\n\n\
        ## Wyniki regionów\n\n\
        | Region | Sprzedaż | Zmiana |\n\
        |---|---:|---:|\n\
        | Północ | 120 000 zł | 4,5% |\n\
        | Południe | 95 000 zł | -2% |\n\
        | Zachód | 143 000 zł | 7% |\n\
        | **Razem** | **358 000 zł** | |\n\n\
        *Tabela 1. Sprzedaż według regionów*\n\n\
        ```chart bar\n\
        title: Sprzedaż według regionów\n\
        categories: Północ; Południe; Zachód\n\
        Sprzedaż: 120000; 95000; 143000\n\
        ```\n\n\
        ## Wnioski\n\n\
        - Zachód rośnie najszybciej\n\
        - Południe wymaga uwagi\n\n\
        ## Dziękuję\n";

    #[test]
    fn markdown_reads_into_every_format_the_same_way() {
        let docx = to_spec(REPORT, None, None, Format::Docx);
        let doc = spec::parse(&docx.spec, Format::Docx).expect("a valid document");
        assert_eq!(doc.title, "Sprzedaż III kwartał");
        let table = doc
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::Table(t) => Some(t),
                _ => None,
            })
            .expect("the pipe table");
        assert_eq!(table.columns[1].format, CellFormat::Currency);
        assert_eq!(table.columns[2].format, CellFormat::Percent);
        assert!(
            table.totals,
            "the model's own total row becomes the computed one"
        );
        assert_eq!(table.rows.len(), 3);
        assert_eq!(table.rows[0][2], Cell::Number(0.045));
        assert_eq!(
            table.caption.as_deref(),
            Some("Tabela 1. Sprzedaż według regionów")
        );
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Chart(c) if c.series[0].values == vec![120000.0, 95000.0, 143000.0])));
        assert!(
            matches!(doc.blocks[1], Block::Heading { level: 1, .. }),
            "## under the title is level 1"
        );

        let pptx = to_spec(REPORT, None, None, Format::Pptx);
        let deck = spec::parse(&pptx.spec, Format::Pptx).expect("a valid deck");
        let roles: Vec<SlideRole> = deck.slides.iter().map(|s| s.role).collect();
        assert_eq!(
            roles,
            [
                SlideRole::Title,
                SlideRole::Content,
                SlideRole::Content,
                SlideRole::Closing
            ]
        );
        assert_eq!(
            deck.slides[0].subtitle.as_deref(),
            Some("Krótkie podsumowanie wyników.")
        );

        let xlsx = to_spec(REPORT, None, None, Format::Xlsx);
        let book = spec::parse(&xlsx.spec, Format::Xlsx).expect("a valid workbook");
        assert_eq!(book.sheets.len(), 1);
        assert_eq!(book.sheets[0].name, "Wyniki regionów");
        assert!(book.sheets[0].chart.is_some());

        // A broken chart is reported against the Markdown, not a JSON path.
        let broken = "# T\n\n## Dane\n\n```chart\ncategories: a; b\nx: 1\n```\n";
        let converted = to_spec(broken, None, None, Format::Docx);
        let issues = spec::parse(&converted.spec, Format::Docx).expect_err("values do not match");
        let text = converted.describe(&issues[0]);
        assert!(text.starts_with("chart under 'Dane'"), "{text}");
    }
}
