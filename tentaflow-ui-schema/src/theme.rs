// === File: addon/ui/theme.rs - theme tokens (Color/Spacing/TextStyle/Radius/Shadow/FontWeight/Size/utility enums) ===

use serde::{Deserialize, Serialize};

// =============================================================================
// Color - semantic role, NIE hex. Renderer mapuje na konkretną wartość motywu.
// =============================================================================

/// Semantyczna rola koloru. Addon NIGDY nie wybiera hex - wybiera rolę,
/// renderer (HTML/WGPU) podstawia wartość z aktywnego motywu (dark/light/HC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Primary,
    PrimaryHover,
    Accent,
    AccentHover,

    Success,
    Warning,
    Danger,
    Info,

    Text,
    TextMuted,
    TextSubtle,
    TextInverse,

    Bg,
    BgElevated,
    BgSurface,
    BgInput,

    Border,
    BorderHover,
}

// =============================================================================
// Spacing - skala 8-stopniowa
// =============================================================================

/// Skala odstępów. Mapuje na konkretne piksele w rendererze (Xs=6, Sm=8,
/// Md=12, Lg=16, Xl=24, Xxl=36, Xxxl=60).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spacing {
    None,
    Xxs,
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xxl,
    Xxxl,
}

// =============================================================================
// TextStyle - typografia semantyczna
// =============================================================================

/// Semantyczna typografia - addon mówi "to jest nagłówek sekcji", nie
/// "rozmiar 18 pikseli weight 700". Renderer dobiera konkretne wartości.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Caption,
    Body,
    BodyStrong,
    Heading1,
    Heading2,
    Heading3,
    Heading4,
    Hero,
    Code,
    Label,
}

// =============================================================================
// Radius - zaokrąglenie rogów
// =============================================================================

/// Stopień zaokrąglenia rogów. `Full` daje pełen okrąg (avatar/status-dot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Radius {
    None,
    Sm,
    Md,
    Lg,
    Full,
}

// =============================================================================
// Shadow - głębokość cienia
// =============================================================================

/// Stopień cienia. `Glow` to świecący accent dla aktywnych elementów (np.
/// focus przycisku Primary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shadow {
    None,
    Sm,
    Md,
    Lg,
    Glow,
}

// =============================================================================
// FontWeight - preferuj TextStyle, używaj tylko dla wyjątków
// =============================================================================

/// Waga fontu. W normalnym kodzie addonu używaj `TextStyle` - `FontWeight`
/// jest dla precyzyjnych nadpisań w komponentach niskopoziomowych.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontWeight {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

// =============================================================================
// Utility enums - alignment, direction, cursor
// =============================================================================

/// Wyrównanie na osi poprzecznej (cross-axis) w `Stack`/`Grid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
    Baseline,
}

/// Rozłożenie na osi głównej (main-axis) w `Stack`/`Grid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Kierunek układu - pionowy (kolumna) lub poziomy (rząd).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Vertical,
    Horizontal,
}

/// Styl kursora dla obszarów interaktywnych (Canvas, custom drop-zones).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorStyle {
    Default,
    Pointer,
    Crosshair,
    Move,
    Text,
    NotAllowed,
}

// =============================================================================
// Size / SizeUnit - sizing dla GridTrack i Split
// =============================================================================

/// Jednostka rozmiaru - albo token Spacing (preferowane), albo surowe piksele
/// dla wyjątków (np. fixed track w gridzie 240px sidebar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SizeUnit {
    Spacing { value: Spacing },
    Px { value: u32 },
}

/// Rozmiar trackingu w gridzie lub primary-pane w Split. `Fr` to grid
/// fractional unit (CSS `1fr`), `MinMax` to grid `minmax(min, max)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Size {
    Auto,
    Fill,
    Fixed { unit: SizeUnit },
    Percent { value: u8 },
    Fr { value: u32 },
    MinMax { min: SizeUnit, max: SizeUnit },
}

// =============================================================================
// IconName - whitelist nazw ikon (renderer mapuje na SVG sprite / atlas)
// =============================================================================

/// Whitelisted set of icon names. Addon NIGDY nie sends raw SVG/PNG - tylko
/// semantic name z tej listy. Renderer (HTML: SVG sprite z `icons.svg`,
/// WGPU: texture atlas) wybiera konkretny glif. Nowe ikony dodajemy tutaj
/// po dodaniu sprite'u do renderera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconName {
    Home,
    Dashboard,
    Cameras,
    Alarms,
    Profiles,
    Models,
    Zones,
    Audit,
    Evidence,
    Settings,
    Help,

    Add,
    Edit,
    Delete,
    Save,
    Cancel,
    Search,
    Filter,
    Refresh,
    More,
    Close,
    Check,

    Video,
    Image,
    Person,
    Vehicle,
    Face,
    Document,
    File,
    Folder,
    Code,

    Success,
    Warning,
    Danger,
    Info,
    Locked,
    Unlocked,
    Eye,
    EyeOff,

    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ChevronUp,
    // Kebab-case aliases (`chevron-down`/`-left`/`-right`) accepted on
    // deserialize for compatibility with addons that source wire names
    // straight from the dashboard sprite whitelist.
    #[serde(alias = "chevron-down")]
    ChevronDown,
    #[serde(alias = "chevron-left")]
    ChevronLeft,
    #[serde(alias = "chevron-right")]
    ChevronRight,

    Power,
    Settings2,
    User,
    Users,
    Logout,
    Bell,
    Star,

    // -------------------------------------------------------------------------
    // Dashboard sprite whitelist parity (`tentaflow-core/www/js/app.js`
    // `ADDON_ICON_WHITELIST`). Wire names below are the canonical strings
    // addons send via `json!("icon": "<wire>")`; renderer maps each to
    // `<symbol id="icon-<wire>">` in `www/img/icons.svg`.
    // -------------------------------------------------------------------------
    #[serde(rename = "alert")]
    Alert,
    #[serde(rename = "apps")]
    Apps,
    #[serde(rename = "arrow")]
    Arrow,
    #[serde(rename = "arrow-out")]
    ArrowOut,
    #[serde(rename = "ban")]
    Ban,
    #[serde(rename = "bar-chart")]
    BarChart,
    #[serde(rename = "bolt")]
    Bolt,
    #[serde(rename = "brain")]
    Brain,
    #[serde(rename = "branch")]
    Branch,
    #[serde(rename = "catalog")]
    Catalog,
    #[serde(rename = "chart-line")]
    ChartLine,
    #[serde(rename = "chat")]
    Chat,
    #[serde(rename = "chip")]
    Chip,
    #[serde(rename = "clock")]
    Clock,
    #[serde(rename = "clock-glance")]
    ClockGlance,
    #[serde(rename = "cloud")]
    Cloud,
    #[serde(rename = "cluster")]
    Cluster,
    #[serde(rename = "collapse")]
    Collapse,
    #[serde(rename = "copy")]
    Copy,
    #[serde(rename = "core")]
    Core,
    #[serde(rename = "cpu")]
    Cpu,
    #[serde(rename = "cylinder")]
    Cylinder,
    #[serde(rename = "database")]
    Database,
    #[serde(rename = "desktop")]
    Desktop,
    #[serde(rename = "docker")]
    Docker,
    #[serde(rename = "download")]
    Download,
    #[serde(rename = "external-link")]
    ExternalLink,
    #[serde(rename = "file-text")]
    FileText,
    #[serde(rename = "flow")]
    Flow,
    #[serde(rename = "globe")]
    Globe,
    #[serde(rename = "globe-grid")]
    GlobeGrid,
    #[serde(rename = "gpu")]
    Gpu,
    #[serde(rename = "grid-rows")]
    GridRows,
    #[serde(rename = "grip")]
    Grip,
    #[serde(rename = "home-simple")]
    HomeSimple,
    #[serde(rename = "host")]
    Host,
    #[serde(rename = "iface-lan")]
    IfaceLan,
    #[serde(rename = "iface-loop")]
    IfaceLoop,
    #[serde(rename = "iface-tb")]
    IfaceTb,
    #[serde(rename = "iface-virt")]
    IfaceVirt,
    #[serde(rename = "iface-vpn")]
    IfaceVpn,
    #[serde(rename = "iface-wifi")]
    IfaceWifi,
    #[serde(rename = "key")]
    Key,
    #[serde(rename = "line-chart")]
    LineChart,
    #[serde(rename = "list")]
    List,
    #[serde(rename = "lock")]
    Lock,
    #[serde(rename = "management")]
    Management,
    #[serde(rename = "max")]
    Max,
    #[serde(rename = "meeting")]
    Meeting,
    #[serde(rename = "message")]
    Message,
    #[serde(rename = "mic")]
    Mic,
    #[serde(rename = "min")]
    Min,
    #[serde(rename = "model")]
    Model,
    #[serde(rename = "network")]
    Network,
    #[serde(rename = "network-svg")]
    NetworkSvg,
    #[serde(rename = "os")]
    Os,
    #[serde(rename = "paperclip")]
    Paperclip,
    #[serde(rename = "pause")]
    Pause,
    #[serde(rename = "pi")]
    Pi,
    #[serde(rename = "pin")]
    Pin,
    #[serde(rename = "play")]
    Play,
    #[serde(rename = "plus")]
    Plus,
    #[serde(rename = "prompt")]
    Prompt,
    #[serde(rename = "puzzle")]
    Puzzle,
    #[serde(rename = "question")]
    Question,
    #[serde(rename = "rag-db")]
    RagDb,
    #[serde(rename = "ram")]
    Ram,
    #[serde(rename = "record")]
    Record,
    #[serde(rename = "record-dot")]
    RecordDot,
    #[serde(rename = "registry")]
    Registry,
    #[serde(rename = "rotate")]
    Rotate,
    #[serde(rename = "rules")]
    Rules,
    #[serde(rename = "send")]
    Send,
    #[serde(rename = "services")]
    Services,
    #[serde(rename = "share")]
    Share,
    #[serde(rename = "shield")]
    Shield,
    #[serde(rename = "sparkle")]
    Sparkle,
    #[serde(rename = "speaker")]
    Speaker,
    #[serde(rename = "speaker-alt")]
    SpeakerAlt,
    #[serde(rename = "stop")]
    Stop,
    #[serde(rename = "transform")]
    Transform,
    #[serde(rename = "trash")]
    Trash,
    #[serde(rename = "trend")]
    Trend,
    #[serde(rename = "unlock")]
    Unlock,
    #[serde(rename = "volume")]
    Volume,
    #[serde(rename = "workflow-app")]
    WorkflowApp,
    #[serde(rename = "x")]
    X,
    #[serde(rename = "zap")]
    Zap,
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_name_rejects_unknown() {
        let j = serde_json::json!("not_a_real_icon");
        let r: Result<IconName, _> = serde_json::from_value(j);
        assert!(r.is_err());
    }
}
