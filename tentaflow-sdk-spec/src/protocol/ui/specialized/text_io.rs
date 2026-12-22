// =============================================================================
// File: protocol/ui/specialized/text_io.rs - CodeEditor/Terminal/RichEditor/DocHistory (catalog §8)
// =============================================================================

use super::super::super::value::Value;
use super::super::bind::{BindRef, StatePath};
use super::super::component::{Component, FieldMap};
use super::super::tokens::{CodeEditorTheme, TerminalTheme};
use super::super::typed_field::{
    decode_from_value, encode_to_value, ensure_no_duplicate_keys, ensure_tag, missing_field,
    unknown_field, IntoComponentError,
};
use crate::protocol::ui::handler::ActionLane;

#[inline]
fn component(tag: u16, id: impl Into<String>, fields: Vec<(u8, Value)>) -> Component {
    Component {
        tag,
        id: id.into(),
        fields: FieldMap(fields),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

// -----------------------------------------------------------------------------
// 0x0607 - CodeEditor
// -----------------------------------------------------------------------------

/// Code editor (catalog §8 0x0607).
#[derive(Debug, Clone, PartialEq)]
pub struct CodeEditor {
    pub bind_path: StatePath,
    pub language: String,
    pub read_only: bool,
    pub line_numbers: bool,
    pub word_wrap: bool,
    pub theme: CodeEditorTheme,
    pub min_height_px: u16,
    pub max_height_px: Option<u16>,
    pub tab_size: u8,
    pub indent_with_tabs: bool,
    pub bracket_matching: bool,
    pub autocomplete: bool,
    pub linting_action_id: Option<String>,
    /// Lane the host runs `linting_action_id` on. Absent = serial and not
    /// written, like a handler's lane.
    pub lane: Option<ActionLane>,
}

impl CodeEditor {
    pub const TAG: u16 = 0x0607;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(14);
        e.push((0, encode_to_value(&self.bind_path)?));
        e.push((1, encode_to_value(&self.language)?));
        e.push((2, encode_to_value(&self.read_only)?));
        e.push((3, encode_to_value(&self.line_numbers)?));
        e.push((4, encode_to_value(&self.word_wrap)?));
        e.push((5, encode_to_value(&self.theme)?));
        e.push((6, encode_to_value(&self.min_height_px)?));
        if let Some(v) = &self.max_height_px {
            e.push((7, encode_to_value(v)?));
        }
        e.push((8, encode_to_value(&self.tab_size)?));
        e.push((9, encode_to_value(&self.indent_with_tabs)?));
        e.push((10, encode_to_value(&self.bracket_matching)?));
        e.push((11, encode_to_value(&self.autocomplete)?));
        if let Some(v) = &self.linting_action_id {
            e.push((12, encode_to_value(v)?));
        }
        if let Some(v) = &self.lane {
            e.push((13, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "CodeEditor")?;
        ensure_no_duplicate_keys("CodeEditor", &c.fields.0)?;
        let mut bind_path = None;
        let mut language = None;
        let mut read_only = None;
        let mut line_numbers = None;
        let mut word_wrap = None;
        let mut theme = None;
        let mut min_height_px = None;
        let mut max_height_px = None;
        let mut tab_size = None;
        let mut indent_with_tabs = None;
        let mut bracket_matching = None;
        let mut autocomplete = None;
        let mut linting_action_id = None;
        let mut lane = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => bind_path = Some(decode_from_value(v)?),
                1 => language = Some(decode_from_value(v)?),
                2 => read_only = Some(decode_from_value(v)?),
                3 => line_numbers = Some(decode_from_value(v)?),
                4 => word_wrap = Some(decode_from_value(v)?),
                5 => theme = Some(decode_from_value(v)?),
                6 => min_height_px = Some(decode_from_value(v)?),
                7 => max_height_px = Some(decode_from_value(v)?),
                8 => tab_size = Some(decode_from_value(v)?),
                9 => indent_with_tabs = Some(decode_from_value(v)?),
                10 => bracket_matching = Some(decode_from_value(v)?),
                11 => autocomplete = Some(decode_from_value(v)?),
                12 => linting_action_id = Some(decode_from_value(v)?),
                13 => lane = Some(decode_from_value(v)?),
                other => return Err(unknown_field("CodeEditor", *other)),
            }
        }
        Ok(CodeEditor {
            bind_path: bind_path.ok_or_else(|| missing_field("CodeEditor", "bind_path"))?,
            language: language.ok_or_else(|| missing_field("CodeEditor", "language"))?,
            read_only: read_only.ok_or_else(|| missing_field("CodeEditor", "read_only"))?,
            line_numbers: line_numbers
                .ok_or_else(|| missing_field("CodeEditor", "line_numbers"))?,
            word_wrap: word_wrap.ok_or_else(|| missing_field("CodeEditor", "word_wrap"))?,
            theme: theme.ok_or_else(|| missing_field("CodeEditor", "theme"))?,
            min_height_px: min_height_px
                .ok_or_else(|| missing_field("CodeEditor", "min_height_px"))?,
            max_height_px,
            // §8 0x0607 default: tab_size = 2.
            tab_size: tab_size.unwrap_or(2),
            indent_with_tabs: indent_with_tabs
                .ok_or_else(|| missing_field("CodeEditor", "indent_with_tabs"))?,
            bracket_matching: bracket_matching
                .ok_or_else(|| missing_field("CodeEditor", "bracket_matching"))?,
            autocomplete: autocomplete
                .ok_or_else(|| missing_field("CodeEditor", "autocomplete"))?,
            linting_action_id,
            lane,
        })
    }
}

// -----------------------------------------------------------------------------
// 0x0608 - Terminal
// -----------------------------------------------------------------------------

/// Read-only terminal (catalog §8 0x0608).
#[derive(Debug, Clone, PartialEq)]
pub struct Terminal {
    pub stream_id: BindRef,
    pub rows: u16,
    pub cols: u16,
    pub theme: TerminalTheme,
    pub searchable: bool,
    pub copyable: bool,
    pub max_buffer_lines: u32,
}

impl Terminal {
    pub const TAG: u16 = 0x0608;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(7);
        e.push((0, encode_to_value(&self.stream_id)?));
        e.push((1, encode_to_value(&self.rows)?));
        e.push((2, encode_to_value(&self.cols)?));
        e.push((3, encode_to_value(&self.theme)?));
        e.push((4, encode_to_value(&self.searchable)?));
        e.push((5, encode_to_value(&self.copyable)?));
        e.push((6, encode_to_value(&self.max_buffer_lines)?));
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "Terminal")?;
        ensure_no_duplicate_keys("Terminal", &c.fields.0)?;
        let mut stream_id = None;
        let mut rows = None;
        let mut cols = None;
        let mut theme = None;
        let mut searchable = None;
        let mut copyable = None;
        let mut max_buffer_lines = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => stream_id = Some(decode_from_value(v)?),
                1 => rows = Some(decode_from_value(v)?),
                2 => cols = Some(decode_from_value(v)?),
                3 => theme = Some(decode_from_value(v)?),
                4 => searchable = Some(decode_from_value(v)?),
                5 => copyable = Some(decode_from_value(v)?),
                6 => max_buffer_lines = Some(decode_from_value(v)?),
                other => return Err(unknown_field("Terminal", *other)),
            }
        }
        Ok(Terminal {
            stream_id: stream_id.ok_or_else(|| missing_field("Terminal", "stream_id"))?,
            rows: rows.ok_or_else(|| missing_field("Terminal", "rows"))?,
            cols: cols.ok_or_else(|| missing_field("Terminal", "cols"))?,
            theme: theme.ok_or_else(|| missing_field("Terminal", "theme"))?,
            searchable: searchable.ok_or_else(|| missing_field("Terminal", "searchable"))?,
            copyable: copyable.ok_or_else(|| missing_field("Terminal", "copyable"))?,
            // §8 0x0608 default: max_buffer_lines = 10_000.
            max_buffer_lines: max_buffer_lines.unwrap_or(10_000),
        })
    }
}

// -----------------------------------------------------------------------------
// 0x0613 - RichEditor
// -----------------------------------------------------------------------------

/// Collaborative rich-text editor (catalog §8 0x0613). The document travels
/// on the collab room channel (`CollabFrame`), never in panel state: the
/// addon opens a handle with `collab_open_v1` and puts `{note_id, handle}` at
/// `doc_path`. The renderer writes only `__ui` paths (`mode_path`,
/// `status_path`).
#[derive(Debug, Clone, PartialEq)]
pub struct RichEditor {
    /// State path of `{note_id, handle}`; a new handle reopens the editor.
    pub doc_path: StatePath,
    /// Reactive read-only flag; a `Read` handle is read-only regardless.
    pub read_only: Option<BindRef>,
    pub placeholder: Option<BindRef>,
    /// Formatting toolbar. Default true.
    pub toolbar: bool,
    /// `__ui` path of the view mode: `visual`, `source` or `reading`.
    pub mode_path: Option<StatePath>,
    /// `__ui` path of the save state shown by the status bar.
    pub status_path: Option<StatePath>,
    /// Dictation dock; the addon enables it when its STT alias is bound.
    /// Default false.
    pub dictation: bool,
    /// Backend action for a wiki-link whose title no record of
    /// `link_collection_id` carries (or without `link_target_path`), with
    /// `{title}` params.
    pub link_action_id: Option<String>,
    /// Panel collection the `[[` suggestions are computed from locally.
    pub link_collection_id: Option<String>,
    /// Record field of `link_collection_id` holding the title.
    pub link_title_field: Option<String>,
    /// `__ui` path the renderer writes the id of the record a clicked
    /// wiki-link names (resolved in the tab against `link_collection_id`)
    /// before it emits `item_click`: the addon's local handler opens the
    /// target with no round trip.
    pub link_target_path: Option<StatePath>,
    /// Slot shown at the right of the title (a pin toggle).
    pub aside_slot: Option<String>,
    /// Slot shown as the meta row under the title.
    pub meta_slot: Option<String>,
    /// `__ui` path of the version id the editor compares the document with;
    /// absent or null = no comparison.
    pub version_path: Option<StatePath>,
    /// Why dictation cannot start now (no STT alias bound, no permission):
    /// the dock's mic button renders disabled with this text as its
    /// tooltip. Absent = the button works.
    pub dictation_disabled_reason: Option<BindRef>,
    /// `__ui` path the browser writes `true` to while the editor body has
    /// focus and `false` once it loses it.
    pub focus_path: Option<StatePath>,
    /// Id of the document to show (text or null). With it the browser opens
    /// the document itself and `doc_path` is not read.
    pub doc_id: Option<BindRef>,
    /// Whether the user may write the document, from the collection; null =
    /// the item is not (yet) in the collection.
    pub writable: Option<BindRef>,
    /// Addon state map `doc_id -> HandleEntry` of handles the server issued.
    pub handles_path: Option<StatePath>,
    /// Root of a `__ui` map keyed by `doc_id`; the version compared with is
    /// `<root>.<doc_id>`. Excludes `version_path`.
    pub version_map_path: Option<StatePath>,
    /// Text shown in place of the title until the entry is ready.
    pub pending_title: Option<BindRef>,
    /// `__ui` path the renderer writes `"write"`, `"read"` or null to: the
    /// granted access of the live handle of the current document.
    pub access_path: Option<StatePath>,
    /// Server action the renderer calls with `{doc_ids, nonce}` for handles
    /// of documents the browser cannot open itself.
    pub reissue_action_id: Option<String>,
    /// `__ui` path of the id of the document an addon action is creating;
    /// the renderer sends no reissue for it.
    pub creating_path: Option<StatePath>,
    /// Addon action that creates a document; its result ends `creating`.
    pub create_action_id: Option<String>,
    /// Document id under `__ui` for which to offer the microphone. Only an
    /// explicit user click on the editor's prompt can start recording.
    pub dictation_prompt_path: Option<StatePath>,
}

fn under_ui(p: &StatePath) -> bool {
    p.root_key() == Some(crate::protocol::ui::bind::roots::UI)
}

impl RichEditor {
    pub const TAG: u16 = 0x0613;

    /// Paths the browser writes lie under `__ui`, and the fields of the
    /// `doc_id` mode require each other.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.focus_path.as_ref().is_some_and(|p| !under_ui(p)) {
            return Err("RichEditor: focus_path must start with __ui");
        }
        // An empty id would satisfy the pairing below while declaring no
        // action the panel could accept.
        if [&self.reissue_action_id, &self.create_action_id]
            .into_iter()
            .any(|id| id.as_deref() == Some(""))
        {
            return Err("RichEditor: reissue_action_id and create_action_id must not be empty");
        }
        if self.doc_id.is_some() {
            if self.writable.is_none()
                || self.handles_path.is_none()
                || self.reissue_action_id.is_none()
            {
                return Err(
                    "RichEditor: doc_id requires writable, handles_path and reissue_action_id",
                );
            }
        } else if self.pending_title.is_some() || self.access_path.is_some() {
            return Err("RichEditor: pending_title and access_path require doc_id");
        }
        if let Some(p) = &self.version_map_path {
            if !under_ui(p) {
                return Err("RichEditor: version_map_path must start with __ui");
            }
            if self.version_path.is_some() {
                return Err("RichEditor: version_map_path excludes version_path");
            }
        }
        if self.access_path.as_ref().is_some_and(|p| !under_ui(p)) {
            return Err("RichEditor: access_path must start with __ui");
        }
        if self.dictation_prompt_path.as_ref().is_some_and(|p| {
            !under_ui(p) || p.segments.len() < 2 || !self.dictation || self.doc_id.is_none()
        }) {
            return Err("RichEditor: dictation_prompt_path requires __ui, dictation and doc_id");
        }
        if self.creating_path.as_ref().is_some_and(|p| !under_ui(p)) {
            return Err("RichEditor: creating_path must start with __ui");
        }
        if self.creating_path.is_some() != self.create_action_id.is_some() {
            return Err("RichEditor: creating_path and create_action_id require each other");
        }
        Ok(())
    }

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        self.validate().map_err(minicbor::encode::Error::message)?;
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(26);
        e.push((0, encode_to_value(&self.doc_path)?));
        if let Some(v) = &self.read_only {
            e.push((1, encode_to_value(v)?));
        }
        if let Some(v) = &self.placeholder {
            e.push((2, encode_to_value(v)?));
        }
        e.push((3, encode_to_value(&self.toolbar)?));
        if let Some(v) = &self.mode_path {
            e.push((4, encode_to_value(v)?));
        }
        if let Some(v) = &self.status_path {
            e.push((5, encode_to_value(v)?));
        }
        e.push((6, encode_to_value(&self.dictation)?));
        if let Some(v) = &self.link_action_id {
            e.push((7, encode_to_value(v)?));
        }
        if let Some(v) = &self.link_collection_id {
            e.push((8, encode_to_value(v)?));
        }
        if let Some(v) = &self.link_title_field {
            e.push((9, encode_to_value(v)?));
        }
        if let Some(v) = &self.link_target_path {
            e.push((10, encode_to_value(v)?));
        }
        if let Some(v) = &self.aside_slot {
            e.push((11, encode_to_value(v)?));
        }
        if let Some(v) = &self.meta_slot {
            e.push((12, encode_to_value(v)?));
        }
        if let Some(v) = &self.version_path {
            e.push((13, encode_to_value(v)?));
        }
        if let Some(v) = &self.dictation_disabled_reason {
            e.push((14, encode_to_value(v)?));
        }
        if let Some(v) = &self.focus_path {
            e.push((15, encode_to_value(v)?));
        }
        if let Some(v) = &self.doc_id {
            e.push((16, encode_to_value(v)?));
        }
        if let Some(v) = &self.writable {
            e.push((17, encode_to_value(v)?));
        }
        if let Some(v) = &self.handles_path {
            e.push((18, encode_to_value(v)?));
        }
        if let Some(v) = &self.version_map_path {
            e.push((19, encode_to_value(v)?));
        }
        if let Some(v) = &self.pending_title {
            e.push((20, encode_to_value(v)?));
        }
        if let Some(v) = &self.access_path {
            e.push((21, encode_to_value(v)?));
        }
        if let Some(v) = &self.reissue_action_id {
            e.push((22, encode_to_value(v)?));
        }
        if let Some(v) = &self.creating_path {
            e.push((23, encode_to_value(v)?));
        }
        if let Some(v) = &self.create_action_id {
            e.push((24, encode_to_value(v)?));
        }
        if let Some(v) = &self.dictation_prompt_path {
            e.push((25, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "RichEditor")?;
        ensure_no_duplicate_keys("RichEditor", &c.fields.0)?;
        let mut doc_path = None;
        let mut read_only = None;
        let mut placeholder = None;
        let mut toolbar = None;
        let mut mode_path = None;
        let mut status_path = None;
        let mut dictation = None;
        let mut link_action_id = None;
        let mut link_collection_id = None;
        let mut link_title_field = None;
        let mut link_target_path = None;
        let mut aside_slot = None;
        let mut meta_slot = None;
        let mut version_path = None;
        let mut dictation_disabled_reason = None;
        let mut focus_path = None;
        let mut doc_id = None;
        let mut writable = None;
        let mut handles_path = None;
        let mut version_map_path = None;
        let mut pending_title = None;
        let mut access_path = None;
        let mut reissue_action_id = None;
        let mut creating_path = None;
        let mut create_action_id = None;
        let mut dictation_prompt_path = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => doc_path = Some(decode_from_value(v)?),
                1 => read_only = Some(decode_from_value(v)?),
                2 => placeholder = Some(decode_from_value(v)?),
                3 => toolbar = Some(decode_from_value(v)?),
                4 => mode_path = Some(decode_from_value(v)?),
                5 => status_path = Some(decode_from_value(v)?),
                6 => dictation = Some(decode_from_value(v)?),
                7 => link_action_id = Some(decode_from_value(v)?),
                8 => link_collection_id = Some(decode_from_value(v)?),
                9 => link_title_field = Some(decode_from_value(v)?),
                10 => link_target_path = Some(decode_from_value(v)?),
                11 => aside_slot = Some(decode_from_value(v)?),
                12 => meta_slot = Some(decode_from_value(v)?),
                13 => version_path = Some(decode_from_value(v)?),
                14 => dictation_disabled_reason = Some(decode_from_value(v)?),
                15 => focus_path = Some(decode_from_value(v)?),
                16 => doc_id = Some(decode_from_value(v)?),
                17 => writable = Some(decode_from_value(v)?),
                18 => handles_path = Some(decode_from_value(v)?),
                19 => version_map_path = Some(decode_from_value(v)?),
                20 => pending_title = Some(decode_from_value(v)?),
                21 => access_path = Some(decode_from_value(v)?),
                22 => reissue_action_id = Some(decode_from_value(v)?),
                23 => creating_path = Some(decode_from_value(v)?),
                24 => create_action_id = Some(decode_from_value(v)?),
                25 => dictation_prompt_path = Some(decode_from_value(v)?),
                other => return Err(unknown_field("RichEditor", *other)),
            }
        }
        let editor = RichEditor {
            doc_path: doc_path.ok_or_else(|| missing_field("RichEditor", "doc_path"))?,
            read_only,
            placeholder,
            // §8 0x0613 default: toolbar = true.
            toolbar: toolbar.unwrap_or(true),
            mode_path,
            status_path,
            // §8 0x0613 default: dictation = false.
            dictation: dictation.unwrap_or(false),
            link_action_id,
            link_collection_id,
            link_title_field,
            link_target_path,
            aside_slot,
            meta_slot,
            version_path,
            dictation_disabled_reason,
            focus_path,
            doc_id,
            writable,
            handles_path,
            version_map_path,
            pending_title,
            access_path,
            reissue_action_id,
            creating_path,
            create_action_id,
            dictation_prompt_path,
        };
        editor
            .validate()
            .map_err(minicbor::decode::Error::message)?;
        Ok(editor)
    }
}

// -----------------------------------------------------------------------------
// 0x0614 - DocHistory
// -----------------------------------------------------------------------------

/// Version history of a collaborative document (catalog §8 0x0614). Lists
/// the versions of the document at `doc_path` over the collab room channel
/// (`ListVersions`, `Versions`), never through panel state, and writes the
/// id of the version the user picks to the `__ui` path `version_path`, which
/// the document's `RichEditor` reads as its own `version_path`.
#[derive(Debug, Clone, PartialEq)]
pub struct DocHistory {
    /// State path of `{note_id, handle}`, the same as the editor's.
    pub doc_path: StatePath,
    /// `__ui` path of the picked version id. Ignored with
    /// `version_map_path`.
    pub version_path: StatePath,
    /// Id of the document whose versions to list, as the editor's `doc_id`.
    pub doc_id: Option<BindRef>,
    /// Addon state map `doc_id -> HandleEntry`, as the editor's.
    pub handles_path: Option<StatePath>,
    /// Root of the `__ui` map keyed by `doc_id` the picked version id is
    /// written under, as the editor's.
    pub version_map_path: Option<StatePath>,
}

impl DocHistory {
    pub const TAG: u16 = 0x0614;

    /// `doc_id` needs `handles_path`; the version map lies under `__ui`.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.doc_id.is_some() && self.handles_path.is_none() {
            return Err("DocHistory: doc_id requires handles_path");
        }
        if self.version_map_path.as_ref().is_some_and(|p| !under_ui(p)) {
            return Err("DocHistory: version_map_path must start with __ui");
        }
        Ok(())
    }

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        self.validate().map_err(minicbor::encode::Error::message)?;
        let mut e = vec![
            (0, encode_to_value(&self.doc_path)?),
            (1, encode_to_value(&self.version_path)?),
        ];
        if let Some(v) = &self.doc_id {
            e.push((2, encode_to_value(v)?));
        }
        if let Some(v) = &self.handles_path {
            e.push((3, encode_to_value(v)?));
        }
        if let Some(v) = &self.version_map_path {
            e.push((4, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "DocHistory")?;
        ensure_no_duplicate_keys("DocHistory", &c.fields.0)?;
        let mut doc_path = None;
        let mut version_path = None;
        let mut doc_id = None;
        let mut handles_path = None;
        let mut version_map_path = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => doc_path = Some(decode_from_value(v)?),
                1 => version_path = Some(decode_from_value(v)?),
                2 => doc_id = Some(decode_from_value(v)?),
                3 => handles_path = Some(decode_from_value(v)?),
                4 => version_map_path = Some(decode_from_value(v)?),
                other => return Err(unknown_field("DocHistory", *other)),
            }
        }
        let history = DocHistory {
            doc_path: doc_path.ok_or_else(|| missing_field("DocHistory", "doc_path"))?,
            version_path: version_path
                .ok_or_else(|| missing_field("DocHistory", "version_path"))?,
            doc_id,
            handles_path,
            version_map_path,
        };
        history
            .validate()
            .map_err(minicbor::decode::Error::message)?;
        Ok(history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::PathSegment;

    fn ui(key: &str) -> StatePath {
        StatePath::new(vec![
            PathSegment::Key("__ui".into()),
            PathSegment::Key(key.into()),
        ])
    }

    /// An empty action id satisfied the `doc_id` and `creating_path`
    /// pairings while naming no action the panel declares.
    #[test]
    fn empty_document_action_ids_are_refused() {
        let editor = |reissue: &str, create: &str| RichEditor {
            doc_path: ui("doc"),
            read_only: None,
            placeholder: None,
            toolbar: true,
            mode_path: None,
            status_path: None,
            dictation: false,
            link_action_id: None,
            link_collection_id: None,
            link_title_field: None,
            link_target_path: None,
            aside_slot: None,
            meta_slot: None,
            version_path: None,
            dictation_disabled_reason: None,
            focus_path: None,
            doc_id: Some(BindRef::Bound(ui("active_tab"))),
            writable: Some(BindRef::Literal(Value::Bool(true))),
            handles_path: Some(ui("handles")),
            version_map_path: None,
            pending_title: None,
            access_path: None,
            reissue_action_id: Some(reissue.into()),
            creating_path: Some(ui("creating")),
            create_action_id: Some(create.into()),
            dictation_prompt_path: None,
        };
        assert_eq!(editor("reissue", "create").validate(), Ok(()));
        assert!(editor("", "create").validate().is_err());
        assert!(editor("reissue", "").validate().is_err());
    }
}
