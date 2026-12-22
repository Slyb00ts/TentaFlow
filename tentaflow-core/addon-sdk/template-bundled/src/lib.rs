// =============================================================================
// File: lib.rs - TentaFlow template addon
// Purpose: one crate, two modules: addon.wasm (wasm32-wasip1, default
// features) with the lifecycle hooks, the panel and the `#[server]`
// functions, and client.wasm (wasm32-unknown-unknown, feature `client`) with
// the `#[client]` handlers that run in the browser.
// =============================================================================

use minicbor::{Decode, Encode};
use tentaflow_addon_sdk::prelude::*;
#[cfg(feature = "client")]
use tentaflow_addon_sdk::ui_v1::{BindRef, Component, Text, TextStyle};

#[cfg(not(feature = "client"))]
mod lifecycle;

/// The template's one panel.
pub const PANEL_ID: &str = "main";
/// Client-owned slot the greeting renders into (`SlotDecl.owner = client`).
pub const SLOT_GREETING: &str = "greeting";
/// Where the name input writes; `show_greeting` gets it in `include_state`.
pub const UI_NAME: &str = "__ui.name";

/// Arguments of [`greet`]; integer keys like every wire struct.
#[derive(Debug, Clone, Encode, Decode)]
#[cbor(map)]
pub struct GreetArgs {
    #[n(0)]
    pub name: String,
}

#[derive(Debug, Clone, Encode, Decode)]
#[cbor(map)]
pub struct Greeting {
    #[n(0)]
    pub text: String,
}

#[derive(Debug, Clone, Encode, Decode)]
#[cbor(map)]
pub struct SetGreetingArgs {
    #[n(0)]
    pub greeting: String,
}

/// Domain errors travel inside `Ok` of the reply, as part of `Result<T, E>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum GreetError {
    #[n(0)]
    EmptyName,
    #[n(1)]
    StoreFailed,
}

/// Runs in Core: identity comes from `cx`, never from the arguments.
#[server(lane = "latest", max_arg_bytes = 256)]
fn greet(cx: &ServerCx, args: GreetArgs) -> Result<Greeting, GreetError> {
    if args.name.trim().is_empty() {
        return Err(GreetError::EmptyName);
    }
    let greeting = store_get("greeting")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Cześć".into());
    log::info(&format!("greet for user {}", cx.user_id()));
    Ok(Greeting {
        text: format!("{greeting}, {}!", args.name.trim()),
    })
}

/// A mutation: the host attaches an idempotency key, Core runs it at most
/// once per key and re-authorizes a replay through `may_set_greeting`.
#[server(mutates, replay = may_set_greeting, rate = "2/s")]
fn set_greeting(cx: &ServerCx, args: SetGreetingArgs) -> Result<(), GreetError> {
    may_set_greeting(cx, &args)?;
    store_set("greeting", &args.greeting).map_err(|_| GreetError::StoreFailed)
}

/// The authorization of `set_greeting`, shared by the call and its replay.
#[cfg(not(feature = "client"))]
fn may_set_greeting(_cx: &ServerCx, args: &SetGreetingArgs) -> Result<(), GreetError> {
    if args.greeting.trim().is_empty() {
        Err(GreetError::EmptyName)
    } else {
        Ok(())
    }
}

#[cfg(feature = "client")]
fn text(content: String) -> Result<Component, ClientError> {
    Text {
        content: BindRef::Literal(Value::Text(content)),
        style: TextStyle::Body,
        tone: None,
        align: None,
        wrap: None,
        max_lines: None,
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component("greeting-text")
    .map_err(|e| ClientError::Encode(format!("{e:?}")))
}

/// Runs in the browser: shows a loading text at once, then the server's
/// greeting for the name the user typed when the event happened.
#[client(lane = "latest")]
async fn show_greeting(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let name = match ev.state(UI_NAME) {
        Some(Value::Text(name)) => name.clone(),
        _ => String::new(),
    };
    cx.render_slot(SLOT_GREETING, text("…".into())?)?;
    match greet(GreetArgs { name }).await {
        Ok(Ok(greeting)) => cx.render_slot(SLOT_GREETING, text(greeting.text)?),
        Ok(Err(GreetError::EmptyName)) => cx.clear_slot(SLOT_GREETING),
        Ok(Err(GreetError::StoreFailed)) => Err(ClientError::msg("greeting store failed")),
        Err(ServerError::Superseded) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Opens the panel: a name input and an Inspector whose button is bound to
/// the `show_greeting` client handler (with the name taken when the click
/// happened) and whose body is the client-owned slot it renders into. Core adds the client module reference
/// to the shell, so a click runs in the browser and calls `greet` from there.
#[cfg(not(feature = "client"))]
#[no_mangle]
pub extern "C" fn on_panel_open(
    panel_ptr: i32,
    panel_len: i32,
    epoch: i64,
    _ctx_ptr: i32,
    _ctx_len: i32,
) -> i32 {
    use tentaflow_addon_sdk::ui_v1::{self as ui, *};

    let panel = read_string(panel_ptr, panel_len);
    if panel != PANEL_ID {
        log::warn(&format!("on_panel_open: unknown panel '{panel}'"));
        return 0;
    }
    let input = Input {
        r#type: InputType::Text,
        bind_path: ui::state_path(UI_NAME),
        placeholder: None,
        label: Some(ui::lit("Imię")),
        hint: None,
        leading_icon: None,
        trailing_icon: None,
        prefix: None,
        suffix: None,
        validators: vec![],
        max_length: Some(64),
        min_length: None,
        pattern: None,
        autocomplete: None,
        input_mode: None,
        disabled: None,
        readonly: None,
        error: None,
        size: InputSize::Md,
        variant: None,
    }
    .into_component("name");
    let mut button = Button {
        variant: ButtonVariant::Primary,
        tone: Tone::Primary,
        label: ui::lit("Przywitaj"),
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Md,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Default,
        icon_position: None,
    }
    .into_component("greet");
    if let Ok(button) = &mut button {
        button.handlers = Some(HandlerMap(vec![(
            EventKind::Click,
            SHOW_GREETING.handler(CborMap::default(), vec![ui::state_path(UI_NAME)]),
        )]));
    }
    // The Inspector hosts the client-owned slot: its body carries the
    // `data-slot-id` the browser renders `show_greeting`'s fragments into.
    let greeting = button.and_then(|button| {
        Inspector {
            title: ui::lit("Przywitanie"),
            content_slot: SLOT_GREETING.into(),
            actions: vec![button],
            tabs: None,
            collapsible: false,
        }
        .into_component("greeting")
    });
    let layout = match (input, greeting) {
        (Ok(input), Ok(greeting)) => Stack {
            gap: Spacing::Md,
            align: FlexAlign::Stretch,
            children: vec![input, greeting],
            padding: None,
            justify: None,
            style: None,
            responsive: None,
        }
        .into_component("root"),
        (Err(e), _) | (_, Err(e)) => Err(e),
    };
    let layout = match layout {
        Ok(layout) => layout,
        Err(e) => {
            log::error(&format!("on_panel_open: {e:?}"));
            return 1;
        }
    };
    let shell = PanelShell {
        addon_id: String::new(),
        panel_id: PANEL_ID.into(),
        panel_epoch: epoch as u64,
        layout,
        slots: vec![SlotDecl {
            id: SLOT_GREETING.into(),
            semantics: SlotSemantics::MainContent,
            default_state: SlotDefault::Empty,
            cache_policy: CachePolicy::None,
            visibility: SlotVisibility::Always,
            max_payload_bytes: None,
            owner: Some(SlotOwner::Client),
        }],
        initial_state: vec![],
        initial_commands: vec![],
        ui: None,
        templates: vec![],
        collections: vec![],
        i18n: None,
        shortcuts: vec![],
        palette: None,
        client: None,
        client_unavailable: None,
    };
    match ui::render(&UiPayload::PanelShell(shell)) {
        Ok(()) => 0,
        Err(e) => {
            log::error(&format!("on_panel_open: {e}"));
            1
        }
    }
}
