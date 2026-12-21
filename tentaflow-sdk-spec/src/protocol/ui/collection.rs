// =============================================================================
// File: protocol/ui/collection.rs - keyed collections of a panel (§6.9)
// Purpose: `CollectionDecl` (declared in `PanelShell.collections`),
// `CollectionCursor` (client's last seen seq, sent in `PanelOpenContext`),
// the `CollectionDelta` message (0x0124) that ships items in chunks outside
// the state revision chain and the continuity rule every receiver applies
// (`CollectionDelta::continuity` over a `DeltaCursor`). Items are CBOR maps keyed by a text `id`;
// a List renders a collection through `List.collection_id` + an item
// template. A derived collection (`CollectionDecl.derive`) is computed by the
// client from another collection and never receives deltas.
// =============================================================================

use minicbor::{Decode, Encode};

use super::bind::BindRef;
use super::inline::{QueryCondition, QUERY_MAX_CONDITIONS};
use crate::protocol::value::Value;

/// Items one collection may hold on a client. A list beyond this size needs
/// server-side paging, not a bigger client copy.
pub const COLLECTION_MAX_ITEMS: u32 = 10_000;
/// Upserts plus removes in one `CollectionDelta` (same bound as §9
/// `max_array_length`).
pub const COLLECTION_DELTA_MAX_ITEMS: usize = 4096;
/// Encoded size a sender aims each chunk below, leaving room for the
/// envelope inside the 1 MB message limit (§9 `max_message_bytes`).
pub const COLLECTION_CHUNK_TARGET_BYTES: usize = 960 * 1024;
/// Collections one panel may declare.
pub const PANEL_MAX_COLLECTIONS: usize = 8;
/// Maximum length of a collection id and of an item id, in bytes.
pub const COLLECTION_ID_MAX_LEN: usize = 64;
pub const ITEM_ID_MAX_LEN: usize = 128;
/// Item map key holding the item's identity. Sorting appends it as the last
/// key, so it is also the tiebreaker of every query.
pub const ITEM_ID_FIELD: &str = "id";
/// Key of the per-value count in the items of a derived collection.
pub const DERIVED_COUNT_FIELD: &str = "count";
/// Maximum length of an item field name (query fields, derive fields), in bytes.
pub const ITEM_FIELD_MAX_LEN: usize = 64;

/// Item field names are non-empty and at most [`ITEM_FIELD_MAX_LEN`] bytes.
pub fn is_valid_item_field(name: &str) -> bool {
    !name.is_empty() && name.len() <= ITEM_FIELD_MAX_LEN
}

/// Collection ids follow the component id grammar `[a-z0-9_-]{1,64}`.
pub fn is_valid_collection_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= COLLECTION_ID_MAX_LEN
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Declaration of a collection in `PanelShell.collections`. The client keeps
/// the items in a partition of its own that a shell re-render, a state
/// snapshot or a resync does not clear (like `__ui`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CollectionDecl {
    #[n(0)]
    pub id: String,
    /// Items the client keeps at most; at most [`COLLECTION_MAX_ITEMS`].
    #[n(1)]
    pub max_items: u32,
    /// Set when the client computes this collection from another one
    /// instead of receiving deltas for it.
    #[n(2)]
    pub derive: Option<CollectionDerive>,
}

/// A collection the client derives from the items of `source`: one item per
/// distinct text value of `field` - each element when the field holds an
/// array (tags), the value itself when it holds text - shaped
/// `{"id": <value>, "count": <source items holding it>}`. Only source items
/// matching every condition count (same rules as `CollectionQuery`); other
/// values (numbers, maps, empty text, text over 128 bytes) are skipped.
/// Beyond `max_items` the client keeps the values with the highest count,
/// ties by id. The derived collection follows its source on every change and
/// is loading while the source is.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CollectionDerive {
    /// A collection of the same panel that is not derived itself.
    #[n(0)]
    pub source: String,
    /// Top-level item field whose values become the derived items.
    #[n(1)]
    pub field: String,
    #[n(2)]
    #[cbor(skip_if = "is_empty")]
    pub conditions: Vec<QueryCondition>,
}

fn is_empty<T>(v: &[T]) -> bool {
    v.is_empty()
}

impl CollectionDecl {
    /// Checks of the declaration alone; whether `derive.source` names a
    /// non-derived collection of the same panel is `validate_shell`'s.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !is_valid_collection_id(&self.id) {
            return Err("CollectionDecl: id must match [a-z0-9_-]{1,64}");
        }
        if self.max_items == 0 || self.max_items > COLLECTION_MAX_ITEMS {
            return Err("CollectionDecl: max_items must be 1..=COLLECTION_MAX_ITEMS (10000)");
        }
        if let Some(d) = &self.derive {
            d.validate()?;
            if d.source == self.id {
                return Err("CollectionDecl: a collection cannot derive from itself");
            }
        }
        Ok(())
    }

    /// A derived collection: Core refuses deltas for it, the client fills it.
    pub fn is_derived(&self) -> bool {
        self.derive.is_some()
    }
}

impl CollectionDerive {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !is_valid_collection_id(&self.source) {
            return Err("CollectionDerive: source must match [a-z0-9_-]{1,64}");
        }
        if !is_valid_item_field(&self.field) {
            return Err("CollectionDerive: field must be 1..=64 bytes");
        }
        validate_conditions(&self.conditions)
    }
}

/// The value of a query condition, wherever one is checked (`CollectionQuery`,
/// derive, count, palette source): a literal, a bound path or one field of
/// another collection's item picked by an `__ui` id (`folder_id In
/// collection_field(folders, __ui.folder, "subtree")`). It is resolved once
/// per evaluation, never per item, and never names a translation or nests
/// another reference. A reader recomputes on a change of the referenced
/// collection as well as of the `__ui` path.
pub fn validate_condition_value(value: &BindRef) -> Result<(), &'static str> {
    match value {
        BindRef::Literal(_) | BindRef::Bound(_) => Ok(()),
        BindRef::CollectionField {
            collection_id,
            id_path,
            field,
        } => {
            if !is_valid_collection_id(collection_id) || !is_valid_item_field(field) {
                return Err("conditions: collection_field names an invalid collection or field");
            }
            if id_path.root_key() != Some(super::bind::roots::UI) {
                return Err("conditions: collection_field id_path must start with __ui");
            }
            Ok(())
        }
        _ => Err("conditions: a value must be a literal, a bound path or a collection_field"),
    }
}

/// Rules of a condition list outside `CollectionQuery` (derive, count,
/// palette source): at most [`QUERY_MAX_CONDITIONS`], valid field names and
/// values accepted by [`validate_condition_value`].
pub fn validate_conditions(conditions: &[QueryCondition]) -> Result<(), &'static str> {
    if conditions.len() > QUERY_MAX_CONDITIONS {
        return Err("conditions: more than 16 conditions");
    }
    for c in conditions {
        if !is_valid_item_field(&c.field) {
            return Err("conditions: field must be 1..=64 bytes");
        }
        validate_condition_value(&c.value)?;
    }
    Ok(())
}

/// Last `seq` of a collection the client holds, reported in
/// `PanelOpenContext.collection_cursors` so a reopened panel can be brought
/// up to date with a delta instead of a full reset.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollectionCursor {
    #[n(0)]
    pub collection_id: String,
    #[n(1)]
    pub seq: u64,
    /// Opaque identity of the store that issued this cursor, when scoped.
    #[n(2)]
    pub origin: Option<u64>,
}

/// `CollectionDelta` (0x0124). Addon→Core→Frontend.
///
/// Not part of the state revision chain: it neither takes nor checks a state
/// revision. `seq` numbers are the addon's versions of the collection's data
/// (monotonic, durable - e.g. a change counter in its database), so a client
/// cursor stays meaningful across reconnects. A delta covers the change
/// window `(base_seq, seq]`: it carries the state at `seq` of every item that
/// changed in that window (whole items, removes for items gone at `seq`). A
/// receiver at cursor `c` applies it when the window reaches back to its
/// cursor (`base_seq <= c < seq`), see [`CollectionDelta::continuity`]; with
/// `reset` the client drops every item first and `base_seq` is not compared.
/// A large update is split into several deltas, each continuing the previous
/// one; `final_chunk` marks the last, until which the client treats the
/// collection as loading.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CollectionDelta {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    /// Stamped by Core per recipient, like every panel message (§8.2 rule 5).
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub collection_id: String,
    #[n(4)]
    pub base_seq: u64,
    #[n(5)]
    pub seq: u64,
    /// Whole items (maps with a text `id`), replacing any item of that id.
    #[n(6)]
    pub upserts: Vec<Value>,
    /// Ids of items to drop; an unknown id is not an error.
    #[n(7)]
    pub removes: Vec<String>,
    #[n(8)]
    pub reset: bool,
    #[n(9)]
    pub final_chunk: bool,
    /// Set by Core. Sequence numbers are comparable only within one store.
    #[n(10)]
    pub origin: Option<u64>,
}

/// What a receiver at a known cursor does with one delta
/// ([`CollectionDelta::continuity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaContinuity {
    /// Apply it and move the cursor to `seq`.
    Apply,
    /// The receiver already holds everything up to `seq`: skip it, keep the
    /// cursor. Items carry whole state, so a late delta from another sender
    /// must not overwrite newer items.
    AlreadyHeld,
    /// The window starts after the cursor: changes in `(cursor, base_seq]`
    /// are missing. The receiver resyncs (Core resets the panel, the browser
    /// reopens it with its cursor).
    Gap,
}

/// Reasons [`CollectionDelta::validate`] rejects a delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionDeltaError {
    BadCollectionId,
    SeqNotAfterBase,
    TooManyItems,
    ItemNotAMap,
    BadItemId,
    DuplicateItemId,
    RemoveWithReset,
}

impl core::fmt::Display for CollectionDeltaError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::BadCollectionId => "collection_id must match [a-z0-9_-]{1,64}",
            Self::SeqNotAfterBase => "seq must be greater than base_seq",
            Self::TooManyItems => "upserts + removes exceed COLLECTION_DELTA_MAX_ITEMS (4096)",
            Self::ItemNotAMap => "every upsert must be a map",
            Self::BadItemId => "every item needs a text id of 1..=128 bytes",
            Self::DuplicateItemId => "an item id appears twice in one delta",
            Self::RemoveWithReset => "a reset delta carries no removes",
        })
    }
}

impl std::error::Error for CollectionDeltaError {}

/// The text `id` of an item map, if it has a valid one.
pub fn item_id(item: &Value) -> Result<&str, CollectionDeltaError> {
    let Value::Map(entries) = item else {
        return Err(CollectionDeltaError::ItemNotAMap);
    };
    let mut found = None;
    for (k, v) in entries {
        if matches!(k, Value::Text(key) if key == ITEM_ID_FIELD) {
            if found.is_some() {
                return Err(CollectionDeltaError::BadItemId);
            }
            found = Some(v);
        }
    }
    match found {
        Some(Value::Text(id)) if is_valid_item_id(id) => Ok(id.as_str()),
        _ => Err(CollectionDeltaError::BadItemId),
    }
}

pub fn is_valid_item_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= ITEM_ID_MAX_LEN
}

impl CollectionDelta {
    /// Shape checks shared by Core (before routing) and clients (before
    /// applying). Continuity against a recipient's cursor is
    /// [`CollectionDelta::continuity`].
    pub fn validate(&self) -> Result<(), CollectionDeltaError> {
        if !is_valid_collection_id(&self.collection_id) {
            return Err(CollectionDeltaError::BadCollectionId);
        }
        if self.seq <= self.base_seq {
            return Err(CollectionDeltaError::SeqNotAfterBase);
        }
        if self.upserts.len() + self.removes.len() > COLLECTION_DELTA_MAX_ITEMS {
            return Err(CollectionDeltaError::TooManyItems);
        }
        if self.reset && !self.removes.is_empty() {
            return Err(CollectionDeltaError::RemoveWithReset);
        }
        let mut ids: Vec<&str> = Vec::with_capacity(self.upserts.len() + self.removes.len());
        for item in &self.upserts {
            ids.push(item_id(item)?);
        }
        for id in &self.removes {
            if !is_valid_item_id(id) {
                return Err(CollectionDeltaError::BadItemId);
            }
            ids.push(id);
        }
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err(CollectionDeltaError::DuplicateItemId);
        }
        Ok(())
    }

    /// The continuity rule (§6.9) for a receiver at `cursor`. The single
    /// source of truth for Core, the SDKs and the browser.
    ///
    /// Only a reset can change the origin. Its sequence may restart below
    /// the previous store's counter even if the panel is still open.
    /// Outside a reset: `seq <= cursor` is already held, `base_seq <= cursor
    /// < seq` applies and `base_seq > cursor` is a gap. Overlapping windows
    /// are safe because items are whole and removes idempotent, so two
    /// senders of one collection (an action and background work) never lose a
    /// change: the later window covers the earlier one and a late, older
    /// delta is skipped.
    ///
    /// A chunked reset is one transaction: a window from another sender only
    /// covers the items that CHANGED in it, while the reset's remaining chunks
    /// carry items that did not. So while a reset is in progress
    /// ([`DeltaCursor::resetting`]) only the next chunk (`base_seq ==
    /// cursor`) continues; any other newer non-reset delta is a gap. A reset
    /// at or below the cursor (a late, older one from another sender) is
    /// already held, except as the first delta after `PanelOpen`
    /// ([`DeltaCursor::reported`]), where the addon may legitimately restart
    /// from a lower `seq`. A newer reset starts over and applies.
    pub fn continuity(&self, cursor: DeltaCursor) -> DeltaContinuity {
        if self.origin != cursor.origin {
            return if self.reset {
                DeltaContinuity::Apply
            } else {
                DeltaContinuity::Gap
            };
        }
        if self.reset && cursor.reported {
            return DeltaContinuity::Apply;
        }
        if self.seq <= cursor.seq {
            return DeltaContinuity::AlreadyHeld;
        }
        if self.reset {
            return DeltaContinuity::Apply;
        }
        let continues = if cursor.resetting {
            self.base_seq == cursor.seq
        } else {
            self.base_seq <= cursor.seq
        };
        if continues {
            DeltaContinuity::Apply
        } else {
            DeltaContinuity::Gap
        }
    }

    /// The receiver's cursor after applying this delta on top of `before`
    /// (`None`: nothing known, e.g. Core before the first delta of a panel
    /// session). Only a reset opens the transaction; its `final_chunk` closes
    /// it. A chunked non-reset update needs none: a window of another sender
    /// reaching back to the cursor carries every item changed since, which
    /// includes what the remaining chunks carry.
    pub fn cursor_after(&self, before: Option<DeltaCursor>) -> DeltaCursor {
        let resetting_before = before.is_some_and(|c| c.resetting);
        DeltaCursor {
            seq: self.seq,
            origin: self.origin,
            resetting: !self.final_chunk && (self.reset || resetting_before),
            reported: false,
        }
    }
}

/// What a receiver holds of one collection, as [`CollectionDelta::continuity`]
/// sees it. Not on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaCursor {
    /// `seq` of the last applied delta, or the cursor reported in `PanelOpen`.
    pub seq: u64,
    /// The store that supplied the last applied or reported sequence.
    pub origin: Option<u64>,
    /// A reset chunk without `final_chunk` was applied and its last chunk has
    /// not arrived yet.
    pub resetting: bool,
    /// `seq` is the cursor the receiver reported in `PanelOpen` and no delta
    /// was applied since.
    pub reported: bool,
}

impl DeltaCursor {
    /// A cursor some delta of this panel session left behind, outside a reset.
    pub fn at(seq: u64) -> Self {
        Self {
            seq,
            origin: None,
            resetting: false,
            reported: false,
        }
    }

    /// The cursor a receiver reported in `PanelOpenContext.collection_cursors`.
    pub fn reported(seq: u64) -> Self {
        Self {
            seq,
            origin: None,
            resetting: false,
            reported: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Value {
        Value::Map(vec![
            (Value::Text("id".into()), Value::Text(id.into())),
            (Value::Text("title".into()), Value::Text("Żółw".into())),
        ])
    }

    fn delta() -> CollectionDelta {
        CollectionDelta {
            origin: None,
            addon_id: "sdk-showcase".into(),
            panel_id: "collections".into(),
            panel_epoch: 3,
            collection_id: "rows".into(),
            base_seq: 4,
            seq: 5,
            upserts: vec![item("a"), item("b")],
            removes: vec!["c".into()],
            reset: false,
            final_chunk: true,
        }
    }

    #[test]
    fn collection_delta_validation() {
        let mut d = delta();
        d.seq = d.base_seq;
        assert_eq!(d.validate(), Err(CollectionDeltaError::SeqNotAfterBase));

        let mut d = delta();
        d.removes = vec!["a".into()];
        assert_eq!(d.validate(), Err(CollectionDeltaError::DuplicateItemId));

        let mut d = delta();
        d.reset = true;
        assert_eq!(d.validate(), Err(CollectionDeltaError::RemoveWithReset));

        let mut d = delta();
        d.upserts = vec![Value::Text("x".into())];
        assert_eq!(d.validate(), Err(CollectionDeltaError::ItemNotAMap));

        let mut d = delta();
        d.upserts = vec![Value::Map(vec![(Value::Text("id".into()), Value::U64(1))])];
        assert_eq!(d.validate(), Err(CollectionDeltaError::BadItemId));

        let mut d = delta();
        d.collection_id = "Rows".into();
        assert_eq!(d.validate(), Err(CollectionDeltaError::BadCollectionId));

        let mut d = delta();
        d.removes = (0..COLLECTION_DELTA_MAX_ITEMS)
            .map(|i| i.to_string())
            .collect();
        assert_eq!(d.validate(), Err(CollectionDeltaError::TooManyItems));
    }

    fn at(seq: u64) -> DeltaCursor {
        DeltaCursor::at(seq)
    }

    #[test]
    fn continuity_follows_the_cursor() {
        let d = delta();
        assert_eq!(d.continuity(at(4)), DeltaContinuity::Apply);
        assert_eq!(d.continuity(at(3)), DeltaContinuity::Gap);
        assert_eq!(d.continuity(at(5)), DeltaContinuity::AlreadyHeld);
        assert_eq!(d.continuity(at(9)), DeltaContinuity::AlreadyHeld);
        // The reported cursor changes nothing for a non-reset delta.
        assert_eq!(d.continuity(DeltaCursor::reported(3)), DeltaContinuity::Gap);
        assert_eq!(
            d.continuity(DeltaCursor::reported(5)),
            DeltaContinuity::AlreadyHeld
        );
        let reset = CollectionDelta {
            reset: true,
            removes: vec![],
            ..delta()
        };
        assert_eq!(reset.continuity(at(0)), DeltaContinuity::Apply);
        assert_eq!(reset.continuity(at(4)), DeltaContinuity::Apply);
        // A late, older reset from another sender is already held ...
        assert_eq!(reset.continuity(at(5)), DeltaContinuity::AlreadyHeld);
        assert_eq!(reset.continuity(at(99)), DeltaContinuity::AlreadyHeld);
        // ... but the first answer to PanelOpen may restart lower.
        assert_eq!(
            reset.continuity(DeltaCursor::reported(99)),
            DeltaContinuity::Apply
        );
    }

    /// Two senders of one collection: an action delivers (5, 7] while
    /// background work computed (5, 6] and (5, 8] from the same base.
    #[test]
    fn overlapping_windows_apply_when_they_reach_the_cursor() {
        let window = |base_seq, seq| CollectionDelta {
            base_seq,
            seq,
            ..delta()
        };
        let mut cursor = at(5);
        for (d, expected) in [
            (window(5, 7), DeltaContinuity::Apply),
            (window(5, 6), DeltaContinuity::AlreadyHeld),
            (window(5, 8), DeltaContinuity::Apply),
            (window(6, 8), DeltaContinuity::AlreadyHeld),
            (window(9, 10), DeltaContinuity::Gap),
            (window(2, 10), DeltaContinuity::Apply),
        ] {
            assert_eq!(d.continuity(cursor), expected, "{}..{}", d.base_seq, d.seq);
            if expected == DeltaContinuity::Apply {
                cursor = d.cursor_after(Some(cursor));
            }
        }
        assert_eq!(cursor, at(10));
    }

    fn chunk(base_seq: u64, seq: u64, reset: bool, final_chunk: bool) -> CollectionDelta {
        CollectionDelta {
            base_seq,
            seq,
            reset,
            final_chunk,
            removes: vec![],
            ..delta()
        }
    }

    /// Runs `steps` through the rule from `cursor`, applying what applies.
    fn run(
        mut cursor: Option<DeltaCursor>,
        steps: &[(CollectionDelta, DeltaContinuity)],
    ) -> Option<DeltaCursor> {
        for (d, expected) in steps {
            let got = match cursor {
                Some(c) => d.continuity(c),
                None => DeltaContinuity::Apply,
            };
            assert_eq!(
                got, *expected,
                "{}..{} reset={}",
                d.base_seq, d.seq, d.reset
            );
            if got == DeltaContinuity::Apply {
                cursor = Some(d.cursor_after(cursor));
            }
        }
        cursor
    }

    /// A reset in chunks 349..=352 interleaved with a tick's window
    /// (320, 352]: before the fix the window applied, moved the cursor to 352
    /// and chunks 351/352 were skipped as held, so their items were lost.
    #[test]
    fn a_chunked_reset_is_not_continued_by_another_window() {
        let end = run(
            Some(at(300)),
            &[
                (chunk(348, 349, true, false), DeltaContinuity::Apply),
                (chunk(349, 350, false, false), DeltaContinuity::Apply),
                (chunk(320, 352, false, true), DeltaContinuity::Gap),
                (chunk(350, 351, false, false), DeltaContinuity::Apply),
                (chunk(351, 352, false, true), DeltaContinuity::Apply),
            ],
        );
        assert_eq!(end, Some(at(352)));
        // After the final chunk the same window is held, as outside a reset.
        assert_eq!(
            chunk(320, 352, false, true).continuity(at(352)),
            DeltaContinuity::AlreadyHeld
        );
    }

    #[test]
    fn a_reset_in_progress_admits_only_its_next_chunk() {
        let mid = chunk(348, 349, true, false).cursor_after(Some(at(300)));
        assert_eq!(
            mid,
            DeltaCursor {
                seq: 349,
                origin: None,
                resetting: true,
                reported: false
            }
        );
        // Next chunk.
        assert_eq!(
            chunk(349, 350, false, false).continuity(mid),
            DeltaContinuity::Apply
        );
        // A window reaching back past the cursor, or starting after it.
        assert_eq!(
            chunk(300, 360, false, true).continuity(mid),
            DeltaContinuity::Gap
        );
        assert_eq!(
            chunk(350, 360, false, true).continuity(mid),
            DeltaContinuity::Gap
        );
        // Already held: an older reset (another sender's copy of the same
        // version, or an older version) and an earlier chunk.
        assert_eq!(
            chunk(347, 348, true, false).continuity(mid),
            DeltaContinuity::AlreadyHeld
        );
        assert_eq!(
            chunk(348, 349, true, false).continuity(mid),
            DeltaContinuity::AlreadyHeld
        );
        assert_eq!(
            chunk(340, 349, false, true).continuity(mid),
            DeltaContinuity::AlreadyHeld
        );
        // A newer reset starts over.
        let newer = chunk(359, 360, true, false);
        assert_eq!(newer.continuity(mid), DeltaContinuity::Apply);
        assert!(newer.cursor_after(Some(mid)).resetting);
        // A single-chunk reset closes at once; a non-reset chunked update
        // never opens a transaction.
        assert!(
            !chunk(359, 360, true, true)
                .cursor_after(Some(mid))
                .resetting
        );
        assert!(
            !chunk(300, 360, false, false)
                .cursor_after(Some(at(300)))
                .resetting
        );
        // A Core-side first delta of a session (no cursor) opens it too.
        assert!(chunk(1, 2, true, false).cursor_after(None).resetting);
    }

    /// Two senders repeating the same reset (action reply and tick fan-out)
    /// interleave chunk by chunk without a gap, and a late, older reset after
    /// the final chunk is skipped.
    #[test]
    fn a_repeated_reset_interleaves_and_a_late_older_reset_is_held() {
        let end = run(
            Some(at(300)),
            &[
                (chunk(348, 349, true, false), DeltaContinuity::Apply),
                (chunk(349, 350, false, false), DeltaContinuity::Apply),
                (chunk(348, 349, true, false), DeltaContinuity::AlreadyHeld),
                (chunk(349, 350, false, false), DeltaContinuity::AlreadyHeld),
                (chunk(350, 351, false, false), DeltaContinuity::Apply),
                (chunk(350, 351, false, false), DeltaContinuity::AlreadyHeld),
                (chunk(351, 352, false, true), DeltaContinuity::Apply),
                (chunk(351, 352, false, true), DeltaContinuity::AlreadyHeld),
                (chunk(339, 340, true, true), DeltaContinuity::AlreadyHeld),
            ],
        );
        assert_eq!(end, Some(at(352)));
    }

    fn ui_tag_condition() -> QueryCondition {
        QueryCondition {
            field: "trashed".into(),
            op: crate::protocol::ui::tokens::QueryOp::Eq,
            value: BindRef::Literal(Value::Bool(false)),
        }
    }

    #[test]
    fn derived_decl_roundtrip_and_bytes() {
        // Without `derive` the declaration keeps its N2 bytes {0: id, 1: max}.
        let plain = CollectionDecl {
            id: "a".into(),
            max_items: 1,
            derive: None,
        };
        assert_eq!(
            minicbor::to_vec(&plain).unwrap(),
            [0xa2, 0x00, 0x61, b'a', 0x01, 0x01]
        );

        let tags = CollectionDecl {
            id: "tags".into(),
            max_items: 500,
            derive: Some(CollectionDerive {
                source: "notes".into(),
                field: "tags".into(),
                conditions: vec![ui_tag_condition()],
            }),
        };
        assert_eq!(tags.validate(), Ok(()));
        assert!(tags.is_derived());
        let bytes = minicbor::to_vec(&tags).unwrap();
        let back: CollectionDecl = minicbor::decode(&bytes).unwrap();
        assert_eq!(back, tags);
        assert_eq!(minicbor::to_vec(&back).unwrap(), bytes);

        // Empty conditions stay off the wire: {0: "notes", 1: "tags"}.
        let bare = CollectionDerive {
            source: "notes".into(),
            field: "tags".into(),
            conditions: vec![],
        };
        let hex: String = minicbor::to_vec(&bare)
            .unwrap()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex, "a200656e6f746573016474616773");
    }

    #[test]
    fn derived_decl_validation() {
        let derive = |source: &str, field: &str, conditions| CollectionDecl {
            id: "tags".into(),
            max_items: 10,
            derive: Some(CollectionDerive {
                source: source.into(),
                field: field.into(),
                conditions,
            }),
        };
        assert!(derive("tags", "tags", vec![]).validate().is_err());
        assert!(derive("Notes", "tags", vec![]).validate().is_err());
        assert!(derive("notes", "", vec![]).validate().is_err());
        let i18n_value = QueryCondition {
            value: BindRef::I18n {
                key: "k".into(),
                args: vec![],
            },
            ..ui_tag_condition()
        };
        assert!(derive("notes", "tags", vec![i18n_value])
            .validate()
            .is_err());
        let many = vec![ui_tag_condition(); QUERY_MAX_CONDITIONS + 1];
        assert!(derive("notes", "tags", many).validate().is_err());
        assert_eq!(
            derive("notes", "tags", vec![ui_tag_condition()]).validate(),
            Ok(())
        );
    }
}
