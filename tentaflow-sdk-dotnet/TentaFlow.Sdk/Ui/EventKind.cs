// ===== File: Ui/EventKind.cs - canonical event identifiers (spec protocol/ui/a11y.rs) =====
// Wire form: the uint of `wire-numbers.lock` (append-only, never renumbered).
// Used as HandlerMap keys; the renderer whitelists browser events through
// this enum.

#nullable enable

namespace TentaFlow.Sdk.Components;

public enum EventKind : ushort
{
    Click = 0,
    DoubleClick = 1,
    LongPress = 2,
    ContextMenu = 3,

    Change = 4,
    Input = 5,
    Submit = 6,
    Reset = 7,
    Commit = 8,

    Focus = 9,
    Blur = 10,
    KeyDown = 11,
    KeyUp = 12,
    KeyPress = 13,
    SaveShortcut = 14,

    Open = 15,
    Close = 16,
    Select = 17,
    Deselect = 18,
    Dismiss = 19,
    Confirm = 20,
    Cancel = 21,

    DragStart = 22,
    DragEnd = 23,
    Drop = 24,

    Scroll = 25,
    ScrollEnd = 26,
    Resize = 27,
    Intersect = 28,

    PointerDown = 29,
    PointerUp = 30,
    PointerMove = 31,
    PointerCancel = 32,
    Wheel = 33,

    Play = 34,
    Pause = 35,
    Ended = 36,
    Loaded = 37,
    StreamError = 38,
    Fullscreen = 39,

    StreamChunk = 40,

    RowClick = 41,
    RowDoubleClick = 42,
    SelectionChange = 43,
    CellClick = 44,
    CellHover = 45,
    ItemClick = 46,
    MarkerClick = 47,
    NodeClick = 48,
    EdgeClick = 49,
    ZoomEnd = 50,
    PanEnd = 51,
    PointHover = 52,
    RangeSelect = 53,

    FilesSelected = 54,
    UploadProgress = 55,
    UploadComplete = 56,
    UploadError = 57,

    StepChange = 58,
    StepClick = 59,
    Expand = 60,
    Collapse = 61,

    Frame = 62,

    Remove = 63,
    ImageClick = 64,
    DayClick = 65,
    SlotClick = 66,
    EventClick = 67,
    EventDrop = 68,
    CellToggle = 69,
    CellChange = 70,
    BulkApply = 71,
    AddRule = 72,
    RemoveRule = 73,
    ApproveRule = 74,
    MarkRead = 75,

    FieldChange = 76,
    ScrollTop = 77,
    FilterChange = 78,
    Retry = 79,
}

public static class EventKindWireExtensions
{
    public static Value ToWire(this EventKind kind) => Value.UInt((ushort)kind);
}
