// === File: addon/ui/specialized.rs - specialized primitives (Canvas/Sparkline/StackedBar/Heatmap/AccessMatrix/WeeklyScheduleGrid/VideoTile/WelcomeHero/StepProgress/ReqCard/DecisionRow/AlarmFeed/FpsCounter) + DrawCommand vocab ===

use serde::{Deserialize, Serialize};

use super::data_display::{ImageSource, TextAlign};
use super::theme::{Color, CursorStyle, IconName, Size};

// =============================================================================
// SpecializedComponent - domain-specific primitives surfaced by the UI audit.
// =============================================================================

/// Specialized primitives that cannot reasonably be expressed by the generic
/// layout/data_display/form/feedback/action categories: a generic 2D Canvas
/// (draw-command vocab), per-type charts (Sparkline/StackedBar/Heatmap),
/// access/schedule grids, live video tiles with overlays, onboarding/wizard
/// chrome (WelcomeHero/StepProgress/ReqCard/DecisionRow) and stream-bound
/// widgets (AlarmFeed/FpsCounter).
///
/// JSON tag uses snake_case names; none collide with other categories.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SpecializedComponent {
    /// Generic 2D canvas - addon emits draw commands, renderer rasterizes
    /// (HTML Canvas2D today, WGPU widget tomorrow). Pointer events are
    /// dispatched via `on_pointer` with `{ x, y, action, button }` params.
    Canvas {
        width: Size,
        height: Size,
        commands: Vec<DrawCommand>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<Color>,
        #[serde(default = "default_cursor_style")]
        cursor: CursorStyle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_pointer: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_pointer_throttle_ms: Option<u32>,
    },
    /// Trend line - axis-less micro chart used inside stat cards.
    Sparkline {
        points: Vec<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Color>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default)]
        fill: bool,
        #[serde(default)]
        show_dots: bool,
    },
    /// Stacked bar chart (multi-series), horizontal or vertical.
    StackedBar {
        data: Vec<StackedBarItem>,
        #[serde(default)]
        orientation: StackedBarOrientation,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        colors: Vec<Color>,
        #[serde(default)]
        show_legend: bool,
        #[serde(default)]
        show_values: bool,
    },
    /// 2D heatmap (e.g. 24h × 7d access pattern, hourly fps map).
    Heatmap {
        rows: u32,
        cols: u32,
        values: Vec<Vec<f64>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        row_labels: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        col_labels: Vec<String>,
        #[serde(default)]
        color_scale: ColorScale,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_cell_click: Option<String>,
        #[serde(default)]
        show_legend: bool,
    },
    /// Grid of allow/deny cells per role × per resource (M08b, M12b).
    AccessMatrix {
        roles: Vec<String>,
        resources: Vec<AccessResource>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_toggle: Option<String>,
        #[serde(default)]
        readonly: bool,
    },
    /// Weekly schedule (24h × 7d) - heatmap intensity OR editable toggle grid.
    WeeklyScheduleGrid {
        values: Vec<Vec<f64>>,
        #[serde(default)]
        mode: ScheduleMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accent: Option<Color>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_cell_click: Option<String>,
        #[serde(default)]
        readonly: bool,
    },
    /// Live stream video tile. Thin wrapper around `ImageSource` +
    /// frame_storage with optional overlay annotations (bounding boxes,
    /// masks, labels). Distinct from `legacy::LiveCameraTile` (fMP4 stream).
    VideoTile {
        stream_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height_px: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overlays: Vec<VideoOverlay>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_click: Option<String>,
        #[serde(default)]
        show_stats: bool,
    },
    /// Hero with gradient title - used by onboarding/install wizard intro.
    WelcomeHero {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtitle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accent: Option<Color>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<super::UiComponent>,
    },
    /// Wizard step indicator (M13/M15).
    StepProgress {
        steps: Vec<StepInfo>,
        active_index: u32,
        #[serde(default)]
        orientation: StepOrientation,
    },
    /// Request grant card (M15 install wizard access step).
    ReqCard {
        addon_label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        addon_icon: Option<IconName>,
        permission: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default)]
        required: bool,
        #[serde(default)]
        public: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<GrantDecision>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_accept: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_reject: Option<String>,
    },
    /// Decision row - accept/reject side by side (M15b).
    DecisionRow {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<GrantDecision>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_accept: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_reject: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accent: Option<Color>,
    },
    /// Live alarm feed - subscribes to a stream id and renders items
    /// reverse-chronologically.
    AlarmFeed {
        stream_id: String,
        #[serde(default = "default_alarm_feed_max_items")]
        max_items: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_item_click: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height_px: Option<u32>,
    },
    /// Live FPS / metric ticker. Subscribes to a stream and renders the
    /// current value plus an optional sparkline of recent history.
    FpsCounter {
        stream_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        #[serde(default)]
        show_sparkline: bool,
    },
}

fn default_cursor_style() -> CursorStyle {
    CursorStyle::Default
}

fn default_alarm_feed_max_items() -> u32 {
    50
}

// =============================================================================
// DrawCommand - vocabulary for Canvas
// =============================================================================

/// One draw operation queued on a `Canvas`. The vocabulary is intentionally
/// thin: anything more elaborate is composed from primitives. Strokes and
/// fills default to renderer-picked values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawCommand {
    Line {
        from: Point,
        to: Point,
        #[serde(default = "default_draw_color")]
        color: Color,
        #[serde(default = "default_stroke_width")]
        width: f32,
    },
    Polygon {
        points: Vec<Point>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<StrokeSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<Color>,
        #[serde(default)]
        closed: bool,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<StrokeSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<Color>,
        #[serde(default = "default_zero_radius")]
        corner_radius: f32,
    },
    Circle {
        center: Point,
        radius: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<StrokeSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<Color>,
    },
    Text {
        pos: Point,
        text: String,
        #[serde(default = "default_draw_color")]
        color: Color,
        #[serde(default = "default_text_size")]
        size_px: f32,
        #[serde(default)]
        align: TextAlign,
    },
    Image {
        rect: Rect,
        source: ImageSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opacity: Option<f32>,
    },
}

fn default_draw_color() -> Color {
    Color::Text
}
fn default_stroke_width() -> f32 {
    1.0
}
fn default_zero_radius() -> f32 {
    0.0
}
fn default_text_size() -> f32 {
    14.0
}

/// 2D coordinate in canvas units (caller-defined - renderer treats them as
/// device pixels by default).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// Axis-aligned rectangle (x, y are top-left).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Stroke specification - colour + width + optional dash pattern. `dash`
/// entries are alternating on/off lengths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrokeSpec {
    pub color: Color,
    #[serde(default = "default_stroke_spec_width")]
    pub width: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<Vec<f32>>,
}

fn default_stroke_spec_width() -> f32 {
    1.0
}

// =============================================================================
// Supporting types
// =============================================================================

/// One row of a stacked bar chart. `values` length must equal the number of
/// series (validated for consistency across rows).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackedBarItem {
    pub label: String,
    pub values: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StackedBarOrientation {
    #[default]
    Horizontal,
    Vertical,
}

/// Heatmap colour scale - semantic name; renderer picks the gradient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorScale {
    #[default]
    Sequential,
    Diverging,
    Categorical,
    Heat,
}

/// One resource row inside an `AccessMatrix`. Each `permissions[]` entry
/// pairs a role label with an allow/deny flag.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessResource {
    pub id: String,
    pub label: String,
    pub permissions: Vec<AccessPermission>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessPermission {
    pub role: String,
    pub granted: bool,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleMode {
    #[default]
    Heatmap,
    Toggle,
}

/// One overlay annotation drawn on top of a `VideoTile`. `rect` is in
/// renderer-defined units (normalised 0..=1 or pixels - the renderer is
/// authoritative; addons should be consistent within one tile).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoOverlay {
    pub kind: VideoOverlayKind,
    pub rect: Rect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoOverlayKind {
    BoundingBox,
    Mask,
    Pose,
    Label,
}

/// One step in a `StepProgress` indicator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepInfo {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub status: StepStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Pending,
    Active,
    Done,
    Error,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StepOrientation {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantDecision {
    Accepted,
    Rejected,
}

// =============================================================================
// Validation
// =============================================================================

/// Hard sanity cap for Canvas command lists - bounds memory and renderer
/// work without making the limit feel close in practice.
const CANVAS_MAX_COMMANDS: usize = 100_000;
const POLYGON_MIN_POINTS: usize = 3;
const POLYGON_MAX_POINTS: usize = 1_000;
const SPARKLINE_MIN_POINTS: usize = 2;
const SPARKLINE_MAX_POINTS: usize = 10_000;
const VIDEO_TILE_MIN_HEIGHT: u32 = 100;
const VIDEO_TILE_MAX_HEIGHT: u32 = 2160;
const ALARM_FEED_MIN_ITEMS: u32 = 1;
const ALARM_FEED_MAX_ITEMS: u32 = 1_000;
const ALARM_FEED_MIN_HEIGHT: u32 = 100;
const ALARM_FEED_MAX_HEIGHT: u32 = 2_000;
const SCHEDULE_DAYS: usize = 7;
const SCHEDULE_HOURS: usize = 24;

/// Validate and normalise a `SpecializedComponent`. Recurses into
/// `WelcomeHero.actions` through the central recursive validator. Leaf
/// errors are static reason codes; container errors propagate the child's
/// chain so the addon log shows the deepest failure.
pub fn validate_and_normalize(
    component: &mut SpecializedComponent,
) -> anyhow::Result<()> {
    use SpecializedComponent::*;
    match component {
        Canvas { commands, .. } => {
            if commands.len() > CANVAS_MAX_COMMANDS {
                anyhow::bail!("canvas_too_many_commands");
            }
            for cmd in commands.iter() {
                validate_draw_command(cmd)?;
            }
            Ok(())
        }
        Sparkline { points, .. } => {
            if points.len() < SPARKLINE_MIN_POINTS {
                anyhow::bail!("sparkline_too_few_points");
            }
            if points.len() > SPARKLINE_MAX_POINTS {
                anyhow::bail!("sparkline_too_many_points");
            }
            Ok(())
        }
        StackedBar { data, colors, .. } => {
            if data.is_empty() {
                anyhow::bail!("stacked_bar_no_data");
            }
            let series_count = data[0].values.len();
            for item in data.iter() {
                if item.values.len() != series_count {
                    anyhow::bail!("stacked_bar_inconsistent_series");
                }
            }
            if !colors.is_empty() && colors.len() < series_count {
                anyhow::bail!("stacked_bar_colors_too_few");
            }
            Ok(())
        }
        Heatmap {
            rows,
            cols,
            values,
            row_labels,
            col_labels,
            ..
        } => {
            if *rows == 0 || *cols == 0 {
                anyhow::bail!("heatmap_invalid_dimensions");
            }
            if values.len() as u32 != *rows {
                anyhow::bail!("heatmap_row_count_mismatch");
            }
            for row in values.iter() {
                if row.len() as u32 != *cols {
                    anyhow::bail!("heatmap_col_count_mismatch");
                }
            }
            if !row_labels.is_empty() && row_labels.len() as u32 != *rows {
                anyhow::bail!("heatmap_row_labels_mismatch");
            }
            if !col_labels.is_empty() && col_labels.len() as u32 != *cols {
                anyhow::bail!("heatmap_col_labels_mismatch");
            }
            Ok(())
        }
        AccessMatrix {
            roles, resources, ..
        } => {
            if roles.is_empty() {
                anyhow::bail!("access_matrix_no_roles");
            }
            let mut seen_ids: Vec<&str> = Vec::with_capacity(resources.len());
            for res in resources.iter() {
                if seen_ids.iter().any(|s| *s == res.id.as_str()) {
                    anyhow::bail!("access_matrix_duplicate_resource_id");
                }
                seen_ids.push(res.id.as_str());
                for perm in res.permissions.iter() {
                    if !roles.iter().any(|r| r == &perm.role) {
                        anyhow::bail!("access_matrix_unknown_role");
                    }
                }
            }
            Ok(())
        }
        WeeklyScheduleGrid { values, .. } => {
            if values.len() != SCHEDULE_DAYS {
                anyhow::bail!("schedule_must_have_7_days");
            }
            for day in values.iter() {
                if day.len() != SCHEDULE_HOURS {
                    anyhow::bail!("schedule_must_have_24_hours");
                }
            }
            Ok(())
        }
        VideoTile {
            stream_id,
            camera_id,
            height_px,
            ..
        } => {
            if !is_valid_stream_id(stream_id) {
                anyhow::bail!("video_tile_invalid_stream_id");
            }
            if let Some(cam) = camera_id {
                super::legacy::validate_camera_id(cam)
                    .map_err(|e| anyhow::anyhow!("video_tile_camera_id: {e}"))?;
            }
            if let Some(h) = height_px {
                if *h < VIDEO_TILE_MIN_HEIGHT || *h > VIDEO_TILE_MAX_HEIGHT {
                    anyhow::bail!("video_tile_invalid_height");
                }
            }
            Ok(())
        }
        WelcomeHero { title, actions, .. } => {
            if title.is_empty() {
                anyhow::bail!("welcome_hero_title_empty");
            }
            for a in actions.iter_mut() {
                super::reject_overlay_kind_in_root(a)
                    .map_err(|e| anyhow::anyhow!("welcome_hero_action: {e}"))?;
                super::validate_and_normalize_component(a)
                    .map_err(|e| anyhow::anyhow!("welcome_hero_action: {e}"))?;
            }
            Ok(())
        }
        StepProgress {
            steps,
            active_index,
            ..
        } => {
            if steps.is_empty() {
                anyhow::bail!("step_progress_empty");
            }
            if (*active_index as usize) >= steps.len() {
                anyhow::bail!("step_progress_active_out_of_range");
            }
            Ok(())
        }
        ReqCard {
            addon_label,
            permission,
            ..
        } => {
            if addon_label.is_empty() {
                anyhow::bail!("req_card_label_empty");
            }
            if permission.is_empty() {
                anyhow::bail!("req_card_permission_empty");
            }
            Ok(())
        }
        DecisionRow { id, label, .. } => {
            if id.is_empty() {
                anyhow::bail!("decision_row_id_empty");
            }
            if label.is_empty() {
                anyhow::bail!("decision_row_label_empty");
            }
            Ok(())
        }
        AlarmFeed {
            stream_id,
            max_items,
            height_px,
            ..
        } => {
            if !is_valid_stream_id(stream_id) {
                anyhow::bail!("alarm_feed_invalid_stream_id");
            }
            if *max_items < ALARM_FEED_MIN_ITEMS || *max_items > ALARM_FEED_MAX_ITEMS {
                anyhow::bail!("alarm_feed_max_items_out_of_range");
            }
            if let Some(h) = height_px {
                if *h < ALARM_FEED_MIN_HEIGHT || *h > ALARM_FEED_MAX_HEIGHT {
                    anyhow::bail!("alarm_feed_invalid_height");
                }
            }
            Ok(())
        }
        FpsCounter { stream_id, .. } => {
            if !is_valid_stream_id(stream_id) {
                anyhow::bail!("fps_counter_invalid_stream_id");
            }
            Ok(())
        }
    }
}

fn validate_draw_command(cmd: &DrawCommand) -> anyhow::Result<()> {
    match cmd {
        DrawCommand::Line { width, .. } => {
            if *width <= 0.0 || !width.is_finite() {
                anyhow::bail!("stroke_invalid_width");
            }
            Ok(())
        }
        DrawCommand::Polygon {
            points,
            stroke,
            ..
        } => {
            if points.len() < POLYGON_MIN_POINTS {
                anyhow::bail!("polygon_too_few_points");
            }
            if points.len() > POLYGON_MAX_POINTS {
                anyhow::bail!("polygon_too_many_points");
            }
            if let Some(s) = stroke {
                validate_stroke_spec(s)?;
            }
            Ok(())
        }
        DrawCommand::Rect {
            width,
            height,
            corner_radius,
            stroke,
            ..
        } => {
            if !(*width > 0.0 && width.is_finite() && *height > 0.0 && height.is_finite()) {
                anyhow::bail!("rect_invalid_dimensions");
            }
            if *corner_radius < 0.0 || !corner_radius.is_finite() {
                anyhow::bail!("rect_negative_corner_radius");
            }
            if let Some(s) = stroke {
                validate_stroke_spec(s)?;
            }
            Ok(())
        }
        DrawCommand::Circle { radius, stroke, .. } => {
            if !(*radius > 0.0 && radius.is_finite()) {
                anyhow::bail!("circle_invalid_radius");
            }
            if let Some(s) = stroke {
                validate_stroke_spec(s)?;
            }
            Ok(())
        }
        DrawCommand::Text { size_px, .. } => {
            if !(*size_px > 0.0 && size_px.is_finite()) {
                anyhow::bail!("text_invalid_size");
            }
            Ok(())
        }
        DrawCommand::Image { rect, .. } => {
            if !(rect.width > 0.0
                && rect.height > 0.0
                && rect.width.is_finite()
                && rect.height.is_finite())
            {
                anyhow::bail!("image_invalid_rect");
            }
            Ok(())
        }
    }
}

fn validate_stroke_spec(spec: &StrokeSpec) -> anyhow::Result<()> {
    if !(spec.width > 0.0 && spec.width.is_finite()) {
        anyhow::bail!("stroke_invalid_width");
    }
    if let Some(dash) = &spec.dash {
        for v in dash.iter() {
            if !(*v > 0.0 && v.is_finite()) {
                anyhow::bail!("stroke_dash_invalid");
            }
        }
    }
    Ok(())
}

/// Stream id contract: `<namespace>:<id>` where namespace is non-empty
/// lower-snake alpha and id is non-empty. Mirrors the shape used by
/// `stream_hub` (e.g. `camera:cam_<uuid>`, `alarms:org-<uuid>`,
/// `fps:cam_<uuid>`).
fn is_valid_stream_id(id: &str) -> bool {
    let Some(colon) = id.find(':') else {
        return false;
    };
    let (ns, rest) = id.split_at(colon);
    let after = &rest[1..];
    if ns.is_empty() || after.is_empty() {
        return false;
    }
    ns.bytes()
        .all(|b| b.is_ascii_lowercase() || b == b'_')
        && after
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Canvas + DrawCommand round-trips ----

    #[test]
    fn canvas_rejects_too_many_commands() {
        let mut cmds = Vec::with_capacity(CANVAS_MAX_COMMANDS + 1);
        for _ in 0..CANVAS_MAX_COMMANDS + 1 {
            cmds.push(DrawCommand::Line {
                from: Point { x: 0.0, y: 0.0 },
                to: Point { x: 1.0, y: 1.0 },
                color: Color::Text,
                width: 1.0,
            });
        }
        let mut c = SpecializedComponent::Canvas {
            width: Size::Auto,
            height: Size::Auto,
            commands: cmds,
            background: None,
            cursor: CursorStyle::Default,
            on_pointer: None,
            on_pointer_throttle_ms: None,
        };
        assert!(validate_and_normalize(&mut c).unwrap_err().to_string().contains("canvas_too_many_commands"));
    }

    // ---- Sparkline ----

    // ---- StackedBar ----

    // ---- Heatmap ----

    // ---- AccessMatrix ----

    // ---- WeeklyScheduleGrid ----

    // ---- VideoTile ----

    // ---- WelcomeHero ----

    // ---- StepProgress ----

    // ---- ReqCard ----

    // ---- DecisionRow ----

    // ---- AlarmFeed ----

    // ---- FpsCounter ----

    // ---- Stream id helper ----

    #[test]
    fn stream_id_helper_rejects_invalid_shapes() {
        assert!(!is_valid_stream_id(""));
        assert!(!is_valid_stream_id("noColon"));
        assert!(!is_valid_stream_id(":missing_ns"));
        assert!(!is_valid_stream_id("ns:"));
        assert!(!is_valid_stream_id("BAD:x"));
        assert!(!is_valid_stream_id("camera:bad id"));
    }
}
