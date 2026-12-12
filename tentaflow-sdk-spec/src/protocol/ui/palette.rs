// =============================================================================
// File: protocol/ui/palette.rs - command palette entries of a panel (§10.10)
// Purpose: `PaletteDecl` (declared in `PanelShell.palette`) - what an open
// panel adds to the dashboard-wide command palette: sections listing items of
// its collections, commands with an i18n label and a Handler, and one
// section answered by the addon (a `latest`-lane action whose result the
// addon writes into panel state). The palette itself belongs to the
// dashboard; a panel only contributes while it is open.
// Example:
//   PaletteDecl { sources: vec![notes_by_title], commands: vec![new_note],
//                 backend: Some(full_text) }
// =============================================================================

use minicbor::{Decode, Encode};

use super::bind::{roots, BindRef, StatePath};
use super::collection::{is_valid_collection_id, is_valid_item_field, validate_conditions};
use super::handler::Handler;
use super::inline::QueryCondition;

/// Collection sections one panel may contribute.
pub const PALETTE_MAX_SOURCES: usize = 8;
/// Commands one panel may contribute.
pub const PALETTE_MAX_COMMANDS: usize = 64;
/// Results the client shows from one backend answer; the addon sends no more.
pub const PALETTE_MAX_RESULTS: usize = 50;
/// Upper bound of `PaletteBackend.min_query_chars`.
pub const PALETTE_MAX_MIN_QUERY_CHARS: u32 = 32;
/// Param key carrying the typed text in the backend action.
pub const PALETTE_QUERY_PARAM: &str = "query";

/// Contribution of a panel to the command palette.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PaletteDecl {
    #[n(0)]
    pub sources: Vec<PaletteSource>,
    #[n(1)]
    pub commands: Vec<PaletteCommand>,
    #[n(2)]
    pub backend: Option<PaletteBackend>,
}

/// A section listing items of a collection, matched by the client against
/// the typed text (folded like `CollectionQuery.text`) on `title_field` and
/// `subtitle_field`. Picking an item runs `handler` with `__item` bound to
/// that item, as inside a template.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PaletteSource {
    /// `[a-z0-9_-]{1,64}`, unique among the panel's palette entries.
    #[n(0)]
    pub id: String,
    /// Section heading.
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub collection_id: String,
    #[n(3)]
    pub title_field: String,
    #[n(4)]
    pub subtitle_field: Option<String>,
    /// Items listed must match every condition (e.g. not in the trash).
    #[n(5)]
    pub conditions: Vec<QueryCondition>,
    #[n(6)]
    pub handler: Handler,
}

/// A command shown with `label` and run through `handler` (no `__item`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PaletteCommand {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub handler: Handler,
}

/// A section answered by the addon. Once the text has `min_query_chars`
/// characters the client sends `action_id` on the `latest` lane with the
/// param `{"query": <text>}`; the addon answers by writing
/// `{"query": <text>, "items": [{"id", "title", "subtitle"?}, ...]}` (at most
/// [`PALETTE_MAX_RESULTS`] items) at `results_path` with a StatePatch. The
/// client shows the items only while `query` equals the current text, so a
/// late answer to an older text never appears. Picking an item runs
/// `handler` with `__item` bound to it.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PaletteBackend {
    #[n(0)]
    pub label: BindRef,
    #[n(1)]
    pub action_id: String,
    /// Addon-written state path (not `__ui`, `__item`, `__system`, `__user`).
    #[n(2)]
    pub results_path: StatePath,
    #[n(3)]
    pub min_query_chars: u32,
    #[n(4)]
    pub handler: Handler,
}

/// Roots the addon's StatePatch cannot write, so results cannot land there.
const RESULTS_FORBIDDEN_ROOTS: &[&str] = &[roots::SYSTEM, roots::USER, roots::UI, roots::ITEM];

impl PaletteDecl {
    /// Shape rules of the declaration alone: limits, unique well-formed
    /// entry ids, field names, conditions, results path and action id.
    /// Handlers, labels and whether `collection_id` is declared are checked
    /// by `validate_shell`, which walks them.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.sources.len() > PALETTE_MAX_SOURCES {
            return Err("PaletteDecl: more than PALETTE_MAX_SOURCES (8) sources");
        }
        if self.commands.len() > PALETTE_MAX_COMMANDS {
            return Err("PaletteDecl: more than PALETTE_MAX_COMMANDS (64) commands");
        }
        let mut ids: Vec<&str> = self
            .sources
            .iter()
            .map(|s| s.id.as_str())
            .chain(self.commands.iter().map(|c| c.id.as_str()))
            .collect();
        if ids.iter().any(|id| !is_valid_collection_id(id)) {
            return Err("PaletteDecl: an entry id must match [a-z0-9_-]{1,64}");
        }
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err("PaletteDecl: entry ids must be unique");
        }
        for s in &self.sources {
            if !is_valid_collection_id(&s.collection_id) {
                return Err("PaletteSource: collection_id must match [a-z0-9_-]{1,64}");
            }
            let subtitle_ok = s.subtitle_field.as_deref().is_none_or(is_valid_item_field);
            if !is_valid_item_field(&s.title_field) || !subtitle_ok {
                return Err("PaletteSource: title_field and subtitle_field must be 1..=64 bytes");
            }
            validate_conditions(&s.conditions)?;
        }
        if let Some(b) = &self.backend {
            if b.action_id.is_empty() {
                return Err("PaletteBackend: action_id must not be empty");
            }
            if b.min_query_chars > PALETTE_MAX_MIN_QUERY_CHARS {
                return Err("PaletteBackend: min_query_chars must be at most 32");
            }
            match b.results_path.root_key() {
                Some(root) if !RESULTS_FORBIDDEN_ROOTS.contains(&root) => {}
                _ => {
                    return Err(
                        "PaletteBackend: results_path must be an addon-written path (not __ui, __item, __system, __user)",
                    )
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::control::CborMap;
    use crate::protocol::ui::bind::PathSegment;
    use crate::protocol::ui::handler::{ActionLane, FailurePolicy, LocalAction};
    use crate::protocol::ui::tokens::QueryOp;
    use crate::protocol::value::Value;

    fn key(k: &str) -> PathSegment {
        PathSegment::Key(k.into())
    }

    fn i18n(key: &str) -> BindRef {
        BindRef::I18n {
            key: key.into(),
            args: vec![],
        }
    }

    pub(crate) fn sample() -> PaletteDecl {
        PaletteDecl {
            sources: vec![PaletteSource {
                id: "notes".into(),
                label: i18n("notes.palette.notes"),
                collection_id: "notes".into(),
                title_field: "title".into(),
                subtitle_field: Some("folder_name".into()),
                conditions: vec![QueryCondition {
                    field: "trashed".into(),
                    op: QueryOp::Eq,
                    value: BindRef::Literal(Value::Bool(false)),
                }],
                handler: Handler::Local(LocalAction::ListAdd {
                    path: StatePath::new(vec![key("__ui"), key("tabs")]),
                    value: BindRef::Bound(StatePath::new(vec![key("__item"), key("id")])),
                    max_len: 12,
                    select_path: Some(StatePath::new(vec![key("__ui"), key("active_tab")])),
                }),
            }],
            commands: vec![PaletteCommand {
                id: "new-note".into(),
                label: i18n("notes.palette.new"),
                handler: Handler::Backend {
                    action_id: "new_note".into(),
                    params: CborMap::default(),
                    optimistic: None,
                    on_failure: FailurePolicy::Toast,
                    lane: ActionLane::Serial,
                    include_state: vec![],
                },
            }],
            backend: Some(PaletteBackend {
                label: i18n("notes.palette.fts"),
                action_id: "palette_fts".into(),
                results_path: StatePath::new(vec![key("palette"), key("fts")]),
                min_query_chars: 2,
                handler: Handler::Local(LocalAction::SetState {
                    path: StatePath::new(vec![key("__ui"), key("open")]),
                    value: Value::Bool(true),
                }),
            }),
        }
    }

    #[test]
    fn palette_shape_rules() {
        let mut dup = sample();
        dup.commands[0].id = "notes".into();
        assert!(dup.validate().is_err());

        let mut bad_id = sample();
        bad_id.commands[0].id = "New Note".into();
        assert!(bad_id.validate().is_err());

        let mut bad_field = sample();
        bad_field.sources[0].title_field = String::new();
        assert!(bad_field.validate().is_err());

        let mut bad_condition = sample();
        bad_condition.sources[0].conditions[0].value = i18n("x");
        assert!(bad_condition.validate().is_err());

        for root in ["__ui", "__item", "__system", "__user"] {
            let mut p = sample();
            p.backend.as_mut().unwrap().results_path = StatePath::new(vec![key(root), key("fts")]);
            assert!(p.validate().is_err(), "{root}");
        }

        let mut no_action = sample();
        no_action.backend.as_mut().unwrap().action_id = String::new();
        assert!(no_action.validate().is_err());

        let mut slow = sample();
        slow.backend.as_mut().unwrap().min_query_chars = PALETTE_MAX_MIN_QUERY_CHARS + 1;
        assert!(slow.validate().is_err());

        let mut many = sample();
        many.commands = (0..=PALETTE_MAX_COMMANDS)
            .map(|i| PaletteCommand {
                id: format!("c{i}"),
                label: i18n("k"),
                handler: Handler::Local(LocalAction::Noop),
            })
            .collect();
        assert!(many.validate().is_err());
    }
}
