// =============================================================================
// File: protocol/ui/a11y.rs - Accessibility, Visibility, EventKind (catalog §1.6)
// Purpose: ARIA + responsive visibility metadata attached to every Component,
// plus the canonical EventKind enum used in Component.handlers and Event topics.
// =============================================================================

use minicbor::{Decode, Encode};

use super::bind::BindRef;
use super::tokens::{Breakpoint, LiveRegion};

/// ARIA accessibility metadata attached to a Component. All fields optional.
/// Integer-keyed CBOR map per the "all maps integer-keyed" convention.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Default)]
#[cbor(map)]
pub struct Accessibility {
    /// ARIA role override (e.g. "button", "dialog"). When None, renderer picks
    /// a default role per component tag.
    #[n(0)]
    pub role: Option<String>,
    /// Accessible label (string or bind path).
    #[n(1)]
    pub label: Option<BindRef>,
    /// `aria-labelledby` reference - id of another component whose text labels this one.
    #[n(2)]
    pub label_for: Option<String>,
    /// `aria-describedby` reference.
    #[n(3)]
    pub described_by: Option<String>,
    /// `aria-live` politeness.
    #[n(4)]
    pub live: Option<LiveRegion>,
    /// `aria-expanded` (bool BindRef).
    #[n(5)]
    pub expanded: Option<BindRef>,
    /// `aria-disabled` (bool BindRef).
    #[n(6)]
    pub disabled: Option<BindRef>,
    /// `aria-required` (bool BindRef).
    #[n(7)]
    pub required: Option<BindRef>,
    /// `aria-invalid` (bool BindRef).
    #[n(8)]
    pub invalid: Option<BindRef>,
    /// `aria-pressed` (bool BindRef) - for toggle buttons.
    #[n(9)]
    pub pressed: Option<BindRef>,
    /// `aria-selected` (bool BindRef).
    #[n(10)]
    pub selected: Option<BindRef>,
}

/// Visibility metadata attached to a Component.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Default)]
#[cbor(map)]
pub struct Visibility {
    /// Bound boolean; renderer hides the element when false. Default true.
    #[n(0)]
    pub visible: Option<BindRef>,
    /// Display only when viewport ≥ this breakpoint.
    #[n(1)]
    pub display_above_breakpoint: Option<Breakpoint>,
    /// Display only when viewport ≤ this breakpoint.
    #[n(2)]
    pub display_below_breakpoint: Option<Breakpoint>,
    /// `aria-hidden=true` regardless of visual display.
    #[n(3)]
    pub hidden_for_assistive: bool,
}

wire_enum! {
    /// Canonical event identifiers used in Component.handlers keys and Event topics.
    /// Wire form: uint; renderer pipes browser events through this whitelist.
    pub enum EventKind {
        Click = 0 => "click",
        DoubleClick = 1 => "double_click",
        LongPress = 2 => "long_press",
        ContextMenu = 3 => "context_menu",

        Change = 4 => "change",
        Input = 5 => "input",
        Submit = 6 => "submit",
        Reset = 7 => "reset",
        Commit = 8 => "commit",

        Focus = 9 => "focus",
        Blur = 10 => "blur",
        KeyDown = 11 => "key_down",
        KeyUp = 12 => "key_up",
        KeyPress = 13 => "key_press",
        SaveShortcut = 14 => "save_shortcut",

        Open = 15 => "open",
        Close = 16 => "close",
        Select = 17 => "select",
        Deselect = 18 => "deselect",
        Dismiss = 19 => "dismiss",
        Confirm = 20 => "confirm",
        Cancel = 21 => "cancel",

        DragStart = 22 => "drag_start",
        DragEnd = 23 => "drag_end",
        Drop = 24 => "drop",

        Scroll = 25 => "scroll",
        ScrollEnd = 26 => "scroll_end",
        Resize = 27 => "resize",
        Intersect = 28 => "intersect",

        PointerDown = 29 => "pointer_down",
        PointerUp = 30 => "pointer_up",
        PointerMove = 31 => "pointer_move",
        PointerCancel = 32 => "pointer_cancel",
        Wheel = 33 => "wheel",

        Play = 34 => "play",
        Pause = 35 => "pause",
        Ended = 36 => "ended",
        Loaded = 37 => "loaded",
        StreamError = 38 => "stream_error",
        Fullscreen = 39 => "fullscreen",

        StreamChunk = 40 => "stream_chunk",

        RowClick = 41 => "row_click",
        RowDoubleClick = 42 => "row_double_click",
        SelectionChange = 43 => "selection_change",
        CellClick = 44 => "cell_click",
        CellHover = 45 => "cell_hover",
        ItemClick = 46 => "item_click",
        MarkerClick = 47 => "marker_click",
        NodeClick = 48 => "node_click",
        EdgeClick = 49 => "edge_click",
        ZoomEnd = 50 => "zoom_end",
        PanEnd = 51 => "pan_end",
        PointHover = 52 => "point_hover",
        RangeSelect = 53 => "range_select",

        FilesSelected = 54 => "files_selected",
        UploadProgress = 55 => "upload_progress",
        UploadComplete = 56 => "upload_complete",
        UploadError = 57 => "upload_error",

        StepChange = 58 => "step_change",
        StepClick = 59 => "step_click",
        Expand = 60 => "expand",
        Collapse = 61 => "collapse",

        Frame = 62 => "frame",

        Remove = 63 => "remove",
        ImageClick = 64 => "image_click",
        DayClick = 65 => "day_click",
        SlotClick = 66 => "slot_click",
        EventClick = 67 => "event_click",
        EventDrop = 68 => "event_drop",
        CellToggle = 69 => "cell_toggle",
        CellChange = 70 => "cell_change",
        BulkApply = 71 => "bulk_apply",
        AddRule = 72 => "add_rule",
        RemoveRule = 73 => "remove_rule",
        ApproveRule = 74 => "approve_rule",
        MarkRead = 75 => "mark_read",

        FieldChange = 76 => "field_change",
        ScrollTop = 77 => "scroll_top",
        FilterChange = 78 => "filter_change",
        Retry = 79 => "retry",
        ItemAuxClick = 80 => "item_aux_click",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::{PathSegment, StatePath};

    fn rt<T>(v: T)
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + core::fmt::Debug,
    {
        let mut buf = Vec::new();
        minicbor::encode(&v, &mut buf).unwrap();
        let d: T = minicbor::decode(&buf).unwrap();
        assert_eq!(d, v);
    }

    #[test]
    fn accessibility_default_roundtrip() {
        rt(Accessibility::default());
    }

    #[test]
    fn accessibility_populated_roundtrip() {
        rt(Accessibility {
            role: Some("button".into()),
            label: Some(BindRef::Literal(crate::protocol::value::Value::Text(
                "Save".into(),
            ))),
            label_for: None,
            described_by: Some("desc-1".into()),
            live: Some(LiveRegion::Polite),
            expanded: None,
            disabled: Some(BindRef::Bound(StatePath::new(vec![PathSegment::Key(
                "saving".into(),
            )]))),
            required: None,
            invalid: None,
            pressed: None,
            selected: None,
        });
    }

    #[test]
    fn visibility_roundtrip() {
        rt(Visibility {
            visible: Some(BindRef::Literal(crate::protocol::value::Value::Bool(true))),
            display_above_breakpoint: Some(Breakpoint::Md),
            display_below_breakpoint: None,
            hidden_for_assistive: false,
        });
    }

    #[test]
    fn event_kind_unknown_rejected() {
        let mut buf = Vec::new();
        let mut enc = minicbor::Encoder::new(&mut buf);
        enc.str("future_event").unwrap();
        let res: Result<EventKind, _> = minicbor::decode(&buf);
        assert!(res.is_err());
    }

    #[test]
    fn event_kind_wire_strings_spot_check() {
        assert_eq!(EventKind::Click.as_str(), "click");
        assert_eq!(EventKind::FilesSelected.as_str(), "files_selected");
        assert_eq!(EventKind::SaveShortcut.as_str(), "save_shortcut");
        assert_eq!(EventKind::CellToggle.as_str(), "cell_toggle");
    }
}
