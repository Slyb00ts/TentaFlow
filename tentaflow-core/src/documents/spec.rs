// =============================================================================
// File: documents/spec.rs - the format-neutral document a model writes
// Purpose: one JSON shape for every output format. The model writes content
//          (headings, paragraphs, tables, charts, slides, sheets); the look
//          comes from the template and the brand kit. `parse` turns the JSON
//          into typed blocks and reports EVERY problem with its path
//          (`blocks[3].rows[2]`), so a tool error tells the model exactly
//          which place to repair instead of rejecting the whole document.
// =============================================================================

use serde_json::{Map, Value};

/// Output formats the engine writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Docx,
    Pptx,
    Xlsx,
    Pdf,
}

impl Format {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "docx" | "word" => Some(Self::Docx),
            "pptx" | "powerpoint" => Some(Self::Pptx),
            "xlsx" | "excel" => Some(Self::Xlsx),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Pptx => "pptx",
            Self::Xlsx => "xlsx",
            Self::Pdf => "pdf",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            Self::Pptx => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            }
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            Self::Pdf => "application/pdf",
        }
    }

    /// Formats whose look can come from a client's Office file. XLSX and PDF
    /// always take it from the brand kit: the XLSX writer cannot open an
    /// existing workbook, and a PDF has no editable template form.
    pub fn takes_template(self) -> bool {
        matches!(self, Self::Docx | Self::Pptx)
    }

    pub const ALL: [Format; 4] = [Self::Docx, Self::Pptx, Self::Xlsx, Self::Pdf];
}

// Size limits keep one tool call from building a document that takes minutes
// to lay out or exhausts memory on a phone.
const MAX_BLOCKS: usize = 3_000;
const MAX_SLIDES: usize = 200;
const MAX_SHEETS: usize = 50;
const MAX_TABLE_ROWS: usize = 20_000;
const MAX_COLUMNS: usize = 60;
const MAX_TEXT: usize = 100_000;
const MAX_CHART_POINTS: usize = 500;
const MAX_SERIES: usize = 12;
const MAX_LIST_ITEMS: usize = 500;

#[derive(Debug, Clone, Default)]
pub struct DocumentSpec {
    pub title: String,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    /// ISO date (`YYYY-MM-DD`) the document is dated with; `None` = today.
    pub date: Option<chrono::NaiveDate>,
    /// Adds the brand kit's confidentiality clause.
    pub confidential: bool,
    pub blocks: Vec<Block>,
    pub slides: Vec<Slide>,
    pub sheets: Vec<Sheet>,
}

#[derive(Debug, Clone)]
pub enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    List {
        items: Vec<String>,
        ordered: bool,
    },
    Table(Table),
    Chart(Chart),
    Kpis(Vec<Kpi>),
    Quote {
        text: String,
        source: Option<String>,
    },
    PageBreak,
    Toc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellFormat {
    Text,
    Number,
    Integer,
    Currency,
    Percent,
    Date,
}

impl CellFormat {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "number" => Some(Self::Number),
            "integer" => Some(Self::Integer),
            "currency" => Some(Self::Currency),
            "percent" => Some(Self::Percent),
            "date" => Some(Self::Date),
            _ => None,
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::Number | Self::Integer | Self::Currency | Self::Percent
        )
    }
}

#[derive(Debug, Clone)]
pub struct Column {
    pub header: String,
    pub format: CellFormat,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Empty,
    Text(String),
    Number(f64),
}

#[derive(Debug, Clone)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Cell>>,
    pub caption: Option<String>,
    /// Adds a sum row under every numeric column.
    pub totals: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    Bar,
    StackedBar,
    Line,
    Pie,
}

#[derive(Debug, Clone)]
pub struct Series {
    pub name: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct Chart {
    pub kind: ChartKind,
    pub title: Option<String>,
    pub categories: Vec<String>,
    pub series: Vec<Series>,
    pub caption: Option<String>,
    /// How the values read (axis labels and data labels).
    pub format: CellFormat,
}

#[derive(Debug, Clone)]
pub struct Kpi {
    pub label: String,
    pub value: String,
    pub note: Option<String>,
}

/// What a slide is for. The PPTX writer maps every role to a layout of the
/// client's master; the model never places shapes itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SlideRole {
    Title,
    Section,
    Content,
    TwoColumns,
    Chart,
    Table,
    Closing,
}

impl SlideRole {
    pub const ALL: [SlideRole; 7] = [
        Self::Title,
        Self::Section,
        Self::Content,
        Self::TwoColumns,
        Self::Chart,
        Self::Table,
        Self::Closing,
    ];

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "title" => Some(Self::Title),
            "section" => Some(Self::Section),
            "content" => Some(Self::Content),
            "two_columns" => Some(Self::TwoColumns),
            "chart" => Some(Self::Chart),
            "table" => Some(Self::Table),
            "closing" => Some(Self::Closing),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Section => "section",
            Self::Content => "content",
            Self::TwoColumns => "two_columns",
            Self::Chart => "chart",
            Self::Table => "table",
            Self::Closing => "closing",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Slide {
    pub role: SlideRole,
    pub title: String,
    pub subtitle: Option<String>,
    /// Main area (content, chart and table roles) or the left column.
    pub blocks: Vec<Block>,
    /// Right column of `two_columns`.
    pub right: Vec<Block>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Sheet {
    pub name: String,
    pub table: Table,
    pub chart: Option<Chart>,
}

/// One problem of a spec, with the JSON path it was found at.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecIssue {
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for SpecIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

/// Every problem found, joined into one text a model can act on.
pub fn issues_text(issues: &[SpecIssue]) -> String {
    let mut out = String::new();
    for issue in issues.iter().take(40) {
        out.push_str("- ");
        out.push_str(&issue.to_string());
        out.push('\n');
    }
    if issues.len() > 40 {
        out.push_str(&format!("- ... and {} more\n", issues.len() - 40));
    }
    out
}

struct Parser {
    issues: Vec<SpecIssue>,
}

impl Parser {
    fn issue(&mut self, path: &str, message: impl Into<String>) {
        self.issues.push(SpecIssue {
            path: path.to_string(),
            message: message.into(),
        });
    }

    fn text(&mut self, obj: &Map<String, Value>, key: &str, path: &str) -> Option<String> {
        match obj.get(key) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if s.chars().count() > MAX_TEXT {
                    self.issue(
                        &format!("{path}.{key}"),
                        format!("text longer than {MAX_TEXT} characters"),
                    );
                    return None;
                }
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            Some(Value::Number(n)) => Some(n.to_string()),
            Some(_) => {
                self.issue(&format!("{path}.{key}"), "must be a string");
                None
            }
        }
    }

    fn required_text(&mut self, obj: &Map<String, Value>, key: &str, path: &str) -> String {
        match self.text(obj, key, path) {
            Some(text) => text,
            None => {
                if !obj.contains_key(key) {
                    self.issue(&format!("{path}.{key}"), "is required");
                } else if matches!(obj.get(key), Some(Value::String(_))) {
                    self.issue(&format!("{path}.{key}"), "must not be empty");
                }
                String::new()
            }
        }
    }

    fn object<'a>(&mut self, value: &'a Value, path: &str) -> Option<&'a Map<String, Value>> {
        match value {
            Value::Object(map) => Some(map),
            _ => {
                self.issue(path, "must be an object");
                None
            }
        }
    }

    fn array<'a>(
        &mut self,
        obj: &'a Map<String, Value>,
        key: &str,
        path: &str,
        required: bool,
    ) -> &'a [Value] {
        match obj.get(key) {
            Some(Value::Array(items)) => items,
            None | Some(Value::Null) => {
                if required {
                    self.issue(&format!("{path}.{key}"), "is required");
                }
                &[]
            }
            Some(_) => {
                self.issue(&format!("{path}.{key}"), "must be an array");
                &[]
            }
        }
    }

    fn blocks(&mut self, values: &[Value], path: &str) -> Vec<Block> {
        if values.len() > MAX_BLOCKS {
            self.issue(path, format!("more than {MAX_BLOCKS} blocks"));
            return Vec::new();
        }
        values
            .iter()
            .enumerate()
            .filter_map(|(i, v)| self.block(v, &format!("{path}[{i}]")))
            .collect()
    }

    fn block(&mut self, value: &Value, path: &str) -> Option<Block> {
        // A bare string is the most common slip of a model; read it as a
        // paragraph instead of failing the whole document.
        if let Value::String(s) = value {
            let text = s.trim();
            return (!text.is_empty()).then(|| Block::Paragraph {
                text: text.to_string(),
            });
        }
        let obj = self.object(value, path)?;
        let kind = match obj.get("type").and_then(Value::as_str) {
            Some(kind) => kind,
            None => {
                self.issue(
                    &format!("{path}.type"),
                    "is required: heading, paragraph, list, table, chart, kpis, quote, page_break or toc",
                );
                return None;
            }
        };
        match kind {
            "heading" => {
                let level = match obj.get("level") {
                    None | Some(Value::Null) => 1,
                    Some(v) => match v.as_u64() {
                        Some(l @ 1..=3) => l as u8,
                        _ => {
                            self.issue(&format!("{path}.level"), "must be 1, 2 or 3");
                            1
                        }
                    },
                };
                let text = self.required_text(obj, "text", path);
                Some(Block::Heading { level, text })
            }
            "paragraph" => Some(Block::Paragraph {
                text: self.required_text(obj, "text", path),
            }),
            "list" | "bullets" => {
                let ordered = obj.get("ordered").and_then(Value::as_bool).unwrap_or(false);
                let items = self.string_list(obj, "items", path, MAX_LIST_ITEMS);
                if items.is_empty() {
                    self.issue(&format!("{path}.items"), "needs at least one item");
                }
                Some(Block::List { items, ordered })
            }
            "table" => self.table(obj, path).map(Block::Table),
            "chart" => self.chart(obj, path).map(Block::Chart),
            "kpis" => {
                let items = self.array(obj, "items", path, true);
                let mut kpis = Vec::new();
                for (i, item) in items.iter().enumerate().take(12) {
                    let item_path = format!("{path}.items[{i}]");
                    let Some(o) = self.object(item, &item_path) else {
                        continue;
                    };
                    kpis.push(Kpi {
                        label: self.required_text(o, "label", &item_path),
                        value: self.required_text(o, "value", &item_path),
                        note: self.text(o, "note", &item_path),
                    });
                }
                if items.len() > 12 {
                    self.issue(&format!("{path}.items"), "at most 12 KPIs in one row");
                }
                if kpis.is_empty() && !items.is_empty() {
                    return None;
                }
                Some(Block::Kpis(kpis))
            }
            "quote" => Some(Block::Quote {
                text: self.required_text(obj, "text", path),
                source: self.text(obj, "source", path),
            }),
            "page_break" => Some(Block::PageBreak),
            "toc" => Some(Block::Toc),
            other => {
                self.issue(
                    &format!("{path}.type"),
                    format!("unknown block type \"{other}\"; use heading, paragraph, list, table, chart, kpis, quote, page_break or toc"),
                );
                None
            }
        }
    }

    fn string_list(
        &mut self,
        obj: &Map<String, Value>,
        key: &str,
        path: &str,
        max: usize,
    ) -> Vec<String> {
        let values = self.array(obj, key, path, true);
        if values.len() > max {
            self.issue(&format!("{path}.{key}"), format!("more than {max} items"));
        }
        let mut out = Vec::new();
        for (i, v) in values.iter().enumerate().take(max) {
            match v {
                Value::String(s) => out.push(s.trim().to_string()),
                Value::Number(n) => out.push(n.to_string()),
                _ => self.issue(&format!("{path}.{key}[{i}]"), "must be a string"),
            }
        }
        out
    }

    fn format_of(&mut self, value: Option<&Value>, path: &str) -> CellFormat {
        match value.and_then(Value::as_str) {
            None => CellFormat::Text,
            Some(f) => CellFormat::parse(f).unwrap_or_else(|| {
                self.issue(
                    path,
                    "must be text, number, integer, currency, percent or date",
                );
                CellFormat::Text
            }),
        }
    }

    fn table(&mut self, obj: &Map<String, Value>, path: &str) -> Option<Table> {
        let column_values = self.array(obj, "columns", path, true);
        if column_values.is_empty() {
            self.issue(&format!("{path}.columns"), "needs at least one column");
            return None;
        }
        if column_values.len() > MAX_COLUMNS {
            self.issue(
                &format!("{path}.columns"),
                format!("more than {MAX_COLUMNS} columns"),
            );
            return None;
        }
        let mut columns = Vec::new();
        for (i, c) in column_values.iter().enumerate() {
            let col_path = format!("{path}.columns[{i}]");
            match c {
                Value::String(s) => columns.push(Column {
                    header: s.trim().to_string(),
                    format: CellFormat::Text,
                }),
                Value::Object(o) => {
                    let header = self.required_text(o, "header", &col_path);
                    let format = self.format_of(o.get("format"), &format!("{col_path}.format"));
                    columns.push(Column { header, format });
                }
                _ => self.issue(&col_path, "must be a header string or {header, format}"),
            }
        }
        let row_values = self.array(obj, "rows", path, true);
        if row_values.len() > MAX_TABLE_ROWS {
            self.issue(
                &format!("{path}.rows"),
                format!("more than {MAX_TABLE_ROWS} rows"),
            );
            return None;
        }
        let mut rows = Vec::with_capacity(row_values.len());
        for (r, row) in row_values.iter().enumerate() {
            let row_path = format!("{path}.rows[{r}]");
            let Value::Array(cells) = row else {
                self.issue(&row_path, "must be an array of cells");
                continue;
            };
            if cells.len() != columns.len() {
                self.issue(
                    &row_path,
                    format!(
                        "has {} cells but the table has {} columns",
                        cells.len(),
                        columns.len()
                    ),
                );
                continue;
            }
            let mut parsed = Vec::with_capacity(cells.len());
            for (c, cell) in cells.iter().enumerate() {
                parsed.push(self.cell(cell, columns[c].format, &format!("{row_path}[{c}]")));
            }
            rows.push(parsed);
        }
        Some(Table {
            columns,
            rows,
            caption: self.text(obj, "caption", path),
            totals: obj.get("totals").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    fn cell(&mut self, value: &Value, format: CellFormat, path: &str) -> Cell {
        match value {
            Value::Null => Cell::Empty,
            Value::Number(n) => match n.as_f64() {
                Some(f) if f.is_finite() => Cell::Number(f),
                _ => {
                    self.issue(path, "number out of range");
                    Cell::Empty
                }
            },
            Value::Bool(b) => Cell::Text(if *b { "✓".into() } else { String::new() }),
            Value::String(s) => {
                let text = s.trim();
                if text.is_empty() {
                    return Cell::Empty;
                }
                if format.is_numeric() {
                    // A numeric column must hold numbers: a model that writes
                    // "4,1 mln" leaves the spreadsheet unable to sum it.
                    match parse_number(text) {
                        Some(n) => Cell::Number(n),
                        None => {
                            self.issue(
                                path,
                                format!("\"{text}\" is not a number; numeric columns take plain numbers like 4100000 or 0.054"),
                            );
                            Cell::Text(text.to_string())
                        }
                    }
                } else {
                    Cell::Text(text.to_string())
                }
            }
            _ => {
                self.issue(path, "must be a string, a number or null");
                Cell::Empty
            }
        }
    }

    fn chart(&mut self, obj: &Map<String, Value>, path: &str) -> Option<Chart> {
        let kind = match obj
            .get("chart")
            .or_else(|| obj.get("kind"))
            .and_then(Value::as_str)
        {
            Some("bar") | Some("column") => ChartKind::Bar,
            Some("stacked_bar") => ChartKind::StackedBar,
            Some("line") => ChartKind::Line,
            Some("pie") => ChartKind::Pie,
            Some(other) => {
                self.issue(
                    &format!("{path}.chart"),
                    format!("unknown chart \"{other}\"; use bar, stacked_bar, line or pie"),
                );
                return None;
            }
            None => {
                self.issue(
                    &format!("{path}.chart"),
                    "is required: bar, stacked_bar, line or pie",
                );
                return None;
            }
        };
        let categories = self.string_list(obj, "categories", path, MAX_CHART_POINTS);
        let series_values = self.array(obj, "series", path, true);
        if series_values.is_empty() {
            self.issue(&format!("{path}.series"), "needs at least one series");
        }
        if series_values.len() > MAX_SERIES {
            self.issue(
                &format!("{path}.series"),
                format!("at most {MAX_SERIES} series"),
            );
        }
        let mut series = Vec::new();
        for (i, s) in series_values.iter().enumerate().take(MAX_SERIES) {
            let s_path = format!("{path}.series[{i}]");
            let Some(o) = self.object(s, &s_path) else {
                continue;
            };
            let name = self.text(o, "name", &s_path).unwrap_or_default();
            let mut values = Vec::new();
            for (j, v) in self.array(o, "values", &s_path, true).iter().enumerate() {
                let v_path = format!("{s_path}.values[{j}]");
                match v {
                    Value::Number(n) => values.push(n.as_f64().unwrap_or(0.0)),
                    Value::String(t) => match parse_number(t) {
                        Some(n) => values.push(n),
                        None => {
                            self.issue(&v_path, "must be a number");
                            values.push(0.0);
                        }
                    },
                    Value::Null => values.push(0.0),
                    _ => {
                        self.issue(&v_path, "must be a number");
                        values.push(0.0);
                    }
                }
            }
            if values.len() != categories.len() {
                self.issue(
                    &format!("{s_path}.values"),
                    format!(
                        "has {} values but there are {} categories",
                        values.len(),
                        categories.len()
                    ),
                );
            }
            if kind == ChartKind::Pie && values.iter().any(|v| *v < 0.0) {
                self.issue(
                    &format!("{s_path}.values"),
                    "a pie chart takes no negative values",
                );
            }
            series.push(Series { name, values });
        }
        if kind == ChartKind::Pie && series.len() > 1 {
            self.issue(
                &format!("{path}.series"),
                "a pie chart takes exactly one series",
            );
        }
        if categories.is_empty() {
            self.issue(&format!("{path}.categories"), "needs at least one category");
        }
        let format = self.format_of(obj.get("format"), &format!("{path}.format"));
        Some(Chart {
            kind,
            title: self.text(obj, "title", path),
            categories,
            series,
            caption: self.text(obj, "caption", path),
            format: if format == CellFormat::Text {
                CellFormat::Number
            } else {
                format
            },
        })
    }

    fn slides(&mut self, values: &[Value]) -> Vec<Slide> {
        if values.len() > MAX_SLIDES {
            self.issue("slides", format!("more than {MAX_SLIDES} slides"));
            return Vec::new();
        }
        let mut slides = Vec::new();
        for (i, v) in values.iter().enumerate() {
            let path = format!("slides[{i}]");
            let Some(o) = self.object(v, &path) else {
                continue;
            };
            let role = match o.get("role").and_then(Value::as_str) {
                None => SlideRole::Content,
                Some(r) => match SlideRole::parse(r) {
                    Some(role) => role,
                    None => {
                        self.issue(
                            &format!("{path}.role"),
                            format!("unknown role \"{r}\"; use title, section, content, two_columns, chart, table or closing"),
                        );
                        continue;
                    }
                },
            };
            let title = self.required_text(o, "title", &path);
            let blocks_key = if o.contains_key("left") {
                "left"
            } else {
                "blocks"
            };
            let blocks_values = self.array(o, blocks_key, &path, false);
            let blocks = self.blocks(blocks_values, &format!("{path}.{blocks_key}"));
            let right_values = self.array(o, "right", &path, false);
            let right = self.blocks(right_values, &format!("{path}.right"));
            match role {
                SlideRole::Chart if !blocks.iter().any(|b| matches!(b, Block::Chart(_))) => self
                    .issue(
                        &format!("{path}.blocks"),
                        "a chart slide needs a chart block",
                    ),
                SlideRole::Table if !blocks.iter().any(|b| matches!(b, Block::Table(_))) => self
                    .issue(
                        &format!("{path}.blocks"),
                        "a table slide needs a table block",
                    ),
                SlideRole::TwoColumns if right.is_empty() => self.issue(
                    &format!("{path}.right"),
                    "a two_columns slide needs blocks for the right column",
                ),
                _ => {}
            }
            slides.push(Slide {
                role,
                title,
                subtitle: self.text(o, "subtitle", &path),
                blocks,
                right,
                notes: self.text(o, "notes", &path),
            });
        }
        slides
    }

    fn sheets(&mut self, values: &[Value]) -> Vec<Sheet> {
        if values.len() > MAX_SHEETS {
            self.issue("sheets", format!("more than {MAX_SHEETS} sheets"));
            return Vec::new();
        }
        let mut sheets = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for (i, v) in values.iter().enumerate() {
            let path = format!("sheets[{i}]");
            let Some(o) = self.object(v, &path) else {
                continue;
            };
            let name = sheet_name(
                &self
                    .text(o, "name", &path)
                    .unwrap_or_else(|| format!("Arkusz{}", i + 1)),
                &names,
            );
            names.push(name.clone());
            let Some(table) = self.table(o, &path) else {
                continue;
            };
            let chart = match o.get("chart") {
                None | Some(Value::Null) => None,
                Some(c) => {
                    let c_path = format!("{path}.chart");
                    self.object(c, &c_path)
                        .and_then(|co| self.chart(co, &c_path))
                }
            };
            sheets.push(Sheet { name, table, chart });
        }
        sheets
    }
}

/// Excel sheet names: at most 31 characters, none of `[]:*?/\`, unique.
fn sheet_name(raw: &str, taken: &[String]) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\'))
        .take(31)
        .collect();
    let base = if cleaned.trim().is_empty() {
        "Arkusz".to_string()
    } else {
        cleaned.trim().to_string()
    };
    if !taken.iter().any(|t| t.eq_ignore_ascii_case(&base)) {
        return base;
    }
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let head: String = base.chars().take(31 - suffix.len()).collect();
            format!("{head}{suffix}")
        })
        .find(|candidate| !taken.iter().any(|t| t.eq_ignore_ascii_case(candidate)))
        .expect("an unbounded suffix range always yields a free name")
}

/// Reads a number written the way people write them: `4 100 000`, `4,1`,
/// `5.4%` (as 0.054), `1 234,50 zł`. `None` when it is not a number.
pub fn parse_number(raw: &str) -> Option<f64> {
    let mut s: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{a0}' && *c != '\u{202f}')
        .collect();
    let percent = s.ends_with('%');
    if percent {
        s.pop();
    }
    for suffix in ["zł", "PLN", "EUR", "€", "$", "USD"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            s = rest.to_string();
        }
    }
    if let Some(rest) = s.strip_prefix('$') {
        s = rest.to_string();
    }
    if s.is_empty() {
        return None;
    }
    let commas = s.matches(',').count();
    let dots = s.matches('.').count();
    let normalized = match (commas, dots) {
        (0, _) if dots > 1 => s.replace('.', ""),
        (1, 0) => s.replace(',', "."),
        (_, 1) if commas > 0 && s.find(',') < s.find('.') => s.replace(',', ""),
        (1, _) if dots > 0 => s.replace('.', "").replace(',', "."),
        (c, 0) if c > 1 => s.replace(',', ""),
        _ => s,
    };
    // A percent is scaled in the decimal text: dividing the parsed float by
    // 100 would store 5,4% as 0.054000000000000006.
    let value: f64 = if percent {
        format!("{normalized}e-2").parse().ok()?
    } else {
        normalized.parse().ok()?
    };
    value.is_finite().then_some(value)
}

/// Parses and checks a spec for one output format. `Err` carries every problem
/// found, each with its JSON path.
pub fn parse(value: &Value, format: Format) -> Result<DocumentSpec, Vec<SpecIssue>> {
    let mut p = Parser { issues: Vec::new() };
    let Some(root) = p.object(value, "spec") else {
        return Err(p.issues);
    };
    let title = p.required_text(root, "title", "spec");
    let subtitle = p.text(root, "subtitle", "spec");
    let author = p.text(root, "author", "spec");
    let date = match p.text(root, "date", "spec") {
        None => None,
        Some(d) => match chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d") {
            Ok(date) => Some(date),
            Err(_) => {
                p.issue("spec.date", "must be a date written as YYYY-MM-DD");
                None
            }
        },
    };
    let confidential = root
        .get("confidential")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let block_values = p.array(root, "blocks", "spec", false);
    let blocks = p.blocks(block_values, "blocks");
    let slide_values = p.array(root, "slides", "spec", false);
    let slides = p.slides(slide_values);
    let sheet_values = p.array(root, "sheets", "spec", false);
    let mut sheets = p.sheets(sheet_values);

    match format {
        Format::Docx => {
            if blocks.is_empty() && p.issues.is_empty() {
                p.issue("blocks", "a document needs at least one block");
            }
        }
        Format::Pdf => {
            // A PDF is either pages of blocks or a presentation's slides.
            if blocks.is_empty() && slides.is_empty() && p.issues.is_empty() {
                p.issue(
                    "blocks",
                    "a PDF needs blocks (a document) or slides (a presentation)",
                );
            }
        }
        Format::Pptx => {
            if slides.is_empty() && p.issues.is_empty() {
                p.issue("slides", "a presentation needs at least one slide");
            }
        }
        Format::Xlsx => {
            if sheets.is_empty() {
                // Tables of a document become sheets, so one spec can be
                // written to Word and to Excel.
                let mut names = Vec::new();
                for block in &blocks {
                    if let Block::Table(t) = block {
                        let name = sheet_name(
                            t.caption
                                .as_deref()
                                .unwrap_or(&format!("Tabela{}", names.len() + 1)),
                            &names,
                        );
                        names.push(name.clone());
                        sheets.push(Sheet {
                            name,
                            table: t.clone(),
                            chart: None,
                        });
                    }
                }
            }
            if sheets.is_empty() && p.issues.is_empty() {
                p.issue("sheets", "a workbook needs at least one sheet with a table");
            }
        }
    }

    if !p.issues.is_empty() {
        return Err(p.issues);
    }
    Ok(DocumentSpec {
        title,
        subtitle,
        author,
        date,
        confidential,
        blocks,
        slides,
        sheets,
    })
}

/// Inline text runs: `**bold**`, `*italic*` / `_italic_`. Everything else is
/// literal, so a model's asterisk in "5 * 3" survives when unpaired.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
}

pub fn inline_runs(text: &str) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut bold = false;
    let mut italic = false;
    let mut buf = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let flush = |buf: &mut String, runs: &mut Vec<Run>, bold: bool, italic: bool| {
        if !buf.is_empty() {
            runs.push(Run {
                text: std::mem::take(buf),
                bold,
                italic,
            });
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            let closes = bold;
            if closes || has_closing(&chars, i + 2, "**") {
                flush(&mut buf, &mut runs, bold, italic);
                bold = !bold;
                i += 2;
                continue;
            }
        } else if (c == '*' || c == '_') && (italic || opens_italic(&chars, i)) {
            let closing = italic;
            if closing || has_closing(&chars, i + 1, &c.to_string()) {
                flush(&mut buf, &mut runs, bold, italic);
                italic = !italic;
                i += 1;
                continue;
            }
        }
        buf.push(c);
        i += 1;
    }
    flush(&mut buf, &mut runs, bold, italic);
    runs
}

fn opens_italic(chars: &[char], i: usize) -> bool {
    let prev_ok = i == 0 || !chars[i - 1].is_alphanumeric();
    let next_ok = chars.get(i + 1).is_some_and(|c| !c.is_whitespace());
    prev_ok && next_ok
}

fn has_closing(chars: &[char], from: usize, marker: &str) -> bool {
    let rest: String = chars[from.min(chars.len())..].iter().collect();
    rest.contains(marker)
}

/// Plain text of inline-marked text (markers removed).
pub fn plain(text: &str) -> String {
    inline_runs(text).into_iter().map(|r| r.text).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_problem_is_reported_with_its_path() {
        let spec = json!({
            "title": "Raport",
            "blocks": [
                {"type": "heading", "level": 7, "text": "A"},
                {"type": "table", "columns": ["Oddział", {"header": "Plan", "format": "currency"}],
                 "rows": [["Gdańsk", "4,1 mln"], ["Gdynia"]]},
                {"type": "chart", "chart": "bar", "categories": ["a", "b"],
                 "series": [{"name": "x", "values": [1]}]},
                {"type": "unknown"}
            ]
        });
        let issues = parse(&spec, Format::Docx).unwrap_err();
        let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "blocks[0].level",
                "blocks[1].rows[0][1]",
                "blocks[1].rows[1]",
                "blocks[2].series[0].values",
                "blocks[3].type"
            ]
        );
    }

    #[test]
    fn numbers_are_read_as_people_write_them() {
        assert_eq!(parse_number("4 100 000"), Some(4_100_000.0));
        assert_eq!(parse_number("1 234,50 zł"), Some(1234.5));
        assert_eq!(parse_number("1,234.50"), Some(1234.5));
        assert_eq!(parse_number("1.234.567"), Some(1_234_567.0));
        assert_eq!(parse_number("5,4%"), Some(0.054));
        assert_eq!(parse_number("4,1 mln"), None);
    }
}
