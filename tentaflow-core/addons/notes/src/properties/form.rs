// ============ File: form.rs - Panel-local property and template dialogs ============

use super::{
    create_from_template, note_properties, note_templates, save_properties, Create, Edit, Props,
    View, MAX_FIELDS, MAX_ICON, MAX_NAME, MAX_STATUS, MAX_VALUE, PROPERTIES_UPDATE,
    TEMPLATE_CREATE, TEMPLATE_FILTER,
};
use crate::{
    browser::*,
    dialog,
    widgets::{local, *},
};
use tentaflow_addon_sdk::{prelude::*, ui_v1::*};

const FORM: &str = "__ui.properties";
const QUERY: &str = "__ui.template_search";
const FOLDER: &str = "__ui.template_folder";
const WAITING: &str = "__ui.template_waiting";

fn current(cx: &ClientCx, token: &str) -> bool {
    cx.state_read::<String>(UI_DIALOG)
        .is_ok_and(|s| !s.is_empty() && s == token)
}

fn close(cx: &ClientCx) -> Result<(), ClientError> {
    cx.run_local(&local(LocalAction::HideModal {
        slot_id: SLOT_DIALOG.into(),
    }))?;
    cx.state_write(&[set_op(UI_DIALOG, text("")), set_op(FORM, Value::Null)])?;
    cx.clear_slot(SLOT_DIALOG)
}

fn show(cx: &ClientCx, fragment: Component) -> Result<(), ClientError> {
    cx.render_slot(SLOT_DIALOG, fragment)?;
    cx.run_local(&local(LocalAction::ShowModal {
        slot_id: SLOT_DIALOG.into(),
    }))
}

fn action(token: &str, op: &str) -> Handler {
    PROPERTIES_UPDATE.handler(
        CborMap(vec![("token".into(), text(token)), ("op".into(), text(op))]),
        vec![state_path(FORM)],
    )
}

fn path(key: &str) -> String {
    format!("{FORM}.{key}")
}

fn property_form(token: &str, owner: bool, count: usize) -> Component {
    let mut date = DatePicker {
        bind_path: state_path(&path("date")),
        label: Some(t("notes.props.date")),
        min_date: None,
        max_date: None,
        locale: None,
        format: DateStyle::Medium,
        first_day_of_week: DayOfWeek::Monday,
        disabled_dates: None,
        presets: None,
        placeholder: None,
    }
    .into_component("ws-prop-date")
    .expect("DatePicker encode");
    date.bind = Some(BindSpec::TwoWay {
        path: state_path(&path("date")),
    });
    let mut children = vec![
        dialog::text_input(
            "ws-prop-icon",
            &path("icon"),
            "notes.props.icon",
            MAX_ICON,
            true,
        ),
        dialog::text_input(
            "ws-prop-status",
            &path("status"),
            "notes.props.status",
            MAX_STATUS,
            true,
        ),
        tested(date, "ws-prop-date"),
        shown_when(
            button(
                "ws-prop-clear-date",
                t("notes.props.clear_date"),
                ButtonVariant::Ghost,
                Tone::Neutral,
                None,
                local(LocalAction::SetState {
                    path: state_path(&path("date")),
                    value: text(""),
                }),
            ),
            match_ref(
                bound(&path("date")),
                vec![(text(""), lit_value(Value::Bool(false)))],
                lit_value(Value::Bool(true)),
            ),
        ),
    ];
    if owner {
        let mut toggle = Toggle {
            bind_path: state_path(&path("template")),
            label: Some(t("notes.props.template")),
            hint: Some(t("notes.props.template_hint")),
            size: ToggleSize::Md,
            tone: Tone::Primary,
            disabled: None,
            label_position: TogglePosition::Trailing,
        }
        .into_component("ws-prop-template")
        .expect("Toggle encode");
        toggle.bind = Some(BindSpec::TwoWay {
            path: state_path(&path("template")),
        });
        children.push(tested(toggle, "ws-prop-template"));
    }
    for i in 0..count {
        let key = dialog::text_input(
            &format!("ws-prop-key-{i}"),
            &path(&format!("k{i}")),
            "notes.props.key",
            MAX_NAME,
            false,
        );
        let value = dialog::text_input(
            &format!("ws-prop-value-{i}"),
            &path(&format!("v{i}")),
            "notes.props.value",
            MAX_VALUE,
            false,
        );
        let remove = button(
            &format!("ws-prop-remove-{i}"),
            t("notes.dialog.delete"),
            ButtonVariant::Ghost,
            Tone::Critical,
            Some(IconName::Trash),
            action(token, &format!("remove-{i}")),
        );
        children.push(column(
            &format!("ws-prop-field-{i}"),
            vec![key, value, remove],
            Spacing::Xs,
        ));
    }
    if count < MAX_FIELDS {
        children.push(button(
            "ws-prop-add",
            t("notes.props.add"),
            ButtonVariant::Secondary,
            Tone::Neutral,
            Some(IconName::Plus),
            action(token, "add"),
        ));
    }
    children.push(dialog::error_message());
    let save = button(
        "ws-prop-save",
        t("notes.dialog.save"),
        ButtonVariant::Primary,
        Tone::Primary,
        None,
        action(token, "save"),
    );
    children.push(row("ws-prop-actions", vec![dialog::cancel_button(), save]));
    column("ws-props", children, Spacing::Md)
}

fn read_only(props: &Props) -> Component {
    let mut children = Vec::new();
    let mut add = |name: BindRef, value: &str| {
        let i = children.len();
        if !value.is_empty() {
            children.push(column(
                &format!("ws-read-prop-{i}"),
                vec![
                    text_c(
                        &format!("ws-prop-label-{i}"),
                        name,
                        TextStyle::Caption,
                        Some(Tone::Muted),
                    ),
                    text_c(
                        &format!("ws-prop-text-{i}"),
                        lit(value),
                        TextStyle::Body,
                        None,
                    ),
                ],
                Spacing::Xs,
            ));
        }
    };
    add(t("notes.props.icon"), &props.icon);
    add(t("notes.props.status"), &props.status);
    add(t("notes.props.date"), &props.date);
    for (name, value) in &props.fields {
        add(lit(name), value);
    }
    if children.is_empty() {
        children.push(text_c(
            "ws-prop-empty",
            t("notes.props.empty"),
            TextStyle::Body,
            Some(Tone::Muted),
        ));
    }
    children.push(dialog::cancel_button());
    column("ws-props", children, Spacing::Md)
}

fn field_ops(fields: &[(String, String)]) -> Vec<PatchOp> {
    let mut ops = vec![set_op(&path("count"), Value::U64(fields.len() as u64))];
    for (i, (k, v)) in fields.iter().enumerate() {
        ops.push(set_op(&path(&format!("k{i}")), text(k)));
        ops.push(set_op(&path(&format!("v{i}")), text(v)));
    }
    ops
}

pub(super) async fn open(cx: &ClientCx, id: String) -> Result<(), ClientError> {
    let mut access = cx.watch(SP_SEARCH_ACCESS)?;
    let version = cx.state_read::<String>(SP_SEARCH_ACCESS)?;
    let Some(view) = read_reply(cx, note_properties(id.clone()).await)? else {
        return Ok(());
    };
    if cx.state_read::<String>(UI_ACTIVE_TAB).as_ref() != Ok(&id)
        || cx.state_read::<String>(SP_SEARCH_ACCESS)? != version
    {
        return Ok(());
    }
    let token = dialog::begin(cx, "notes.props.title")?;
    let props = &view.props;
    if view.editable {
        let encoded = minicbor::to_vec(&view).map_err(|e| ClientError::Encode(e.to_string()))?;
        cx.state_write(&[set_op(
            FORM,
            Value::Map(vec![
                (text("id"), text(&id)),
                (text("before"), Value::Bytes(encoded)),
                (text("icon"), text(&props.icon)),
                (text("status"), text(&props.status)),
                (text("date"), text(&props.date)),
                (text("template"), Value::Bool(props.template)),
            ]),
        )])?;
        cx.state_write(&field_ops(&props.fields))?;
        show(cx, property_form(&token, view.owner, props.fields.len()))?;
    } else {
        show(cx, read_only(props))?;
    }
    // A grant can disappear while a shared document's dialog is open.
    // The title, form values and read-only view must all disappear with it.
    if !view.owner {
        loop {
            access.changed().await;
            if !current(cx, &token) {
                break;
            }
            let allowed = matches!(note_properties(id.clone()).await,Ok(Ok(value)) if value.editable==view.editable);
            if !allowed {
                if current(cx, &token) {
                    close(cx)?;
                }
                break;
            }
        }
    }
    Ok(())
}

pub(super) async fn update(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    let token = required(ev.param("token"))?;
    if !current(cx, token) {
        return Ok(());
    }
    let op = required(ev.param("op"))?;
    let form = ev
        .state(FORM)
        .ok_or_else(|| ClientError::msg("Missing properties"))?;
    let id = required(field(form, "id"))?.to_owned();
    let (Some(Value::Bytes(before)), Some(Value::U64(count))) =
        (field(form, "before"), field(form, "count"))
    else {
        return notice(cx, INVALID);
    };
    let view: View = minicbor::decode(before).map_err(|e| ClientError::Decode(e.to_string()))?;
    let value = |name: &str| string(field(form, name)).unwrap_or_default().to_owned();
    let mut fields = (0..(*count as usize).min(MAX_FIELDS))
        .map(|i| (value(&format!("k{i}")), value(&format!("v{i}"))))
        .collect::<Vec<_>>();
    if op == "save" {
        for (k, _) in &mut fields {
            *k = k.trim().into();
        }
        fields.retain(|(k, v)| !k.is_empty() || !v.is_empty());
        let edit = Edit {
            id,
            before: view.props,
            after: Props {
                icon: value("icon").trim().into(),
                status: value("status").trim().into(),
                date: value("date"),
                template: matches!(field(form, "template"), Some(Value::Bool(true))),
                fields,
            },
        };
        if mutate(cx, "save_properties", edit, save_properties)
            .await?
            .is_some()
            && current(cx, token)
        {
            close(cx)?;
        }
        return Ok(());
    }
    if op == "add" && fields.len() < MAX_FIELDS {
        fields.push((String::new(), String::new()));
    } else if let Some(i) = op
        .strip_prefix("remove-")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|&i| i < fields.len())
    {
        fields.remove(i);
    } else {
        return notice(cx, INVALID);
    }
    cx.state_write(&field_ops(&fields))?;
    cx.render_slot(SLOT_DIALOG, property_form(token, view.owner, fields.len()))
}

fn choose(token: &str, source: &str) -> Handler {
    TEMPLATE_CREATE.handler(
        CborMap(vec![
            ("token".into(), text(token)),
            ("source".into(), text(source)),
        ]),
        [UI_DLG_TEXT, FOLDER].map(state_path).to_vec(),
    )
}

fn choices(token: &str, items: Vec<(String, String)>) -> Component {
    let mut search = SearchBox {
        bind_path: state_path(QUERY),
        placeholder: t("notes.templates.filter"),
        debounce_ms: 250,
        variant: SearchVariant::Default,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: Some(InputSize::Sm),
        icon: None,
    }
    .into_component("ws-tpl-search")
    .expect("SearchBox encode");
    search.bind = Some(BindSpec::TwoWay {
        path: state_path(QUERY),
    });
    search.handlers = Some(on(
        EventKind::Change,
        TEMPLATE_FILTER.handler(
            CborMap(vec![("token".into(), text(token))]),
            vec![state_path(QUERY)],
        ),
    ));
    let mut children = vec![
        dialog::text_input(
            "ws-tpl-title",
            UI_DLG_TEXT,
            "notes.templates.name",
            512,
            true,
        ),
        dialog::error_message(),
        row(
            "ws-tpl-builtins",
            vec![
                button(
                    "ws-tpl-meeting",
                    t("notes.templates.meeting"),
                    ButtonVariant::Secondary,
                    Tone::Neutral,
                    Some(IconName::Users),
                    choose(token, "meeting"),
                ),
                button(
                    "ws-tpl-project",
                    t("notes.templates.project"),
                    ButtonVariant::Secondary,
                    Tone::Neutral,
                    Some(IconName::FileText),
                    choose(token, "project"),
                ),
            ],
        ),
        text_c(
            "ws-tpl-hint",
            match_ref(
                bound(WAITING),
                vec![(Value::Bool(true), t("notes.vault.wait"))],
                t("notes.templates.hint"),
            ),
            TextStyle::Caption,
            Some(Tone::Muted),
        ),
        with_a11y(tested(search, "ws-tpl-search"), "notes.templates.filter"),
    ];
    for (i, (id, title)) in items.into_iter().enumerate() {
        children.push(button(
            &format!("ws-tpl-option-{i}"),
            lit(&title),
            ButtonVariant::Ghost,
            Tone::Primary,
            Some(IconName::Document),
            choose(token, &id),
        ));
    }
    children.push(dialog::cancel_button());
    column("ws-templates", children, Spacing::Sm)
}

pub(super) async fn menu(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    let folder = string(ev.state(UI_FOLDER))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    match required(ev.param("id").or_else(|| field(&ev.detail, "id")))? {
        "stt_missing" => notice(cx, "notes.editor.stt_missing"),
        "vault" => cx.run_local(&local(LocalAction::ShowModal {
            slot_id: crate::vault_rpc::SLOT.into(),
        })),
        "daily" => {
            create(
                cx,
                None,
                Create {
                    source: "daily".into(),
                    day: cx.local_date(),
                    title: String::new(),
                    folder,
                },
            )
            .await
        }
        "templates" => {
            let Some(items) = read_reply(cx, note_templates(String::new()).await)? else {
                return Ok(());
            };
            let token = dialog::begin(cx, "notes.templates.title")?;
            cx.state_write(&[
                set_op(UI_DLG_TEXT, text("")),
                set_op(QUERY, text("")),
                set_op(WAITING, Value::Bool(false)),
                set_op(FOLDER, folder.as_deref().map_or(Value::Null, text)),
            ])?;
            show(cx, choices(&token, items))
        }
        _ => notice(cx, INVALID),
    }
}

pub(super) async fn filter(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    let token = required(ev.param("token"))?;
    let query = string(ev.state(QUERY)).unwrap_or_default();
    if let Some(items) = read_reply(cx, note_templates(query.into()).await)? {
        if current(cx, token) && cx.state_read::<String>(QUERY)?.as_str() == query {
            cx.render_slot(SLOT_DIALOG, choices(token, items))?;
        }
    }
    Ok(())
}

pub(super) async fn submit(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    let token = required(ev.param("token"))?;
    if !current(cx, token) || cx.state_read::<bool>(WAITING)? {
        return Ok(());
    }
    let request = Create {
        source: required(ev.param("source"))?.into(),
        title: string(ev.state(UI_DLG_TEXT)).unwrap_or_default().into(),
        day: cx.local_date(),
        folder: string(ev.state(FOLDER)).map(str::to_owned),
    };
    create(cx, Some(token), request).await
}

async fn create(cx: &ClientCx, token: Option<&str>, request: Create) -> Result<(), ClientError> {
    let active = cx.state_read::<String>(UI_ACTIVE_TAB).ok();
    let name = if token.is_some() {
        "create_from_template"
    } else {
        "daily_note"
    };
    let started = cx.now_ms();
    let mut reply = mutate(cx, name, request.clone(), create_from_template).await?;
    if let Some(token) = token.filter(|_| matches!(reply, Some(None))) {
        if !current(cx, token) {
            return Ok(());
        }
        cx.state_write(&[
            set_op(WAITING, Value::Bool(true)),
            set_op(UI_DLG_ERROR_SHOWN, Value::Bool(false)),
        ])?;
        // Only a definitive "pending" response permits a fresh mutation.
        // A lost reply still goes through the normal, idempotent retry path.
        while matches!(reply, Some(None)) {
            cx.sleep(1000)?.await;
            if !current(cx, token) {
                return Ok(());
            }
            if cx.state_read::<String>(UI_DLG_TEXT)? != request.title {
                cx.state_write(&[set_op(WAITING, Value::Bool(false))])?;
                return Ok(());
            }
            if cx.now_ms().saturating_sub(started) >= crate::vault_rpc::WAIT_MS {
                cx.state_write(&[set_op(WAITING, Value::Bool(false))])?;
                return notice(cx, "notes.vault.timeout");
            }
            reply = mutate(cx, name, request.clone(), create_from_template).await?;
        }
        if current(cx, token) {
            cx.state_write(&[set_op(WAITING, Value::Bool(false))])?;
        }
    }
    let Some(created) = reply.flatten() else {
        return Ok(());
    };
    if let Some(token) = token {
        if !current(cx, token) {
            return Ok(());
        }
        close(cx)?;
    }
    if cx.state_read::<String>(UI_ACTIVE_TAB).ok() == active {
        cx.run_local(&select_note(&created))?;
    }
    Ok(())
}
