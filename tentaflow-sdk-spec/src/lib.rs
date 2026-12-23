// =============================================================================
// File: lib.rs - tentaflow-sdk-spec crate root
// Purpose: single source of truth for TentaFlow addon protocol types, UI catalog
// and codegen annotations. Wire format: CBOR Core Deterministic Encoding
// (RFC 8949 §4.2.1+§4.2.2). See docs/ADDON_BINARY_PROTOCOL_v1.md.
//
// Strict canonical-decode policy (§2.2): typed decoders here enforce a defensive
// subset - bstr fixed lengths, protocol_version == 1, ControlTag whitelist,
// per-variant field whitelisting for ResumeStatus / RejectReason / RateLimitScope,
// indefinite-length reject in Value. The full §2.2 wire validator (reject
// NonCanonicalIntegerWidth / NonCanonicalFloatWidth / NonCanonicalKeyOrder /
// DuplicateMapKey / unknown-keys on every derived map) lives in the host
// dispatch path landing in Krok 4 of Faza 6 (see SYNC_LEDGER_PLAN / addon
// rewrite roadmap). Encoders here already produce canonical output.
// =============================================================================

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

pub mod fold;
pub mod protocol;

/// Revision of the wire an addon and Core exchange: UI catalog field keys,
/// enum numbers and union discriminants (`wire-numbers.lock`), UI message
/// shapes and the CBOR forms of host functions. Core refuses to start an addon
/// without exactly one matching four-byte little-endian tentaflow.wire_rev section.
///
/// Bump rule: raise by one, and rebuild every SDK and bundled addon with it,
/// in the same change that
/// - alters how an EXISTING item is encoded in either direction (a renumbered
///   key, enum value or discriminant, a changed field type, a removed field or
///   variant, a different host-function CBOR form), or
/// - adds a key, variant or discriminant to anything Core SENDS and an addon
///   decodes (`ActionStatus`, `ResumeStatus`, host-function replies, ...): an
///   old addon refuses a value it does not know.
///
/// Only an addition in the addon-to-Core direction, which old addons never
/// send, and a new host function do not bump it.
/// Revision 1 is the integer-key wire (numeric enums and union discriminants);
/// revision 2 types the host-function payloads (LLM, HTTP, web research, ...);
/// revision 3 adds client-module items Core sends (`Handler::Client`,
/// `StateCondition::EqualsPath`/`NotEqualsPath`, `PanelShell.client`,
/// `SlotDecl.owner`, `UiDecl.persist_shapes`, `RichEditor`/`DocHistory`
/// document keys, collab open frames, `ServerReply`).
pub const ADDON_WIRE_REV: i32 = 3;

pub use protocol::{
    alias::{
        AliasGrantStatus, AliasInfo, AliasListOutput, AliasOwnerKind, AliasStrategy,
        AliasVisibility, AvailableAlias, AvailableAliasListOutput,
    },
    bus::{
        BusConsumeCloseInput, BusConsumeCloseOutput, BusConsumeCommitInput, BusConsumeCommitOutput,
        BusConsumeNextInput, BusConsumeNextKind, BusConsumeNextOutput, BusConsumeOpenInput, BusConsumeOpenOutput,
        BusHeader, BusOffsetEntry, BusPublishInput, BusPublishOutput, BusRecordIn, BusRecordOut,
    },
    camera::{
        CameraAccessLevel, CameraAddInput, CameraAddOutput, CameraAnalysisFlowOut,
        CameraAnalysisFlowsOut, CameraGrantLevel, CameraVendor, PixelFormat, RetentionClass,
        CameraCredentialsRotateInput, CameraCredentialsRotateOut, CameraCvPipelineDeleteOut,
        CameraCvPipelineIdInput, CameraCvPipelineOut, CameraCvPipelineSaveInput,
        CameraCvPipelineSaveOut, CameraCvPipelineSummary, CameraCvPipelinesOut, CameraDiscoverOut,
        CameraGrantInfo, CameraGrantInput, CameraGrantListInput, CameraGrantListOut,
        CameraGrantOut, CameraHealthOut, CameraIdInput, CameraInfoOut, CameraListOut,
        CameraRemoveOut, CameraRevokeInput, CameraSnapshotOut, CameraTestConnectionInput,
        CameraRunStatus, CameraTestConnectionOut, CameraUpdateInput, CameraZonesOut, CameraZonesSetInput,
        DiscoveredCameraOut, LocalCameraDeviceOut, LocalCameraDevicesOut,
    },
    camera_metadata::{
        MetadataFrameOut, MetadataItemOut, MetadataPollInput, MetadataPollOutput,
        MetadataSubscribeInput, MetadataSubscribeOutput, MetadataUnsubscribeInput,
        MetadataUnsubscribeOutput,
    },
    canonical::{validate_canonical, CanonicalError, CanonicalErrorKind},
    collab::{
        CollabAccess, CollabAccessAnswer, CollabAccessInput, CollabAccessOutput, CollabAccessQuery,
        CollabApplyInput, CollabApplyMode, CollabApplyOutput, CollabApplyStatus, CollabCloseReason,
        CollabContent, CollabCreatedEvent, CollabDictatedEvent, CollabFrame,
        CollabMaterializeInput, CollabMaterialized, CollabOpenInput, CollabOpenOutput,
        CollabOpenRefusal, CollabRevokeInput, CollabRevokeOutput, CollabTaskError, VersionAuthor,
        VersionEntry, VersionKind, COLLAB_ACCESS_EXPORT, COLLAB_CREATED_EVENT,
        COLLAB_DICTATED_EVENT, COLLAB_EXTERNAL_IMAGE_MAX_BYTES, COLLAB_MATERIALIZE_EXPORT,
        COLLAB_NOTICE_REVISION, COLLAB_STORE_REVISION,
    },
    control::{
        AuthContext, Backpressure, BackpressureSeverity, Capability, CapabilityRejection,
        CapabilityRevoked, CborMap, ControlPayload, ControlTag, CreditBudget, CreditGrant,
        GrantRationale, Heartbeat, ProtocolHello, ProtocolReject, ProtocolWelcome, QueueDepth,
        RateLimitScope, RateLimitUpdate, RejectReason, Resume, ResumeMode, ResumeStatus,
        ServerLimits, SessionEnd, SessionEndCode,
    },
    directory::{
        DirectoryGroupOut, DirectoryGroupsOutput, DirectoryOrgOutput, DirectoryRoleOut,
        DirectoryRolesOutput, DirectoryUserOut, DirectoryUsersOutput,
    },
    doc_parse::{DocBlock, DocParseInput, DocParseOutput},
    document::{
        DocumentDeleteInput, DocumentDeleteOutput, DocumentGetInput, DocumentGetMeta,
        DocumentListInput, DocumentListOutput, DocumentMeta, DocumentPutInput, DocumentPutOutput,
    },
    envelope::{Channel, Envelope, Flags, Priority, ProtocolVersion, PROTOCOL_VERSION},
    events::{EventPublishInput, EventSubscribeInput, NotifyLevel},
    export::{EventDelivery, ToolRequest},
    file_store::{
        FileAccess, FileAccessAnswer, FileAccessInput, FileAccessOutput, FileAccessQuery,
        FileArchiveAction, FileArchiveArgs, FileArchiveAsset, FileArchiveInput, FileArchiveOutput,
        FileAvailability, FileCommitInput, FileCommitOutput, FileDeleteInput, FileDeleteOutput,
        FileDeleteTarget, FileFetchOpen, FileGrantInput, FileGrantOutput, FileMode, FilePutInput,
        FilePutOutput, FileReadInput, FileReadOutput, FileStatEntry, FileStatInput, FileStatOutput,
        FILE_ACCESS_EXPORT, FILE_STAT_MAX_IDS,
    },
    flow::{
        FlowCancelOutput, FlowInvocationIdInput, FlowInvocationOutput, FlowInvocationStatus,
        FlowInvokeInput,
    },
    gate::{GateCheckInput, GateCheckOutput, GateSignerOut},
    global_pose::{
        GlobalPoseFrame, GLOBAL_POSE_LEN, GLOBAL_POSE_VERSION, POSE_SRC_GNSS, POSE_SRC_IMU,
        POSE_SRC_LIDAR, POSE_SRC_MAP, POSE_SRC_ODOM, POSE_SRC_VISION, POSE_SRC_WIFI,
        POSE_STATE_GLOBAL, POSE_STATE_LOST, POSE_STATE_SCENE_LOCAL,
    },
    identity::{OAuthTokenOutput, UserInfoOutput},
    ids::{ClientActionId, DeviceId, Hash32, NodeId, SessionId, TraceId},
    http::{HttpHeader, HttpMethod, HttpRawInput, HttpRequestInput, HttpResponseOutput},
    inference::{
        LlmFinishReason, LlmGenerateInput, LlmGenerateOutput, LlmOptions, LlmStreamNextInput,
        LlmStreamNextOutput, LlmTask, SttTranscribeInput, SttTranscribeOutput,
        UiStreamBindLlmInput, UiStreamCancelInput,
    },
    ingest::{IngestInvokeInput, IngestInvokeOutput},
    job::{JobCancelInput, JobStartInput, JobStartOutput, ToolRunInBackgroundInput},
    lidar::{
        LidarFrameHeader, LIDAR_FLAGS_KNOWN, LIDAR_FLAGS_OFFSET, LIDAR_FLAG_LZ4_BODY,
        LIDAR_FRAME_VERSION, LIDAR_HEADER_LEN, LIDAR_HOST_SEND_US_OFFSET, LIDAR_LAYOUT_XYZ,
        LIDAR_LAYOUT_XYZI, LIDAR_LAYOUT_XYZ_I16_PLANAR,
    },
    process_records::{
        ProcessRecord, ProcessRecordGetInput, ProcessRecordPutInput, ProcessRecordPutOutput,
        ProcessRecordState, PROCESS_RECORD_EXPORT,
    },
    recording::{
        FrameUrlInput, GetStreamOut, PurgeOut, RecordingGetUrlInput, RecordingListInput,
        RecordingListItem, RecordingListOut, RecordingRefInput, RecordingSaveSegmentInput,
        RecordingSaveSnapshotInput, RecordingStatsInput, SaveRecordingOut, StatsOut,
        StatsPerCamera, StatsTotals, UrlOut,
    },
    robot::{
        RobotActionKind, RobotActionWire, RobotControlResponseWire, RobotDispatchInput,
        RobotRejectReason,
    },
    robot_joints::{
        RobotJointsFrame, ROBOT_JOINTS_HEADER_LEN, ROBOT_JOINTS_MAX, ROBOT_JOINTS_VERSION,
    },
    sensors::{
        BaroSample, GnssFix, ImuSample, MagSample, PoseSample, BARO_SAMPLE_LEN,
        BARO_SAMPLE_VERSION, GNSS_FIX_LEN, GNSS_FIX_VERSION, GNSS_FLAG_HAS_VELOCITY,
        IMU_SAMPLE_LEN, IMU_SAMPLE_VERSION, MAG_SAMPLE_LEN, MAG_SAMPLE_VERSION, POSE_SAMPLE_LEN,
        POSE_SAMPLE_VERSION,
    },
    services::{
        GpuOut, NodeResourcesInput, NodeResourcesOut, ServiceInfoOut, ServiceKind,
        ServiceListInput, ServiceListOutput, ServiceRequestInput, ServiceStatus,
    },
    state::{
        StateEntryMeta, StateListOutput, StateSetInput, STATE_TIER_DURABLE, STATE_TIER_EPHEMERAL,
    },
    storage::StorageListOutput,
    stream::{
        StreamAccepted, StreamCancel, StreamChunk, StreamEnd, StreamError, StreamKind, StreamOpen,
        StreamPayload, StreamProgress, StreamRejected, StreamTag,
    },
    streaming::{
        StreamCloseInput, StreamCloseOutput, StreamNextInput, StreamNextKind, StreamNextOutput,
        StreamSubscribeFilter, StreamSubscribeInput, StreamSubscribeOutput,
    },
    sync_acl::{
        SyncAclDeleteInput, SyncAclUpsertInput, SyncShareAction, SyncShareInput, SyncShareSubject,
        SyncVisibilityScope,
    },
    tool::ToolRegisterInput,
    ui::{
        a11y::{Accessibility, EventKind, Visibility},
        action::{
            Action, ActionAck, ActionStatus, FieldError, FormFieldMap, FormFieldValue, ParamEntry,
        },
        actions::{
            ActionBar, Button, ButtonGroup, Fab, FilterChips, IconButton, Link, LinkButton, Menu,
            MenuButton, SegmentedControl, WizardFooter,
        },
        bind::{
            roots as state_roots, BindRef, BindSpec, PathSegment, StatePath, LOCAL_WRITABLE_ROOTS,
            MAX_STATE_PATH_SEGMENTS,
        },
        collection::{
            CollectionCursor, CollectionDecl, CollectionDelta, CollectionDeltaError,
            CollectionDerive, DeltaContinuity, DeltaCursor, COLLECTION_DELTA_MAX_ITEMS, COLLECTION_MAX_ITEMS,
            DERIVED_COUNT_FIELD, PANEL_MAX_COLLECTIONS,
        },
        command::Command,
        component::{Component, FieldMap, HandlerMap, TestId, TestIdError, TEST_ID_MAX_LEN},
        data::{
            AreaChart, Avatar, AvatarGroup, Badge, BarChart, BulletList, CalendarMonth, Chip,
            CodeBlock, DataDefinitionList, Diff, EmptyCell, Gauge, Heading, Heatmap, Icon, Image,
            JsonViewer, KeyValue, LineChart, List, LiveRegionComponent, Markdown, MonoBlock,
            Paragraph, PieChart, ProgressBar, RatingDisplay, RichText, Sparkline, StackedBar, Stat,
            StatCard, Table, Tag, Text, Timeline, Tree, VisuallyHidden,
        },
        domain::{KnowledgeView, ProcessRecords, RelationGraph, ShareDialog},
        error_code::ErrorCode,
        event::{Event, Topic, TopicSegment},
        feedback::{
            Alert, Banner, Callout, ConfirmationDialog, Drawer, GateScreen, Hint, LoadingBar,
            Modal, OfflineBanner, Popover, Sheet, Skeleton, Spinner, Toast,
        },
        form::{
            Autocomplete, Checkbox, ColorPicker, Combobox, CurrencyInput, DatePicker,
            DateRangePicker, DateTimePicker, FileInput, Form, FormField, FormGroup, FormSection,
            FormValidator, Input, MentionInput, MultiSelect, NumericInput, Radio, RadioCardGroup,
            RadioGroup, RangeSlider, SearchBox, Select, Slider, SliderRow, TagInput, Textarea,
            TimePicker, Toggle,
        },
        handler::{
            ActionLane, FailurePolicy, Handler, HandlerPathError, HandlerValidationError,
            LocalAction, DEBOUNCE_MAX_MS, HANDLER_MAX_RECURSION_DEPTH, HANDLER_MAX_TOTAL_STEPS,
            INCLUDE_STATE_MAX_PATHS, LIST_MAX_LEN, SEQUENCE_MAX_ITEMS,
        },
        icon_name::IconName,
        inline::{
            AccordionItem, AlarmItem, AspectRatio, AvatarRef, BorderToken, BreadcrumbItem,
            ChartAxis, ChartLegend, ChartSeries, ChartTooltip, CollectionQuery, DatePreset,
            DatePresetResolve, DecisionOption, DefItem, DimensionToken, FeatureItem, FileMeta,
            FilterChipDef, Footnote, GaugeThreshold, GraphEdge, GraphNode, GridChild, GridCol,
            GridTrack, HeatmapBucket, HeatmapColumn, HeatmapRow, HeatmapScale, I18nArg, IconRef,
            InboxItem, InlineBadge, InlineChip, KvItem, LogEvent, MapMarker, MatchCase, MenuItem,
            NavTab, PermissionDef, QueryCondition, QuerySortKey, QuerySortPreset, RadioCardOption,
            RadioOption, RangePreset, RangePresetRange, RecordField, RoleDef, SegmentOption,
            SelectGroup, SelectOption, SelectValue, SidebarItem, SliderMark, SplitSize,
            StackSegment, StepDef, TabItem, TableColumn, TableColumnWidth, TablePagination,
            TableSort, TimelineItem, Trend, TrendDirection,
        },
        layout::{
            Accordion, Breadcrumb, Card, Cluster, Collapsible, Divider, Flex, Grid, NavTabs,
            Pagination, ScrollContainer, SectionCard, Sidebar, Spacer, Split, Stack, Tabs, Tooltip,
        },
        molecules::{
            AppShell, EmptyState, ErrorBoundary, Header, Inspector, LoginShell, PageHeader,
            SectionHeader, StatGroup, Toolbar, WelcomeHero, WizardShell,
        },
        palette::{
            PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource, PALETTE_MAX_COMMANDS,
            PALETTE_MAX_RESULTS, PALETTE_MAX_SOURCES, PALETTE_QUERY_PARAM,
        },
        panel::{
            CloseReason, I18nTable, PanelClose, PanelError, PanelOpen, PanelOpenContext,
            PanelReady, PanelReset, PanelShell, TemplateDecl, TextTable, UiDecl, Viewport,
        },
        patch::{PatchOp, PatchOpKind},
        schema::{
            section as schema_section, ComponentMeta, EnumMeta, FieldMeta, InlineMeta, UnionMeta,
            VariantMeta, ALL_COMPONENTS, ALL_ENUMS, ALL_INLINE_STRUCTS, ALL_TAGGED_UNIONS,
        },
        shortcut::{validate_chord, ChordError, ShortcutDecl},
        slot::{CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility, StateEntry},
        slot_msg::{SlotClear, SlotContent, SlotHide, SlotShow},
        specialized::{
            Audio, AudioCapture, Carousel, CodeEditor, DocHistory, FpsCounter, IFrame,
            ImageGallery, LiveCameraTile, MapView, PdfViewer, RichEditor, StepProgress, Stopwatch,
            Terminal, VideoStream, VirtualizedLog,
        },
        state::{PatchRejectReason, PatchRejected, StatePatch, StateReset, StateSnapshot},
        tokens::{
            AccordionMode, AlertVariant, AreaStacking, AudioCaptureMode, AudioCaptureVariant,
            AudioControls, AudioVariant, AutocompleteHint, AvatarOverlap, AvatarShape, AvatarSize,
            AvatarStatus, BackgroundToken, BadgeVariant, BannerPosition, BarStacking,
            BreadcrumbSeparator, Breakpoint, BulletListVariant, ButtonGroupOrientation,
            ButtonIconPosition, ButtonSize, ButtonVariant, CameraStatus, CardVariant,
            CarouselGestures, ChartAxisScale, ChartLegendAlign, ChartLegendPosition,
            ChartOrientation, ChartSeriesStyle, ChartZoomMode, CheckboxSize, ChipVariant,
            CodeEditorTheme, ColorPickerVariant, ColorToken, ColumnRender, CursorToken, DayOfWeek,
            Density, DiffVariant, DividerOrientation, DividerVariant, DlLayout, DrawerSide,
            DrawerSize, EmptyCellVariant, EmptyStateVariant, FabPosition, FabSize, FileCapture,
            FileUploadStatus, FilterChipsMode, FlexAlign, FlexDirection, FlexJustify, FlexWrap,
            FormFieldLayout, FormLayout, FpsVariant, GateVariant, GaugeVariant, GraphLayout,
            HeatmapLegendPosition, IFrameReferrerPolicy, IFrameSandbox, IconSize, ImageFit,
            InputMode, InputSize, InputType, KvLayout, LinkTarget, LinkUnderline, ListOrientation,
            LiveRegion, LogLevel, LogVariant, MarkdownBlock, MarkdownFeature, MarkdownMark,
            MenuPlacement, ModalSize, NavTabsVariant, NavigateTarget, PaginationVariant,
            PdfZoomMode, PieVariant, PopoverPlacement, ProgressSize, ProgressVariant, QueryOp,
            RadioCardVariant, RadioGroupOrientation, RadiusToken, RatingPrecision, RatingVariant,
            ScrollBehavior, ScrollOrientation, SearchVariant, SegmentSize, ShadowToken,
            SheetDetent, SkeletonVariant, SliderRowLayout, SortDirection, SpacerAxis, Spacing,
            SparklineVariant, SpinnerSize, SpinnerVariant, SplitOrientation, StatSize,
            StepProgressVariant, StepStatus, StopwatchVariant, TableSelectMode, TableVariant,
            TabsVariant, TagSize, TerminalTheme, TextAlign, TextStyle, TextWrap, TileProvider,
            TimePrecision, TimelineOrientation, TogglePosition, ToggleSize, Tone, TreeVariant,
            VideoControls,
        },
        typed_field::{decode_from_value, encode_to_value},
        ui_payload::{Batch, BatchMember, UiPayload, UiTag, BATCH_MAX_MEMBERS},
        validation::{StateCondition, ValidationRule},
        value_format::{
            BytesBase, DateStyle, DateTimeStyle, DurationStyle, TimeStyle, ValueFormat,
        },
        walk::{
            validate_shell, validate_tree, walk_component, walk_handler, walk_shell, PathUse,
            RefKind, Site, SiteField, TreeError, TreeReport, TreeScope, TreeVisitor, WalkContext,
            WalkError, WALK_MAX_COMPONENTS, WALK_MAX_DEPTH,
        },
    },
    value::Value,
    vector::{
        VectorDeleteInput, VectorDeleteOutput, VectorHybridSearchInput, VectorSearchHit,
        VectorSearchInput, VectorSearchOutput, VectorUpsertInput, VectorUpsertOutput,
    },
    vector_query::{Field, FieldSpec, FieldType, FieldValue, Filter, Fusion, SparseVector},
    web_research::{
        TavilySearchDepth, WebPage, WebReadMode, WebResearchInput, WebResearchOutput,
        WebSearchHit, WebSearchProvider, WebSearchProviderKind, WebSearchResults,
        WebSkippedResult, WebTimeRange,
    },
    webrtc::{
        WebRtcCloseInput, WebRtcConnectInput, WebRtcConnectOutput, WebRtcDrainInput,
        WebRtcDrainOutput, WebRtcDrainOutputRef, WebRtcMessage, WebRtcRegisterCameraInput,
        WebRtcRegisterCameraOutput, WebRtcSendInput, WebRtcSetAnswerInput, WebRtcStateInput,
        WebRtcPeerState, WebRtcStateOutput, WebRtcStatusOutput,
    },
};
