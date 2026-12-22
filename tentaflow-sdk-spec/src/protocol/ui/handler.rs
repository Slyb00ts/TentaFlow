// =============================================================================
// File: protocol/ui/handler.rs - Handler + LocalAction + FailurePolicy (§10.3)
// Purpose: typed recursive event-handler tree the addon attaches to Component
// instances. Local actions run client-side; Backend actions emit `Action` to
// the addon; Both emit Action AND apply an optimistic patch. Recursion limits
// (depth ≤8, total steps ≤16, Sequence ≤8 items, no nested Sequence, no
// cycles, list-op bounds) are enforced by `Handler::validate()`; state-root
// rules (local writes, list ops included, only under `__draft` /
// `__optimistic` / `__ui`, `include_state` only under `__ui`, optimistic ops
// limited to set / delete / merge_map) by `Handler::validate_paths()`.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::control::CborMap;

use super::bind::{roots, BindRef, StatePath};
use super::patch::{PatchOp, PatchOpKind};
use super::tokens::ScrollBehavior;
use super::validation::{StateCondition, ValidationRule, VALIDATION_MAX_RULES};
use crate::protocol::wire_union::{count, UnionReader, UnionWriter};

/// Total recursion depth limit (Confirm/Conditional/Debounce nesting). §10.3.
pub const HANDLER_MAX_RECURSION_DEPTH: usize = 8;
/// Maximum total step count across the whole handler tree. §10.3.
pub const HANDLER_MAX_TOTAL_STEPS: usize = 16;
/// Maximum items in a Sequence (no nesting allowed). §10.3.
pub const SEQUENCE_MAX_ITEMS: usize = 8;
/// Maximum Debounce delay milliseconds. §10.3.
pub const DEBOUNCE_MAX_MS: u32 = 5000;
/// Maximum `include_state` paths of one Backend/Both handler. §10.3.
pub const INCLUDE_STATE_MAX_PATHS: usize = 16;
/// Most optimistic patch ops one Backend/Both handler carries.
pub const OPTIMISTIC_MAX_OPS: usize = 64;
/// Largest `max_len` of a `ListAdd` (elements of one client-side list). §10.3.
pub const LIST_MAX_LEN: u32 = 256;

wire_enum! {
    /// Ordering lane the host runs a Backend/Both action on. Actions of one
    /// user on one panel share a lane: `serial` runs them one after another,
    /// `latest` keeps only the newest queued call of the same action and
    /// supersedes an older one still running, `stream` is long work Core
    /// delivers without holding the addon instance.
    pub enum ActionLane {
        Serial = 0 => "serial",
        Latest = 1 => "latest",
        Stream = 2 => "stream",
    }
}

/// A handler without a `lane` key runs on the serial lane.
impl Default for ActionLane {
    fn default() -> Self {
        Self::Serial
    }
}

/// What happens after a Backend/Both action fails on the wire (§10.3).
#[derive(Debug, Clone, PartialEq)]
pub enum FailurePolicy {
    Toast,
    RevertOptimistic,
    Custom { action: LocalAction },
}

wire_union_meta! {
    FailurePolicy => failure_policy {
        Toast = 0 => "toast",
        RevertOptimistic = 1 => "revert_optimistic",
        Custom = 2 => "custom" { action = 1: "Inline<LocalAction>" },
    }
}

impl<C> Encode<C> for FailurePolicy {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use failure_policy as k;
        match self {
            Self::Toast => UnionWriter::new(e, k::Toast, 0)?.end(),
            Self::RevertOptimistic => UnionWriter::new(e, k::RevertOptimistic, 0)?.end(),
            Self::Custom { action } => {
                let mut w = UnionWriter::new(e, k::Custom, 1)?;
                w.field(k::Custom::action, action, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for FailurePolicy {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use failure_policy as k;
        let (mut r, disc) = UnionReader::begin(d, "FailurePolicy")?;
        let v = match disc {
            k::Toast => Self::Toast,
            k::RevertOptimistic => Self::RevertOptimistic,
            k::Custom => Self::Custom {
                action: r.req(k::Custom::action, "action", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// LocalAction tagged union (§10.3). Capability-gated by the addon manifest.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalAction {
    ShowModal {
        slot_id: String,
    },
    HideModal {
        slot_id: String,
    },
    ToggleSlot {
        slot_id: String,
    },
    SetState {
        path: StatePath,
        value: crate::protocol::value::Value,
    },
    DeleteState {
        path: StatePath,
    },
    Toggle {
        path: StatePath,
    },
    Increment {
        path: StatePath,
        delta: i64,
    },
    Navigate {
        panel_id: String,
    },
    Focus {
        component_id: String,
    },
    Scroll {
        component_id: String,
        behavior: ScrollBehavior,
    },
    Copy {
        value: String,
    },
    Confirm {
        title: String,
        message: String,
        destructive: bool,
        then: Box<Handler>,
    },
    Validate {
        field_component_id: String,
        rules: Vec<ValidationRule>,
        on_invalid: Box<LocalAction>,
    },
    Debounce {
        ms: u32,
        then: Box<Handler>,
    },
    Sequence {
        steps: Vec<Handler>,
    },
    Conditional {
        when: StateCondition,
        then: Box<Handler>,
        else_branch: Option<Box<Handler>>,
    },
    Noop,
    /// Adds the resolved `value` (a literal, a bound path or a record) to
    /// the array at `path` unless the same element is already there. Two
    /// maps that both carry a text `id` are the same element when their ids
    /// are equal; any other two values when they are deeply equal. A path
    /// that holds no array counts as empty. When the array would exceed
    /// `max_len`, the oldest elements (from the start) are dropped. With
    /// `select_path`, the element's selection id - its `id` for such a map,
    /// else the value itself - is then written there too, also when it was
    /// already present (open a tab and activate it), exactly what a `List`
    /// with that `selected_path` reads. A null value, or a record whose `id`
    /// field resolves to null, does nothing.
    ListAdd {
        path: StatePath,
        value: BindRef,
        max_len: u32,
        select_path: Option<StatePath>,
    },
    /// Removes every element that is the same as the resolved `value` (as
    /// in `ListAdd`) from the array at `path`. With `select_path`: when it
    /// held the removed element's selection id, it moves to the selection id
    /// of the element that took its place, else of the one before, and is
    /// deleted when the array became empty (close the active tab).
    ListRemove {
        path: StatePath,
        value: BindRef,
        select_path: Option<StatePath>,
    },
    /// Moves the first element that is the same as the resolved `value` (as
    /// in `ListAdd`) by `delta` positions in the array at `path`, clamped to
    /// its ends. An absent element does nothing.
    ListMove {
        path: StatePath,
        value: BindRef,
        delta: i64,
    },
    /// Fires every `Debounce` of the panel still waiting for its timer now,
    /// instead of after its delay (a save shortcut saving the pending edit).
    /// A debounce that is not waiting is untouched.
    FlushDebounce,
    /// Puts the resolved `value` in the place of the resolved `old` in the
    /// array at `path` (open in the current tab). Sameness and the selection
    /// id are those of `ListAdd`. When `value` is already in the array,
    /// nothing moves; otherwise the first element that is the same as `old`
    /// is replaced at its position; when `old` is absent or null, `value` is
    /// added exactly as by `ListAdd` with `max_len`. With `select_path`,
    /// `value`'s selection id is written there in every case. A null
    /// `value` does nothing.
    ListReplace {
        path: StatePath,
        old: BindRef,
        value: BindRef,
        max_len: u32,
        select_path: Option<StatePath>,
    },
}

wire_union_meta! {
    LocalAction => local_action {
        ShowModal = 0 => "show_modal" { slot_id = 1: "tstr" },
        HideModal = 1 => "hide_modal" { slot_id = 1: "tstr" },
        ToggleSlot = 2 => "toggle_slot" { slot_id = 1: "tstr" },
        SetState = 3 => "set_state" { path = 1: "StatePath", value = 2: "Value" },
        DeleteState = 4 => "delete_state" { path = 1: "StatePath" },
        Toggle = 5 => "toggle" { path = 1: "StatePath" },
        Increment = 6 => "increment" { path = 1: "StatePath", delta = 2: "i64" },
        Navigate = 7 => "navigate" { panel_id = 1: "tstr" },
        Focus = 8 => "focus" { component_id = 1: "tstr" },
        Scroll = 9 => "scroll" {
            component_id = 1: "tstr",
            behavior = 2: "Enum<ScrollBehavior>",
        },
        Copy = 10 => "copy" { value = 1: "tstr" },
        Confirm = 11 => "confirm" {
            title = 1: "tstr",
            message = 2: "tstr",
            destructive = 3: "bool",
            then = 4: "Inline<Handler>",
        },
        Validate = 12 => "validate" {
            field_component_id = 1: "tstr",
            rules = 2: "Array<Inline<ValidationRule>>",
            on_invalid = 3: "Inline<LocalAction>",
        },
        Debounce = 13 => "debounce" { ms = 1: "u32", then = 2: "Inline<Handler>" },
        Sequence = 14 => "sequence" { steps = 1: "Array<Inline<Handler>>" },
        Conditional = 15 => "conditional" {
            when = 1: "Inline<StateCondition>",
            then = 2: "Inline<Handler>",
            else_branch = 3: "Option<Inline<Handler>>",
        },
        Noop = 16 => "noop",
        ListAdd = 17 => "list_add" {
            path = 1: "StatePath",
            value = 2: "BindRef",
            max_len = 3: "u32",
            select_path = 4: "Option<StatePath>",
        },
        ListRemove = 18 => "list_remove" {
            path = 1: "StatePath",
            value = 2: "BindRef",
            select_path = 3: "Option<StatePath>",
        },
        ListMove = 19 => "list_move" {
            path = 1: "StatePath",
            value = 2: "BindRef",
            delta = 3: "i64",
        },
        FlushDebounce = 20 => "flush_debounce",
        ListReplace = 21 => "list_replace" {
            path = 1: "StatePath",
            old = 2: "BindRef",
            value = 3: "BindRef",
            max_len = 4: "u32",
            select_path = 5: "Option<StatePath>",
        },
    }
}

impl<C> Encode<C> for LocalAction {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use local_action as k;
        match self {
            Self::ShowModal { slot_id } => {
                let mut w = UnionWriter::new(e, k::ShowModal, 1)?;
                w.field(k::ShowModal::slot_id, slot_id, ctx)?;
                w.end()
            }
            Self::HideModal { slot_id } => {
                let mut w = UnionWriter::new(e, k::HideModal, 1)?;
                w.field(k::HideModal::slot_id, slot_id, ctx)?;
                w.end()
            }
            Self::ToggleSlot { slot_id } => {
                let mut w = UnionWriter::new(e, k::ToggleSlot, 1)?;
                w.field(k::ToggleSlot::slot_id, slot_id, ctx)?;
                w.end()
            }
            Self::SetState { path, value } => {
                let mut w = UnionWriter::new(e, k::SetState, 2)?;
                w.field(k::SetState::path, path, ctx)?
                    .field(k::SetState::value, value, ctx)?;
                w.end()
            }
            Self::DeleteState { path } => {
                let mut w = UnionWriter::new(e, k::DeleteState, 1)?;
                w.field(k::DeleteState::path, path, ctx)?;
                w.end()
            }
            Self::Toggle { path } => {
                let mut w = UnionWriter::new(e, k::Toggle, 1)?;
                w.field(k::Toggle::path, path, ctx)?;
                w.end()
            }
            Self::Increment { path, delta } => {
                let mut w = UnionWriter::new(e, k::Increment, 2)?;
                w.field(k::Increment::path, path, ctx)?
                    .field(k::Increment::delta, delta, ctx)?;
                w.end()
            }
            Self::Navigate { panel_id } => {
                let mut w = UnionWriter::new(e, k::Navigate, 1)?;
                w.field(k::Navigate::panel_id, panel_id, ctx)?;
                w.end()
            }
            Self::Focus { component_id } => {
                let mut w = UnionWriter::new(e, k::Focus, 1)?;
                w.field(k::Focus::component_id, component_id, ctx)?;
                w.end()
            }
            Self::Scroll {
                component_id,
                behavior,
            } => {
                let mut w = UnionWriter::new(e, k::Scroll, 2)?;
                w.field(k::Scroll::component_id, component_id, ctx)?.field(
                    k::Scroll::behavior,
                    behavior,
                    ctx,
                )?;
                w.end()
            }
            Self::Copy { value } => {
                let mut w = UnionWriter::new(e, k::Copy, 1)?;
                w.field(k::Copy::value, value, ctx)?;
                w.end()
            }
            Self::Confirm {
                title,
                message,
                destructive,
                then,
            } => {
                let mut w = UnionWriter::new(e, k::Confirm, 4)?;
                w.field(k::Confirm::title, title, ctx)?
                    .field(k::Confirm::message, message, ctx)?
                    .field(k::Confirm::destructive, destructive, ctx)?
                    .field(k::Confirm::then, then, ctx)?;
                w.end()
            }
            Self::Validate {
                field_component_id,
                rules,
                on_invalid,
            } => {
                let mut w = UnionWriter::new(e, k::Validate, 3)?;
                w.field(k::Validate::field_component_id, field_component_id, ctx)?
                    .field(k::Validate::rules, rules, ctx)?
                    .field(k::Validate::on_invalid, on_invalid, ctx)?;
                w.end()
            }
            Self::Debounce { ms, then } => {
                let mut w = UnionWriter::new(e, k::Debounce, 2)?;
                w.field(k::Debounce::ms, ms, ctx)?
                    .field(k::Debounce::then, then, ctx)?;
                w.end()
            }
            Self::Sequence { steps } => {
                let mut w = UnionWriter::new(e, k::Sequence, 1)?;
                w.field(k::Sequence::steps, steps, ctx)?;
                w.end()
            }
            Self::Conditional {
                when,
                then,
                else_branch,
            } => {
                let mut w =
                    UnionWriter::new(e, k::Conditional, count(2, &[else_branch.is_some()]))?;
                w.field(k::Conditional::when, when, ctx)?
                    .field(k::Conditional::then, then, ctx)?
                    .opt(k::Conditional::else_branch, else_branch, ctx)?;
                w.end()
            }
            Self::Noop => UnionWriter::new(e, k::Noop, 0)?.end(),
            Self::ListAdd {
                path,
                value,
                max_len,
                select_path,
            } => {
                let mut w = UnionWriter::new(e, k::ListAdd, count(3, &[select_path.is_some()]))?;
                w.field(k::ListAdd::path, path, ctx)?
                    .field(k::ListAdd::value, value, ctx)?
                    .field(k::ListAdd::max_len, max_len, ctx)?
                    .opt(k::ListAdd::select_path, select_path, ctx)?;
                w.end()
            }
            Self::ListRemove {
                path,
                value,
                select_path,
            } => {
                let mut w = UnionWriter::new(e, k::ListRemove, count(2, &[select_path.is_some()]))?;
                w.field(k::ListRemove::path, path, ctx)?
                    .field(k::ListRemove::value, value, ctx)?
                    .opt(k::ListRemove::select_path, select_path, ctx)?;
                w.end()
            }
            Self::ListMove { path, value, delta } => {
                let mut w = UnionWriter::new(e, k::ListMove, 3)?;
                w.field(k::ListMove::path, path, ctx)?
                    .field(k::ListMove::value, value, ctx)?
                    .field(k::ListMove::delta, delta, ctx)?;
                w.end()
            }
            Self::FlushDebounce => UnionWriter::new(e, k::FlushDebounce, 0)?.end(),
            Self::ListReplace {
                path,
                old,
                value,
                max_len,
                select_path,
            } => {
                let mut w =
                    UnionWriter::new(e, k::ListReplace, count(4, &[select_path.is_some()]))?;
                w.field(k::ListReplace::path, path, ctx)?
                    .field(k::ListReplace::old, old, ctx)?
                    .field(k::ListReplace::value, value, ctx)?
                    .field(k::ListReplace::max_len, max_len, ctx)?
                    .opt(k::ListReplace::select_path, select_path, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for LocalAction {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use local_action as k;
        let (mut r, disc) = UnionReader::begin(d, "LocalAction")?;
        let v = match disc {
            k::ShowModal => Self::ShowModal {
                slot_id: r.req(k::ShowModal::slot_id, "slot_id", ctx)?,
            },
            k::HideModal => Self::HideModal {
                slot_id: r.req(k::HideModal::slot_id, "slot_id", ctx)?,
            },
            k::ToggleSlot => Self::ToggleSlot {
                slot_id: r.req(k::ToggleSlot::slot_id, "slot_id", ctx)?,
            },
            k::SetState => Self::SetState {
                path: r.req(k::SetState::path, "path", ctx)?,
                value: r.value(k::SetState::value, "value")?,
            },
            k::DeleteState => Self::DeleteState {
                path: r.req(k::DeleteState::path, "path", ctx)?,
            },
            k::Toggle => Self::Toggle {
                path: r.req(k::Toggle::path, "path", ctx)?,
            },
            k::Increment => Self::Increment {
                path: r.req(k::Increment::path, "path", ctx)?,
                delta: r.req(k::Increment::delta, "delta", ctx)?,
            },
            k::Navigate => Self::Navigate {
                panel_id: r.req(k::Navigate::panel_id, "panel_id", ctx)?,
            },
            k::Focus => Self::Focus {
                component_id: r.req(k::Focus::component_id, "component_id", ctx)?,
            },
            k::Scroll => Self::Scroll {
                component_id: r.req(k::Scroll::component_id, "component_id", ctx)?,
                behavior: r.req(k::Scroll::behavior, "behavior", ctx)?,
            },
            k::Copy => Self::Copy {
                value: r.req(k::Copy::value, "value", ctx)?,
            },
            k::Confirm => Self::Confirm {
                title: r.req(k::Confirm::title, "title", ctx)?,
                message: r.req(k::Confirm::message, "message", ctx)?,
                destructive: r.req(k::Confirm::destructive, "destructive", ctx)?,
                then: r.req(k::Confirm::then, "then", ctx)?,
            },
            k::Validate => Self::Validate {
                field_component_id: r.req(
                    k::Validate::field_component_id,
                    "field_component_id",
                    ctx,
                )?,
                rules: r.req_list(k::Validate::rules, VALIDATION_MAX_RULES, "rules", ctx)?,
                on_invalid: r.req(k::Validate::on_invalid, "on_invalid", ctx)?,
            },
            k::Debounce => Self::Debounce {
                ms: r.req(k::Debounce::ms, "ms", ctx)?,
                then: r.req(k::Debounce::then, "then", ctx)?,
            },
            k::Sequence => Self::Sequence {
                steps: r.req_list(k::Sequence::steps, SEQUENCE_MAX_ITEMS, "steps", ctx)?,
            },
            k::Conditional => Self::Conditional {
                when: r.req(k::Conditional::when, "when", ctx)?,
                then: r.req(k::Conditional::then, "then", ctx)?,
                else_branch: r.opt(k::Conditional::else_branch, ctx)?,
            },
            k::Noop => Self::Noop,
            k::ListAdd => Self::ListAdd {
                path: r.req(k::ListAdd::path, "path", ctx)?,
                value: r.req(k::ListAdd::value, "value", ctx)?,
                max_len: r.req(k::ListAdd::max_len, "max_len", ctx)?,
                select_path: r.opt(k::ListAdd::select_path, ctx)?,
            },
            k::ListRemove => Self::ListRemove {
                path: r.req(k::ListRemove::path, "path", ctx)?,
                value: r.req(k::ListRemove::value, "value", ctx)?,
                select_path: r.opt(k::ListRemove::select_path, ctx)?,
            },
            k::ListMove => Self::ListMove {
                path: r.req(k::ListMove::path, "path", ctx)?,
                value: r.req(k::ListMove::value, "value", ctx)?,
                delta: r.req(k::ListMove::delta, "delta", ctx)?,
            },
            k::FlushDebounce => Self::FlushDebounce,
            k::ListReplace => Self::ListReplace {
                path: r.req(k::ListReplace::path, "path", ctx)?,
                old: r.req(k::ListReplace::old, "old", ctx)?,
                value: r.req(k::ListReplace::value, "value", ctx)?,
                max_len: r.req(k::ListReplace::max_len, "max_len", ctx)?,
                select_path: r.opt(k::ListReplace::select_path, ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Top-level handler attached to a Component event (§10.3).
///
/// `include_state` lists `__ui` paths whose current values the client adds
/// to the action's params (keyed by the path) when it sends the action - the
/// only way client-owned view state reaches the addon. It is encoded only
/// when non-empty.
#[derive(Debug, Clone, PartialEq)]
pub enum Handler {
    Local(LocalAction),
    Backend {
        action_id: String,
        params: CborMap,
        optimistic: Option<Vec<PatchOp>>,
        on_failure: FailurePolicy,
        lane: ActionLane,
        include_state: Vec<StatePath>,
    },
    Both {
        action_id: String,
        params: CborMap,
        optimistic: Vec<PatchOp>,
        on_failure: FailurePolicy,
        lane: ActionLane,
        include_state: Vec<StatePath>,
    },
    /// Runs the addon's `#[client]` handler `handler` (export
    /// `tf_cli__<handler>`) in the browser. `include_state` values are taken
    /// at the moment of the event, as for `Backend`.
    Client {
        handler: String,
        params: CborMap,
        include_state: Vec<StatePath>,
    },
}

/// Longest `Handler::Client` handler name (`[a-z0-9_]{1,64}`).
pub const CLIENT_HANDLER_NAME_MAX: usize = 64;

/// True for a name of the `[a-z0-9_]{1,64}` grammar client handlers and
/// server functions share.
pub fn is_client_fn_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= CLIENT_HANDLER_NAME_MAX
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

wire_union_meta! {
    Handler => handler {
        Local = 0 => "local" { action = 1: "Inline<LocalAction>" },
        Backend = 1 => "backend" {
            action_id = 1: "tstr",
            params = 2: "CborMap",
            optimistic = 3: "Option<Array<Inline<PatchOp>>>",
            on_failure = 4: "Inline<FailurePolicy>",
            lane = 5: "Option<Enum<ActionLane>>" => "ActionLane::Serial",
            include_state = 6: "Option<Array<StatePath>>" => "[]",
        },
        Both = 2 => "both" {
            action_id = 1: "tstr",
            params = 2: "CborMap",
            optimistic = 3: "Array<Inline<PatchOp>>",
            on_failure = 4: "Inline<FailurePolicy>",
            lane = 5: "Option<Enum<ActionLane>>" => "ActionLane::Serial",
            include_state = 6: "Option<Array<StatePath>>" => "[]",
        },
        Client = 3 => "client" {
            handler = 1: "tstr",
            params = 2: "CborMap",
            include_state = 3: "Option<Array<StatePath>>" => "[]",
        },
    }
}

impl<C> Encode<C> for Handler {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use handler as k;
        // `lane` is omitted for the serial default and `include_state` when
        // empty, so a handler naming neither carries neither key.
        match self {
            Self::Local(action) => {
                let mut w = UnionWriter::new(e, k::Local, 1)?;
                w.field(k::Local::action, action, ctx)?;
                w.end()
            }
            Self::Backend {
                action_id,
                params,
                optimistic,
                on_failure,
                lane,
                include_state,
            } => {
                use k::Backend as f;
                let serial = *lane == ActionLane::Serial;
                let n = count(
                    3,
                    &[optimistic.is_some(), !serial, !include_state.is_empty()],
                );
                let mut w = UnionWriter::new(e, k::Backend, n)?;
                w.field(f::action_id, action_id, ctx)?
                    .field(f::params, params, ctx)?
                    .opt(f::optimistic, optimistic, ctx)?
                    .field(f::on_failure, on_failure, ctx)?;
                if !serial {
                    w.field(f::lane, lane, ctx)?;
                }
                if !include_state.is_empty() {
                    w.field(f::include_state, include_state, ctx)?;
                }
                w.end()
            }
            Self::Both {
                action_id,
                params,
                optimistic,
                on_failure,
                lane,
                include_state,
            } => {
                use k::Both as f;
                let serial = *lane == ActionLane::Serial;
                let n = count(4, &[!serial, !include_state.is_empty()]);
                let mut w = UnionWriter::new(e, k::Both, n)?;
                w.field(f::action_id, action_id, ctx)?
                    .field(f::params, params, ctx)?
                    .field(f::optimistic, optimistic, ctx)?
                    .field(f::on_failure, on_failure, ctx)?;
                if !serial {
                    w.field(f::lane, lane, ctx)?;
                }
                if !include_state.is_empty() {
                    w.field(f::include_state, include_state, ctx)?;
                }
                w.end()
            }
            Self::Client {
                handler,
                params,
                include_state,
            } => {
                use k::Client as f;
                let n = count(2, &[!include_state.is_empty()]);
                let mut w = UnionWriter::new(e, k::Client, n)?;
                w.field(f::handler, handler, ctx)?
                    .field(f::params, params, ctx)?;
                if !include_state.is_empty() {
                    w.field(f::include_state, include_state, ctx)?;
                }
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for Handler {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use handler as k;
        let (mut r, disc) = UnionReader::begin(d, "Handler")?;
        let v = match disc {
            k::Local => Self::Local(r.req(k::Local::action, "action", ctx)?),
            k::Backend => {
                use k::Backend as f;
                Self::Backend {
                    action_id: r.req(f::action_id, "action_id", ctx)?,
                    params: r.req(f::params, "params", ctx)?,
                    optimistic: r.list(f::optimistic, OPTIMISTIC_MAX_OPS, ctx)?,
                    on_failure: r.req(f::on_failure, "on_failure", ctx)?,
                    lane: r.opt_or_default(f::lane, "lane", ctx)?,
                    include_state: r.list_or_empty(
                        f::include_state,
                        INCLUDE_STATE_MAX_PATHS,
                        "include_state",
                        ctx,
                    )?,
                }
            }
            k::Both => {
                use k::Both as f;
                Self::Both {
                    action_id: r.req(f::action_id, "action_id", ctx)?,
                    params: r.req(f::params, "params", ctx)?,
                    optimistic: r.req_list(f::optimistic, OPTIMISTIC_MAX_OPS, "optimistic", ctx)?,
                    on_failure: r.req(f::on_failure, "on_failure", ctx)?,
                    lane: r.opt_or_default(f::lane, "lane", ctx)?,
                    include_state: r.list_or_empty(
                        f::include_state,
                        INCLUDE_STATE_MAX_PATHS,
                        "include_state",
                        ctx,
                    )?,
                }
            }
            k::Client => {
                use k::Client as f;
                Self::Client {
                    handler: r.req(f::handler, "handler", ctx)?,
                    params: r.req(f::params, "params", ctx)?,
                    include_state: r.list_or_empty(
                        f::include_state,
                        INCLUDE_STATE_MAX_PATHS,
                        "include_state",
                        ctx,
                    )?,
                }
            }
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Reasons `Handler::validate` rejects a tree (§10.3 limits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerValidationError {
    DepthExceeded,
    StepsExceeded,
    SequenceTooLarge,
    NestedSequence,
    DebounceMsTooLarge,
    DebounceMsZero,
    /// `ListAdd.max_len` or `ListReplace.max_len` outside `1..=LIST_MAX_LEN`.
    ListMaxLen,
    /// A list op whose `value` (or `old`) is not a literal, a bound path or a
    /// record.
    ListValue,
    /// A `Handler::Client` name outside `[a-z0-9_]{1,64}`.
    ClientHandlerName,
}

impl core::fmt::Display for HandlerValidationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DepthExceeded => write!(
                f,
                "Handler tree recursion depth exceeds HANDLER_MAX_RECURSION_DEPTH ({HANDLER_MAX_RECURSION_DEPTH})"
            ),
            Self::StepsExceeded => write!(
                f,
                "Handler tree step count exceeds HANDLER_MAX_TOTAL_STEPS ({HANDLER_MAX_TOTAL_STEPS})"
            ),
            Self::SequenceTooLarge => write!(
                f,
                "Sequence carries more than SEQUENCE_MAX_ITEMS ({SEQUENCE_MAX_ITEMS}) items"
            ),
            Self::NestedSequence => write!(
                f,
                "Sequence may not contain another Sequence anywhere in its subtree (linear chains only - sticky across Confirm/Debounce/Conditional then/else)"
            ),
            Self::DebounceMsTooLarge => write!(
                f,
                "Debounce.ms exceeds DEBOUNCE_MAX_MS ({DEBOUNCE_MAX_MS})"
            ),
            Self::DebounceMsZero => write!(f, "Debounce.ms must be > 0"),
            Self::ListMaxLen => write!(f, "list max_len must be 1..=LIST_MAX_LEN ({LIST_MAX_LEN})"),
            Self::ListValue => {
                write!(f, "a list op value must be a literal, a bound path or a record")
            }
            Self::ClientHandlerName => {
                write!(f, "a client handler name must match [a-z0-9_]{{1,64}}")
            }
        }
    }
}

impl std::error::Error for HandlerValidationError {}

impl Handler {
    /// Validate the handler tree against §10.3 limits.
    pub fn validate(&self) -> Result<(), HandlerValidationError> {
        let mut steps = 0usize;
        validate_handler(self, 0, &mut steps, false)
    }
}

impl LocalAction {
    /// Validate a stand-alone local action against §10.3 limits.
    pub fn validate(&self) -> Result<(), HandlerValidationError> {
        let mut steps = 0usize;
        validate_local(self, 0, &mut steps, false)
    }
}

/// Reasons `Handler::validate_paths` rejects a tree (§8.3, §10.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerPathError {
    /// A SetState / DeleteState / Toggle / Increment path is empty or its
    /// root is not one of [`super::bind::LOCAL_WRITABLE_ROOTS`].
    LocalWriteOutsideLocalRoots,
    /// An `include_state` path does not start with `__ui`.
    IncludeStateOutsideUi,
    /// More than [`INCLUDE_STATE_MAX_PATHS`] `include_state` paths.
    IncludeStateTooMany,
    /// An optimistic op other than set / delete / merge_map. Array ops and
    /// increment are refused: the client reverts an optimistic edit by
    /// restoring a snapshot of the touched path, which is only exact for
    /// ops that replace or remove the value at that path.
    OptimisticOpNotAllowed,
    /// An optimistic op on an empty path or on a root the addon's own
    /// StatePatch may not write either (`__system`, `__user`, `__ui`,
    /// `__item`).
    OptimisticPathReserved,
}

impl core::fmt::Display for HandlerPathError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::LocalWriteOutsideLocalRoots => write!(
                f,
                "local state writes must target __draft, __optimistic or __ui"
            ),
            Self::IncludeStateOutsideUi => write!(f, "include_state paths must start with __ui"),
            Self::IncludeStateTooMany => write!(
                f,
                "include_state carries more than INCLUDE_STATE_MAX_PATHS ({INCLUDE_STATE_MAX_PATHS}) paths"
            ),
            Self::OptimisticOpNotAllowed => write!(
                f,
                "optimistic ops are limited to set, delete and merge_map"
            ),
            Self::OptimisticPathReserved => write!(
                f,
                "optimistic ops cannot target an empty path or __system, __user, __ui, __item"
            ),
        }
    }
}

impl std::error::Error for HandlerPathError {}

/// Roots an optimistic op may not touch: the addon cannot write them with a
/// StatePatch either, so a prediction of its answer never lands there.
const OPTIMISTIC_FORBIDDEN_ROOTS: &[&str] = &[roots::SYSTEM, roots::USER, roots::UI, roots::ITEM];

impl Handler {
    /// Validate the state paths of the whole handler tree (nested Confirm,
    /// Debounce, Sequence, Conditional, Validate.on_invalid and custom
    /// failure actions included). Independent of [`Handler::validate`], which
    /// checks size limits; Core runs both.
    pub fn validate_paths(&self) -> Result<(), HandlerPathError> {
        match self {
            Handler::Local(action) => action.validate_paths(),
            Handler::Backend {
                optimistic,
                on_failure,
                include_state,
                ..
            } => {
                check_include_state(include_state)?;
                if let Some(ops) = optimistic {
                    check_optimistic(ops)?;
                }
                check_failure_policy(on_failure)
            }
            Handler::Both {
                optimistic,
                on_failure,
                include_state,
                ..
            } => {
                check_include_state(include_state)?;
                check_optimistic(optimistic)?;
                check_failure_policy(on_failure)
            }
            Handler::Client { include_state, .. } => check_include_state(include_state),
        }
    }
}

impl LocalAction {
    /// Wire discriminant of the variant (`local_action::SetState`, ...): the
    /// key Core approves a local capability by, never a text kind.
    pub fn discriminant(&self) -> u16 {
        use local_action as k;
        match self {
            LocalAction::ShowModal { .. } => k::ShowModal,
            LocalAction::HideModal { .. } => k::HideModal,
            LocalAction::ToggleSlot { .. } => k::ToggleSlot,
            LocalAction::SetState { .. } => k::SetState,
            LocalAction::DeleteState { .. } => k::DeleteState,
            LocalAction::Toggle { .. } => k::Toggle,
            LocalAction::Increment { .. } => k::Increment,
            LocalAction::Navigate { .. } => k::Navigate,
            LocalAction::Focus { .. } => k::Focus,
            LocalAction::Scroll { .. } => k::Scroll,
            LocalAction::Copy { .. } => k::Copy,
            LocalAction::Confirm { .. } => k::Confirm,
            LocalAction::Validate { .. } => k::Validate,
            LocalAction::Debounce { .. } => k::Debounce,
            LocalAction::Sequence { .. } => k::Sequence,
            LocalAction::Conditional { .. } => k::Conditional,
            LocalAction::Noop => k::Noop,
            LocalAction::ListAdd { .. } => k::ListAdd,
            LocalAction::ListRemove { .. } => k::ListRemove,
            LocalAction::ListMove { .. } => k::ListMove,
            LocalAction::FlushDebounce => k::FlushDebounce,
            LocalAction::ListReplace { .. } => k::ListReplace,
        }
    }

    /// Path rules of [`Handler::validate_paths`] for a stand-alone local
    /// action (e.g. `SidebarItem.local_action`).
    pub fn validate_paths(&self) -> Result<(), HandlerPathError> {
        match self {
            LocalAction::SetState { path, .. }
            | LocalAction::DeleteState { path }
            | LocalAction::Toggle { path }
            | LocalAction::Increment { path, .. } => {
                if path.is_locally_writable() {
                    Ok(())
                } else {
                    Err(HandlerPathError::LocalWriteOutsideLocalRoots)
                }
            }
            LocalAction::ListAdd {
                path, select_path, ..
            }
            | LocalAction::ListRemove {
                path, select_path, ..
            }
            | LocalAction::ListReplace {
                path, select_path, ..
            } => {
                let writable = path.is_locally_writable()
                    && select_path
                        .as_ref()
                        .is_none_or(StatePath::is_locally_writable);
                if writable {
                    Ok(())
                } else {
                    Err(HandlerPathError::LocalWriteOutsideLocalRoots)
                }
            }
            LocalAction::ListMove { path, .. } => {
                if path.is_locally_writable() {
                    Ok(())
                } else {
                    Err(HandlerPathError::LocalWriteOutsideLocalRoots)
                }
            }
            LocalAction::ShowModal { .. }
            | LocalAction::HideModal { .. }
            | LocalAction::ToggleSlot { .. }
            | LocalAction::Navigate { .. }
            | LocalAction::Focus { .. }
            | LocalAction::Scroll { .. }
            | LocalAction::Copy { .. }
            | LocalAction::Noop
            | LocalAction::FlushDebounce => Ok(()),
            LocalAction::Confirm { then, .. } | LocalAction::Debounce { then, .. } => {
                then.validate_paths()
            }
            LocalAction::Validate { on_invalid, .. } => on_invalid.validate_paths(),
            LocalAction::Sequence { steps } => steps.iter().try_for_each(Handler::validate_paths),
            LocalAction::Conditional {
                then, else_branch, ..
            } => {
                then.validate_paths()?;
                match else_branch {
                    Some(eb) => eb.validate_paths(),
                    None => Ok(()),
                }
            }
        }
    }
}

fn check_include_state(paths: &[StatePath]) -> Result<(), HandlerPathError> {
    if paths.len() > INCLUDE_STATE_MAX_PATHS {
        return Err(HandlerPathError::IncludeStateTooMany);
    }
    if paths.iter().all(|p| p.root_key() == Some(roots::UI)) {
        Ok(())
    } else {
        Err(HandlerPathError::IncludeStateOutsideUi)
    }
}

fn check_optimistic(ops: &[PatchOp]) -> Result<(), HandlerPathError> {
    for op in ops {
        if !matches!(
            op.op,
            PatchOpKind::Set { .. } | PatchOpKind::Delete | PatchOpKind::MergeMap { .. }
        ) {
            return Err(HandlerPathError::OptimisticOpNotAllowed);
        }
        match op.path.root_key() {
            Some(root) if !OPTIMISTIC_FORBIDDEN_ROOTS.contains(&root) => {}
            _ => return Err(HandlerPathError::OptimisticPathReserved),
        }
    }
    Ok(())
}

fn check_failure_policy(policy: &FailurePolicy) -> Result<(), HandlerPathError> {
    match policy {
        FailurePolicy::Custom { action } => action.validate_paths(),
        FailurePolicy::Toast | FailurePolicy::RevertOptimistic => Ok(()),
    }
}

// Step counting: each action node (LocalAction variant or Backend/Both Handler)
// counts as exactly one step. Handler::Local is a thin wrapper around a single
// LocalAction; we count it once, in validate_local. inside_sequence is sticky
// once entered - any Sequence in any descendant of an outer Sequence (through
// Confirm.then, Debounce.then, Conditional.then/else, custom FailurePolicy
// action) is rejected.

fn validate_handler(
    h: &Handler,
    depth: usize,
    steps: &mut usize,
    inside_sequence: bool,
) -> Result<(), HandlerValidationError> {
    if depth > HANDLER_MAX_RECURSION_DEPTH {
        return Err(HandlerValidationError::DepthExceeded);
    }
    match h {
        Handler::Local(action) => validate_local(action, depth, steps, inside_sequence),
        Handler::Backend { on_failure, .. } | Handler::Both { on_failure, .. } => {
            *steps += 1;
            if *steps > HANDLER_MAX_TOTAL_STEPS {
                return Err(HandlerValidationError::StepsExceeded);
            }
            if let FailurePolicy::Custom { action } = on_failure {
                validate_local(action, depth + 1, steps, inside_sequence)?;
            }
            Ok(())
        }
        Handler::Client { handler, .. } => {
            *steps += 1;
            if *steps > HANDLER_MAX_TOTAL_STEPS {
                return Err(HandlerValidationError::StepsExceeded);
            }
            if !is_client_fn_name(handler) {
                return Err(HandlerValidationError::ClientHandlerName);
            }
            Ok(())
        }
    }
}

fn check_list_value(value: &BindRef) -> Result<(), HandlerValidationError> {
    match value {
        BindRef::Literal(_) | BindRef::Bound(_) | BindRef::Record { .. } => Ok(()),
        _ => Err(HandlerValidationError::ListValue),
    }
}

fn validate_local(
    a: &LocalAction,
    depth: usize,
    steps: &mut usize,
    inside_sequence: bool,
) -> Result<(), HandlerValidationError> {
    if depth > HANDLER_MAX_RECURSION_DEPTH {
        return Err(HandlerValidationError::DepthExceeded);
    }
    *steps += 1;
    if *steps > HANDLER_MAX_TOTAL_STEPS {
        return Err(HandlerValidationError::StepsExceeded);
    }
    match a {
        LocalAction::ShowModal { .. }
        | LocalAction::HideModal { .. }
        | LocalAction::ToggleSlot { .. }
        | LocalAction::SetState { .. }
        | LocalAction::DeleteState { .. }
        | LocalAction::Toggle { .. }
        | LocalAction::Increment { .. }
        | LocalAction::Navigate { .. }
        | LocalAction::Focus { .. }
        | LocalAction::Scroll { .. }
        | LocalAction::Copy { .. }
        | LocalAction::Noop
        | LocalAction::FlushDebounce => Ok(()),
        LocalAction::ListAdd { value, max_len, .. } => {
            if *max_len == 0 || *max_len > LIST_MAX_LEN {
                return Err(HandlerValidationError::ListMaxLen);
            }
            check_list_value(value)
        }
        LocalAction::ListReplace {
            old,
            value,
            max_len,
            ..
        } => {
            if *max_len == 0 || *max_len > LIST_MAX_LEN {
                return Err(HandlerValidationError::ListMaxLen);
            }
            check_list_value(old)?;
            check_list_value(value)
        }
        LocalAction::ListRemove { value, .. } | LocalAction::ListMove { value, .. } => {
            check_list_value(value)
        }
        LocalAction::Confirm { then, .. } => {
            validate_handler(then, depth + 1, steps, inside_sequence)
        }
        LocalAction::Debounce { ms, then } => {
            if *ms == 0 {
                return Err(HandlerValidationError::DebounceMsZero);
            }
            if *ms > DEBOUNCE_MAX_MS {
                return Err(HandlerValidationError::DebounceMsTooLarge);
            }
            validate_handler(then, depth + 1, steps, inside_sequence)
        }
        LocalAction::Validate { on_invalid, .. } => {
            validate_local(on_invalid, depth + 1, steps, inside_sequence)
        }
        LocalAction::Sequence { steps: items } => {
            if inside_sequence {
                return Err(HandlerValidationError::NestedSequence);
            }
            if items.len() > SEQUENCE_MAX_ITEMS {
                return Err(HandlerValidationError::SequenceTooLarge);
            }
            for item in items {
                validate_handler(item, depth + 1, steps, true)?;
            }
            Ok(())
        }
        LocalAction::Conditional {
            then, else_branch, ..
        } => {
            validate_handler(then, depth + 1, steps, inside_sequence)?;
            if let Some(eb) = else_branch {
                validate_handler(eb, depth + 1, steps, inside_sequence)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::{PathSegment, StatePath};
    use crate::protocol::ui::validation::StateCondition;
    use crate::protocol::value::Value;

    fn rt<T>(v: T)
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + core::fmt::Debug,
    {
        let mut b1 = Vec::new();
        minicbor::encode(&v, &mut b1).unwrap();
        let d: T = minicbor::decode(&b1).unwrap();
        assert_eq!(d, v);
        let mut b2 = Vec::new();
        minicbor::encode(&d, &mut b2).unwrap();
        assert_eq!(b1, b2);
    }

    #[test]
    fn local_action_leaves_roundtrip() {
        rt(LocalAction::ShowModal {
            slot_id: "x".into(),
        });
        rt(LocalAction::Noop);
        rt(LocalAction::FlushDebounce);
        rt(LocalAction::Increment {
            path: StatePath::new(vec![PathSegment::Key("__draft".into())]),
            delta: -1,
        });
        rt(LocalAction::Scroll {
            component_id: "scrl".into(),
            behavior: ScrollBehavior::Smooth,
        });
    }

    #[test]
    fn handler_local_roundtrip() {
        rt(Handler::Local(LocalAction::Noop));
    }

    #[test]
    fn handler_backend_roundtrip() {
        rt(Handler::Backend {
            action_id: "save_camera".into(),
            params: CborMap::default(),
            optimistic: Some(vec![]),
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        });
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn minimal_backend(lane: ActionLane) -> Handler {
        Handler::Backend {
            action_id: "a".into(),
            params: CborMap::default(),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane,
            include_state: Vec::new(),
        }
    }

    /// `{0: backend, 1: "a", 2: {}, 4: {0: toast}}`: a serial lane has no key.
    const BACKEND_WITHOUT_LANE_HEX: &str = "a4000101616102a004a10000";

    #[test]
    fn serial_lane_is_omitted_and_other_lanes_take_key_5() {
        let bytes = minicbor::to_vec(minimal_backend(ActionLane::Serial)).unwrap();
        assert_eq!(hex(&bytes), BACKEND_WITHOUT_LANE_HEX);
        let h: Handler = minicbor::decode(&unhex(BACKEND_WITHOUT_LANE_HEX)).unwrap();
        assert_eq!(h, minimal_backend(ActionLane::Serial));
        let bytes = minicbor::to_vec(minimal_backend(ActionLane::Latest)).unwrap();
        assert_eq!(hex(&bytes), "a5000101616102a004a100000501");
        rt(minimal_backend(ActionLane::Latest));
        rt(minimal_backend(ActionLane::Stream));
    }

    #[test]
    fn handler_both_with_custom_failure_roundtrip() {
        rt(Handler::Both {
            action_id: "send".into(),
            params: CborMap::default(),
            optimistic: vec![],
            on_failure: FailurePolicy::Custom {
                action: LocalAction::Noop,
            },
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        });
    }

    #[test]
    fn confirm_with_nested_handler_roundtrip() {
        rt(Handler::Local(LocalAction::Confirm {
            title: "Delete?".into(),
            message: "This is permanent.".into(),
            destructive: true,
            then: Box::new(Handler::Backend {
                action_id: "delete_item".into(),
                params: CborMap::default(),
                optimistic: None,
                on_failure: FailurePolicy::RevertOptimistic,
                lane: ActionLane::Serial,
                include_state: Vec::new(),
            }),
        }));
    }

    #[test]
    fn sequence_with_two_steps_validates_ok() {
        let seq = LocalAction::Sequence {
            steps: vec![
                Handler::Local(LocalAction::Noop),
                Handler::Local(LocalAction::Focus {
                    component_id: "a".into(),
                }),
            ],
        };
        assert!(seq.validate().is_ok());
    }

    #[test]
    fn sequence_exceeding_max_items_rejected() {
        let steps = (0..(SEQUENCE_MAX_ITEMS + 1))
            .map(|_| Handler::Local(LocalAction::Noop))
            .collect::<Vec<_>>();
        let seq = LocalAction::Sequence { steps };
        assert_eq!(
            seq.validate(),
            Err(HandlerValidationError::SequenceTooLarge)
        );
    }

    #[test]
    fn nested_sequence_rejected() {
        let inner = LocalAction::Sequence {
            steps: vec![Handler::Local(LocalAction::Noop)],
        };
        let outer = LocalAction::Sequence {
            steps: vec![Handler::Local(inner)],
        };
        assert_eq!(
            outer.validate(),
            Err(HandlerValidationError::NestedSequence)
        );
    }

    #[test]
    fn debounce_ms_zero_rejected() {
        let d = LocalAction::Debounce {
            ms: 0,
            then: Box::new(Handler::Local(LocalAction::Noop)),
        };
        assert_eq!(d.validate(), Err(HandlerValidationError::DebounceMsZero));
    }

    #[test]
    fn debounce_ms_over_limit_rejected() {
        let d = LocalAction::Debounce {
            ms: DEBOUNCE_MAX_MS + 1,
            then: Box::new(Handler::Local(LocalAction::Noop)),
        };
        assert_eq!(
            d.validate(),
            Err(HandlerValidationError::DebounceMsTooLarge)
        );
    }

    #[test]
    fn sequence_with_eight_local_steps_passes_step_budget() {
        // Sequence (1 step) + 8 Local actions = 9 total. Must stay under
        // HANDLER_MAX_TOTAL_STEPS = 16. Regression: earlier validator
        // double-counted Handler::Local + LocalAction inner, making this 17.
        let steps = (0..SEQUENCE_MAX_ITEMS)
            .map(|_| Handler::Local(LocalAction::Noop))
            .collect::<Vec<_>>();
        let seq = LocalAction::Sequence { steps };
        assert_eq!(seq.validate(), Ok(()));
    }

    #[test]
    fn sequence_inside_confirm_inside_sequence_rejected() {
        // Sequence([ Confirm{then: Local(Sequence(...))} ]) - sticky
        // inside_sequence must catch the inner Sequence.
        let inner = LocalAction::Sequence {
            steps: vec![Handler::Local(LocalAction::Noop)],
        };
        let outer = LocalAction::Sequence {
            steps: vec![Handler::Local(LocalAction::Confirm {
                title: "t".into(),
                message: "m".into(),
                destructive: false,
                then: Box::new(Handler::Local(inner)),
            })],
        };
        assert_eq!(
            outer.validate(),
            Err(HandlerValidationError::NestedSequence)
        );
    }

    #[test]
    fn sequence_inside_debounce_inside_sequence_rejected() {
        let inner = LocalAction::Sequence {
            steps: vec![Handler::Local(LocalAction::Noop)],
        };
        let outer = LocalAction::Sequence {
            steps: vec![Handler::Local(LocalAction::Debounce {
                ms: 100,
                then: Box::new(Handler::Local(inner)),
            })],
        };
        assert_eq!(
            outer.validate(),
            Err(HandlerValidationError::NestedSequence)
        );
    }

    #[test]
    fn depth_exceeded_rejected() {
        // Build a long Confirm chain. Each Confirm adds 1 depth via its then handler.
        let mut h = Handler::Local(LocalAction::Noop);
        for _ in 0..(HANDLER_MAX_RECURSION_DEPTH + 2) {
            h = Handler::Local(LocalAction::Confirm {
                title: "t".into(),
                message: "m".into(),
                destructive: false,
                then: Box::new(h),
            });
        }
        let result = h.validate();
        assert!(matches!(
            result,
            Err(HandlerValidationError::DepthExceeded) | Err(HandlerValidationError::StepsExceeded)
        ));
    }

    fn key(k: &str) -> PathSegment {
        PathSegment::Key(k.into())
    }

    fn path(keys: &[&str]) -> StatePath {
        StatePath::new(keys.iter().map(|k| key(k)).collect())
    }

    fn backend_with_state(include_state: Vec<StatePath>) -> Handler {
        Handler::Backend {
            action_id: "a".into(),
            params: CborMap::default(),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state,
        }
    }

    #[test]
    fn include_state_is_last_key_and_roundtrips() {
        let h = backend_with_state(vec![path(&["__ui", "tab"])]);
        let bytes = minicbor::to_vec(&h).unwrap();
        // The map grows to 5 entries and `include_state` is key 6, last.
        let body = &BACKEND_WITHOUT_LANE_HEX[2..];
        let path_hex = hex(&minicbor::to_vec(path(&["__ui", "tab"])).unwrap());
        assert_eq!(hex(&bytes), format!("a5{body}0681{path_hex}"));
        rt(h);
        rt(Handler::Both {
            action_id: "s".into(),
            params: CborMap::default(),
            optimistic: vec![],
            on_failure: FailurePolicy::RevertOptimistic,
            lane: ActionLane::Latest,
            include_state: vec![path(&["__ui", "a"]), path(&["__ui", "b"])],
        });
    }

    #[test]
    fn include_state_over_limit_is_rejected_on_decode() {
        let mut bytes = Vec::new();
        let mut e = minicbor::Encoder::new(&mut bytes);
        use handler::Backend as k;
        e.map(5)
            .unwrap()
            .u8(0)
            .unwrap()
            .u16(handler::Backend)
            .unwrap();
        e.u8(k::action_id).unwrap().str("a").unwrap();
        e.u8(k::params).unwrap().map(0).unwrap();
        e.u8(k::on_failure).unwrap();
        FailurePolicy::Toast.encode(&mut e, &mut ()).unwrap();
        e.u8(k::include_state).unwrap();
        e.array(INCLUDE_STATE_MAX_PATHS as u64 + 1).unwrap();
        for _ in 0..=INCLUDE_STATE_MAX_PATHS {
            path(&["__ui"]).encode(&mut e, &mut ()).unwrap();
        }
        assert!(minicbor::decode::<Handler>(&bytes).is_err());
    }

    fn set_state(p: StatePath) -> Handler {
        Handler::Local(LocalAction::SetState {
            path: p,
            value: crate::protocol::value::Value::Bool(true),
        })
    }

    #[test]
    fn local_writes_allowed_only_under_local_roots() {
        for root in ["__draft", "__optimistic", "__ui"] {
            assert_eq!(set_state(path(&[root, "x"])).validate_paths(), Ok(()));
        }
        for root in [
            "__committed",
            "__system",
            "__user",
            "__item",
            "notes",
            "__ui.x",
        ] {
            assert_eq!(
                set_state(path(&[root, "x"])).validate_paths(),
                Err(HandlerPathError::LocalWriteOutsideLocalRoots),
                "{root}"
            );
        }
        assert_eq!(
            set_state(StatePath::default()).validate_paths(),
            Err(HandlerPathError::LocalWriteOutsideLocalRoots)
        );
        let toggle = Handler::Local(LocalAction::Toggle {
            path: StatePath::new(vec![PathSegment::Index(0)]),
        });
        assert_eq!(
            toggle.validate_paths(),
            Err(HandlerPathError::LocalWriteOutsideLocalRoots)
        );
    }

    #[test]
    fn local_write_rule_reaches_nested_handlers() {
        let bad = set_state(path(&["notes", "x"]));
        let nested = [
            Handler::Local(LocalAction::Confirm {
                title: "t".into(),
                message: "m".into(),
                destructive: false,
                then: Box::new(bad.clone()),
            }),
            Handler::Local(LocalAction::Sequence {
                steps: vec![Handler::Local(LocalAction::Noop), bad.clone()],
            }),
            Handler::Local(LocalAction::Conditional {
                when: StateCondition::IsTruthy {
                    path: path(&["notes"]),
                },
                then: Box::new(Handler::Local(LocalAction::Noop)),
                else_branch: Some(Box::new(bad.clone())),
            }),
            Handler::Local(LocalAction::Debounce {
                ms: 100,
                then: Box::new(bad),
            }),
            Handler::Local(LocalAction::Validate {
                field_component_id: "f".into(),
                rules: vec![],
                on_invalid: Box::new(LocalAction::DeleteState {
                    path: path(&["notes"]),
                }),
            }),
            Handler::Backend {
                action_id: "a".into(),
                params: CborMap::default(),
                optimistic: None,
                on_failure: FailurePolicy::Custom {
                    action: LocalAction::Increment {
                        path: path(&["count"]),
                        delta: 1,
                    },
                },
                lane: ActionLane::Serial,
                include_state: Vec::new(),
            },
        ];
        for h in nested {
            assert_eq!(
                h.validate_paths(),
                Err(HandlerPathError::LocalWriteOutsideLocalRoots),
                "{h:?}"
            );
        }
    }

    #[test]
    fn include_state_only_names_ui_paths() {
        assert_eq!(
            backend_with_state(vec![path(&["__ui", "tab"]), path(&["__ui"])]).validate_paths(),
            Ok(())
        );
        for bad in [
            path(&["__draft", "x"]),
            path(&["notes"]),
            path(&["x", "__ui"]),
            StatePath::default(),
        ] {
            assert_eq!(
                backend_with_state(vec![bad.clone()]).validate_paths(),
                Err(HandlerPathError::IncludeStateOutsideUi),
                "{bad:?}"
            );
        }
        let too_many = vec![path(&["__ui"]); INCLUDE_STATE_MAX_PATHS + 1];
        assert_eq!(
            backend_with_state(too_many).validate_paths(),
            Err(HandlerPathError::IncludeStateTooMany)
        );
    }

    fn both_with(op: PatchOpKind, p: StatePath) -> Handler {
        Handler::Both {
            action_id: "a".into(),
            params: CborMap::default(),
            optimistic: vec![PatchOp { path: p, op }],
            on_failure: FailurePolicy::RevertOptimistic,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        }
    }

    #[test]
    fn optimistic_ops_limited_to_set_delete_merge_map() {
        let target = path(&["notes", "n1", "title"]);
        for ok in [
            PatchOpKind::Set {
                value: Value::Text("x".into()),
            },
            PatchOpKind::Delete,
            PatchOpKind::MergeMap {
                value: CborMap::default(),
            },
        ] {
            assert_eq!(both_with(ok, target.clone()).validate_paths(), Ok(()));
        }
        for bad in [
            PatchOpKind::AppendArray { value: Value::Null },
            PatchOpKind::PrependArray { value: Value::Null },
            PatchOpKind::InsertArray {
                index: 0,
                value: Value::Null,
            },
            PatchOpKind::RemoveArray { index: 0 },
            PatchOpKind::Increment { delta: 1 },
        ] {
            assert_eq!(
                both_with(bad, target.clone()).validate_paths(),
                Err(HandlerPathError::OptimisticOpNotAllowed)
            );
        }
        for root in ["__ui", "__system", "__user", "__item"] {
            assert_eq!(
                both_with(PatchOpKind::Delete, path(&[root, "x"])).validate_paths(),
                Err(HandlerPathError::OptimisticPathReserved),
                "{root}"
            );
        }
    }

    fn tab_value() -> BindRef {
        BindRef::Bound(path(&["__item", "id"]))
    }

    fn list_add(select: Option<StatePath>) -> LocalAction {
        LocalAction::ListAdd {
            path: path(&["__ui", "tabs"]),
            value: tab_value(),
            max_len: 12,
            select_path: select,
        }
    }

    /// FlushDebounce is the unit map `{0: 20}`.
    #[test]
    fn list_op_golden_bytes() {
        assert_eq!(
            hex(&minicbor::to_vec(&LocalAction::FlushDebounce).unwrap()),
            "a10014"
        );
        // {0: list_add, 1: [], 2: {0: literal, 1: "a"}, 3: 2}
        let a = LocalAction::ListAdd {
            path: StatePath::default(),
            value: BindRef::Literal(Value::Text("a".into())),
            max_len: 2,
            select_path: None,
        };
        assert_eq!(
            hex(&minicbor::to_vec(&a).unwrap()),
            "a40011018002a200000161610302"
        );
        // {0: list_move, 1: [], 2: {0: literal, 1: "a"}, 3: 1}
        let m = LocalAction::ListMove {
            path: StatePath::default(),
            value: BindRef::Literal(Value::Text("a".into())),
            delta: 1,
        };
        assert_eq!(
            hex(&minicbor::to_vec(&m).unwrap()),
            "a40013018002a200000161610301"
        );
    }

    #[test]
    fn list_ops_limits_and_paths() {
        assert_eq!(list_add(None).validate(), Ok(()));
        for max_len in [0, LIST_MAX_LEN + 1] {
            let a = LocalAction::ListAdd {
                path: path(&["__ui", "tabs"]),
                value: tab_value(),
                max_len,
                select_path: None,
            };
            assert_eq!(a.validate(), Err(HandlerValidationError::ListMaxLen));
        }
        let counted = LocalAction::ListRemove {
            path: path(&["__ui", "tabs"]),
            value: BindRef::CollectionCount {
                collection_id: "n".into(),
                conditions: vec![],
            },
            select_path: None,
        };
        assert_eq!(counted.validate(), Err(HandlerValidationError::ListValue));
        // A record builds the element from a bound id and fixed fields.
        let tab = LocalAction::ListAdd {
            path: path(&["__ui", "tabs"]),
            value: BindRef::Record {
                fields: vec![
                    crate::protocol::ui::inline::RecordField {
                        name: "id".into(),
                        value: tab_value(),
                    },
                    crate::protocol::ui::inline::RecordField {
                        name: "kind".into(),
                        value: BindRef::Literal(Value::Text("note".into())),
                    },
                ],
            },
            max_len: 12,
            select_path: Some(path(&["__ui", "active_tab"])),
        };
        assert_eq!(tab.validate(), Ok(()));
        let bytes = minicbor::to_vec(&tab).unwrap();
        assert_eq!(minicbor::decode::<LocalAction>(&bytes).unwrap(), tab);

        assert_eq!(
            list_add(Some(path(&["__ui", "active"]))).validate_paths(),
            Ok(())
        );
        assert_eq!(
            list_add(Some(path(&["active"]))).validate_paths(),
            Err(HandlerPathError::LocalWriteOutsideLocalRoots)
        );
        let outside = LocalAction::ListMove {
            path: path(&["tabs"]),
            value: tab_value(),
            delta: 1,
        };
        assert_eq!(
            outside.validate_paths(),
            Err(HandlerPathError::LocalWriteOutsideLocalRoots)
        );
        assert_eq!(list_add(None).discriminant(), local_action::ListAdd);
    }
}
