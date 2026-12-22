// ============ File: ui_search.rs - Panel-local filters and Core-owned search and answer streams ============

use crate::widgets::*;
use minicbor::{Decode, Encode};
use tentaflow_addon_sdk::{client, server};
#[cfg(feature = "client")]
use {crate::browser::*, tentaflow_addon_sdk::prelude::*};
#[cfg(not(feature = "client"))]
use {
    crate::{
        db,
        errors::NotesError,
        index::COLLAB_STORE,
        rpc, ui,
        ui_knowledge::{federate, knowledge_component, toggle, CAN_FEDERATE, CAN_PROJECTS},
    },
    tentaflow_addon_sdk::{
        directory_users, knowledge_view, projects_for_user, server_fn::ServerCx, ui_v1::*,
        KnowledgeFilter, KnowledgeViewInput, KnowledgeViewKind,
    },
};

const QUERY: &str = "__ui.find_query";
const HANDLE: &str = "__ui.find_handle";
const SCOPE: &str = "__ui.find_projects";
#[cfg(not(feature = "client"))]
const MINE: &str = "__ui.find_filters.mine";
const FILTERS: &str = "__ui.find_filters";
const TAGS: &str = "__ui.find_filters.tags";
#[cfg(not(feature = "client"))]
const FILTER_OPEN: &str = "__ui.find_open";
const PICKER: &str = "__ui.find_picker";
#[cfg(feature = "client")]
const KIND: &str = "__ui.find_picker.kind";
const TERM: &str = "__ui.find_picker.term";
const OPTIONS: &str = "__ui.find_picker.options";
const CHOICE: &str = "__ui.find_picker.choice";
const MAX_QUESTION_BYTES: usize = 16 * 1024;

#[derive(Clone, Encode, Decode, PartialEq, Eq)]
#[cbor(map)]
struct Query {
    #[n(0)]
    phrase: String,
    #[n(1)]
    ask: bool,
    #[n(2)]
    projects: bool,
    #[n(3)]
    folder: Option<String>,
    #[n(4)]
    author: Option<String>,
    #[n(5)]
    project: Option<String>,
    #[n(6)]
    tags: Vec<String>,
    #[n(7)]
    from: Option<String>,
    #[n(8)]
    to: Option<String>,
    #[n(9)]
    image: bool,
    #[n(10)]
    shared: bool,
    #[n(11)]
    mine: bool,
}

// The SDK sends YYYY-MM-DD. Interpret a date as a whole UTC day, including
// the last millisecond of the upper bound. Reject malformed or rolled dates.
#[cfg(not(feature = "client"))]
fn day_ms(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || b.iter()
            .enumerate()
            .any(|(i, c)| !matches!(i, 4 | 7) && !c.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = iso[..4].parse().ok()?;
    let m: usize = iso[5..7].parse().ok()?;
    let d: i64 = iso[8..].parse().ok()?;
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let lengths = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if y == 0 || !(1..=12).contains(&m) || !(1..=lengths[m - 1]).contains(&d) {
        return None;
    }
    let days = |years: i64| 365 * years + years / 4 - years / 100 + years / 400;
    let offset = days(y - 1) - days(1969) + lengths[..m - 1].iter().sum::<i64>() + d - 1;
    Some(offset * 86_400_000)
}

#[server(lane = "latest", max_arg_bytes = 24576, max_reply_bytes = 256)]
fn query_view(cx: &ServerCx, q: Query) -> Result<String, String> {
    let invalid = || "notes.client.invalid".to_owned();
    if q.phrase.trim().is_empty()
        || q.phrase.len() > MAX_QUESTION_BYTES
        || q.tags.len() > 16
        || q.tags.iter().any(|s| s.len() > 256)
        || [&q.folder, &q.author, &q.project]
            .into_iter()
            .flatten()
            .any(|id| id.is_empty() || id.len() > 256 || id.chars().any(char::is_control))
    {
        return Err(invalid());
    }
    let date = |v: Option<String>| {
        v.as_deref()
            .map(|s| day_ms(s).ok_or_else(invalid))
            .transpose()
    };
    let from_ms = date(q.from)?;
    let to_ms = date(q.to)?.map(|start| start + 86_400_000 - 1);
    if matches!((from_ms, to_ms), (Some(from), Some(to)) if from > to) {
        return Err(invalid());
    }
    rpc::call(cx, |_| {
        let federate = federate(q.projects && !q.mine)?;
        let tags = q
            .tags
            .iter()
            .map(|s| crate::tags::validate(s))
            .collect::<Result<_, _>>()?;
        let filter = KnowledgeFilter {
            folders: q.folder.into_iter().collect(),
            authors: q.author.into_iter().collect(),
            projects: q.project.into_iter().collect(),
            tags,
            from_ms,
            to_ms,
            has_image: q.image,
            shared: q.shared,
            mine: q.mine,
        };
        knowledge_view(&KnowledgeViewInput {
            source: COLLAB_STORE.into(),
            kind: if q.ask {
                KnowledgeViewKind::Ask
            } else {
                KnowledgeViewKind::Search
            },
            query: q.phrase,
            center: None,
            depth: 0,
            limit: 40,
            federate,
            filter,
        })
        .map_err(|e| NotesError::from_host("knowledge view", e))
    })
}

// A filter opens a single searchable picker. Directory names and project
// memberships are loaded on demand, independently of the search results.
#[server(lane = "latest", max_arg_bytes = 1024, max_reply_bytes = 65536)]
fn filter_options(
    cx: &ServerCx,
    filter: (String, String),
) -> Result<Vec<(String, String)>, String> {
    let (kind, term) = filter;
    if !matches!(kind.as_str(), "folder" | "author" | "project") {
        return Err("notes.client.invalid".to_owned());
    }
    let term = term.trim().to_lowercase();
    rpc::call(cx, |ctx| {
        let mut options = Vec::new();
        let mut offer = |id: String, title: String| {
            if options.len() < 50 && id.len() <= 256 && title.to_lowercase().contains(&term) {
                options.push((id, title.chars().take(200).collect()));
            }
        };
        match kind.as_str() {
            "folder" => {
                let folders = crate::folders::tree_of(&ctx.user_id)?;
                for (folder, title) in crate::folders::named_paths(&folders) {
                    offer(folder.id.clone(), title);
                }
            }
            "author" => {
                for user in
                    directory_users().map_err(|e| NotesError::from_host("user directory", e))?
                {
                    if user.is_active {
                        offer(user.id.clone(), db::shown_name(&user));
                    }
                }
            }
            _ => {
                for project in projects_for_user()
                    .map_err(|e| NotesError::from_host("project directory", e))?
                {
                    offer(project.id, project.name);
                }
            }
        }
        Ok(options)
    })
}

#[cfg(not(feature = "client"))]
fn empty_filters() -> Value {
    Value::Map(vec![
        (text("tags"), Value::Array(Vec::new())),
        (text("image"), Value::Bool(false)),
        (text("shared"), Value::Bool(false)),
        (text("mine"), Value::Bool(false)),
        (text("date"), Value::Map(Vec::new())),
    ])
}

fn picker(kind: &str) -> Value {
    Value::Map(vec![
        (text("open"), Value::Bool(!kind.is_empty())),
        (text("kind"), text(kind)),
        (text("term"), text("")),
        (text("options"), Value::Array(Vec::new())),
        (text("choice"), Value::Null),
    ])
}

#[cfg(not(feature = "client"))]
pub(crate) fn defaults() -> Vec<StateEntry> {
    vec![
        ui::entry(QUERY, text("")),
        ui::entry(SCOPE, Value::Bool(false)),
        ui::entry(HANDLE, Value::Null),
        ui::entry(FILTER_OPEN, Value::Bool(false)),
        ui::entry(FILTERS, empty_filters()),
        ui::entry(PICKER, picker("")),
    ]
}

#[cfg(not(feature = "client"))]
fn search_box(
    id: &str,
    path: &str,
    key: &str,
    variant: SearchVariant,
    handler: HandlerMap,
) -> Component {
    let mut field = SearchBox {
        bind_path: state_path(path),
        placeholder: t(key),
        debounce_ms: 220,
        variant,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: None,
        icon: None,
    }
    .into_component(id)
    .expect("SearchBox encode");
    field.bind = Some(BindSpec::TwoWay {
        path: state_path(path),
    });
    field.handlers = Some(handler);
    with_a11y(tested(field, id), key)
}

#[cfg(not(feature = "client"))]
fn choice(kind: &str, key: &str, icon: IconName) -> Component {
    let id = format!("ws-find-{kind}");
    let target = format!("{FILTERS}.{kind}");
    let label = match_ref(
        bound(&format!("{target}.selected")),
        vec![(Value::Bool(true), bound(&format!("{target}.title")))],
        t(key),
    );
    let pick = button(
        &id,
        label,
        ButtonVariant::Secondary,
        Tone::Neutral,
        Some(icon),
        sequence(vec![
            ui::set_state(PICKER, picker(kind)),
            client_handler(FIND_OPTIONS, &[]),
        ]),
    );
    with_a11y(pick, key)
}

#[cfg(not(feature = "client"))]
fn options() -> Component {
    let search = search_box(
        "ws-find-term",
        TERM,
        "notes.search.filter_term",
        SearchVariant::Subtle,
        on(
            EventKind::Input,
            ui::local(LocalAction::Debounce {
                ms: 180,
                then: std::boxed::Box::new(client_handler(FIND_OPTIONS, &[])),
            }),
        ),
    );
    let mut list = List {
        items_path: state_path(OPTIONS),
        item_template_id: TPL_DLG_FOLDER.into(),
        divider: true,
        density: Density::Compact,
        virtualize: false,
        empty_state: None,
        max_visible: Some(6),
        collection_id: None,
        query: None,
        row_height_px: None,
        selected_path: Some(state_path(CHOICE)),
        orientation: None,
    }
    .into_component("ws-find-options")
    .expect("List encode");
    list.handlers = Some(on(
        EventKind::ItemClick,
        client_handler(PICK_FILTER, &[CHOICE]),
    ));
    let close = button(
        "ws-find-cancel",
        t("notes.search.close"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        Some(IconName::X),
        ui::set_state(PICKER, picker("")),
    );
    with_visible_bound(
        column(
            "ws-find-chooser",
            vec![
                row("ws-find-option-row", vec![search, close]),
                with_a11y(tested(list, "ws-find-options"), "notes.search.filter_term"),
            ],
            Spacing::Xs,
        ),
        "__ui.find_picker.open",
    )
}

#[cfg(not(feature = "client"))]
fn filters() -> Component {
    let mut tags = TagInput {
        values_path: state_path(TAGS),
        placeholder: Some(t("notes.search.tags")),
        validators: vec![ValidationRule::MaxLength { value: 64 }],
        max_tags: Some(16),
        separator: vec![",".into()],
        dedupe: true,
    }
    .into_component("ws-find-tags")
    .expect("TagInput encode");
    tags.handlers = Some(on(EventKind::Change, client_handler(FILTER_TAGS, &[])));
    let mut dates = DateRangePicker {
        from_path: state_path("__ui.find_filters.date.from"),
        to_path: state_path("__ui.find_filters.date.to"),
        label: Some(t("notes.search.updated")),
        min_date: None,
        max_date: None,
        locale: None,
        format: DateStyle::Short,
        first_day_of_week: DayOfWeek::Monday,
        disabled_dates: None,
        presets: None,
        placeholder_from: Some(t("notes.search.from")),
        placeholder_to: Some(t("notes.search.to")),
        max_range_days: None,
    }
    .into_component("ws-find-date")
    .expect("DateRangePicker encode");
    dates.handlers = Some(on(EventKind::Change, client_handler(FILTER_DATES, &[])));
    let reset = button(
        "ws-find-reset",
        t("notes.search.reset"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        Some(IconName::X),
        sequence(vec![
            ui::set_state(FILTERS, empty_filters()),
            ui::set_state(PICKER, picker("")),
        ]),
    );
    let choices = row(
        "ws-find-field-row",
        vec![
            choice("folder", "notes.search.folder", IconName::Folder),
            choice("author", "notes.search.author", IconName::User),
            with_visible_bound(
                choice("project", "notes.search.project", IconName::Filter),
                CAN_PROJECTS,
            ),
            reset,
        ],
    );
    let mut mine = toggle("ws-find-mine", MINE, "notes.search.mine");
    mine.handlers = Some(on(
        EventKind::Change,
        ui::set_state(SCOPE, Value::Bool(false)),
    ));
    let flags = row(
        "ws-find-flags",
        vec![
            mine,
            toggle(
                "ws-find-image",
                "__ui.find_filters.image",
                "notes.search.image",
            ),
            toggle(
                "ws-find-shared",
                "__ui.find_filters.shared",
                "notes.search.shared",
            ),
        ],
    );
    with_visible_bound(
        column(
            "ws-find-filters",
            vec![
                choices,
                options(),
                with_a11y(tested(tags, "ws-find-tags"), "notes.search.tags"),
                tested(dates, "ws-find-date"),
                flags,
            ],
            Spacing::Sm,
        ),
        FILTER_OPEN,
    )
}

#[cfg(not(feature = "client"))]
pub(crate) fn pane() -> Component {
    let run = |ask: bool, commit: bool| {
        RUN_QUERY.handler(
            CborMap(vec![
                ("ask".into(), Value::Bool(ask)),
                ("commit".into(), Value::Bool(commit)),
            ]),
            Vec::new(),
        )
    };
    let query = search_box(
        "ws-find-query",
        QUERY,
        "notes.search.placeholder",
        SearchVariant::Prominent,
        on(EventKind::Change, run(false, true)),
    );
    let search = button(
        "ws-find-run",
        t("notes.search.label"),
        ButtonVariant::Primary,
        Tone::Primary,
        Some(IconName::Search),
        run(false, false),
    );
    let ask = button(
        "ws-find-ask",
        t("notes.search.ask"),
        ButtonVariant::Secondary,
        Tone::Primary,
        Some(IconName::Sparkle),
        run(true, false),
    );
    let options = button(
        "ws-find-toggle",
        t("notes.search.filters"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        Some(IconName::Filter),
        ui::local(LocalAction::Toggle {
            path: state_path(FILTER_OPEN),
        }),
    );
    let mut scope = toggle("ws-find-projects", SCOPE, "notes.graph.projects");
    scope.handlers = Some(on(
        EventKind::Change,
        ui::set_state(MINE, Value::Bool(false)),
    ));
    let scope = with_visible_bound(scope, CAN_FEDERATE);
    let buttons = row("ws-find-actions", vec![search, ask, options, scope]);
    column(
        "ws-sem",
        vec![
            query,
            buttons,
            filters(),
            knowledge_component("ws-sem-results", HANDLE, true),
        ],
        Spacing::Sm,
    )
}

#[cfg(feature = "client")]
pub(crate) fn projects_changed(cx: &ClientCx) -> Result<(), ClientError> {
    if cx.state_read::<String>(KIND)?.as_str() == "project" {
        cx.state_write(&[set_op(PICKER, picker(""))])?;
    }
    if cx
        .state_read::<String>(&format!("{FILTERS}.project.id"))
        .is_ok()
    {
        // Never silently rerun a query with a broader set of documents.
        cx.state_write(&[
            set_op(&format!("{FILTERS}.project"), Value::Null),
            set_op(HANDLE, Value::Null),
        ])?;
    }
    Ok(())
}

#[client(lane = "latest")]
async fn find_options(cx: &ClientCx, _: EventDetail) -> Result<(), ClientError> {
    let kind = cx.state_read::<String>(KIND)?;
    if kind.is_empty() {
        return Ok(());
    }
    let term = cx.state_read::<String>(TERM)?;
    let access = access_stamp(cx)?;
    let reply = filter_options((kind.clone(), term.chars().take(160).collect())).await;
    if cx.state_read::<String>(KIND)? != kind
        || cx.state_read::<String>(TERM)? != term
        || access_stamp(cx)? != access
    {
        return Ok(());
    }
    let Some(options) = read_reply(cx, reply)? else {
        return cx.state_write(&[set_op(PICKER, picker(""))]);
    };
    let items = std::iter::once(("".into(), cx.i18n("notes.search.any", &CborMap::default())?))
        .chain(options)
        .map(|(id, title)| Value::Map(vec![(text("id"), text(&id)), (text("title"), text(&title))]))
        .collect();
    cx.state_write(&[set_op(OPTIONS, Value::Array(items))])
}

#[client]
async fn pick_filter(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let kind = cx.state_read::<String>(KIND)?;
    if !matches!(kind.as_str(), "folder" | "author" | "project") {
        return Ok(());
    }
    let Some(choice) = string(ev.state(CHOICE)) else {
        return Ok(());
    };
    let options = cx.state_read::<Vec<Value>>(OPTIONS)?;
    let Some(item) = options
        .iter()
        .find(|item| string(field(item, "id")) == Some(choice))
    else {
        return Ok(());
    };
    let selection = if choice.is_empty() {
        Value::Null
    } else {
        Value::Map(vec![
            (text("id"), text(choice)),
            (text("title"), text(required(field(item, "title"))?)),
            (text("selected"), Value::Bool(true)),
        ])
    };
    cx.state_write(&[
        set_op(&format!("{FILTERS}.{kind}"), selection),
        set_op(PICKER, picker("")),
    ])
}

#[client]
async fn filter_tags(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let Some(tags @ Value::Array(_)) = field(&ev.detail, "tags") else {
        return notice(cx, INVALID);
    };
    cx.state_write(&[set_op(TAGS, tags.clone())])
}

#[client]
async fn filter_dates(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let Some(dates @ Value::Map(_)) = field(&ev.detail, "value") else {
        return notice(cx, INVALID);
    };
    cx.state_write(&[set_op("__ui.find_filters.date", dates.clone())])
}

#[cfg(feature = "client")]
fn request(cx: &ClientCx, ask: bool) -> Result<Query, ClientError> {
    let filters = cx.state_read::<Value>(FILTERS)?;
    let id = |kind| {
        field(&filters, kind)
            .and_then(|item| string(field(item, "id")))
            .map(str::to_owned)
    };
    let date = |key| {
        field(&filters, "date")
            .and_then(|date| string(field(date, key)))
            .map(str::to_owned)
    };
    Ok(Query {
        phrase: cx.state_read::<String>(QUERY)?.trim().to_owned(),
        ask,
        projects: cx.state_read(SCOPE)?,
        folder: id("folder"),
        author: id("author"),
        project: id("project"),
        tags: cx.state_read(TAGS)?,
        from: date("from"),
        to: date("to"),
        image: field(&filters, "image") == Some(&Value::Bool(true)),
        shared: field(&filters, "shared") == Some(&Value::Bool(true)),
        mine: field(&filters, "mine") == Some(&Value::Bool(true)),
    })
}

#[client(lane = "latest")]
async fn run_query(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let ask = ev.param("ask") == Some(&Value::Bool(true));
    let q = request(cx, ask)?;
    if ev.param("commit") == Some(&Value::Bool(true)) {
        // A pointer click on Ask blurs the input before its own click. Both
        // enter this same latest lane, so the click can replace the blur.
        cx.sleep(150)?.await;
    }
    let open = || {
        Ok::<_, ClientError>(
            cx.state_read::<String>(UI_ACTIVE_TAB)? == TAB_SEARCH
                && cx.state_read::<bool>(UI_SEARCH_SEM)?,
        )
    };
    // This task already replaced the watcher of the previous stream,
    // even if the scope or tab changed while focus was leaving the input.
    if cx.state_read::<Value>(HANDLE)? != Value::Null {
        cx.state_write(&[set_op(HANDLE, Value::Null)])?;
    }
    if !open()? || request(cx, ask)? != q || q.phrase.is_empty() {
        return Ok(());
    }
    if q.phrase.len() > MAX_QUESTION_BYTES {
        return notice(cx, "notes.search.too_long");
    }
    let access = access_stamp(cx)?;
    let reply = query_view(q.clone()).await;
    if !open()? || request(cx, ask)? != q || access_stamp(cx)? != access {
        return Ok(());
    }
    if let Some(handle) = read_reply(cx, reply)? {
        let mut inputs = [
            cx.watch(UI_ACTIVE_TAB)?,
            cx.watch(UI_SEARCH_SEM)?,
            cx.watch(QUERY)?,
            cx.watch(FILTERS)?,
            cx.watch(SCOPE)?,
        ];
        cx.state_write(&[set_op(HANDLE, text(&handle))])?;
        // Stop the stream on the first edit. A response to an earlier
        // question or a broader source set must never look current.
        loop {
            Watch::changed_any(inputs.each_mut()).await;
            if !open()? || request(cx, ask)? != q {
                return cx.state_write(&[set_op(HANDLE, Value::Null)]);
            }
        }
    }
    Ok(())
}
