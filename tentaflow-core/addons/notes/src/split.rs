// ============ File: split.rs - Keep the two desktop views attached to their own documents ============

use crate::widgets::*;
use tentaflow_addon_sdk::ui_v1::Value;

#[cfg(feature = "client")]
use {
    crate::browser::{field, string},
    tentaflow_addon_sdk::prelude::*,
};

pub(crate) const OPEN: &str = "__ui.split_open";
pub(crate) const PANES: &str = "__ui.panes";
pub(crate) const LEFT: &str = "__ui.panes.left";
pub(crate) const RIGHT: &str = "__ui.panes.right";
pub(crate) const SECOND: &str = "__ui.panes.second";
pub(crate) const SLOT_META: &str = "ws-ed-meta-right";

pub(crate) fn value(left: Option<&str>, right: Option<&str>, second: bool) -> Value {
    let waiting = left.is_some() && right.is_none();
    Value::Map(vec![
        (text("left"), left.map_or(Value::Null, text)),
        (text("right"), right.map_or(Value::Null, text)),
        (text("on"), Value::Bool(left.is_some())),
        (text("waiting"), Value::Bool(waiting)),
        (text("new_right"), Value::Bool(waiting || second)),
        (text("first"), Value::Bool(!second)),
        (text("second"), Value::Bool(second)),
    ])
}

#[cfg(not(feature = "client"))]
pub(crate) mod workspace {
    use super::*;
    use crate::{rpc, ui};
    use tentaflow_addon_sdk::ui_v1::{
        bound, collection_field, match_ref, state_path, BindRef, Handler, LocalAction,
        StateCondition,
    };

    pub(crate) const ON: &str = "__ui.panes.on";
    pub(crate) const FIRST: &str = "__ui.panes.first";
    pub(crate) const WAITING: &str = "__ui.panes.waiting";
    pub(crate) const NEW_RIGHT: &str = "__ui.panes.new_right";
    pub(crate) const WIDTH: &str = "__ui.split_width";
    pub(crate) const STATUS: &str = "__ui.right_status";
    pub(crate) const ACCESS: &str = "__ui.right_access";
    pub(crate) const FOCUS: &str = "__ui.right_focus";
    pub(crate) const MODE: &str = "__ui.right_mode";

    pub(crate) fn active(first: &str, second: &str, bind: impl Fn(BindRef) -> BindRef) -> BindRef {
        match_ref(
            bound(SECOND),
            vec![(Value::Bool(true), bind(bound(second)))],
            bind(bound(first)),
        )
    }

    pub(crate) fn primary(default: BindRef, field: Option<&str>) -> BindRef {
        let pinned = match field {
            Some(name) => collection_field(COLLECTION_ID, LEFT, name),
            None => bound(LEFT),
        };
        match_ref(bound(ON), vec![(Value::Bool(true), pinned)], default)
    }

    pub(crate) fn activate(path: &str) -> Handler {
        let noop = || Box::new(local(LocalAction::Noop));
        local(LocalAction::Conditional {
            when: StateCondition::IsTruthy {
                path: state_path(path),
            },
            then: Box::new(local(LocalAction::Conditional {
                when: StateCondition::NotEqualsPath {
                    path: state_path(path),
                    other: state_path(UI_ACTIVE_TAB),
                },
                then: Box::new(sequence(vec![
                    ui::set_from(UI_ACTIVE_TAB, bound(path)),
                    ui::follow_active(),
                    client_handler(rpc::SHOW_CTX, &[]),
                ])),
                else_branch: Some(noop()),
            })),
            else_branch: Some(noop()),
        })
    }
}

#[cfg(any(feature = "client", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pair {
    left: String,
    right: Option<String>,
    second: bool,
}

#[cfg(any(feature = "client", test))]
impl Pair {
    fn select(previous: Option<Self>, active: &str, tabs: &[String]) -> Option<Self> {
        let contains = |id: &str| tabs.iter().any(|tab| tab == id);
        if !valid_note_id(active) || !contains(active) {
            return None;
        }
        let Some(mut pair) = previous else {
            return Some(Self {
                left: active.to_owned(),
                right: tabs.iter().rev().find(|id| id.as_str() != active).cloned(),
                second: false,
            });
        };
        // Navigation to an already visible tab changes only the context.
        // Replacing a tab in the list changes just the focused document.
        if active == pair.left {
            pair.second = false;
        } else if pair.right.is_none() || pair.second || pair.right.as_deref() == Some(active) {
            pair.right = Some(active.to_owned());
            pair.second = true;
        } else {
            active.clone_into(&mut pair.left);
        }
        if !contains(&pair.left) || pair.right.as_deref().is_some_and(|id| !contains(id)) {
            return None;
        }
        Some(pair)
    }
}

#[cfg(feature = "client")]
pub(crate) async fn follow(cx: &ClientCx) -> Result<(), ClientError> {
    let mut toggle = cx.watch(OPEN)?;
    let mut current = cx.state_read::<String>(LEFT).ok().map(|left| Pair {
        left,
        right: cx.state_read::<String>(RIGHT).ok(),
        second: cx.state_read::<bool>(SECOND) == Ok(true),
    });
    loop {
        if cx.state_read::<bool>(OPEN) != Ok(true) {
            if current.take().is_some() {
                cx.state_write(&[set_op(PANES, value(None, None, false))])?;
                crate::rpc::move_meta(cx, false);
            }
            toggle.changed().await;
            continue;
        }
        let mut active = cx.watch(UI_ACTIVE_TAB)?;
        let mut tabs = cx.watch(UI_TABS)?;
        let id = cx.state_read::<String>(UI_ACTIVE_TAB).unwrap_or_default();
        let Value::Array(values) = cx.state_read::<Value>(UI_TABS)? else {
            return Err(ClientError::msg("Invalid tab list"));
        };
        let open: Vec<_> = values
            .iter()
            .filter_map(|tab| string(field(tab, "id")))
            .filter(|id| valid_note_id(id))
            .map(str::to_owned)
            .collect();
        let next = Pair::select(current.clone(), &id, &open);
        if let Some(pair) = &next {
            if next != current {
                cx.state_write(&[set_op(
                    PANES,
                    value(Some(&pair.left), pair.right.as_deref(), pair.second),
                )])?;
                crate::rpc::move_meta(cx, pair.second);
            }
        } else {
            cx.state_write(&[
                set_op(PANES, value(None, None, false)),
                set_op(OPEN, Value::Bool(false)),
            ])?;
            crate::rpc::move_meta(cx, false);
        }
        current = next;
        Watch::changed_any([&mut toggle, &mut active, &mut tabs]).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_panes_preserves_the_other_tab_and_closing_it_ends_the_split() {
        let tabs = ["note_a", "note_b"].map(String::from);
        let pair = Pair::select(None, &tabs[0], &tabs).unwrap();
        let pair = Pair::select(Some(pair), &tabs[1], &tabs).unwrap();
        assert_eq!(pair.left, "note_a");
        assert_eq!(pair.right.as_deref(), Some("note_b"));
        assert!(pair.second);
        let tabs = ["note_a", "note_c"].map(String::from);
        let pair = Pair::select(Some(pair), &tabs[1], &tabs).unwrap();
        assert_eq!(pair.left, "note_a");
        assert_eq!(pair.right.as_deref(), Some("note_c"));
        assert!(Pair::select(Some(pair), &tabs[0], &tabs[..1]).is_none());
    }
}
