// === File: addon/ui/action.rs - action primitives (Button/IconButton/ButtonGroup/Link/Menu/ActionBar/FilterChips/WizardFooter) ===

use serde::{Deserialize, Serialize};

use super::theme::IconName;
use super::UiComponent;

// =============================================================================
// ActionComponent - sub-enum for buttons, links, menus and action strips
// =============================================================================

/// Action primitives covering buttons (`Button`/`IconButton`/`ButtonGroup`),
/// navigation (`Link`), overflow menus (`Menu`), grouped action strips
/// (`ActionBar`/`FilterChips`) and the dedicated wizard footer.
///
/// JSON tag `button_v2` shadows pre-2.1 `Legacy::Button`. Other tags do not
/// collide with Legacy and use their natural names.
///
/// Embedding rules: variants holding `UiComponent` (`ButtonGroup.buttons`,
/// `Menu.trigger`, `ActionBar.primary`/`secondary`) reject overlay-kind
/// containers through the central recursive validator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActionComponent {
    #[serde(rename = "button_v2")]
    Button {
        label: String,
        #[serde(default)]
        variant: ButtonVariant,
        #[serde(default)]
        size: ButtonSize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default)]
        icon_position: IconPosition,
        #[serde(default)]
        disabled: bool,
        #[serde(default)]
        loading: bool,
        #[serde(default)]
        full_width: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_click: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tooltip: Option<String>,
    },
    /// Pure-icon button (no label) for compact toolbars. A11y: at least one
    /// of `tooltip` or `aria_label` must be set.
    IconButton {
        icon: IconName,
        #[serde(default)]
        variant: ButtonVariant,
        #[serde(default)]
        size: ButtonSize,
        #[serde(default)]
        disabled: bool,
        #[serde(default)]
        loading: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_click: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tooltip: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aria_label: Option<String>,
    },
    /// Segmented or spaced group of buttons. `attached=true` renders as a
    /// single visually-connected segmented control.
    ButtonGroup {
        buttons: Vec<UiComponent>,
        #[serde(default)]
        attached: bool,
        #[serde(default)]
        size: ButtonSize,
    },
    /// Hyperlink / inline navigation target. Exactly one of `url`, `panel_id`
    /// or `on_click` must be set.
    Link {
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        panel_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconName>,
        #[serde(default)]
        variant: LinkVariant,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_click: Option<String>,
    },
    /// Dropdown menu anchored to a trigger component (typically `IconButton`
    /// or `Button`).
    Menu {
        trigger: Box<UiComponent>,
        items: Vec<MenuItem>,
        #[serde(default)]
        placement: MenuPlacement,
    },
    /// Strip of actions above a table or section ("Add", "Filter", "Export").
    ActionBar {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        primary: Vec<UiComponent>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        secondary: Vec<UiComponent>,
        #[serde(default)]
        align: ActionBarAlign,
    },
    /// Strip of filter chips (M06 search filters).
    FilterChips {
        chips: Vec<FilterChip>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_clear_all: Option<String>,
    },
    /// Wizard footer (Back / Next / Submit + optional step indicator).
    WizardFooter {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_back: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        back_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_next: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_label: Option<String>,
        #[serde(default)]
        next_disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_cancel: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cancel_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step_label: Option<String>,
    },
}

// =============================================================================
// Supporting enums and structs
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ButtonVariant {
    #[default]
    Primary,
    Secondary,
    Ghost,
    Danger,
    Success,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ButtonSize {
    Xs,
    Sm,
    #[default]
    Md,
    Lg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IconPosition {
    #[default]
    Leading,
    Trailing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LinkVariant {
    #[default]
    Default,
    Subtle,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MenuPlacement {
    #[default]
    BottomStart,
    BottomEnd,
    TopStart,
    TopEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionBarAlign {
    Start,
    #[default]
    SpaceBetween,
    End,
}

/// Single item inside a `Menu`. `divider_before=true` inserts a separator
/// above this row. `destructive=true` renders the row in the danger palette.
/// `shortcut` is display-only - the renderer does not bind the key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconName>,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_click: Option<String>,
    #[serde(default)]
    pub divider_before: bool,
}

/// Single filter chip inside `FilterChips`. `removable=true` shows an X that
/// triggers `on_remove`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterChip {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconName>,
    #[serde(default)]
    pub removable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_remove: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_click: Option<String>,
}

// =============================================================================
// Validation
// =============================================================================

/// Validate a single action component, recursing into embedded
/// `UiComponent` children. Leaf errors are static reason codes; container
/// errors propagate the child's chain so the addon log shows the deepest
/// failure instead of a generic `*_children_invalid`.
pub fn validate_and_normalize(component: &mut ActionComponent) -> anyhow::Result<()> {
    use ActionComponent::*;
    match component {
        Button { label, .. } => {
            if label.is_empty() {
                anyhow::bail!("button_label_empty");
            }
            Ok(())
        }
        IconButton {
            tooltip,
            aria_label,
            ..
        } => {
            if tooltip.is_none() && aria_label.is_none() {
                anyhow::bail!("icon_button_missing_accessibility_label");
            }
            Ok(())
        }
        ButtonGroup { buttons, .. } => {
            validate_children(buttons, "button_group")?;
            Ok(())
        }
        Link {
            url,
            panel_id,
            on_click,
            ..
        } => {
            let set = [url.is_some(), panel_id.is_some(), on_click.is_some()]
                .iter()
                .filter(|b| **b)
                .count();
            if set != 1 {
                anyhow::bail!("link_must_have_one_target");
            }
            Ok(())
        }
        Menu { trigger, items, .. } => {
            super::reject_overlay_kind_in_root(trigger)
                .map_err(|e| anyhow::anyhow!("menu_trigger: {e}"))?;
            super::validate_and_normalize_component(trigger)
                .map_err(|e| anyhow::anyhow!("menu_trigger: {e}"))?;
            let mut seen: Vec<&str> = Vec::with_capacity(items.len());
            for item in items.iter() {
                if seen.iter().any(|s| *s == item.id.as_str()) {
                    anyhow::bail!("menu_duplicate_item_id");
                }
                seen.push(item.id.as_str());
            }
            Ok(())
        }
        ActionBar {
            primary, secondary, ..
        } => {
            validate_children(primary, "action_bar_primary")?;
            validate_children(secondary, "action_bar_secondary")?;
            Ok(())
        }
        FilterChips { chips, .. } => {
            let mut seen: Vec<&str> = Vec::with_capacity(chips.len());
            for chip in chips.iter() {
                if seen.iter().any(|s| *s == chip.id.as_str()) {
                    anyhow::bail!("filter_chips_duplicate_id");
                }
                seen.push(chip.id.as_str());
            }
            Ok(())
        }
        WizardFooter {
            on_back,
            on_next,
            on_cancel,
            ..
        } => {
            if on_back.is_none() && on_next.is_none() && on_cancel.is_none() {
                anyhow::bail!("wizard_footer_no_actions");
            }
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
    fn button_round_trip_and_v2_tag() {
        let c = ActionComponent::Button {
            label: "Save".into(),
            variant: ButtonVariant::Primary,
            size: ButtonSize::Md,
            icon: Some(IconName::Save),
            icon_position: IconPosition::Leading,
            disabled: false,
            loading: false,
            full_width: true,
            on_click: Some("save".into()),
            params: Some(serde_json::json!({"id": 1})),
            tooltip: Some("Save changes".into()),
        };
        let j = serde_json::to_value(&c).expect("ser");
        assert_eq!(j["type"], serde_json::json!("button_v2"));
        let back: ActionComponent = serde_json::from_value(j).expect("de");
        assert_eq!(back, c);
    }

    // ---- validation rejection cases ----
}
