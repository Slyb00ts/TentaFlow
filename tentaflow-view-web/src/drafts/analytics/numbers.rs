// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/numbers.rs
// Purpose: The made-up use of the program that every table and chart of the
//          draft is counted from, so they agree with each other.
// =============================================================================

use tentaflow_view::data::{Field, FieldKind, Value};
use tentaflow_view::Locale;

/// The choice of every server or every model.
pub const EVERY: &str = "Wszystkie";

pub const HOUR: i64 = 3_600_000;
pub const DAY: i64 = 24 * HOUR;
/// Of all tokens, how many were read by a model; the rest it wrote.
pub const READ: f64 = 0.72;
pub const MINUTE_OF_SPEECH: f64 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Hour,
    Day,
    Month,
}

/// One hour, day or month, `back` from the present one, and the part of the
/// program that was asked about.
#[derive(Clone, Copy)]
pub struct Span {
    pub period: Period,
    pub back: i64,
    pub now: i64,
    pub share: f64,
}

pub struct Model {
    pub name: &'static str,
    pub sort: &'static str,
    /// In tokens, and in questions.
    pub share: f64,
    pub asks: f64,
    /// Until the first word, usually and for the slowest twentieth.
    pub first: f64,
    pub slow: f64,
    pub pace: f64,
    pub errors: f64,
    /// For a million tokens read and written.
    pub price: Option<(f64, f64)>,
    pub on: &'static [(&'static str, &'static str, f64)],
}

pub const MODELS: [Model; 6] = [
    Model { name: "Qwen3 32B", sort: "Tekst", share: 0.46, asks: 0.38, first: 320.0, slow: 910.0, pace: 62.0, errors: 0.002, price: Some((2.0, 6.0)), on: &[("szpital-gpu", "vLLM", 0.7), ("szpital-01", "vLLM", 0.3)] },
    Model { name: "Qwen3-VL 30B", sort: "Tekst i obraz", share: 0.21, asks: 0.11, first: 480.0, slow: 1450.0, pace: 48.0, errors: 0.006, price: Some((2.5, 7.5)), on: &[("szpital-gpu", "vLLM", 1.0)] },
    Model { name: "Bielik 11B", sort: "Tekst", share: 0.14, asks: 0.16, first: 190.0, slow: 520.0, pace: 88.0, errors: 0.001, price: Some((1.2, 3.6)), on: &[("szpital-01", "vLLM", 1.0)] },
    Model { name: "bge-m3", sort: "Wyszukiwanie", share: 0.11, asks: 0.22, first: 0.0, slow: 0.0, pace: 0.0, errors: 0.0, price: Some((0.1, 0.0)), on: &[("szpital-01", "Wbudowany", 1.0)] },
    Model { name: "Gemma 4 27B", sort: "Tekst i obraz", share: 0.08, asks: 0.06, first: 410.0, slow: 1900.0, pace: 41.0, errors: 0.019, price: None, on: &[("szpital-02", "llama.cpp", 1.0)] },
    Model { name: "Whisper large-v3", sort: "Mowa", share: 0.0, asks: 0.07, first: 0.0, slow: 0.0, pace: 0.0, errors: 0.003, price: Some((0.0, 0.0)), on: &[("szpital-gpu", "Wbudowany", 1.0)] },
];

pub struct Server {
    pub name: &'static str,
    pub about: &'static str,
    pub share: f64,
    pub here: bool,
}

pub const SERVERS: [Server; 4] = [
    Server { name: "szpital-gpu", about: "Fedora 43, 4 × NVIDIA RTX 3090", share: 0.532, here: true },
    Server { name: "szpital-01", about: "Ubuntu 26.04, 2 × AMD Instinct MI210", share: 0.388, here: true },
    Server { name: "szpital-02", about: "Windows Server 2025, Intel Arc Pro B60", share: 0.08, here: true },
    Server { name: "gabinet-mac", about: "macOS 27, Apple M4 Pro", share: 0.0, here: false },
];

/// Who uses it: the name, the group, the share, and seconds of speech in a month.
pub const PEOPLE: [(&str, &str, f64, f64); 7] = [
    ("Anna Kowalska", "Radiologia", 0.17, 61_200.0),
    ("Marek Nowak", "Radiologia", 0.13, 44_300.0),
    ("Ewa Lis", "Lekarze", 0.11, 96_800.0),
    ("Tomasz Zieliński", "Administracja", 0.09, 0.0),
    ("Olga Mazur", "Rejestracja", 0.07, 12_400.0),
    ("Piotr Sowa", "Technicy", 0.06, 0.0),
    ("Julia Wrona", "Lekarze", 0.05, 38_900.0),
];
pub const ACCOUNTS: [(&str, &str, f64, f64); 3] = [("Opisy zdjęć dla systemu HIS", "Klucz API", 0.18, 0.0), ("Nocne streszczenia", "Przepływ", 0.09, 0.0), ("TentaVision", "Dodatek", 0.05, 0.0)];

pub fn number(id: &str, label: &str, decimals: u8, unit: &str) -> Field {
    Field::new(id, label, FieldKind::Number { decimals, unit: unit.into() })
}

/// Always the same number between 0 and 1 for the same place.
pub fn chance(at: usize, of: usize) -> f64 {
    let mixed = (at as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (of as u64 + 7).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    ((mixed ^ (mixed >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 40) as f64 / f64::from(1u32 << 24)
}

impl Span {
    fn size(&self) -> f64 {
        let whole = match self.period { Period::Month => 1.0, Period::Day => 0.046, Period::Hour => 0.0052 };
        whole * (1.0 - 0.09 * self.back as f64).max(0.35) * self.share
    }

    pub fn tokens(&self) -> f64 {
        (64_200_000.0 * self.size()).round()
    }

    pub fn asks(&self) -> f64 {
        (48_210.0 * self.size()).round()
    }

    pub fn speech(&self) -> f64 {
        253_600_000.0 * self.size()
    }

    /// Without the models nobody gave a price for.
    pub fn cost(&self) -> f64 {
        MODELS.iter().filter_map(|model| self.cost_of(model)).sum()
    }

    pub fn cost_of(&self, model: &Model) -> Option<f64> {
        let (read, wrote) = model.price?;
        if model.sort == "Mowa" {
            return Some(self.speech() / 60_000.0 * MINUTE_OF_SPEECH);
        }
        Some(self.tokens() * model.share * (READ * read + (1.0 - READ) * wrote) / 1e6)
    }

    /// `grudzień 2026`, `24 grudnia`, `24 grudnia, 14:00-15:00`.
    pub fn says(&self, locale: &Locale) -> String {
        match self.period {
            Period::Month => locale.month_name(locale.month(self.now) - self.back).to_string(),
            Period::Day => locale.day_and_month(locale.day_of(self.now) - self.back),
            Period::Hour => {
                let from = self.now - self.now.rem_euclid(HOUR) - self.back * HOUR;
                format!("{}, {}-{}", locale.day_and_month(locale.day_of(from)), locale.day_and_clock(from).1, locale.day_and_clock(from + HOUR).1)
            }
        }
    }

    /// Where the bars stand, and which part of the whole each of them is.
    pub fn parts(&self, locale: &Locale) -> (Vec<Value>, Vec<f64>) {
        let today = locale.day_of(self.now);
        let (from, step, many) = match self.period {
            Period::Month => {
                let month = locale.month(self.now) - self.back;
                let (first, next) = (locale.first_of(month), locale.first_of(month + 1));
                (locale.midnight(first), DAY, (next.min(today + 1) - first) as usize)
            }
            Period::Day => (locale.midnight(today - self.back), HOUR, if self.back == 0 { 1 + (locale.minute_of(self.now) / 60) as usize } else { 24 }),
            Period::Hour => (self.now - self.now.rem_euclid(HOUR) - self.back * HOUR, 5 * 60_000, 12),
        };
        let weight = |at: usize| {
            let noise = 0.82 + 0.36 * chance(at, 11 + self.back as usize);
            noise * match self.period {
                Period::Month if locale.weekday(locale.day_of(from + at as i64 * DAY)) > 4 => 0.28,
                Period::Day => {
                    let bell = |middle: f64, wide: f64| (-((at as f64 - middle) / wide).powi(2)).exp();
                    bell(10.8, 2.6) + 0.5 * bell(15.0, 2.2) + 0.5 * bell(2.0, 1.2) + 0.04
                }
                _ => 1.0,
            }
        };
        let weights: Vec<f64> = (0..many).map(weight).collect();
        let sum: f64 = weights.iter().sum();
        ((0..many).map(|at| Value::Time(from + at as i64 * step)).collect(), weights.into_iter().map(|weight| weight / sum).collect())
    }

    pub fn axis(&self) -> Field {
        Field::new("at", if self.period == Period::Month { "Dzień" } else { "Czas" }, FieldKind::Time { clock: self.period != Period::Month })
    }
}
