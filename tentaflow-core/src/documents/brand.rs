// =============================================================================
// File: documents/brand.rs - the organization's brand kit
// Purpose: colors, fonts, legal texts, locale and page setup every document
//          falls back to. A Word or PowerPoint template brings its own styles;
//          the brand kit fills only what the template lacks, and it is the
//          whole look of PDF, XLSX and of formats a purpose has no template
//          for. Stored as JSON (one row per organization) next to the font and
//          logo files it names, so one shape serves the wire, the database and
//          the writers.
// =============================================================================

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use super::spec::{Cell, CellFormat};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BrandColors {
    pub primary: String,
    pub accent: String,
    pub text: String,
    pub table_fill: String,
    pub negative: String,
    /// Colors of chart series, in order.
    pub series: Vec<String>,
}

impl Default for BrandColors {
    fn default() -> Self {
        Self {
            primary: "#1F4E79".into(),
            accent: "#E8A33D".into(),
            text: "#1D2733".into(),
            table_fill: "#EAF1F8".into(),
            negative: "#C0392B".into(),
            series: vec![
                "#1F4E79".into(),
                "#E8A33D".into(),
                "#4C9F70".into(),
                "#8A96A3".into(),
                "#7B5EA7".into(),
                "#D1603D".into(),
            ],
        }
    }
}

/// One uploaded font file. Bytes live in the document file store under
/// `sha256`; the family and style come from the font itself at upload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FontFile {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub sha256: String,
    pub file_name: String,
}

/// An uploaded logo (PNG or SVG) in the document file store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LogoFile {
    pub sha256: String,
    pub file_name: String,
    /// `png` or `svg`.
    pub kind: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DateStyle {
    /// 17.12.2026
    #[default]
    Numeric,
    /// 17 grudnia 2026
    Long,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageSize {
    #[default]
    A4,
    Letter,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BrandKit {
    pub company_name: String,
    pub colors: BrandColors,
    /// Font family of headings and of body text. A family with no uploaded
    /// file and not bundled falls back to the bundled sans.
    pub heading_font: String,
    pub body_font: String,
    pub fonts: Vec<FontFile>,
    /// The admin confirmed the font license allows embedding in documents and
    /// installing on every node of the organization.
    pub fonts_license_confirmed: bool,
    pub logo_light: Option<LogoFile>,
    pub logo_dark: Option<LogoFile>,
    pub footer_text: String,
    pub confidential_text: String,
    /// `pl`, `en`, `de`, `es`, `fr`.
    pub locale: String,
    pub date_style: DateStyle,
    /// ISO 4217 code shown with currency cells.
    pub currency: String,
    pub page_size: PageSize,
    pub margin_mm: u32,
}

impl Default for BrandKit {
    fn default() -> Self {
        Self {
            company_name: String::new(),
            colors: BrandColors::default(),
            heading_font: super::fonts::DEFAULT_FAMILY.into(),
            body_font: super::fonts::DEFAULT_FAMILY.into(),
            fonts: Vec::new(),
            fonts_license_confirmed: false,
            logo_light: None,
            logo_dark: None,
            footer_text: String::new(),
            confidential_text: String::new(),
            locale: "pl".into(),
            date_style: DateStyle::Numeric,
            currency: "PLN".into(),
            page_size: PageSize::A4,
            margin_mm: 22,
        }
    }
}

/// A brand kit field an admin got wrong, by field name.
#[derive(Debug, Clone, PartialEq)]
pub struct BrandIssue {
    pub field: String,
    pub message: String,
}

impl BrandKit {
    /// Checks what the writers rely on: colors they can parse, a known
    /// locale and a sane margin.
    pub fn validate(&self) -> Vec<BrandIssue> {
        let mut issues = Vec::new();
        let mut color = |field: &str, value: &str| {
            if parse_hex(value).is_none() {
                issues.push(BrandIssue {
                    field: field.into(),
                    message: format!("\"{value}\" is not a #RRGGBB color"),
                });
            }
        };
        color("colors.primary", &self.colors.primary);
        color("colors.accent", &self.colors.accent);
        color("colors.text", &self.colors.text);
        color("colors.table_fill", &self.colors.table_fill);
        color("colors.negative", &self.colors.negative);
        for (i, c) in self.colors.series.iter().enumerate() {
            color(&format!("colors.series[{i}]"), c);
        }
        if self.colors.series.is_empty() {
            issues.push(BrandIssue {
                field: "colors.series".into(),
                message: "needs at least one color".into(),
            });
        }
        if !matches!(self.locale.as_str(), "pl" | "en" | "de" | "es" | "fr") {
            issues.push(BrandIssue {
                field: "locale".into(),
                message: "must be pl, en, de, es or fr".into(),
            });
        }
        if !(5..=60).contains(&self.margin_mm) {
            issues.push(BrandIssue {
                field: "margin_mm".into(),
                message: "must be between 5 and 60 mm".into(),
            });
        }
        if self.currency.len() != 3 || !self.currency.chars().all(|c| c.is_ascii_uppercase()) {
            issues.push(BrandIssue {
                field: "currency".into(),
                message: "must be a three-letter ISO code such as PLN".into(),
            });
        }
        issues
    }

    pub fn series_color(&self, index: usize) -> &str {
        let series = &self.colors.series;
        if series.is_empty() {
            return &self.colors.primary;
        }
        &series[index % series.len()]
    }

    fn separators(&self) -> (char, char) {
        // (thousands, decimal)
        match self.locale.as_str() {
            "en" => (',', '.'),
            "de" | "es" => ('.', ','),
            // Polish and French group with a no-break space.
            _ => ('\u{a0}', ','),
        }
    }

    /// A number as the locale writes it, with `decimals` fraction digits.
    pub fn format_decimal(&self, value: f64, decimals: usize) -> String {
        let (thousands, decimal) = self.separators();
        let negative = value < 0.0;
        let text = format!("{:.*}", decimals, value.abs());
        let (int_part, frac_part) = match text.split_once('.') {
            Some((i, f)) => (i.to_string(), Some(f.to_string())),
            None => (text, None),
        };
        let mut grouped = String::new();
        let digits: Vec<char> = int_part.chars().collect();
        for (i, d) in digits.iter().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                grouped.push(thousands);
            }
            grouped.push(*d);
        }
        let mut out = String::new();
        if negative && (value.abs() >= 0.5 * 10f64.powi(-(decimals as i32))) {
            out.push('-');
        }
        out.push_str(&grouped);
        if let Some(f) = frac_part {
            out.push(decimal);
            out.push_str(&f);
        }
        out
    }

    /// A cell value as it reads in a document (tables, chart labels).
    /// A table cell as text. A number in a text or date column is shown as a
    /// plain number: the model put a number where the column expects words.
    pub fn cell_text(&self, cell: &Cell, format: CellFormat) -> String {
        match cell {
            Cell::Empty => String::new(),
            Cell::Text(t) => t.clone(),
            Cell::Number(n) => match format {
                CellFormat::Text | CellFormat::Date => self.format_value(*n, CellFormat::Number),
                f => self.format_value(*n, f),
            },
        }
    }

    /// BCP 47 tag of the brand locale, for `w:lang` / `a:rPr lang`.
    pub fn lang_tag(&self) -> &'static str {
        match self.locale.as_str() {
            "en" => "en-US",
            "de" => "de-DE",
            "es" => "es-ES",
            "fr" => "fr-FR",
            _ => "pl-PL",
        }
    }

    pub fn format_value(&self, value: f64, format: CellFormat) -> String {
        match format {
            CellFormat::Integer => self.format_decimal(value.round(), 0),
            CellFormat::Currency => {
                let amount = self.format_decimal(value, 2);
                match (self.currency.as_str(), self.locale.as_str()) {
                    ("PLN", "pl") => format!("{amount}\u{a0}zł"),
                    ("USD", "en") => format!("${amount}"),
                    (code, _) => format!("{amount}\u{a0}{code}"),
                }
            }
            CellFormat::Percent => {
                let pct = value * 100.0;
                let decimals = if (pct - pct.round()).abs() < 1e-9 {
                    0
                } else {
                    1
                };
                let sep = if self.locale == "en" { "" } else { "\u{a0}" };
                format!("{}{sep}%", self.format_decimal(pct, decimals))
            }
            CellFormat::Number | CellFormat::Text | CellFormat::Date => {
                let decimals = if (value - value.round()).abs() < 1e-9 {
                    0
                } else if (value * 10.0 - (value * 10.0).round()).abs() < 1e-9 {
                    1
                } else {
                    2
                };
                self.format_decimal(value, decimals)
            }
        }
    }

    /// The Excel number format code for a column format.
    pub fn excel_format(&self, format: CellFormat) -> &'static str {
        match format {
            CellFormat::Integer => "#,##0",
            CellFormat::Number => "#,##0.##",
            CellFormat::Currency => match self.currency.as_str() {
                "PLN" => "#,##0.00\\ \"zł\"",
                "EUR" => "#,##0.00\\ \"€\"",
                "USD" => "\"$\"#,##0.00",
                _ => "#,##0.00",
            },
            CellFormat::Percent => "0.0%",
            CellFormat::Date => match self.locale.as_str() {
                "en" => "mm/dd/yyyy",
                _ => "dd.mm.yyyy",
            },
            CellFormat::Text => "@",
        }
    }

    pub fn format_date(&self, date: NaiveDate) -> String {
        match self.date_style {
            DateStyle::Numeric => match self.locale.as_str() {
                "en" => date.format("%m/%d/%Y").to_string(),
                "es" | "fr" => date.format("%d/%m/%Y").to_string(),
                _ => date.format("%d.%m.%Y").to_string(),
            },
            DateStyle::Long => {
                let month = month_name(&self.locale, date.month());
                match self.locale.as_str() {
                    "en" => format!("{month} {}, {}", date.day(), date.year()),
                    "de" => format!("{}. {month} {}", date.day(), date.year()),
                    "es" => format!("{} de {month} de {}", date.day(), date.year()),
                    _ => format!("{} {month} {}", date.day(), date.year()),
                }
            }
        }
    }

    /// The "page X of Y" words of the locale.
    pub fn page_words(&self) -> (&'static str, &'static str) {
        match self.locale.as_str() {
            "en" => ("Page", "of"),
            "de" => ("Seite", "von"),
            "es" => ("Página", "de"),
            "fr" => ("Page", "sur"),
            _ => ("Strona", "z"),
        }
    }

    pub fn total_word(&self) -> &'static str {
        match self.locale.as_str() {
            "en" => "Total",
            "de" => "Summe",
            "es" => "Total",
            "fr" => "Total",
            _ => "Razem",
        }
    }

    pub fn toc_word(&self) -> &'static str {
        match self.locale.as_str() {
            "en" => "Contents",
            "de" => "Inhalt",
            "es" => "Índice",
            "fr" => "Sommaire",
            _ => "Spis treści",
        }
    }

    /// Caption prefixes for figures and tables.
    pub fn caption_words(&self) -> (&'static str, &'static str) {
        match self.locale.as_str() {
            "en" => ("Figure", "Table"),
            "de" => ("Abbildung", "Tabelle"),
            "es" => ("Figura", "Tabla"),
            "fr" => ("Figure", "Tableau"),
            _ => ("Rysunek", "Tabela"),
        }
    }
}

fn month_name(locale: &str, month: u32) -> &'static str {
    const PL: [&str; 12] = [
        "stycznia",
        "lutego",
        "marca",
        "kwietnia",
        "maja",
        "czerwca",
        "lipca",
        "sierpnia",
        "września",
        "października",
        "listopada",
        "grudnia",
    ];
    const EN: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const DE: [&str; 12] = [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ];
    const ES: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    const FR: [&str; 12] = [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ];
    let table = match locale {
        "en" => &EN,
        "de" => &DE,
        "es" => &ES,
        "fr" => &FR,
        _ => &PL,
    };
    table[(month.clamp(1, 12) - 1) as usize]
}

/// `#RRGGBB` (or `RRGGBB`) to its three channels.
pub fn parse_hex(value: &str) -> Option<(u8, u8, u8)> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some((channel(0)?, channel(2)?, channel(4)?))
}

/// `RRGGBB` without the hash, upper case, as OOXML writes colors. An
/// unparsable value falls back to black, which `validate` already refuses on
/// save.
pub fn ooxml_hex(value: &str) -> String {
    match parse_hex(value) {
        Some((r, g, b)) => format!("{r:02X}{g:02X}{b:02X}"),
        None => "000000".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_the_way_the_locale_writes_them() {
        let mut kit = BrandKit::default();
        assert_eq!(
            kit.format_value(4_320_000.0, CellFormat::Currency),
            "4\u{a0}320\u{a0}000,00\u{a0}zł"
        );
        assert_eq!(kit.format_value(0.054, CellFormat::Percent), "5,4\u{a0}%");
        assert_eq!(kit.format_value(-0.047, CellFormat::Percent), "-4,7\u{a0}%");
        kit.locale = "en".into();
        kit.currency = "USD".into();
        assert_eq!(kit.format_value(1234.5, CellFormat::Currency), "$1,234.50");
    }
}
