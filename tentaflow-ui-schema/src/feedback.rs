// === File: addon/ui/feedback.rs - feedback primitives (Alert/Banner/Callout/Toast/Spinner/ProgressBar/Skeleton/Hint/GateScreen) ===

use serde::{Deserialize, Serialize};

use super::theme::IconName;
use super::UiComponent;

// =============================================================================
// FeedbackComponent - sub-enum for status/notification/loading primitives
// =============================================================================

/// Feedback primitives covering inline status messages (Alert/Banner/Callout/Hint),
/// loading state (Spinner/ProgressBar/Skeleton), transient notifications (Toast)
/// and gating UX (GateScreen).
///
/// JSON tag `progress_v2` shadows pre-2.1 `Legacy::Progress`. The other tags
/// (`alert`, `banner`, `callout`, `toast`, `spinner`, `skeleton`, `hint`,
/// `gate_screen`) do not collide with Legacy and use their natural names.
///
/// Embedding rules: variants holding `UiComponent` (`Alert.actions`,
/// `Banner.actions` via `action_label`, `Callout.children`, `GateScreen.actions`)
/// reject overlay-kind containers through the central recursive validator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FeedbackComponent {
    /// Inline alert - sticky within its section. Not auto-dismissed.
    Alert {
        tone: FeedbackTone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<UiComponent>,
        #[serde(default)]
        dismissible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_dismiss: Option<String>,
    },
    /// Full-width strip at the top of a view - global announcement
    /// ("system maintenance", "trial ending in 3 days").
    Banner {
        tone: FeedbackTone,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_action: Option<String>,
        #[serde(default)]
        dismissible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_dismiss: Option<String>,
    },
    /// Stronger explanatory block - wizard "what happens next" info cards.
    /// Larger than `Alert`; renders rich body content via `children`.
    Callout {
        tone: FeedbackTone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        children: Vec<UiComponent>,
    },
    /// Transient popup. The schema here is declarative (e.g. seeded toasts
    /// in initial panel state). Runtime toasts will be emitted by the
    /// `ui_toast` host fn - same payload shape.
    Toast {
        id: String,
        tone: FeedbackTone,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default = "default_toast_duration_ms")]
        duration_ms: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_action: Option<String>,
    },
    /// Loading spinner.
    Spinner {
        #[serde(default)]
        size: SpinnerSize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// Linear progress bar - collides with `Legacy::Progress` so JSON tag is
    /// `progress_v2`.
    #[serde(rename = "progress_v2")]
    ProgressBar {
        value: f64,
        #[serde(default = "default_progress_max")]
        max: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default)]
        tone: FeedbackTone,
        #[serde(default)]
        indeterminate: bool,
        #[serde(default)]
        size: ProgressBarSize,
        #[serde(default)]
        show_percent: bool,
    },
    /// Grey placeholder boxes shown while content loads.
    Skeleton {
        #[serde(default = "default_skeleton_lines")]
        lines: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width_percent: Option<u8>,
        #[serde(default)]
        shape: SkeletonShape,
    },
    /// Compact helper text under form fields or section headers - smaller
    /// than `Alert`, closer to a tooltip-style hint.
    Hint {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default)]
        tone: FeedbackTone,
    },
    /// Full-screen "missing permission / unmet prerequisite" gate (M07).
    /// Blocks content until the user satisfies the listed requirements.
    GateScreen {
        title: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        requirements: Vec<GateRequirement>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<UiComponent>,
    },
}

// =============================================================================
// Supporting enums and structs
// =============================================================================

/// Semantic tone applied across feedback primitives. Renderer maps each tone
/// to the corresponding palette (info=blue, success=green, warning=amber,
/// danger=red, neutral=grey). `Info` is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackTone {
    #[default]
    Info,
    Success,
    Warning,
    Danger,
    Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpinnerSize {
    Sm,
    #[default]
    Md,
    Lg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProgressBarSize {
    Sm,
    #[default]
    Md,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SkeletonShape {
    #[default]
    Block,
    Avatar,
    Image,
}

/// One item in a `GateScreen.requirements` list. `satisfied=true` shows a
/// success check, `false` shows the unmet/blocked state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateRequirement {
    pub label: String,
    pub satisfied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn default_toast_duration_ms() -> u32 {
    5000
}

fn default_progress_max() -> f64 {
    1.0
}

fn default_skeleton_lines() -> u8 {
    3
}

// =============================================================================
// Validation
// =============================================================================

const TOAST_DURATION_MIN_MS: u32 = 500;
const TOAST_DURATION_MAX_MS: u32 = 60_000;
const SKELETON_LINES_MIN: u8 = 1;
const SKELETON_LINES_MAX: u8 = 20;
const SKELETON_WIDTH_MIN: u8 = 1;
const SKELETON_WIDTH_MAX: u8 = 100;

/// Validate a single feedback component, recursing into embedded
/// `UiComponent` children. Leaf errors are static reason codes; container
/// errors propagate the child's chain so the addon log shows the deepest
/// failure instead of a generic `*_invalid`.
pub fn validate_and_normalize(component: &mut FeedbackComponent) -> anyhow::Result<()> {
    use FeedbackComponent::*;
    match component {
        Alert { actions, .. } => {
            validate_children(actions, "alert_actions")?;
            Ok(())
        }
        Banner { .. } => Ok(()),
        Callout { children, .. } => {
            validate_children(children, "callout_children")?;
            Ok(())
        }
        Toast { duration_ms, .. } => {
            if *duration_ms < TOAST_DURATION_MIN_MS || *duration_ms > TOAST_DURATION_MAX_MS {
                anyhow::bail!("toast_duration_out_of_range");
            }
            Ok(())
        }
        Spinner { .. } | Hint { .. } => Ok(()),
        ProgressBar {
            value,
            max,
            indeterminate,
            ..
        } => {
            if !(*max > 0.0) {
                anyhow::bail!("progress_max_must_be_positive");
            }
            if !*indeterminate && (*value < 0.0 || *value > *max) {
                anyhow::bail!("progress_value_out_of_range");
            }
            Ok(())
        }
        Skeleton {
            lines,
            width_percent,
            ..
        } => {
            if !(SKELETON_LINES_MIN..=SKELETON_LINES_MAX).contains(lines) {
                anyhow::bail!("skeleton_lines_out_of_range");
            }
            if let Some(w) = width_percent {
                if !(SKELETON_WIDTH_MIN..=SKELETON_WIDTH_MAX).contains(w) {
                    anyhow::bail!("skeleton_width_out_of_range");
                }
            }
            Ok(())
        }
        GateScreen { actions, .. } => {
            validate_children(actions, "gate_screen_actions")?;
            Ok(())
        }
    }
}

fn validate_children(
    children: &mut [UiComponent],
    label: &'static str,
) -> anyhow::Result<()> {
    for c in children.iter_mut() {
        super::reject_overlay_kind_in_root(c)
            .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
        super::validate_and_normalize_component(c)
            .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_bar_type_tag_is_progress_v2() {
        let c = FeedbackComponent::ProgressBar {
            value: 0.4,
            max: 1.0,
            label: Some("Uploading".into()),
            tone: FeedbackTone::Info,
            indeterminate: false,
            size: ProgressBarSize::Md,
            show_percent: true,
        };
        let j = serde_json::to_value(&c).expect("ser");
        assert_eq!(j["type"], serde_json::json!("progress_v2"));
        let back: FeedbackComponent = serde_json::from_value(j).expect("de");
        assert_eq!(back, c);
    }

    // ---- validation rejection cases ----
}
