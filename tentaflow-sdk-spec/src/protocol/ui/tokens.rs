// =============================================================================
// File: protocol/ui/tokens.rs - semantic UI tokens (catalog §1.1)
// Purpose: uint-wire enums for design tokens addons declare; renderer maps
// them to concrete CSS variables / values. Addon NEVER ships raw HTML/CSS,
// hex colors, font sizes - only these tokens.
// =============================================================================

wire_enum! {
    /// Semantic tone applied to a component or token. `tag` is the colour
    /// of the tag kind (`--k-tag`), e.g. the "#" before a tag's name.
    pub enum Tone {
        Neutral = 0 => "neutral",
        Primary = 1 => "primary",
        Success = 2 => "success",
        Warning = 3 => "warning",
        Critical = 4 => "critical",
        Info = 5 => "info",
        Muted = 6 => "muted",
        Tag = 7 => "tag",
    }
}

wire_enum! {
    /// Visual variant for action buttons.
    pub enum ButtonVariant {
        Primary = 0 => "primary",
        Secondary = 1 => "secondary",
        Tertiary = 2 => "tertiary",
        Ghost = 3 => "ghost",
        Destructive = 4 => "destructive",
        Link = 5 => "link",
    }
}

wire_enum! {
    /// Visual variant for badges.
    pub enum BadgeVariant {
        Solid = 0 => "solid",
        Soft = 1 => "soft",
        Outline = 2 => "outline",
        Pulse = 3 => "pulse",
        Dot = 4 => "dot",
    }
}

wire_enum! {
    /// Visual variant for chips. `raised`: the `raised` background
    /// (`--tf-bg-3`) with a 1 px border, text in the default colour.
    pub enum ChipVariant {
        Solid = 0 => "solid",
        Soft = 1 => "soft",
        Outline = 2 => "outline",
        Removable = 3 => "removable",
        Selectable = 4 => "selectable",
        Toggle = 5 => "toggle",
        Raised = 6 => "raised",
    }
}

wire_enum! {
    /// Density / vertical rhythm of a component or layout.
    pub enum Density {
        Compact = 0 => "compact",
        Default = 1 => "default",
        Comfortable = 2 => "comfortable",
    }
}

wire_enum! {
    /// Spacing scale token (maps to 0/2/4/8/12/16/24/32 px in theme CSS).
    pub enum Spacing {
        Zero = 0 => "zero",
        Xxs = 1 => "xxs",
        Xs = 2 => "xs",
        Sm = 3 => "sm",
        Md = 4 => "md",
        Lg = 5 => "lg",
        Xl = 6 => "xl",
        Xxl = 7 => "xxl",
    }
}

wire_enum! {
    /// Typographic style token (maps to type-scale rule in theme CSS).
    /// `body_sm` / `body_sm_strong` are 13 px (a list row's title, a
    /// navigation item / a panel title), `body_xs` / `body_xs_strong` 12 px
    /// (a row's preview line / a list's title), regular / semibold.
    /// `caption_semibold` is the caption size at 600 (`caption_strong` is
    /// 700).
    pub enum TextStyle {
        Display = 0 => "display",
        Title = 1 => "title",
        H1 = 2 => "h1",
        H2 = 3 => "h2",
        H3 = 4 => "h3",
        H4 = 5 => "h4",
        BodyLg = 6 => "body_lg",
        Body = 7 => "body",
        BodyStrong = 8 => "body_strong",
        Caption = 9 => "caption",
        CaptionStrong = 10 => "caption_strong",
        Overline = 11 => "overline",
        Code = 12 => "code",
        Mono = 13 => "mono",
        Quote = 14 => "quote",
        BodySm = 15 => "body_sm",
        BodySmStrong = 16 => "body_sm_strong",
        BodyXs = 17 => "body_xs",
        BodyXsStrong = 18 => "body_xs_strong",
        CaptionSemibold = 19 => "caption_semibold",
    }
}

wire_enum! {
    /// Text horizontal alignment.
    pub enum TextAlign {
        Start = 0 => "start",
        Center = 1 => "center",
        End = 2 => "end",
        Justify = 3 => "justify",
    }
}

wire_enum! {
    /// CSS `text-wrap` family (wrap/nowrap/balance/pretty).
    pub enum TextWrap {
        Wrap = 0 => "wrap",
        Nowrap = 1 => "nowrap",
        Balance = 2 => "balance",
        Pretty = 3 => "pretty",
    }
}

wire_enum! {
    /// Border-radius token.
    pub enum RadiusToken {
        None = 0 => "none",
        Xs = 1 => "xs",
        Sm = 2 => "sm",
        Md = 3 => "md",
        Lg = 4 => "lg",
        Xl = 5 => "xl",
        Pill = 6 => "pill",
        Circle = 7 => "circle",
    }
}

wire_enum! {
    /// Elevation / box-shadow token.
    pub enum ShadowToken {
        None = 0 => "none",
        Subtle = 1 => "subtle",
        Medium = 2 => "medium",
        Elevated = 3 => "elevated",
        Floating = 4 => "floating",
        AccentGlow = 5 => "accent_glow",
    }
}

wire_enum! {
    /// Split divider rendering (catalog §3 0x0105). `handle` is the default
    /// draggable bar; `line` renders a hairline (still draggable when
    /// `resizable`); `none` hides the divider and separates the panes with a
    /// standard gap instead.
    pub enum SplitDivider {
        Handle = 0 => "handle",
        Line = 1 => "line",
        None = 2 => "none",
    }
}

wire_enum! {
    /// Text-field visual variant (catalog §5 0x0301/0x0302). `outlined` is the
    /// default framed field; `ghost` drops border/background/padding so the
    /// control blends into surrounding content (e.g. inline title editing).
    pub enum InputVariant {
        Outlined = 0 => "outlined",
        Ghost = 1 => "ghost",
    }
}

wire_enum! {
    /// Responsive breakpoint label. Maps to 640/768/1024/1280/1536/1920 px in theme CSS.
    pub enum Breakpoint {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
        Xl = 4 => "xl",
        Xxl = 5 => "xxl",
    }
}

wire_enum! {
    /// Icon size token. Maps to 12/16/20/24/32 px in icon sprite.
    pub enum IconSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
        Xl = 4 => "xl",
    }
}

wire_enum! {
    /// Scroll behavior hint for Scroll commands and ScrollContainer.
    pub enum ScrollBehavior {
        Auto = 0 => "auto",
        Smooth = 1 => "smooth",
        Instant = 2 => "instant",
    }
}

wire_enum! {
    /// Side a Drawer slot opens from.
    pub enum DrawerSide {
        Left = 0 => "left",
        Right = 1 => "right",
        Top = 2 => "top",
        Bottom = 3 => "bottom",
    }
}

wire_enum! {
    /// Target window for `Command::NavigateExternal`.
    pub enum NavigateTarget {
        NewTab = 0 => "new_tab",
        SameTab = 1 => "same_tab",
        SystemBrowser = 2 => "system_browser",
    }
}

wire_enum! {
    /// ARIA live-region politeness.
    pub enum LiveRegion {
        Off = 0 => "off",
        Polite = 1 => "polite",
        Assertive = 2 => "assertive",
    }
}

wire_enum! {
    /// Cursor token; renderer maps to CSS `cursor:` values.
    pub enum CursorToken {
        Default = 0 => "default",
        Pointer = 1 => "pointer",
        Text = 2 => "text",
        Move = 3 => "move",
        Grab = 4 => "grab",
        Grabbing = 5 => "grabbing",
        NotAllowed = 6 => "not_allowed",
        Crosshair = 7 => "crosshair",
        ColResize = 8 => "col_resize",
        RowResize = 9 => "row_resize",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip<T>(v: T) -> T
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + core::fmt::Debug,
    {
        let mut buf = Vec::new();
        minicbor::encode(&v, &mut buf).unwrap();
        let decoded: T = minicbor::decode(&buf).unwrap();
        assert_eq!(decoded, v);
        v
    }

    #[test]
    fn tone_roundtrip_all_variants() {
        for v in [
            Tone::Neutral,
            Tone::Primary,
            Tone::Success,
            Tone::Warning,
            Tone::Critical,
            Tone::Info,
            Tone::Muted,
        ] {
            roundtrip(v);
        }
    }

    #[test]
    fn unknown_variant_rejected() {
        let mut buf = Vec::new();
        let mut enc = minicbor::Encoder::new(&mut buf);
        enc.str("not_a_tone").unwrap();
        let res: Result<Tone, _> = minicbor::decode(&buf);
        assert!(res.is_err());
    }

    #[test]
    fn spacing_wire_strings_match_doc() {
        assert_eq!(Spacing::Zero.as_str(), "zero");
        assert_eq!(Spacing::Xxs.as_str(), "xxs");
        assert_eq!(Spacing::Xxl.as_str(), "xxl");
    }

    #[test]
    fn navigate_target_wire_strings_match_doc() {
        assert_eq!(NavigateTarget::NewTab.as_str(), "new_tab");
        assert_eq!(NavigateTarget::SystemBrowser.as_str(), "system_browser");
    }

    #[test]
    fn shadow_token_roundtrip_all_variants() {
        for v in [
            ShadowToken::None,
            ShadowToken::Subtle,
            ShadowToken::Medium,
            ShadowToken::Elevated,
            ShadowToken::Floating,
            ShadowToken::AccentGlow,
        ] {
            roundtrip(v);
        }
        assert_eq!(ShadowToken::AccentGlow.as_str(), "accent_glow");
    }
}

wire_enum! {
    /// Semantic color token (catalog §1.5).
    pub enum ColorToken {
        BackgroundDefault = 0 => "background_default",
        BackgroundSubtle = 1 => "background_subtle",
        BackgroundMuted = 2 => "background_muted",
        SurfaceDefault = 3 => "surface_default",
        SurfaceRaised = 4 => "surface_raised",
        SurfaceOverlay = 5 => "surface_overlay",
        BorderDefault = 6 => "border_default",
        BorderStrong = 7 => "border_strong",
        BorderSubtle = 8 => "border_subtle",
        TextDefault = 9 => "text_default",
        TextMuted = 10 => "text_muted",
        TextInverse = 11 => "text_inverse",
        AccentPrimary = 12 => "accent_primary",
        AccentSecondary = 13 => "accent_secondary",
        ToneNeutral = 14 => "tone_neutral",
        ToneSuccess = 15 => "tone_success",
        ToneWarning = 16 => "tone_warning",
        ToneCritical = 17 => "tone_critical",
        ToneInfo = 18 => "tone_info",
    }
}

wire_enum! {
    /// Background fill token (catalog §1.5). `surface` is the opaque panel
    /// plane, flat and solid (no blur or translucency), for sidebars and
    /// columns. `raised` (`--tf-bg-3`) is one step above `surface`, e.g. a
    /// tag chip on a panel.
    pub enum BackgroundToken {
        None = 0 => "none",
        Subtle = 1 => "subtle",
        Muted = 2 => "muted",
        Accent = 3 => "accent",
        Inverse = 4 => "inverse",
        Surface = 5 => "surface",
        Raised = 6 => "raised",
    }
}

wire_enum! {
    /// Flexbox cross-axis alignment (catalog §1.5 / §3).
    pub enum FlexAlign {
        Start = 0 => "start",
        End = 1 => "end",
        Center = 2 => "center",
        Baseline = 3 => "baseline",
        Stretch = 4 => "stretch",
    }
}

wire_enum! {
    /// Flexbox main-axis distribution (catalog §1.5 / §3).
    pub enum FlexJustify {
        Start = 0 => "start",
        End = 1 => "end",
        Center = 2 => "center",
        SpaceBetween = 3 => "space_between",
        SpaceAround = 4 => "space_around",
        SpaceEvenly = 5 => "space_evenly",
    }
}

wire_enum! {
    /// Sort direction for Table columns (catalog §1.5 TableSort).
    pub enum SortDirection {
        Asc = 0 => "asc",
        Desc = 1 => "desc",
    }
}

wire_enum! {
    /// Operator of a `List.query` condition (`QueryCondition`). Comparisons
    /// order numbers numerically and text by folded code points; `in` holds
    /// when the item field equals one element of an array value; `contains`
    /// holds when an array item field has the value as an element, or a
    /// text field contains it after folding; `prefix` is a folded text
    /// prefix match.
    pub enum QueryOp {
        Eq = 0 => "eq",
        Ne = 1 => "ne",
        Lt = 2 => "lt",
        Lte = 3 => "lte",
        Gt = 4 => "gt",
        Gte = 5 => "gte",
        In = 6 => "in",
        Contains = 7 => "contains",
        Prefix = 8 => "prefix",
    }
}

wire_enum! {
    /// File upload lifecycle (catalog §1.5 FileMeta).
    pub enum FileUploadStatus {
        Queued = 0 => "queued",
        Uploading = 1 => "uploading",
        Complete = 2 => "complete",
        Error = 3 => "error",
    }
}

wire_enum! {
    /// Step status in WizardShell / StepDef (catalog §1.5).
    pub enum StepStatus {
        Pending = 0 => "pending",
        Current = 1 => "current",
        Complete = 2 => "complete",
        Error = 3 => "error",
        Skipped = 4 => "skipped",
    }
}

wire_enum! {
    /// BottomSheet detent (catalog §1.5 SheetDetent).
    pub enum SheetDetent {
        Small = 0 => "small",
        Medium = 1 => "medium",
        Large = 2 => "large",
        Full = 3 => "full",
    }
}

wire_enum! {
    /// Chart series line style (catalog §1.5 ChartSeriesStyle).
    pub enum ChartSeriesStyle {
        Solid = 0 => "solid",
        Dashed = 1 => "dashed",
        Dotted = 2 => "dotted",
    }
}

wire_enum! {
    /// Chart axis scale (catalog §1.5 ChartAxisScale).
    pub enum ChartAxisScale {
        Linear = 0 => "linear",
        Log = 1 => "log",
        Time = 2 => "time",
        Category = 3 => "category",
    }
}

wire_enum! {
    /// Chart legend position (catalog §1.5 ChartLegend).
    pub enum ChartLegendPosition {
        Top = 0 => "top",
        Bottom = 1 => "bottom",
        Left = 2 => "left",
        Right = 3 => "right",
        None = 4 => "none",
    }
}

wire_enum! {
    /// Chart legend item alignment (catalog §1.5 ChartLegend).
    pub enum ChartLegendAlign {
        Start = 0 => "start",
        Center = 1 => "center",
        End = 2 => "end",
    }
}

wire_enum! {
    /// Table column rendering hint (catalog §1.5 ColumnRender).
    pub enum ColumnRender {
        Text = 0 => "text",
        Number = 1 => "number",
        Currency = 2 => "currency",
        Percent = 3 => "percent",
        Bytes = 4 => "bytes",
        Date = 5 => "date",
        Time = 6 => "time",
        Datetime = 7 => "datetime",
        Relative = 8 => "relative",
        Badge = 9 => "badge",
        Chip = 10 => "chip",
        Tag = 11 => "tag",
        Avatar = 12 => "avatar",
        AvatarGroup = 13 => "avatar_group",
        // Image: cell value is an image URL rendered as a fixed-size `<img>`
        // (object-fit contain); empty value → a muted em-dash placeholder.
        Image = 14 => "image",
        Icon = 15 => "icon",
        Stat = 16 => "stat",
        Trend = 17 => "trend",
        Progress = 18 => "progress",
        Rating = 19 => "rating",
        Actions = 20 => "actions",
        Checkbox = 21 => "checkbox",
        Boolean = 22 => "boolean",
        CustomTemplate = 23 => "custom_template",
    }
}

wire_enum! {
    /// Variant token used by `EmptyState` component (catalog §2 0x0003).
    pub enum EmptyStateVariant {
        Default = 0 => "default",
        Compact = 1 => "compact",
        Illustrated = 2 => "illustrated",
    }
}

wire_enum! {
    /// Flex container direction (catalog §3 0x0101 Flex).
    pub enum FlexDirection {
        Row = 0 => "row",
        RowReverse = 1 => "row_reverse",
        Column = 2 => "column",
        ColumnReverse = 3 => "column_reverse",
    }
}

wire_enum! {
    /// Flex wrap mode (catalog §3 0x0101 Flex).
    pub enum FlexWrap {
        NoWrap = 0 => "no_wrap",
        Wrap = 1 => "wrap",
        WrapReverse = 2 => "wrap_reverse",
    }
}

wire_enum! {
    /// Direction a `List` lays its rows out in (catalog §4 0x0212). A
    /// horizontal list is a row of items, e.g. a tab bar; with
    /// `selected_path` it is a tab list for assistive technology and the
    /// left / right arrows move the selection. `wrap` lays the items out
    /// left to right and breaks them across lines (a tag cloud); each item
    /// still fires `item_click` and carries what its template shows (a
    /// count), and the arrows move as in a horizontal list.
    pub enum ListOrientation {
        Vertical = 0 => "vertical",
        Horizontal = 1 => "horizontal",
        Wrap = 2 => "wrap",
    }
}

wire_enum! {
    /// Split orientation (catalog §3 0x0105 Split).
    pub enum SplitOrientation {
        Horizontal = 0 => "horizontal",
        Vertical = 1 => "vertical",
    }
}

wire_enum! {
    /// Card variant (catalog §3 0x0106 Card / 0x0107 SectionCard).
    pub enum CardVariant {
        Filled = 0 => "filled",
        Outlined = 1 => "outlined",
        Elevated = 2 => "elevated",
        Ghost = 3 => "ghost",
    }
}

wire_enum! {
    /// Divider orientation (catalog §3 0x0108 Divider).
    pub enum DividerOrientation {
        Horizontal = 0 => "horizontal",
        Vertical = 1 => "vertical",
    }
}

wire_enum! {
    /// Divider variant (catalog §3 0x0108 Divider).
    pub enum DividerVariant {
        Default = 0 => "default",
        Subtle = 1 => "subtle",
        Strong = 2 => "strong",
        Dashed = 3 => "dashed",
    }
}

wire_enum! {
    /// Spacer axis (catalog §3 0x0109 Spacer).
    pub enum SpacerAxis {
        X = 0 => "x",
        Y = 1 => "y",
        Both = 2 => "both",
    }
}

wire_enum! {
    /// Tabs visual variant (catalog §3 0x010B Tabs).
    pub enum TabsVariant {
        Default = 0 => "default",
        Pills = 1 => "pills",
        Underlined = 2 => "underlined",
        Boxed = 3 => "boxed",
    }
}

wire_enum! {
    /// NavTabs visual variant (catalog §3 0x010C NavTabs).
    pub enum NavTabsVariant {
        Default = 0 => "default",
        Underlined = 1 => "underlined",
        Pills = 2 => "pills",
    }
}

wire_enum! {
    /// Accordion mutex mode (catalog §3 0x010E Accordion).
    pub enum AccordionMode {
        Single = 0 => "single",
        Multiple = 1 => "multiple",
    }
}

wire_enum! {
    /// Breadcrumb separator style (catalog §3 0x0110 Breadcrumb).
    pub enum BreadcrumbSeparator {
        Chevron = 0 => "chevron",
        Slash = 1 => "slash",
        Dot = 2 => "dot",
    }
}

wire_enum! {
    /// Pagination presentation style (catalog §3 0x0111 Pagination).
    pub enum PaginationVariant {
        Compact = 0 => "compact",
        Full = 1 => "full",
        Input = 2 => "input",
    }
}

wire_enum! {
    /// ScrollContainer orientation (catalog §3 0x0112 ScrollContainer).
    pub enum ScrollOrientation {
        Vertical = 0 => "vertical",
        Horizontal = 1 => "horizontal",
        Both = 2 => "both",
    }
}

wire_enum! {
    /// Markdown inline mark allowed in Paragraph/RichText (catalog §4 0x0203/0x0204).
    pub enum MarkdownMark {
        Bold = 0 => "bold",
        Italic = 1 => "italic",
        Code = 2 => "code",
        Link = 3 => "link",
    }
}

wire_enum! {
    /// Markdown block element allowed in RichText/Markdown (catalog §4 0x0204/0x0220).
    pub enum MarkdownBlock {
        Heading = 0 => "heading",
        List = 1 => "list",
        CodeBlock = 2 => "code_block",
        Blockquote = 3 => "blockquote",
        Table = 4 => "table",
    }
}

wire_enum! {
    /// `KeyValue` layout style (catalog §4 0x0207).
    pub enum KvLayout {
        Stacked = 0 => "stacked",
        Horizontal = 1 => "horizontal",
        Grid = 2 => "grid",
    }
}

wire_enum! {
    /// `Stat` size token (catalog §4 0x0209).
    pub enum StatSize {
        Sm = 0 => "sm",
        Md = 1 => "md",
        Lg = 2 => "lg",
    }
}

wire_enum! {
    /// `Tag` size token (catalog §4 0x020C).
    pub enum TagSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
    }
}

wire_enum! {
    /// `Avatar` size token (catalog §4 0x020D).
    pub enum AvatarSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
        Xl = 4 => "xl",
    }
}

wire_enum! {
    /// `Avatar` outline shape (catalog §4 0x020D).
    pub enum AvatarShape {
        Circle = 0 => "circle",
        Rounded = 1 => "rounded",
        Square = 2 => "square",
    }
}

wire_enum! {
    /// Online/presence indicator for `Avatar` (catalog §4 0x020D).
    pub enum AvatarStatus {
        Online = 0 => "online",
        Offline = 1 => "offline",
        Busy = 2 => "busy",
        Away = 3 => "away",
    }
}

wire_enum! {
    /// Visual spacing between stacked avatars in `AvatarGroup` (catalog §4 0x020E).
    pub enum AvatarOverlap {
        Tight = 0 => "tight",
        Default = 1 => "default",
        Loose = 2 => "loose",
    }
}

wire_enum! {
    /// `BulletList` bullet style (catalog §4 0x020F).
    pub enum BulletListVariant {
        Bullet = 0 => "bullet",
        Numbered = 1 => "numbered",
        Check = 2 => "check",
        Icon = 3 => "icon",
    }
}

wire_enum! {
    /// `Timeline` orientation (catalog §4 0x0210).
    pub enum TimelineOrientation {
        Vertical = 0 => "vertical",
        Horizontal = 1 => "horizontal",
    }
}

wire_enum! {
    /// `Table` visual variant (catalog §4 0x0211).
    pub enum TableVariant {
        Default = 0 => "default",
        Striped = 1 => "striped",
        Borderless = 2 => "borderless",
        Compact = 3 => "compact",
    }
}

wire_enum! {
    /// `Table` row-selection mode (catalog §4 0x0211).
    pub enum TableSelectMode {
        None = 0 => "none",
        Single = 1 => "single",
        Multi = 2 => "multi",
    }
}

wire_enum! {
    /// `Tree` visual variant (catalog §4 0x0213).
    pub enum TreeVariant {
        Default = 0 => "default",
        Compact = 1 => "compact",
        WithIcons = 2 => "with_icons",
    }
}

wire_enum! {
    /// `EmptyCell` rendering style (catalog §4 0x0214).
    pub enum EmptyCellVariant {
        Dash = 0 => "dash",
        EmDash = 1 => "em_dash",
        NA = 2 => "n_a",
        None = 3 => "none",
        Loading = 4 => "loading",
    }
}

wire_enum! {
    /// `Sparkline` visual variant (catalog §4 0x0215).
    pub enum SparklineVariant {
        Line = 0 => "line",
        Area = 1 => "area",
        Bar = 2 => "bar",
    }
}

wire_enum! {
    /// Chart zoom mode (catalog §4 LineChart/AreaChart).
    pub enum ChartZoomMode {
        None = 0 => "none",
        X = 1 => "x",
        Y = 2 => "y",
        Both = 3 => "both",
    }
}

wire_enum! {
    /// `BarChart` orientation (catalog §4 0x0217).
    pub enum ChartOrientation {
        Vertical = 0 => "vertical",
        Horizontal = 1 => "horizontal",
    }
}

wire_enum! {
    /// `BarChart` stacking mode (catalog §4 0x0217).
    pub enum BarStacking {
        None = 0 => "none",
        Stacked = 1 => "stacked",
        Percent = 2 => "percent",
    }
}

wire_enum! {
    /// `AreaChart` stacking mode (catalog §4 0x0218).
    pub enum AreaStacking {
        None = 0 => "none",
        Stacked = 1 => "stacked",
        Percent = 2 => "percent",
    }
}

wire_enum! {
    /// `PieChart` variant (catalog §4 0x0219).
    pub enum PieVariant {
        Pie = 0 => "pie",
        Donut = 1 => "donut",
    }
}

wire_enum! {
    /// `Heatmap` legend placement (catalog §4 0x021B).
    pub enum HeatmapLegendPosition {
        TopRight = 0 => "top_right",
        Bottom = 1 => "bottom",
        None = 2 => "none",
    }
}

wire_enum! {
    /// `Gauge` shape variant (catalog §4 0x021C).
    pub enum GaugeVariant {
        Circular = 0 => "circular",
        Arc = 1 => "arc",
        Semi = 2 => "semi",
    }
}

wire_enum! {
    /// `ProgressBar` visual variant (catalog §4 0x021D).
    pub enum ProgressVariant {
        Default = 0 => "default",
        Striped = 1 => "striped",
        Indeterminate = 2 => "indeterminate",
    }
}

wire_enum! {
    /// `ProgressBar` size token (catalog §4 0x021D).
    pub enum ProgressSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
    }
}

wire_enum! {
    /// `ProgressBar` fill orientation (catalog §4 0x021D). `Horizontal` is the
    /// default (fill grows left→right); `Vertical` is a narrow column whose
    /// fill grows bottom→top, used by ranked-score columns.
    pub enum ProgressOrientation {
        Horizontal = 0 => "horizontal",
        Vertical = 1 => "vertical",
    }
}

wire_enum! {
    /// `RatingDisplay` visual variant (catalog §4 0x021E).
    pub enum RatingVariant {
        Stars = 0 => "stars",
        Hearts = 1 => "hearts",
        Circles = 2 => "circles",
        Numeric = 3 => "numeric",
    }
}

wire_enum! {
    /// `RatingDisplay` precision token (catalog §4 0x021E).
    pub enum RatingPrecision {
        Full = 0 => "full",
        Half = 1 => "half",
        Decimal = 2 => "decimal",
    }
}

wire_enum! {
    /// `Diff` rendering variant (catalog §4 0x021F).
    pub enum DiffVariant {
        Split = 0 => "split",
        Inline = 1 => "inline",
        Unified = 2 => "unified",
    }
}

wire_enum! {
    /// `Markdown` allowed-feature token (catalog §4 0x0220).
    pub enum MarkdownFeature {
        Heading = 0 => "heading",
        List = 1 => "list",
        CodeBlock = 2 => "code_block",
        Blockquote = 3 => "blockquote",
        Table = 4 => "table",
        Link = 5 => "link",
        Image = 6 => "image",
        Emphasis = 7 => "emphasis",
        Strong = 8 => "strong",
        CodeInline = 9 => "code_inline",
    }
}

wire_enum! {
    /// `Markdown.link_target` policy (catalog §4 0x0220).
    pub enum LinkTarget {
        SelfTarget = 0 => "self",
        BlankViaCommand = 1 => "blank_via_command",
    }
}

wire_enum! {
    /// `DataDefinitionList` layout (catalog §4 0x0221).
    pub enum DlLayout {
        Stacked = 0 => "stacked",
        TwoColumn = 1 => "two_column",
    }
}

wire_enum! {
    /// `CalendarMonth.first_day_of_week` (catalog §4 0x0223).
    pub enum DayOfWeek {
        Sunday = 0 => "sunday",
        Monday = 1 => "monday",
    }
}

wire_enum! {
    /// `Image.fit` mode (catalog §4 0x0224).
    pub enum ImageFit {
        Cover = 0 => "cover",
        Contain = 1 => "contain",
        Fill = 2 => "fill",
        None = 3 => "none",
    }
}

wire_enum! {
    /// `Input.type` (catalog §5 0x0301).
    pub enum InputType {
        Text = 0 => "text",
        Email = 1 => "email",
        Password = 2 => "password",
        Url = 3 => "url",
        Phone = 4 => "phone",
        Number = 5 => "number",
        Search = 6 => "search",
    }
}

wire_enum! {
    /// HTML `autocomplete` hint (catalog §5 0x0301).
    pub enum AutocompleteHint {
        Off = 0 => "off",
        On = 1 => "on",
        Name = 2 => "name",
        Email = 3 => "email",
        Username = 4 => "username",
        CurrentPassword = 5 => "current_password",
        NewPassword = 6 => "new_password",
        OneTimeCode = 7 => "one_time_code",
        Tel = 8 => "tel",
        Url = 9 => "url",
        StreetAddress = 10 => "street_address",
        PostalCode = 11 => "postal_code",
    }
}

wire_enum! {
    /// Mobile virtual-keyboard hint (catalog §5 0x0301).
    pub enum InputMode {
        None = 0 => "none",
        Text = 1 => "text",
        Tel = 2 => "tel",
        Url = 3 => "url",
        Email = 4 => "email",
        Numeric = 5 => "numeric",
        Decimal = 6 => "decimal",
        Search = 7 => "search",
    }
}

wire_enum! {
    /// Common input size token (catalog §5 multiple components).
    pub enum InputSize {
        Sm = 0 => "sm",
        Md = 1 => "md",
        Lg = 2 => "lg",
    }
}

wire_enum! {
    /// `SearchBox` visual variant (catalog §5 0x0307).
    pub enum SearchVariant {
        Default = 0 => "default",
        Subtle = 1 => "subtle",
        Prominent = 2 => "prominent",
    }
}

wire_enum! {
    /// `Toggle` size token (catalog §5 0x030A).
    pub enum ToggleSize {
        Sm = 0 => "sm",
        Md = 1 => "md",
        Lg = 2 => "lg",
    }
}

wire_enum! {
    /// `Toggle.label_position` (catalog §5 0x030A).
    pub enum TogglePosition {
        Leading = 0 => "leading",
        Trailing = 1 => "trailing",
    }
}

wire_enum! {
    /// `Checkbox` size token (catalog §5 0x030B).
    pub enum CheckboxSize {
        Sm = 0 => "sm",
        Md = 1 => "md",
        Lg = 2 => "lg",
    }
}

wire_enum! {
    /// `RadioGroup` axis (catalog §5 0x030D).
    pub enum RadioGroupOrientation {
        Horizontal = 0 => "horizontal",
        Vertical = 1 => "vertical",
    }
}

wire_enum! {
    /// `RadioCardGroup` visual variant (catalog §5 0x030E).
    pub enum RadioCardVariant {
        Default = 0 => "default",
        Compact = 1 => "compact",
        Feature = 2 => "feature",
    }
}

wire_enum! {
    /// `SliderRow.layout` (catalog §5 0x0311).
    pub enum SliderRowLayout {
        Horizontal = 0 => "horizontal",
        Compact = 1 => "compact",
    }
}

wire_enum! {
    /// `TimePicker.precision` (catalog §5 0x0316/0x0317).
    pub enum TimePrecision {
        Minute = 0 => "minute",
        Second = 1 => "second",
    }
}

wire_enum! {
    /// Mobile camera-capture hint for `FileInput` (catalog §5 0x0318).
    pub enum FileCapture {
        User = 0 => "user",
        Environment = 1 => "environment",
    }
}

wire_enum! {
    /// `ColorPicker` variant (catalog §5 0x0319).
    pub enum ColorPickerVariant {
        Swatch = 0 => "swatch",
        Wheel = 1 => "wheel",
        Compact = 2 => "compact",
        TokensOnly = 3 => "tokens_only",
    }
}

wire_enum! {
    /// `FormField.layout` (catalog §5 0x031A).
    pub enum FormFieldLayout {
        Stacked = 0 => "stacked",
        Horizontal = 1 => "horizontal",
    }
}

wire_enum! {
    /// `Form.layout` (catalog §5 0x031D).
    pub enum FormLayout {
        Stacked = 0 => "stacked",
        Horizontal = 1 => "horizontal",
        Compact = 2 => "compact",
    }
}

wire_enum! {
    /// `Button.size` (catalog §6 0x0401).
    pub enum ButtonSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
    }
}

wire_enum! {
    /// `Button.icon_position` (catalog §6 0x0401): the icon before the label
    /// or above it (a phone's bottom bar).
    pub enum ButtonIconPosition {
        Leading = 0 => "leading",
        Top = 1 => "top",
    }
}

wire_enum! {
    /// `ButtonGroup.orientation` (catalog §6 0x0403).
    pub enum ButtonGroupOrientation {
        Horizontal = 0 => "horizontal",
        Vertical = 1 => "vertical",
    }
}

wire_enum! {
    /// `Link.underline` / `LinkButton.underline` (catalog §6 0x0404/0x0405).
    pub enum LinkUnderline {
        Always = 0 => "always",
        Hover = 1 => "hover",
        Never = 2 => "never",
    }
}

wire_enum! {
    /// `MenuButton.placement` (catalog §6 0x0406).
    pub enum MenuPlacement {
        BottomStart = 0 => "bottom_start",
        BottomEnd = 1 => "bottom_end",
        TopStart = 2 => "top_start",
        TopEnd = 3 => "top_end",
        LeftStart = 4 => "left_start",
        LeftEnd = 5 => "left_end",
        RightStart = 6 => "right_start",
        RightEnd = 7 => "right_end",
    }
}

wire_enum! {
    /// `SegmentedControl.size` (catalog §6 0x0409).
    pub enum SegmentSize {
        Sm = 0 => "sm",
        Md = 1 => "md",
        Lg = 2 => "lg",
    }
}

wire_enum! {
    /// `FilterChips.mode` (catalog §6 0x040A).
    pub enum FilterChipsMode {
        Single = 0 => "single",
        Multi = 1 => "multi",
    }
}

wire_enum! {
    /// `Fab.size` (catalog §6 0x040C).
    pub enum FabSize {
        Sm = 0 => "sm",
        Md = 1 => "md",
        Lg = 2 => "lg",
    }
}

wire_enum! {
    /// `Fab.position` (catalog §6 0x040C).
    pub enum FabPosition {
        BottomRight = 0 => "bottom_right",
        BottomLeft = 1 => "bottom_left",
        Inline = 2 => "inline",
    }
}

wire_enum! {
    /// `Alert.variant` (catalog §7 0x0501).
    pub enum AlertVariant {
        Default = 0 => "default",
        Filled = 1 => "filled",
        Outlined = 2 => "outlined",
        Soft = 3 => "soft",
    }
}

wire_enum! {
    /// `Banner.position` (catalog §7 0x0502).
    pub enum BannerPosition {
        Top = 0 => "top",
        Inline = 1 => "inline",
    }
}

wire_enum! {
    /// `Skeleton.variant` (catalog §7 0x0506).
    pub enum SkeletonVariant {
        Text = 0 => "text",
        Circle = 1 => "circle",
        Rectangle = 2 => "rectangle",
        Card = 3 => "card",
        TableRow = 4 => "table_row",
    }
}

wire_enum! {
    /// `Spinner.size` (catalog §7 0x0507).
    pub enum SpinnerSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
        Xl = 4 => "xl",
    }
}

wire_enum! {
    /// `Spinner.variant` (catalog §7 0x0507).
    pub enum SpinnerVariant {
        Default = 0 => "default",
        Ring = 1 => "ring",
        Dots = 2 => "dots",
        Bars = 3 => "bars",
    }
}

wire_enum! {
    /// `Modal.size` (catalog §7 0x0509).
    pub enum ModalSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
        Xl = 4 => "xl",
        Fullscreen = 5 => "fullscreen",
    }
}

wire_enum! {
    /// `Drawer.size` (catalog §7 0x050A).
    pub enum DrawerSize {
        Xs = 0 => "xs",
        Sm = 1 => "sm",
        Md = 2 => "md",
        Lg = 3 => "lg",
        Xl = 4 => "xl",
    }
}

wire_enum! {
    /// `Popover.placement` (catalog §7 0x050B).
    pub enum PopoverPlacement {
        Top = 0 => "top",
        TopStart = 1 => "top_start",
        TopEnd = 2 => "top_end",
        Bottom = 3 => "bottom",
        BottomStart = 4 => "bottom_start",
        BottomEnd = 5 => "bottom_end",
        Left = 6 => "left",
        LeftStart = 7 => "left_start",
        LeftEnd = 8 => "left_end",
        Right = 9 => "right",
        RightStart = 10 => "right_start",
        RightEnd = 11 => "right_end",
    }
}

wire_enum! {
    /// `GateScreen.variant` (catalog §7 0x050D).
    pub enum GateVariant {
        AuthRequired = 0 => "auth_required",
        PermissionDenied = 1 => "permission_denied",
        RateLimited = 2 => "rate_limited",
        Maintenance = 3 => "maintenance",
    }
}

wire_enum! {
    /// `VideoStream.controls` (catalog §8 0x0604).
    pub enum VideoControls {
        None = 0 => "none",
        Minimal = 1 => "minimal",
        Full = 2 => "full",
    }
}

wire_enum! {
    /// `LiveCameraTile.status` (catalog §8 0x0605).
    pub enum CameraStatus {
        Online = 0 => "online",
        Offline = 1 => "offline",
        Buffering = 2 => "buffering",
        Error = 3 => "error",
    }
}

wire_enum! {
    /// `MapView.tile_provider` (catalog §8 0x0606).
    pub enum TileProvider {
        Osm = 0 => "osm",
        Mapbox = 1 => "mapbox",
        TileServer = 2 => "tile_server",
    }
}

wire_enum! {
    /// `CodeEditor.theme` (catalog §8 0x0607).
    pub enum CodeEditorTheme {
        Auto = 0 => "auto",
        Light = 1 => "light",
        Dark = 2 => "dark",
    }
}

wire_enum! {
    /// `Terminal.theme` (catalog §8 0x0608).
    pub enum TerminalTheme {
        Default = 0 => "default",
        HighContrast = 1 => "high_contrast",
        Dim = 2 => "dim",
    }
}

wire_enum! {
    /// `Audio.controls` (catalog §8 0x0609).
    pub enum AudioControls {
        None = 0 => "none",
        Minimal = 1 => "minimal",
        Full = 2 => "full",
    }
}

wire_enum! {
    /// `Audio.variant` (catalog §8 0x0609).
    pub enum AudioVariant {
        Default = 0 => "default",
        Compact = 1 => "compact",
        Waveform = 2 => "waveform",
    }
}

wire_enum! {
    /// `AudioCapture.mode` (catalog §8 0x0612).
    pub enum AudioCaptureMode {
        PushToTalk = 0 => "push_to_talk",
        Vad = 1 => "vad",
    }
}

wire_enum! {
    /// `AudioCapture.variant` (catalog §8 0x0612). `standalone` is the vertical
    /// column (waves framing the mic, label + status below); `docked` is the
    /// horizontal strip for recording docks (mic on the left, one waveform on
    /// the right, no idle label - status only when non-empty).
    pub enum AudioCaptureVariant {
        Standalone = 0 => "standalone",
        Docked = 1 => "docked",
    }
}

wire_enum! {
    /// `FpsCounter.variant` (catalog §8 0x060E).
    pub enum FpsVariant {
        Minimal = 0 => "minimal",
        Detailed = 1 => "detailed",
    }
}

wire_enum! {
    /// `Stopwatch.variant` (catalog §8 0x0610).
    pub enum StopwatchVariant {
        Seconds = 0 => "seconds",
        Minutes = 1 => "minutes",
        Hours = 2 => "hours",
        Full = 3 => "full",
    }
}

wire_enum! {
    /// `Carousel.gestures` (catalog §8 0x060C).
    pub enum CarouselGestures {
        Swipe = 0 => "swipe",
        ArrowsOnly = 1 => "arrows_only",
        None = 2 => "none",
    }
}

wire_enum! {
    /// `PdfViewer.zoom_mode` (catalog §8 0x060D).
    pub enum PdfZoomMode {
        FitWidth = 0 => "fit_width",
        FitHeight = 1 => "fit_height",
        Actual = 2 => "actual",
        Custom = 3 => "custom",
    }
}

wire_enum! {
    /// `StepProgress.variant` (catalog §8 0x060F).
    pub enum StepProgressVariant {
        Horizontal = 0 => "horizontal",
        Vertical = 1 => "vertical",
        Compact = 2 => "compact",
    }
}

wire_enum! {
    /// `IFrame.sandbox` token (catalog §8 0x060A). Allow-listed tokens only;
    /// host validator rejects `allow-same-origin`, `allow-top-navigation`,
    /// `allow-popups-to-escape-sandbox` per spec.
    pub enum IFrameSandbox {
        AllowScripts = 0 => "allow-scripts",
        AllowForms = 1 => "allow-forms",
        AllowPopups = 2 => "allow-popups",
        AllowModals = 3 => "allow-modals",
    }
}

wire_enum! {
    /// `IFrame.referrer_policy` (catalog §8 0x060A). Default `no-referrer`.
    pub enum IFrameReferrerPolicy {
        NoReferrer = 0 => "no-referrer",
        NoReferrerWhenDowngrade = 1 => "no-referrer-when-downgrade",
        Origin = 2 => "origin",
        OriginWhenCrossOrigin = 3 => "origin-when-cross-origin",
        SameOrigin = 4 => "same-origin",
        StrictOrigin = 5 => "strict-origin",
        StrictOriginWhenCrossOrigin = 6 => "strict-origin-when-cross-origin",
        UnsafeUrl = 7 => "unsafe-url",
    }
}

wire_enum! {
    /// Semantic border color token for `BorderSide` (catalog §1.5 BoxStyle).
    /// Renderer maps to theme CSS vars (`--tf-border`, `--tf-accent-1`, …).
    pub enum BorderColor {
        Default = 0 => "default",
        Hover = 1 => "hover",
        Accent = 2 => "accent",
        Success = 3 => "success",
        Warning = 4 => "warning",
        Danger = 5 => "danger",
        Transparent = 6 => "transparent",
    }
}

wire_enum! {
    /// Border line style for `BorderSide` (catalog §1.5 BoxStyle).
    pub enum BorderLineStyle {
        Solid = 0 => "solid",
        Dashed = 1 => "dashed",
        None = 2 => "none",
    }
}

wire_enum! {
    /// CSS overflow behavior for `BoxStyle` (catalog §1.5).
    pub enum Overflow {
        Visible = 0 => "visible",
        Hidden = 1 => "hidden",
        Auto = 2 => "auto",
        Scroll = 3 => "scroll",
    }
}

wire_enum! {
    /// `VirtualizedLog.variant` (catalog §8 0x0611).
    pub enum LogVariant {
        Compact = 0 => "compact",
        Default = 1 => "default",
        Expanded = 2 => "expanded",
    }
}

wire_enum! {
    /// Log event level (catalog §8 0x0611 LogEvent).
    pub enum LogLevel {
        Trace = 0 => "trace",
        Debug = 1 => "debug",
        Info = 2 => "info",
        Warn = 3 => "warn",
        Error = 4 => "error",
        Fatal = 5 => "fatal",
    }
}

wire_enum! {
    /// `RelationGraph.layout` (catalog §9 0x0703).
    pub enum GraphLayout {
        ForceDirected = 0 => "force_directed",
        Hierarchical = 1 => "hierarchical",
        Radial = 2 => "radial",
        Manual = 3 => "manual",
    }
}
