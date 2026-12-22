// === File: addon/ui/layout.rs - layout primitives (Stack/Grid/Spacer/Divider/Split) ===

use serde::{Deserialize, Serialize};

use super::theme::{Align, Direction, Justify, Size, SizeUnit, Spacing};
use super::UiComponent;

// =============================================================================
// LayoutComponent - sub-enum dla prymitywów rozkładu
// =============================================================================

/// Kontenery rozkładu (flex/grid). Sub-enum włączany do `UiComponent::Layout`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LayoutComponent {
    /// Kontener kierunkowy (zastępuje ad-hoc CSS flex). Pionowo = kolumna,
    /// poziomo = rząd. Wsparcie dla wrap, gap, padding, align/justify.
    Stack {
        direction: Direction,
        gap: Spacing,
        align: Align,
        justify: Justify,
        #[serde(default)]
        wrap: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding: Option<Spacing>,
        children: Vec<UiComponent>,
    },

    /// Grid (CSS Grid-like). Trackingi definiowane przez `GridTrack`,
    /// opcjonalne named template areas, każdy item może mieć span.
    Grid {
        columns: GridTrack,
        rows: GridTrack,
        gap: Spacing,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        areas: Option<Vec<Vec<String>>>,
        children: Vec<GridItem>,
    },

    /// Wymuszony odstęp na osi (Vertical = vspace, Horizontal = hspace).
    Spacer {
        size: Spacing,
        #[serde(default = "default_direction_vertical")]
        direction: Direction,
    },

    /// Linia rozdzielająca. `direction` = oś linii (Horizontal = pozioma
    /// kreska między sekcjami, Vertical = pionowa w toolbarze).
    Divider {
        direction: Direction,
        #[serde(default = "default_spacing_none")]
        spacing: Spacing,
    },

    /// 2-pane split - `primary_size` decyduje o udziale pierwszego panelu
    /// (np. `Percent(40)` = 40% / 60%). Brak resize na razie (Chunk 2.x).
    Split {
        direction: Direction,
        primary_size: Size,
        gap: Spacing,
        primary: Box<UiComponent>,
        secondary: Box<UiComponent>,
    },
}

fn default_direction_vertical() -> Direction {
    Direction::Vertical
}

fn default_spacing_none() -> Spacing {
    Spacing::None
}

// =============================================================================
// GridTrack - definicja trackingów dla Grid
// =============================================================================

/// Sposób definiowania trackingów (kolumn/wierszy) w `LayoutComponent::Grid`.
/// `Repeat` = N równych trackingów; `Explicit` = lista konkretnych rozmiarów;
/// `AutoFill` = `repeat(auto-fill, minmax(min, max))`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GridTrack {
    Repeat { count: u32, size: Size },
    Explicit { tracks: Vec<Size> },
    AutoFill { min: SizeUnit, max: SizeUnit },
}

// =============================================================================
// GridItem - komórka grida z pozycjonowaniem
// =============================================================================

/// Pojedyncza komórka grida. Można podać `area` (odniesienie do `areas`
/// w `Grid`) ALBO konkretne linie startu/końca w kolumnie/wierszu.
/// Domyślnie auto-flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_end: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_end: Option<u32>,
    pub component: UiComponent,
}

// =============================================================================
// Tests
// =============================================================================
