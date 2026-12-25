// =============================================================================
// Plik: addon/mod.rs
// Opis: Centralny modul systemu addonow WASM - eksporty publiczne, AddonManager
//       zarzadzajacy cyklem zycia addonow, instancjami i eventami.
// =============================================================================

pub mod app_db;
pub mod background;
pub mod bundled;
pub(crate) mod collab_exports;
pub mod errors;
pub mod event_bus;
pub mod event_publish;
pub mod files;
pub mod flow_blocks;
pub mod fs_sandbox;
pub mod host_functions;
pub mod i18n;
pub(crate) mod i18n_tables;
pub mod install_steps;
pub mod process_forms;
pub(crate) mod knowledge;
pub mod lifecycle;
pub mod manifest;
pub mod migrations;
pub mod native_apps;
pub mod oauth;
pub mod oauth_cleanup;
pub mod oauth_crypto;
pub mod oauth_master_key;
pub mod oauth_refresh_guard;
pub mod permissions;
pub mod rate_limiter;
pub mod runtime;
pub mod sdk_version;
pub(crate) mod server_call;
pub mod signature;
pub(crate) mod sql_shape;
pub mod state_flusher;
pub mod state_store;
pub mod storage_sql;
pub mod storage_sql_exec;
pub mod tool_dispatch;
pub mod ui;
pub mod ui_audit;
pub mod ui_session;
pub mod ui_stream;
pub mod utils;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use parking_lot::{Mutex, RwLock as PlRwLock};
use runtime::{WasmEngine, WasmInstance, WasmLinker, WasmModule, WasmStore};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::db::DbPool;
use event_bus::{Event, EventBus};
use permissions::PermissionChecker;
pub use tentaflow_protocol::{AppFamily, AppGroup};

// =============================================================================
// Stale konfiguracyjne
// =============================================================================

/// Fuel for every guest call (on_start, panel open, action, tool), desktop and
/// mobile alike. 1G because a Notes panel open with 10 000 notes (the N3
/// budget) needs about 600M: the rows are decoded from the host's CBOR SQL
/// reply and encoded as CBOR deltas in one call. On desktop (wasmtime) the
/// epoch deadlines still cut a call on wall-clock time, so fuel only bounds
/// runaway guest work. On mobile (wasmi) the deadline is only measured, which
/// makes this fuel the one limit a looping guest call hits there.
const DEFAULT_FUEL_LIMIT: u64 = 1_000_000_000;

/// Domyslny budzet paliwa na pojedynczy service-tick (gdy manifest nie ustawia
/// `tick_fuel_budget`). 50M - fuel to NIE jest glowny anti-hang (tym jest
/// `tick_timeout_ms` przez epoch watchdog); fuel-out tylko przerywa biezacy tick
/// i refueluje nastepny. Realna praca per-tick (np. dekodowanie ~32k punktow
/// LiDAR, parsowanie, krypto) latwo przekracza dawne 5M i trapowala CICHO (bez
/// panic-hooka). 50M to ~kilka ms - wciaz mocno ograniczone dla 200ms ticka.
const DEFAULT_TICK_FUEL_BUDGET: u64 = 50_000_000;

/// Domyslny limit pamieci WASM w bajtach (256 MB)
const DEFAULT_MEMORY_LIMIT_BYTES: usize = 256 * 1024 * 1024;

/// Kod ABI on_request: odpowiedz nie zmiescila sie w buforze wyjsciowym.
/// Guest musi wtedy wpisac wymagany rozmiar (u32 LE) do out_len_ptr - host
/// dealokuje stary bufor, alokuje wymagany i powtarza on_request (ograniczone
/// proby). Lustro `ABI_OUTPUT_BUFFER_TOO_SMALL` z addon-sdk. Kod 2 zostaje
/// ogolnym bledem guesta (bez retry).
const ABI_OUTPUT_BUFFER_TOO_SMALL: i32 = 3;

/// Twardy limit rozmiaru odpowiedzi z on_request (8 MB) - spójny z limitem
/// host function `service_call` (PayloadKind::ServiceCall).
const MAX_ON_REQUEST_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// Maksymalna liczba wywolani on_request na jedno call_tool/invoke_block:
/// pierwsze + retry po OUTPUT_BUFFER_TOO_SMALL. Kolejny overflow = blad.
const MAX_ON_REQUEST_ATTEMPTS: u32 = 3;

/// Times a worker is built again when a hot update started a new pool
/// generation while it was being built.
const GENERATION_RACE_RETRIES: u32 = 3;

/// 100 ms waits a stop gives a service instance out in its tick before it
/// retires the instance (5 s).
const SERVICE_STOP_ATTEMPTS: u32 = 50;

/// Poczatkowy bufor wyjsciowy on_request - retry podnosi go do rozmiaru
/// wymaganego przez guesta, wiec to soft default, nie limit.
const INITIAL_OUTPUT_CAP: i32 = 65536;

// =============================================================================
// AddonManifest - parsowany z manifest.toml
// =============================================================================

/// Manifest addonu odczytany z manifest.toml. Mapuje kanoniczny format
/// z sekcja [addon], tablicami [[permission]], [[oauth_provider]], [[tool]],
/// [[network_rule]] oraz sekcjami [visibility], [resources], [lifecycle],
/// [config.schema]. Inne formaty (stare [permissions] z listami kategorii,
/// [[addon_permissions]], [permissions.llm]) sa odrzucane przez parser.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AddonManifest {
    pub addon_id: String,
    pub version: String,
    pub display_name: String,
    pub description: Option<String>,
    pub author: Option<String>,
    /// Platformy docelowe (puste = wszystkie)
    pub platforms: Vec<String>,
    /// Sciezka do pliku WASM wzgledem katalogu addonu
    pub wasm_file: String,
    /// Slowa kluczowe addona (PL+EN) do semantic retrieval
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Kategoria addona (np. "communication", "storage", "ai")
    pub category: Option<String>,
    /// Identyfikator ikony sprite (np. "meeting") z pola `[addon].icon`.
    pub icon: Option<String>,
    /// Runtime wykonawczy: `wasmtime` (desktop) lub `wasmi` (mobile).
    pub runtime: Option<String>,
    /// Narzedzia LLM (tool calling) z [[tool]]
    #[serde(default)]
    pub tools: Vec<ManifestTool>,
    /// Granularne uprawnienia addona z [[permission]] - jedyne zrodlo prawdy.
    #[serde(default)]
    pub declared_permissions: Vec<AddonDeclaredPermission>,
    /// Reguly sieciowe TCP/UDP z [[network_rule]]
    #[serde(default)]
    pub network_rules: Vec<ManifestNetworkRule>,
    /// Reguly disambiguation - rozstrzyganie niejednoznacznych zapytan
    #[serde(default)]
    pub disambiguation: Vec<DisambiguationRule>,
    /// Wymagania zasobow deklarowane w sekcji [resources]
    pub resources: Option<ResourceRequirements>,
    /// Sekcja [visibility] - ograniczenia widocznosci addona w GUI
    #[serde(default)]
    pub visibility: Option<AddonVisibilitySection>,
    /// Deklaracje providerow OAuth z [[oauth_provider]]
    #[serde(default)]
    pub oauth_provider: Vec<AddonOAuthProviderSection>,
    /// Identyfikator licencji addona (np. "Apache-2.0").
    pub license: Option<String>,
    /// Flaga widocznosci w katalogu "Available apps" (default true w lifecycle).
    pub show_in_catalog: Option<bool>,
    /// Sekcja [service] - gdy obecna, addon dziala w trybie ciaglym: po
    /// `start_addon` AddonManager spawnuje dedykowany tokio task ktory wola
    /// `on_tick(timestamp_ms)` co `tick_interval_ms`. Stop_addon anuluje task.
    /// `None` = klasyczny tryb request/response + event-driven (bez tickow).
    #[serde(default)]
    pub service: Option<AddonServiceSection>,
    /// Sekcja [application] - gdy obecna, addon rejestruje sie jako aplikacja
    /// widoczna w glownym menu GUI (osobno od katalogu addonow). User klika
    /// ikone w menu → GUI ladowuje route'a i renderuje UI panel addonu.
    /// `None` = addon tylko jako tool/flow block, bez wlasnego UI launchera.
    /// (Native apps: the tile routes to `native.routes[0]` instead of the
    /// CBOR panel renderer - resolved by the apps-list handler.)
    #[serde(default)]
    pub application: Option<AddonApplicationSection>,
    /// Sekcja [native] - obecna wtedy i tylko wtedy, gdy runtime = "native"
    /// (app-platform: aplikacja wkompilowana w core, bez bundle'a WASM).
    #[serde(default)]
    pub native: Option<AddonNativeSection>,
    /// Deklaracje zaleznosci od innych aplikacji z `[[uses_app]]`.
    #[serde(default)]
    pub uses_apps: Vec<UsesAppDecl>,
    /// Deklaracje zaleznosci od silnikow serwisowych z `[[uses_service]]`.
    #[serde(default)]
    pub uses_services: Vec<UsesServiceDecl>,
    /// Sekcja [storage] - deklaracja KV i SQL storage. Domyslnie `None` =
    /// KV wlaczony, SQL wylaczony (zachowanie istniejacych addonow przed F1a).
    #[serde(default)]
    pub storage: Option<manifest::StorageConfig>,
    /// Lista deklaracji aliasow AI z `[[alias]]` - przy install tworzone w
    /// globalnej tabeli `model_aliases`.
    #[serde(default)]
    pub aliases: Vec<manifest::AliasSpec>,
    /// Lista bramek prawno-biznesowych z `[[gate]]`. Wymagania `required_claims`
    /// sa interpretowane przez policy engine (F2).
    #[serde(default)]
    pub gates: Vec<manifest::GateSpec>,
    /// Deklaracje vector namespace z `[[vector_namespace]]`.
    /// F1a tylko parsuje i przechowuje; vector API stub do F1c/F2.
    #[serde(default)]
    pub vector_namespaces: Vec<manifest::VectorNamespaceSpec>,
    /// Szablony Flow z `[[flow_template]]` - opt-in install do flow-engine.
    #[serde(default)]
    pub flow_templates: Vec<manifest::FlowTemplateSpec>,
    /// Flow silnika flow_engine z `[[engine_flow]]` - rejestrowane przy install
    /// instancji jako published model o unikalnej-per-instancję nazwie
    /// (`{addon_id}:{id}`). Addon wyzwala je JAKO MODEL (RAG E2.0).
    #[serde(default)]
    pub engine_flows: Vec<manifest::EngineFlowSpec>,
    /// Custom komponenty UI z `[[ui_component]]`. Sygnatura Ed25519
    /// weryfikowana w F1c packaging tools.
    #[serde(default)]
    pub ui_components: Vec<manifest::UiComponentSpec>,
    /// Sekcja [gpu] - informacyjne wskazowki o wymaganiach GPU.
    #[serde(default)]
    pub gpu: Option<manifest::GpuInfo>,
    /// Wymagana wersja SDK (`addon.sdk_version`) jako semver range,
    /// np. `">=0.2.0"`. Walidowane przez `manifest::validate_manifest_extensions`.
    #[serde(default)]
    pub sdk_version: Option<String>,
    /// Deklaracje `[[uses_alias]]` - consumer-side dostep do aliasow innych
    /// addonow (F1a §6.6 v0.6.0 Chunk C).
    #[serde(default)]
    pub uses_aliases: Vec<manifest::UsesAliasSpec>,
    /// Deklaracje `[[uses_model]]` - consumer-side dostep do konkretnych
    /// modeli (free-form `model_id`, bez FK).
    #[serde(default)]
    pub uses_models: Vec<manifest::UsesModelSpec>,
    /// Sekcja `[publisher]` - Ed25519 public key + label wydawcy. Wymagana
    /// gdy addon deklaruje `[[ui_component]]` (signatures verify). Klucz musi
    /// byc obecny w `trusted_publishers` (DB v26) zeby install przeszedl.
    #[serde(default)]
    pub publisher: Option<manifest::PublisherInfo>,
    /// Sekcja `[runtime]` - per-addon override dla flow_runtime concurrency
    /// cap i service_call rate-limit. Pusta sekcja / brak sekcji = defaults.
    #[serde(default)]
    pub runtime_overrides: Option<manifest::RuntimeSection>,
    /// Sekcja `[robot]` - universal robot capability descriptor. Present only on
    /// robot-control addons (e.g. go2). The cross-node `RobotControl` receiver
    /// resolves the owning addon by this block and reads `[robot.safety]`.
    #[serde(default)]
    pub robot: Option<RobotManifestSection>,
    /// `[[install_step]]` - app steps the install wizard runs after the
    /// instance exists (native packages only; see `install_steps`).
    #[serde(default)]
    pub install_steps: Vec<install_steps::InstallStepSpec>,
    /// `[[process_form]]` - forms a BPMN process may steer (`process_forms`).
    #[serde(default)]
    pub process_forms: Vec<process_forms::ProcessForm>,
    /// `[local_capabilities] declarations` - the `LocalAction` kinds the
    /// addon's panels may use ([B] §10.3.1). `None` = no table: every kind
    /// that needs no admin approval. See `permissions::approved_local_kinds`.
    #[serde(default)]
    pub local_capabilities: Option<Vec<permissions::LocalActionKind>>,
    /// `[[local_table]]` - tables of the addon's SQL database that are never
    /// replicated: writes to them are not captured, and a replicated write
    /// naming one is refused.
    #[serde(default)]
    pub local_tables: Vec<String>,
    /// `[[collab_store]]` - the addon's collaboratively edited documents,
    /// whose updates only Core writes (see `crate::collab`).
    #[serde(default)]
    pub collab_store: Option<crate::collab::CollabStoreDecl>,
    /// `[[file_store]]` - stores of files whose metadata and bytes only Core
    /// writes (see `crate::addon::files`).
    #[serde(default)]
    pub file_stores: Vec<crate::addon::files::FileStoreDecl>,
    /// Knowledge ids are local to the installed instance.
    #[serde(default)]
    pub knowledge_sources: Vec<String>,
}

/// `[robot]` manifest section - marks an addon as a robot controller and carries
/// the movement safety envelope the cross-node control receiver enforces. Only
/// the fields the receiver needs are modeled; the Robots-app discovery fields
/// (capabilities, connection params) are not parsed here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RobotManifestSection {
    /// `true` when this addon controls a robot. Receiver treats a `[robot]`
    /// section as authoritative; this is the explicit confirmation flag.
    #[serde(default)]
    pub controls_robot: bool,
    /// Robot kind ("quadruped", "drone", ...). Informational for the receiver.
    #[serde(default)]
    pub kind: Option<String>,
    /// Movement safety envelope - the receiver clamps commanded velocity to
    /// `max_linear_mps`. Absent → fall back to the protocol ceiling.
    #[serde(default)]
    pub safety: Option<RobotSafetySection>,
}

/// `[robot.safety]` - the velocity ceiling the controller enforces.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RobotSafetySection {
    /// Max commanded linear velocity (normalized -1..1). The cross-node receiver
    /// uses this to clamp `Move` before dispatch.
    #[serde(default)]
    pub max_linear_mps: Option<f64>,
    #[serde(default)]
    pub max_yaw_rps: Option<f64>,
    #[serde(default)]
    pub require_estop_clear: Option<bool>,
}

/// `[application]` manifest section - registers the addon as a user-facing
/// application in the "My applications" launcher. The addon must render
/// `entry_panel` via `ui_render` so the host can serve it when the user
/// clicks the tile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddonApplicationSection {
    /// Panel id served on tile click. Must be rendered by the addon through
    /// `ui_render` with this exact `panel_id`.
    pub entry_panel: String,
    /// Application title shown in sidebar / tile (e.g. "TentaVision").
    pub title: String,
    /// Icon name from the TentaFlow icon library (e.g. "video", "camera").
    pub icon: String,
    /// Short description shown under the tile in "All applications".
    #[serde(default)]
    pub description: String,
    /// Sort order in "My applications" (lower = higher). Default 100.
    #[serde(default = "default_app_sort_order")]
    pub sort_order: i32,
    /// i18n key for the tile title - native apps localize the launcher via
    /// www/i18n; the frontend prefers the key and falls back to `title`.
    #[serde(default)]
    pub title_key: Option<String>,
    /// i18n key for the tile description (native apps only).
    #[serde(default)]
    pub description_key: Option<String>,
    /// How the dashboard lays the addon out (`[application] layout`). Read
    /// before the panel shell exists, which is why it is a manifest hint and
    /// not part of `PanelShell`.
    #[serde(default)]
    pub layout: AppLayout,
    /// Among which applications it is shown: `daily`, `data` or `models`.
    #[serde(default)]
    pub group: AppGroup,
    /// What it is about, which gives its picture a color: `work`, `thinking`,
    /// `data` or `flows`.
    #[serde(default)]
    pub family: AppFamily,
}

/// `[application] layout`: `default` keeps the dashboard's padded page,
/// `workspace` gives the addon the whole main area and leaves scrolling to
/// its own panels.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppLayout {
    #[default]
    Default,
    Workspace,
}

impl AppLayout {
    /// How it goes over the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Workspace => "workspace",
        }
    }
}

fn default_app_sort_order() -> i32 {
    100
}

/// Runtime id marking a package as a NATIVE core application (app-platform):
/// no wasm bundle, dispatch handlers live in core, the `[application]` tile
/// routes to a frontend Router screen instead of the addon panel renderer.
pub const NATIVE_RUNTIME: &str = "native";

impl AddonManifest {
    /// True for packages compiled into core (`runtime = "native"`). Every
    /// WASM-only code path (bundle load, language adapter, fuel limits) must
    /// stay unreachable for these.
    pub fn is_native(&self) -> bool {
        self.runtime.as_deref() == Some(NATIVE_RUNTIME)
    }

    /// Whether the addon runs a background service tick while enabled.
    pub fn runs_service(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|s| s.enabled && s.tick_interval_ms.is_some_and(|i| i > 0))
    }
}

/// `[native]` manifest section - required when `[addon].runtime = "native"`.
/// Native packages reuse the whole addon platform (catalog, instances,
/// permission matrix, visibility) but are compiled into core.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddonNativeSection {
    /// One instance globally (fleet-wide). Multi-instance apps (Chat) set false.
    #[serde(default)]
    pub singleton: bool,
    /// Frontend Router screen ids owned by this app (an app may register more
    /// than one screen - e.g. meeting + meeting-live).
    pub routes: Vec<String>,
    /// SQLite file name for per-instance content, created by `native_init`
    /// under the instance data dir. `None` = the app keeps no own database.
    #[serde(default)]
    pub db_file: Option<String>,
    /// i18n namespace for `*_key` fields (5-locale parity in www/i18n).
    #[serde(default)]
    pub i18n_namespace: Option<String>,
    /// The app keeps system-level activity running while disabled (TentaNas:
    /// shares/targets/schedules keep serving). Admin GUI states this at the
    /// toggle so disable is never mistaken for a full stop.
    #[serde(default)]
    pub background_on_disable: bool,
    /// "stop" (default): disable rejects every request. "drain": disable
    /// rejects NEW sessions/operations while running ones finish (Meeting Bot
    /// must never kill a bot mid-meeting); uninstall always force-stops.
    #[serde(default = "default_disable_semantics")]
    pub disable_semantics: String,
}

fn default_disable_semantics() -> String {
    "stop".to_string()
}

impl AddonNativeSection {
    /// Structural validation; reason strings are static for log correlation.
    pub fn validate(&self) -> anyhow::Result<()> {
        use regex::Regex;
        use std::sync::OnceLock;
        static ROUTE_RX: OnceLock<Regex> = OnceLock::new();
        static NS_RX: OnceLock<Regex> = OnceLock::new();
        let route_rx =
            ROUTE_RX.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9_-]*$").expect("static regex"));
        let ns_rx = NS_RX.get_or_init(|| Regex::new(r"^[a-z0-9_]+$").expect("static regex"));

        if self.routes.is_empty() {
            bail!("native.routes must list at least one screen id");
        }
        let mut seen = std::collections::HashSet::new();
        for route in &self.routes {
            if route.is_empty() || route.len() > 64 || !route_rx.is_match(route) {
                bail!("native.routes entry '{route}' invalid (want ^[a-z0-9][a-z0-9_-]*$, <=64)");
            }
            if !seen.insert(route) {
                bail!("native.routes entry '{route}' duplicated");
            }
        }
        if let Some(db) = &self.db_file {
            // The file lands inside the instance data dir - a separator or a
            // parent hop would escape the containment the platform guarantees.
            if db.is_empty()
                || db.len() > 128
                || db.contains('/')
                || db.contains('\\')
                || db.contains("..")
            {
                bail!("native.db_file must be a bare file name (no separators, no '..')");
            }
        }
        if let Some(ns) = &self.i18n_namespace {
            if ns.is_empty() || ns.len() > 64 || !ns_rx.is_match(ns) {
                bail!("native.i18n_namespace invalid (want ^[a-z0-9_]+$, <=64)");
            }
        }
        if self.disable_semantics != "stop" && self.disable_semantics != "drain" {
            bail!(
                "native.disable_semantics must be 'stop' or 'drain' (got '{}')",
                self.disable_semantics
            );
        }
        Ok(())
    }
}

/// `[[uses_app]]` - declared dependency on another app package. The consumer
/// must degrade gracefully (`AppUnavailable`) when the target is disabled or
/// uninstalled; the uninstall dialog lists dependents from these declarations.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsesAppDecl {
    pub package_id: String,
    #[serde(default)]
    pub optional: bool,
}

/// `[[uses_service]]` - declared dependency on a deployable service engine
/// from the Services catalog (e.g. Meeting Bot needs the `teams-bot` engine).
/// Installing the app does not deploy the engine; a missing deployment shows
/// as `AppUnavailable` with a "deploy the engine" pointer in app details.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsesServiceDecl {
    pub engine_id: String,
    #[serde(default)]
    pub optional: bool,
}

impl AddonApplicationSection {
    /// Structural validation. Rejects malformed `entry_panel`, oversize titles,
    /// invalid icon names and out-of-range sort orders. Reason strings are
    /// static so audit and install logs can correlate on them.
    pub fn validate(&self) -> anyhow::Result<()> {
        use regex::Regex;
        use std::sync::OnceLock;
        static PANEL_RX: OnceLock<Regex> = OnceLock::new();
        static ICON_RX: OnceLock<Regex> = OnceLock::new();
        let panel_rx =
            PANEL_RX.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9_-]*$").expect("static regex"));
        let icon_rx =
            ICON_RX.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]*$").expect("static regex"));

        if self.entry_panel.is_empty() || self.entry_panel.len() > 64 {
            bail!(
                "application.entry_panel length {} out of range 1..=64",
                self.entry_panel.len()
            );
        }
        if !panel_rx.is_match(&self.entry_panel) {
            bail!("application.entry_panel invalid format");
        }
        let title_len = self.title.chars().count();
        if !(1..=60).contains(&title_len) {
            bail!("application.title length {} out of range 1..=60", title_len);
        }
        let icon_len = self.icon.chars().count();
        if !(1..=40).contains(&icon_len) {
            bail!("application.icon length {} out of range 1..=40", icon_len);
        }
        if !icon_rx.is_match(&self.icon) {
            bail!("application.icon invalid format");
        }
        if !(0..=10_000).contains(&self.sort_order) {
            bail!(
                "application.sort_order {} out of range 0..=10000",
                self.sort_order
            );
        }
        Ok(())
    }
}

/// Sekcja [service] manifestu - deklaracja trybu ciaglego addonu.
/// Wymagane dla addonow ktore musza pracowac 24/7 (analiza wideo z kamer,
/// monitoring sieci, background sync) zamiast czekac na request/event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonServiceSection {
    /// Czy service ma byc uruchamiany. Default `true` gdy sekcja istnieje
    /// (admin moze szybko wylaczyc bez usuwania sekcji).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Interwal miedzy wywolaniami `on_tick`, w ms. `0` lub `None` = brak
    /// tickow (service tylko reaguje na eventy przez `on_event`, persistent
    /// instance daje wlasciwosc trzymania stanu miedzy eventami).
    #[serde(default)]
    pub tick_interval_ms: Option<u64>,
    /// Budzet paliwa na pojedynczy tick. `None` = `DEFAULT_TICK_FUEL_BUDGET`.
    /// Fuel to NIE jest glowny anti-hang (tym jest `tick_timeout_ms` przez
    /// epoch watchdog) - fuel-out tylko przerywa BIEZACY tick i refueluje
    /// nastepny, wiec moze byc hojny. Domyslnie 50M, bo realna praca per-tick
    /// (dekodowanie danych/parsowanie/krypto) latwo przekracza kilka M, a
    /// fuel-out trapuje BEZ panic-hooka (cichy, mylacy crash).
    #[serde(default)]
    pub tick_fuel_budget: Option<u64>,
    /// Hard deadline na pojedynczy tick w ms. Watchdog thread po wygasnieciu
    /// wola `engine.increment_epoch()` - guest dostaje trap nawet jesli paliwo
    /// jeszcze jest (np. addon zablokowany w host_function long-poll).
    /// `None` = brak deadline, wystarczy fuel limit.
    #[serde(default)]
    pub tick_timeout_ms: Option<u64>,
}

/// Sekcja [visibility] manifestu - kontrola widocznosci addona w GUI.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AddonVisibilitySection {
    #[serde(default)]
    pub admin_only: bool,
    #[serde(default)]
    pub default_groups: Vec<String>,
    /// Domyslna widocznosc w katalogu "Available apps" (default true).
    #[serde(default)]
    pub show_in_catalog: Option<bool>,
}

/// Deklaracja providera OAuth w manifescie ([[oauth_provider]]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonOAuthProviderSection {
    pub id: String,
    pub display_name: String,
    pub authorize_url: String,
    pub token_url: String,
    #[serde(default)]
    pub revoke_url: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Tryb uwierzytelnienia: "global"|"individual"|"none"
    pub mode: String,
    #[serde(default = "default_true")]
    pub pkce: bool,
}

fn default_true() -> bool {
    true
}
fn default_risk() -> String {
    "low".to_string()
}

/// Wymagania zasobow deklarowane w sekcji [resources] manifestu addonu.
/// Jesli podane, nadpisuja domyslne limity z tabeli addon_resource_limits przy instalacji.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResourceRequirements {
    /// Calkowity limit storage w MB
    pub storage_total_mb: Option<u64>,
    /// Limit pojedynczej wartosci storage w MB
    pub storage_value_mb: Option<u64>,
    /// Calkowity limit document/blob store (RAG E1.3) w MB. 0/None = bez limitu.
    pub document_storage_mb: Option<u64>,
    /// Limit tokenow LLM na minute
    pub llm_tokens_per_minute: Option<u64>,
    /// Limit requestow HTTP na minute
    pub http_requests_per_minute: Option<u64>,
    /// Limit pamieci RAM w MB
    pub memory_mb: Option<u64>,
    /// Limit paliwa WASM per wywolanie (0 = domyslny 10M instrukcji)
    pub fuel_limit: Option<u64>,
}

/// Definicja narzedzia w sekcji [[tool]] - id, display_name, opis + lista
/// parametrow z [[tool.parameter]]. `parameters_schema` jest skladane do
/// JSON Schema przez parser (tool_dispatch/host functions wymagaja tej formy).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestTool {
    /// Identyfikator narzedzia (stabilny, uzywany przez LLM function calling)
    pub name: String,
    /// Opis widoczny dla LLM
    pub description: String,
    /// JSON Schema zbudowany z parametrow - host functions uzywaja go bezposrednio
    pub parameters_schema: serde_json::Value,
    /// Opcjonalny schemat wyniku
    pub return_schema: Option<serde_json::Value>,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Deklaracja, ze wywolanie nie zmienia stanu addonu ani niczego poza nim.
    ///
    /// Tylko takie narzedzie wolno uruchomic rownolegle z innym wywolaniem tej
    /// samej tury. Domyslnie `false`, bo dla dowolnego addonu nie da sie tego
    /// zalozyc - `notes.create` wywolane piec razy naraz to piec notatek w
    /// nieokreslonej kolejnosci. Deklaruje autor addonu, ktory jako jedyny wie,
    /// co jego narzedzie robi.
    #[serde(default)]
    pub read_only: bool,
}

/// Parametr narzedzia z [[tool.parameter]] - skladany do `parameters_schema`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestToolParameter {
    pub name: String,
    /// Typ parametru w JSON Schema: "string"|"number"|"boolean"|"array"|"object"
    pub param_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
}

/// Regula disambiguation - rozstrzyganie niejednoznacznych zapytan
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisambiguationRule {
    pub trigger: Vec<String>,
    pub prefer: String,
    pub over: String,
    pub when: String,
}

/// Regula sieciowa TCP/UDP deklarowana w manifescie addonu ([[network_rules]])
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestNetworkRule {
    /// Unikalny identyfikator reguly (np. "redis-main", "mqtt-broker")
    pub id: String,
    /// Protokol: "tcp" lub "udp"
    pub protocol: String,
    /// Host docelowy (np. "redis.internal", "192.168.1.100")
    pub host: String,
    /// Port docelowy
    pub port: u16,
    /// Opis reguly widoczny w panelu administracyjnym
    pub description: Option<String>,
    /// Czy regula jest wymagana do dzialania addonu
    pub required: bool,
}

/// Granularne uprawnienie deklarowane przez addon w [[permission]].
/// Id zgodne z konwencja host-function (np. "storage.read", "http.request",
/// "llm.generate") lub domenowe (np. "teams.join_meeting").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonDeclaredPermission {
    /// Unikalny identyfikator uprawnienia
    pub id: String,
    /// Nazwa wyswietlana w panelu administracyjnym (angielski)
    pub display_name: String,
    /// Krotki opis uprawnienia (angielski)
    pub description: String,
    /// Poziom ryzyka uprawnienia: "low"|"medium"|"high"|"critical"
    #[serde(default = "default_risk")]
    pub risk: String,
    /// i18n key for the permission name - native apps localize the matrix
    /// through www/i18n (5-locale parity); WASM addons keep literal strings.
    #[serde(default)]
    pub display_name_key: Option<String>,
    /// i18n key for the permission description (native apps only).
    #[serde(default)]
    pub description_key: Option<String>,
    /// Grant seeded into `addon_permission_defaults` at install: "allow"|"deny".
    /// `allow` is for everybody with an account; a module names the `roles`
    /// instead.
    #[serde(rename = "default", default = "default_perm_grant")]
    pub default_grant: String,
    /// The ready roles that have this permission from the start, by their keys
    /// (`auth::ready_roles`). An administrator changes it like any other entry
    /// of a group.
    #[serde(default)]
    pub roles: Vec<String>,
}

fn default_perm_grant() -> String {
    "deny".to_string()
}

// =============================================================================
// ToolDefinition - opis narzedzia dla LLM
// =============================================================================

/// Definicja narzedzia zarejestrowanego przez addon (dla LLM function calling)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub addon_id: String,
    /// Pakiet, z ktorego pochodzi instancja `addon_id`. Instancja nazywa sie
    /// `{package_id}-{8 hex}`, wiec sam `addon_id` jest per-instalacja losowy -
    /// allowlista agenta moze dzieki temu wskazac pakiet zamiast instancji.
    pub package_id: String,
    pub tool_name: String,
    pub description: String,
    pub parameters_schema: serde_json::Value,
    pub return_schema: Option<serde_json::Value>,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Carried from the manifest: the tool declares it changes no state, so the
    /// harness may run it alongside other calls from the same turn.
    #[serde(default)]
    pub read_only: bool,
}

// =============================================================================
// AddonState - stan przechowywany w Wasmtime Store
// =============================================================================

/// §2.5 - provenance of the CALL currently running on a pooled worker.
///
/// Workers are reused between callers, so this is rewritten PER CALL exactly
/// like `user_id` / `is_system_call` in `take_idle_instance`. A stale value
/// would report the previous caller's origin, which is the same class of bug
/// the identity rewrite exists to prevent.
///
/// It answers "what made core re-enter itself through this addon". A tool a
/// user invoked is `Addon`; the SAME tool fired by the Admin Scheduler is
/// `Scheduler`, because nobody typed anything - a job did. `actor` names the
/// core component behind a non-addon origin (the scheduler job); `None` leaves
/// the addon instance itself as the actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonCallProvenance {
    pub origin: crate::flow_engine::dispatcher::FlowOrigin,
    pub actor: Option<crate::flow_engine::dispatcher::FlowActor>,
    /// Correlation id of the run the call belongs to (TB-02). `bus_publish_v1`
    /// stamps it on records that carry no `correlation-id` header of their
    /// own; `None` makes the host mint one per record.
    pub correlation_id: Option<String>,
    /// The flow run this call is made on behalf of (an `addon.*` block), whose
    /// origin the call carries. A model call it makes belongs to that run: it is
    /// recorded as a child step of it, never as a run of its own.
    pub parent: Option<crate::flow_engine::dispatchers::ParentRun>,
    /// The browser connection and panel a UI-driven call paints (an action or
    /// a panel open). `None` for every other call - ticks, events, tools - whose
    /// UI messages go to every tab of the call's user that has the panel open.
    pub ui: Option<ui_session::UiCallStamp>,
    /// When the call started in the order of UI intent completions. A UI
    /// message of a call without `ui` is stamped, per tab, with the last intent
    /// completed by then - an action finishing while the call still runs did
    /// not shape the data the call read.
    pub started_at: ui_session::CompletionMark,
    /// Tells this call's collection chunks from another call's.
    pub call: ui_session::CallId,
    /// Background calls can publish windows too, without a UI lane ticket.
    background_store: std::sync::OnceLock<u64>,
    meeting_grant: Option<std::sync::Arc<MeetingGrant>>,
    /// The person the call works for. Only a worker lent to a call has one. A tick, an event or
    /// a start of the addon runs under the identity of the user who started it and is still
    /// nobody's request.
    behalf: Option<crate::compliance::governance::jobs::Behalf>,
    /// The code generation of the module the worker runs. It stays with the
    /// worker across callers and background work, so a shell sent from a job
    /// or `render_to` is checked against the code that produced it.
    pub code_generation: u64,
}

/// The addon behind a call of a model and the person it works for, both as Core established them
/// for the running call. It opens nothing: access follows the identity of the call itself, and a
/// person who is no longer a member only gets the model refused.
#[derive(Debug, Clone)]
pub struct AddonCaller {
    addon: String,
    behalf: Option<crate::compliance::governance::jobs::Behalf>,
}

impl AddonCaller {
    /// Names the addon as the one making the calls of `line`. Work done for a run stays the
    /// run's; on its own the addon works for the person of the call.
    pub(crate) fn mark(&self, line: &mut crate::compliance::governance::jobs::Lineage) {
        line.performer = Some(crate::flow_engine::dispatcher::FlowActor::addon(
            self.addon.as_str(),
        ));
        if !line.guest {
            line.behalf.clone_from(&self.behalf);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MeetingGrant {
    addon: String,
    org: String,
    owner: String,
    note: String,
    readers: std::collections::BTreeSet<String>,
}

impl AddonCallProvenance {
    /// The same call on a worker running code generation `code_generation`.
    pub fn for_code(mut self, code_generation: u64) -> Self {
        self.code_generation = code_generation;
        self
    }

    /// An addon block executing inside a flow run of `origin`: the call is that
    /// run's, so a bus flow stays a bus call and a chat flow stays a chat call.
    pub fn nested(parent: crate::flow_engine::dispatchers::ParentRun) -> Self {
        Self {
            origin: parent.origin,
            actor: None,
            correlation_id: None,
            parent: Some(parent),
            ui: None,
            started_at: ui_session::CompletionMark::now(),
            call: ui_session::CallId::next(),
            background_store: std::sync::OnceLock::new(),
            meeting_grant: None,
            behalf: None,
            code_generation: 0,
        }
    }

    /// An addon acting on its own behalf - the shape of every ordinary tool
    /// call and of a worker that has not been lent out yet.
    pub fn addon() -> Self {
        Self {
            origin: crate::flow_engine::dispatcher::FlowOrigin::Addon,
            actor: None,
            correlation_id: None,
            parent: None,
            ui: None,
            started_at: ui_session::CompletionMark::now(),
            call: ui_session::CallId::next(),
            background_store: std::sync::OnceLock::new(),
            meeting_grant: None,
            behalf: None,
            code_generation: 0,
        }
    }

    /// A call the dashboard made for one panel of one connection.
    pub fn ui(stamp: ui_session::UiCallStamp) -> Self {
        Self {
            call: stamp.ticket.call(),
            ui: Some(stamp),
            ..Self::addon()
        }
    }

    /// Ties the call to the correlation chain of the run that made it.
    pub fn with_correlation_id(mut self, correlation_id: Option<String>) -> Self {
        self.correlation_id = correlation_id;
        self
    }

    /// An Admin Scheduler tick firing an addon tool. The actor is the JOB, not
    /// the addon: `scheduled_jobs.id` is what an operator can look up, and the
    /// addon is already named by `addon_id`.
    pub fn scheduler(job_id: impl Into<String>) -> Self {
        Self {
            origin: crate::flow_engine::dispatcher::FlowOrigin::Scheduler,
            actor: Some(crate::flow_engine::dispatcher::FlowActor::system_component(
                job_id,
            )),
            correlation_id: None,
            parent: None,
            ui: None,
            started_at: ui_session::CompletionMark::now(),
            call: ui_session::CallId::next(),
            background_store: std::sync::OnceLock::new(),
            meeting_grant: None,
            behalf: None,
            code_generation: 0,
        }
    }

    /// A BPMN Service task running an addon tool. The actor is the invocation
    /// (`stable_request_id`), which an operator can look up in the process
    /// history; the addon is already named by `addon_id`.
    pub fn process(request_id: impl Into<String>) -> Self {
        Self {
            origin: crate::flow_engine::dispatcher::FlowOrigin::Process,
            actor: Some(crate::flow_engine::dispatcher::FlowActor::system_component(
                request_id,
            )),
            correlation_id: None,
            parent: None,
            ui: None,
            started_at: ui_session::CompletionMark::now(),
            call: ui_session::CallId::next(),
            background_store: std::sync::OnceLock::new(),
            meeting_grant: None,
            behalf: None,
            code_generation: 0,
        }
    }

    /// The same call made under the account of `user`: it is their request unless the entry
    /// point said otherwise.
    pub(crate) fn on_behalf_of(mut self, user: Option<&str>) -> Self {
        use crate::compliance::governance::jobs::Behalf;
        self.behalf = self
            .behalf
            .or_else(|| user.map(|user| Behalf::Request(user.to_owned())));
        self
    }

    /// The same call with the reason the entry point has for working under an account.
    pub(crate) fn working_for(
        mut self,
        behalf: Option<crate::compliance::governance::jobs::Behalf>,
    ) -> Self {
        self.behalf = behalf;
        self
    }

    /// For whom goes on what this call leaves running after it returns. Such work has no user of
    /// its own, and without this a person's request would end up as the addon's own work.
    pub(crate) fn lasting_behalf(&self) -> Option<crate::compliance::governance::jobs::Behalf> {
        use crate::compliance::governance::jobs::Behalf;
        let Some(work) = self.parent.as_ref().and_then(|parent| parent.work()) else {
            return self.behalf.clone();
        };
        let party = work.lineage.initiator.as_ref();
        match party.and_then(|party| party.user_id()) {
            Some(user) => Some(Behalf::Request(user.to_owned())),
            // The run itself was started by an addon.
            None => work.lineage.behalf.clone(),
        }
    }

    /// How the evidence of the models `addon_id` calls names it.
    pub(crate) fn caller(&self, addon_id: &str) -> AddonCaller {
        AddonCaller {
            addon: addon_id.to_owned(),
            behalf: self.behalf.clone(),
        }
    }

    /// The actor host functions stamp: the named component when there is one,
    /// otherwise the addon instance itself.
    pub fn actor_for(&self, addon_id: &str) -> crate::flow_engine::dispatcher::FlowActor {
        self.actor
            .clone()
            .unwrap_or_else(|| crate::flow_engine::dispatcher::FlowActor::addon(addon_id))
    }
}

/// The organization a worker serves: its own, or the default one for a
/// worker started without one (at boot).
pub(crate) fn worker_org(org_id: Option<&str>) -> &str {
    org_id.unwrap_or(crate::services::org::DEFAULT_ORG_ID)
}

/// The `on_request` input: a `ToolRequest` in CBOR. Only a process-driven
/// call carries `idempotency_key`.
fn tool_request_bytes(
    tool_name: &str,
    params: tentaflow_sdk_spec::CborMap,
    user_id: &str,
    idempotency_key: Option<&str>,
) -> Result<Vec<u8>> {
    minicbor::to_vec(tentaflow_sdk_spec::ToolRequest {
        tool: tool_name.to_owned(),
        params,
        user_id: user_id.to_owned(),
        idempotency_key: idempotency_key.map(str::to_owned),
    })
    .map_err(|e| anyhow::anyhow!("encode ToolRequest: {e}"))
}

/// Tool params a JSON caller (an LLM tool call, a scheduler payload, a job)
/// passes: an object, or `null` for none. Anything else has no named params.
fn tool_params_from_json(params: &serde_json::Value) -> Result<tentaflow_sdk_spec::CborMap> {
    use tentaflow_sdk_spec::protocol::value_json::json_to_value;
    match params {
        serde_json::Value::Null => Ok(tentaflow_sdk_spec::CborMap::default()),
        serde_json::Value::Object(object) => object
            .iter()
            .map(|(key, value)| {
                json_to_value(value)
                    .map(|value| (key.clone(), value))
                    .map_err(|e| anyhow::anyhow!("tool param '{key}': {e}"))
            })
            .collect::<Result<_>>()
            .map(tentaflow_sdk_spec::CborMap),
        _ => bail!("tool params must be a JSON object or null"),
    }
}

/// The reply of `on_request` for a JSON consumer (the LLM, a flow block, the
/// scheduler). A reply holding bytes has no JSON form and fails the call.
fn tool_result_to_json(result: &tentaflow_sdk_spec::Value) -> Result<serde_json::Value> {
    tentaflow_sdk_spec::protocol::value_json::value_to_json(result)
        .map_err(|e| anyhow::anyhow!("addon reply has no JSON form: {e}"))
}

/// Stan addonu przechowywany w WASM Store - dostepny z host functions
pub struct AddonState {
    pub addon_id: String,
    pub instance_id: String,
    pub user_id: Option<String>,
    /// F2 P1.b - owning organization for this addon instance. Threaded through
    /// audit emits and per-org filesystem sandbox paths. `None` for system /
    /// boot starts that pre-date a real org context (treated as `org-default`
    /// by downstream consumers).
    pub org_id: Option<String>,
    pub db: DbPool,
    pub permissions: Vec<String>,
    pub event_bus: Arc<EventBus>,
    pub permission_checker: Arc<PermissionChecker>,
    /// Pozostale paliwo (fuel) - do resource limiting
    pub fuel_consumed: u64,
    /// CR-006: Flaga systemowego wywolania - omija sprawdzanie user_id w check_permission
    pub is_system_call: bool,
    /// §2.5 - see [`AddonCallProvenance`]. Rewritten per call alongside
    /// `user_id` / `is_system_call`; host functions that re-enter core (llm,
    /// stt, ingest, document parse) stamp the work they start with it.
    pub call_provenance: AddonCallProvenance,
    /// K2: In-memory rate limiter - unika zapytan COUNT(*) na audit_log
    pub rate_limiter: Option<Arc<rate_limiter::AddonRateLimiter>>,
    /// Menedzer polaczen sieciowych TCP/UDP (proxy dla addonow)
    pub net_manager: Arc<Mutex<host_functions::network::NetworkConnectionManager>>,
    /// Cipher do szyfrowania/deszyfrowania sekretow w settings DB
    pub settings_cipher: Arc<crate::crypto::SettingsCipher>,
    /// Manifest addonu - potrzebny do walidacji regul sieciowych
    pub manifest: Arc<AddonManifest>,
    /// Limit pamieci WASM w bajtach
    pub memory_limit: usize,
    /// Router do routowania requestow LLM (ustawiany po inicjalizacji)
    pub router: Option<Arc<crate::routing::router::Router>>,
    /// Per-account mutex map used to serialize OAuth refresh_token calls.
    pub oauth_refresh_guard: Arc<oauth_refresh_guard::OAuthRefreshGuard>,
    /// Limiter zasobow wasmi (iOS/Android) - pole uzywane przez Store::limiter()
    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub store_limits: wasmi::StoreLimits,
    /// WASI preview1 context for wasmtime (Desktop/Router). Addons compiled
    /// to `wasm32-wasip1` import `wasi_snapshot_preview1::{environ_get,
    /// fd_write, proc_exit, random_get}` through Rust stdlib (panic handler,
    /// allocator init, getrandom). Without a wired WASI linker addons fail
    /// to instantiate; `wasmtime_wasi::p1::add_to_linker_sync` in
    /// `runtime_wasmtime::create_linker` provides the implementations.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub wasi: wasmtime_wasi::p1::WasiP1Ctx,
}

impl AddonState {
    /// Stabilny klucz izolacji storage KV - ODPIĘTY od `instance_id` WASM, więc
    /// pula wielu wymiennych instancji obsługujących ten sam zakres widzi te same
    /// dane (a restart procesu nie gubi storage, jak działo się gdy kluczem był
    /// losowy uuid instancji). Zakres z manifestu: `org` (współdzielony w
    /// organizacji - domyślny, np. TentaVision) albo `user` (per użytkownik).
    /// Wartość trafia do kolumny `addon_storage.instance_id` oraz pola
    /// `instance_id` protokołu storage-proxy - te nazwy pozostają, ale niosą
    /// teraz klucz zakresu (deterministyczny → poprawny przy replikacji synca).
    pub fn storage_scope_key(&self) -> String {
        let org = self
            .org_id
            .clone()
            .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
        let user_scoped = self
            .manifest
            .storage
            .as_ref()
            .map(|s| s.is_user_scoped())
            .unwrap_or(false);
        if user_scoped {
            format!("{org}::user::{}", self.user_id.clone().unwrap_or_default())
        } else {
            org
        }
    }
}

// =============================================================================
// AddonInstance - uruchomiona instancja addonu WASM
// =============================================================================

/// The principal an instance's own background work runs as: its ticks and
/// the events it subscribed to. That is the user the addon was started for
/// (`start_addon`), or the system for a boot start - fixed when the instance
/// is built, never the caller a pooled worker served last. The service tick
/// relies on it: its UI messages reach the tabs of the user who started the
/// service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundPrincipal {
    pub user_id: Option<String>,
    pub system: bool,
}

impl BackgroundPrincipal {
    /// The identity a start for `user_id` runs under (`None` = system start).
    fn started_for(user_id: &Option<String>) -> Self {
        Self {
            user_id: user_id.clone(),
            system: user_id.is_none(),
        }
    }

    /// The addon itself in the organization of the worker it is given to:
    /// a worker no start of its organization stands behind runs its
    /// background work (events it subscribed to, from whichever call built
    /// it) as this, never as the caller that built it. The worker's
    /// organization bounds what it reaches; UI messages of background work
    /// without a user reach nobody.
    fn org_system() -> Self {
        Self::started_for(&None)
    }
}

impl AddonState {
    /// The addon as the evidence of its model calls names it.
    pub(crate) fn caller(&self) -> AddonCaller {
        self.call_provenance.caller(&self.addon_id)
    }

    /// Gives the state the identity of background work about to start (or of
    /// an idle worker): the instance's background principal and an addon
    /// provenance stamped now. A pooled worker otherwise keeps the user,
    /// system flag and UI stamp of the call it served last, and a tick or
    /// event would act - and paint the tabs of - that caller.
    pub fn enter_background(&mut self, principal: &BackgroundPrincipal) {
        self.user_id = principal.user_id.clone();
        self.is_system_call = principal.system;
        self.call_provenance =
            AddonCallProvenance::addon().for_code(self.call_provenance.code_generation);
    }
}

const POOL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Pojedyncza uruchomiona instancja addonu WASM
pub struct AddonInstance {
    pub addon_id: String,
    pub instance_id: String,
    pub user_id: Option<String>,
    pub store: WasmStore<AddonState>,
    pub instance: WasmInstance,
    /// Identity of the embedded server whose bytes actually compiled for this worker.
    pub server_bundle: Option<&'static bundled::BundledAddon>,
    /// Language-specific export name mapping (Rust / .NET / Python).
    pub language_adapter: Box<dyn runtime::LanguageAdapter>,
    /// See [`BackgroundPrincipal`].
    pub background: BackgroundPrincipal,
    /// Pool generation of the addon when this worker was built (see
    /// `AddonManager::pool_generations`). A worker of an older generation
    /// returns to no pool.
    generation: u64,
    /// Whether this worker is counted against the pool cap of its
    /// generation (`AddonManager::instance_total`). Only a counted worker
    /// leaves the count, and only the count of its own generation.
    counted: bool,
    /// Built for the call that holds it and not lent before: its `on_start`
    /// ran for that call. Cleared when the worker is taken from the pool.
    fresh: bool,
}

/// The current pool generation of `addon_id`.
fn current_generation(generations: &Mutex<HashMap<String, PoolGeneration>>, addon_id: &str) -> u64 {
    generations.lock().get(addon_id).map_or(0, |g| g.number)
}

/// One generation of an addon's pool (see `AddonManager::pool_generations`).
#[derive(Default)]
struct PoolGeneration {
    number: u64,
    /// The pool generation the addon's current code started in: raised by a
    /// runtime swap (`advance_generation`), kept by a stop, which renumbers
    /// the pool without changing its code. A UI call pins it at admission.
    code_since: u64,
    /// The pool is keyed by organization: a worker serves only the
    /// organization it was built for, and each organization that started the
    /// addon in this generation has its starter here, fixed by its first
    /// start and dropped with the generation. Workers built later for that
    /// organization take it from here: the idle list can be empty while every
    /// worker is lent out (a long export beside a tick), and a worker built
    /// then would otherwise run its system calls as nobody, refused for good.
    starters: HashMap<String, Starter>,
    /// Organizations whose runtime activation (durable state, aliases,
    /// collab store) ran in this generation (`AddonManager::activate_for_org`).
    activated: std::collections::HashSet<String>,
    /// Service instances a stop gave up waiting for while their tick ran:
    /// the stop already took them out of the registries and the count, so
    /// the tick's return stops them instead of pooling them
    /// (`AddonManager::pool_return`). Kept across generations: the return
    /// removes the entry. While one is out, no tick of its organization
    /// runs (`AddonManager::call_tick_static`).
    retired: HashMap<String, RetiredService>,
}

/// A service instance [`PoolGeneration::retired`] holds out of the pool.
struct RetiredService {
    org: String,
    since: std::time::Instant,
    reported: bool,
}

/// How long a tick may wait behind a retired instance of its organization
/// before the wait is logged. It keeps waiting: two ticks of one
/// organization at once would both take the same queued work.
const RETIRED_TICK_REPORT_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Counted workers of one addon in one pool generation
/// (`AddonManager::instance_total`).
#[derive(Clone, Copy)]
struct WorkerCount {
    generation: u64,
    count: usize,
    /// The cap of the last reservation. A service start may count its
    /// instance over it while every place is lent out; workers returned while
    /// `count > cap` are dropped instead of pooled until the cap holds again.
    cap: usize,
}

/// Org and background principal of an organization's start of an addon.
#[derive(Clone)]
struct Starter {
    org_id: Option<String>,
    background: BackgroundPrincipal,
}

/// The service loop of an addon instance (`on_tick`). Kept apart from the
/// `instances` map: during a tick its instance is out of the map, and a stop
/// or a swap must still find and cancel it.
struct ServiceTask {
    instance_id: String,
    started_at: std::time::Instant,
    token: tokio_util::sync::CancellationToken,
    /// The pool generation the loop's instance was built in.
    generation: u64,
}

/// Drops the event subscriptions of a short-lived instance when it goes out
/// of scope.
struct SubscriptionsOf<'a> {
    bus: &'a EventBus,
    instance_id: &'a str,
}

impl Drop for SubscriptionsOf<'_> {
    fn drop(&mut self) {
        host_functions::events::cleanup_instance_subscriptions(self.bus, self.instance_id);
    }
}

/// Tick parameters of an addon's service loop, read from the manifest the
/// start already loaded.
#[derive(Clone, Copy)]
struct ServiceTick {
    interval_ms: u64,
    fuel: u64,
    timeout_ms: Option<u64>,
}

impl ServiceTick {
    /// `None` when the manifest runs no tick loop.
    fn of(manifest: &AddonManifest) -> Option<Self> {
        let service = manifest.service.as_ref().filter(|s| s.enabled)?;
        let interval_ms = service.tick_interval_ms.filter(|ms| *ms > 0)?;
        Some(Self {
            interval_ms,
            fuel: service.tick_fuel_budget.unwrap_or(DEFAULT_TICK_FUEL_BUDGET),
            timeout_ms: service.tick_timeout_ms,
        })
    }
}

impl AddonInstance {
    /// Ends the call the instance served (see [`Self::end_call`]) and resets
    /// it to its background identity ([`AddonState::enter_background`]).
    fn enter_background(&mut self) {
        self.end_call();
        self.store.data_mut().enter_background(&self.background);
        self.user_id = self.background.user_id.clone();
    }

    /// Tells the panels the served call painted that it sends nothing more. A
    /// `PanelOpen` is settled by its lane job instead, which knows whether the
    /// open failed: a failed one answers with an error, and a reset on top of
    /// it would make the page open the panel again, and fail again.
    fn end_call(&self) {
        let state = self.store.data();
        let provenance = &state.call_provenance;
        let stamp = provenance.ui.as_ref();
        if stamp.is_some_and(|s| s.kind == ui_session::UiCallKind::PanelOpen) {
            return;
        }
        if let Some(registry) = ui_session::global_registry() {
            registry.end_call(
                &self.addon_id,
                provenance.call,
                stamp.map(|s| s.connection_id),
            );
        }
    }
}

/// The addon exports `on_panel_open`, but not in the one shape Core calls:
/// `(panel_ptr: i32, panel_len: i32, epoch: i64, ctx_ptr: i32, ctx_len: i32)
/// -> i32`. The page gets this as the panel's error; the addon is not
/// restarted, since a restart would not change its export.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "panel_open_signature_unsupported: addon '{addon_id}' exports on_panel_open without the \
     (panel_ptr, panel_len, epoch, ctx_ptr, ctx_len) signature"
)]
pub struct PanelOpenSignatureUnsupported {
    pub addon_id: String,
}

/// `__node_status/` value of a node that refused an instance for its wire
/// revision (`addons.badges.node_status_wire_rev_refused`).
pub const WIRE_REV_REFUSED_STATUS: &str = "wire_rev_refused";

/// The addon's package cannot run on this node: its module is missing,
/// unreadable, refused by the bundle-hash gate or does not compile, or it
/// does not boot. Registration refuses it like a wire-revision refusal and
/// the addon stays `Failed` (§2.8), instead of registering a runtime that
/// every call then finds dead.
#[derive(Debug, thiserror::Error)]
#[error("addon '{addon_id}' cannot run: {reason}")]
pub struct AddonPackageUnusable {
    pub addon_id: String,
    pub reason: String,
}

/// The node's database could not be read while the addon's package was
/// checked (its manifest, permissions, package reference or approved hash).
/// Nothing is known about the package then: registration refuses it for
/// this attempt, but it is not recorded `runtime_failed`, which would blame
/// the package for an outage of the node.
#[derive(Debug, thiserror::Error)]
#[error("addon '{addon_id}' not checked: the database could not be read: {reason}")]
pub struct AddonStoreUnavailable {
    pub addon_id: String,
    pub reason: String,
}

/// Whether `e` comes from a failed database read rather than from what the
/// read returned. A missing row is an answer, not an outage; a connection the
/// pool did not hand out is one.
fn is_store_unavailable(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause.is::<crate::db::DbError>()
            || cause
                .downcast_ref::<rusqlite::Error>()
                .is_some_and(|db| !matches!(db, rusqlite::Error::QueryReturnedNoRows))
    })
}

/// Whether a registration or swap failed because the node's database did
/// not answer, wherever in the chain that was recorded. Narrower than
/// [`is_store_unavailable`]: a migration SQLite refused is the package's.
fn is_store_outage(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause.is::<AddonStoreUnavailable>()
            || cause.is::<crate::db::DbError>()
            // Also from a check that reads the addon database with plain
            // rusqlite calls.
            || cause
                .downcast_ref::<rusqlite::Error>()
                .is_some_and(|e| storage_sql::store_outage(e).is_some())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonWireRevRefused {
    pub addon_id: String,
    /// Absent for missing, malformed or duplicate sections.
    pub found: Option<u32>,
    /// Why the revision could not be read, for the log; not shown localized.
    pub detail: Option<String>,
}

impl std::fmt::Display for AddonWireRevRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let expected = tentaflow_sdk_spec::ADDON_WIRE_REV;
        match self.found {
            None if self.detail.as_deref() == Some(tentaflow_addon_wasm_check::DUPLICATE_REV) => {
                return write!(
                    f,
                    "addon_wire_rev_refused:duplicate:{expected}: addon '{}' names its addon wire \
                     revision more than once",
                    self.addon_id
                )
            }
            None => write!(
                f,
                "addon_wire_rev_refused:missing:{expected}: addon '{}' has no valid tentaflow.wire_rev section",
                self.addon_id
            )?,
            Some(found) => write!(
                f,
                "addon_wire_rev_refused:{found}:{expected}: addon '{}' speaks addon wire \
                 revision {found}, this node requires {expected}",
                self.addon_id
            )?,
        }
        match &self.detail {
            Some(detail) => write!(f, " ({detail})"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for AddonWireRevRefused {}

/// This check precedes even linking: a wasm start section can call host imports.
fn check_wire_rev(addon_id: &str, bytes: &[u8]) -> Result<()> {
    let revision = tentaflow_addon_wasm_check::wire_rev(bytes);
    if matches!(revision, Ok(tentaflow_addon_wasm_check::WIRE_REV)) {
        return Ok(());
    }
    Err(AddonWireRevRefused {
        addon_id: addon_id.to_owned(),
        found: revision.as_ref().ok().copied(),
        detail: revision.err().map(|e| e.to_string()),
    }
    .into())
}

#[derive(Clone)]
struct CompiledAddon {
    module: WasmModule,
    server_bundle: Option<&'static bundled::BundledAddon>,
    /// [`AddonManager::code_generation`] read when the module was compiled.
    code_generation: u64,
}

/// A guest call ran past the deadline its caller set and was cut off
/// (desktop only, see [`AddonManager::call_ui_action`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("addon call exceeded its {limit_ms} ms limit")]
pub struct CallDeadlineExceeded {
    pub limit_ms: u64,
}

/// A guest call was cut off by its [`CallInterrupt`] (desktop only, see
/// [`CallLimit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("addon call was interrupted")]
pub struct CallInterrupted;

/// A UI call pinned to the addon's code at its admission found other code
/// (the runtime was swapped meanwhile, or is being swapped or failed).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("addon '{addon_id}' was unloaded")]
pub struct AddonUnloaded {
    pub addon_id: String,
}

/// The addon's pool generation moved on (a stop or an update) while work
/// for the older one was prepared; nothing of it may take effect.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("addon '{addon_id}' changed generation while a worker was prepared")]
struct GenerationMoved {
    addon_id: String,
}

/// Where an addon's runtime is, as far as UI calls care. Absent = ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState {
    /// Its runtime is being swapped: panels were closed, new ones wait.
    Updating,
    /// A swap left no runtime registered and none restored: terminal until
    /// a registration succeeds.
    Failed,
    /// Registered, but the instance is disabled: no UI call starts or runs
    /// until it is enabled again.
    Disabled,
    /// The instance is being (or was) removed: set before its panels close,
    /// so an open admitted before the removal and registered after it hears
    /// `AddonUnloaded` instead of starting a worker. A later install clears
    /// it when its runtime registers.
    Removed,
}

/// What the runtime of an instance is built from, as a sync reconcile reads
/// it from the instance row and the package catalog. A replicated op that
/// leaves it unchanged (a repeated enable, a renamed instance) swaps nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReconciledRow {
    package_id: String,
    package_version: String,
    manifest: String,
    bundle_hash: String,
}

/// How long a `PanelOpen` waits for a swap of its addon to end.
pub const PANEL_OPEN_SWAP_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// `PanelReset` reason of a panel its addon's update closed.
const ADDON_UPDATED: &str = "addon_updated";

/// `__node_status/` record of a runtime that did not come back after a swap.
const RUNTIME_FAILED_STATUS: &str = "runtime_failed";

/// Lets another thread cut off a running guest call. Raising it is sticky:
/// a call armed with an already raised interrupt stops at its first epoch
/// check.
#[derive(Debug, Clone, Default)]
pub struct CallInterrupt(Arc<std::sync::atomic::AtomicBool>);

impl CallInterrupt {
    pub fn raise(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_raised(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Limits of one guest call. On desktop the guest is cut off at its next
/// epoch check once the deadline passes ([`CallDeadlineExceeded`]) or the
/// interrupt is raised ([`CallInterrupted`]); a host function the guest is
/// inside runs to its end first. wasmi (mobile) has no epoch check, so
/// neither limit cuts a mobile call off.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallLimit {
    /// Wall-clock limit of the guest's execution; `None` = no limit.
    pub deadline: Option<std::time::Duration>,
    pub interrupt: Option<CallInterrupt>,
}

impl CallLimit {
    pub(crate) fn deadline(deadline: std::time::Duration) -> Self {
        Self {
            deadline: Some(deadline),
            interrupt: None,
        }
    }
}

// =============================================================================
// AddonManager - centralny manager addonow
// =============================================================================

/// Centralny manager addonow - zarzadza cyklem zycia, instancjami, uprawnieniami i eventami
pub struct AddonManager {
    db: DbPool,
    /// Wraps `HashMap<String, Vec<AddonInstance>>` in a `Mutex` (not `RwLock`)
    /// because `AddonInstance.store` contains `WasiP1Ctx` whose
    /// `Box<dyn StdinStream>` is `Send` but not `Sync`. `Mutex<T>: Sync`
    /// requires only `T: Send`, while `RwLock<T>: Sync` would additionally
    /// require `T: Sync`. The map is small and access patterns are mostly
    /// brief writes (insert/remove), so serializing reads has negligible
    /// cost compared to the WASM execution time.
    instances: Arc<Mutex<HashMap<String, Vec<AddonInstance>>>>,
    event_bus: Arc<EventBus>,
    engine: WasmEngine,
    /// Linker zbudowany RAZ (host-funkcje + WASI) i współdzielony przez wszystkie
    /// instancjacje. Linker jest niezmienny po zbudowaniu, a `instantiate` tylko
    /// go czyta - dawniej tworzyliśmy go i rejestrowali ~50 host-fn przy KAŻDYM
    /// tworzeniu instancji (start_addon / pula / invoke_block).
    linker: WasmLinker<AddonState>,
    permission_checker: Arc<PermissionChecker>,
    settings_cipher: Arc<crate::crypto::SettingsCipher>,
    /// Compiled WASM modules per addon, each with the pool generation it was
    /// compiled in: a lookup for another generation compiles again, so a
    /// module of the old package never comes out under a newer number.
    compiled_modules: Arc<PlRwLock<HashMap<String, (u64, CompiledAddon)>>>,
    server_rates: Arc<server_call::Rates>,
    /// Per-account mutex map used to serialize OAuth refresh_token calls.
    oauth_refresh_guard: Arc<oauth_refresh_guard::OAuthRefreshGuard>,
    /// Zarejestrowane narzedzia ze wszystkich addonow
    registered_tools: Arc<PlRwLock<Vec<ToolDefinition>>>,
    /// Router do routowania requestow LLM z addonow
    router: Arc<PlRwLock<Option<Arc<crate::routing::router::Router>>>>,
    /// Rejestr custom flow blocks z addonow. Resolver `AdapterRegistry` woła
    /// `find_block` po prefiksowanym node_type ("addon.{id}.{name}").
    flow_blocks_registry: Arc<flow_blocks::AddonFlowRegistry>,
    /// One loop per (addon, organization), including while its worker is out.
    service_tasks: Arc<Mutex<HashMap<(String, String), ServiceTask>>>,
    /// Per-instance (addon_id) lock serializing lifecycle ops - uninstall_instance,
    /// update_instance - and `start_addon` against each other, so a hot update
    /// can't interleave with a concurrent start of the SAME instance. The hot
    /// invoke path (invoke_block/call_tool) intentionally does NOT take this lock;
    /// a call landing inside the brief update swap may transiently fail with
    /// "tool not found" until re-register completes - acceptable for a hot update
    /// (no corruption), and keeping it lock-free avoids penalizing invocations.
    addon_op_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// Per-instance lock serializing a write of the enabled flag with the
    /// collab closed marker, so the marker always ends as the last write left
    /// the flag. Held only around the flag write and the marker change, never
    /// while taking `addon_op_locks`.
    enabled_gates: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Per-instance lock of one whole toggle ([`AddonManager::toggle_gate`]):
    /// its read of the old flag, write, apply and native hook. Taken before
    /// `addon_op_locks` and the activation gate, never under them.
    apply_gates: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Per-addon lock serializing [`AddonManager::activate_for_org`] with
    /// itself and with what ends its generation (see
    /// [`AddonManager::activation_gate`]). Never held while taking
    /// `addon_op_locks`.
    activation_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The row each enabled WASM runtime a sync reconcile registered came
    /// from; anything else that takes the runtime down drops the entry
    /// ([`Self::unregister_addon_runtime`]).
    reconciled_rows: Mutex<HashMap<String, ReconciledRow>>,
    /// instance_id'y zarezerwowane dla pętli serwisowej (on_tick). Ścieżki
    /// user-facing (call_tool/call_panel_open) pomijają je przy wyborze z puli,
    /// żeby tick nie kolidował z obsługą żądań (i odwrotnie).
    service_instance_ids: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Counted workers per addon (idle in the pool plus lent out), with the
    /// pool generation they were counted in: the cap of `pool_cap` holds per
    /// generation. A new generation starts a new count, so a worker of an
    /// older one can neither be counted nor take another one out of it
    /// (`reserve_worker` / `unreserve_worker`).
    instance_total: Arc<Mutex<HashMap<String, WorkerCount>>>,
    /// Pool generation per addon, raised whenever its pool is torn down
    /// (`stop_addon` draining the workers) and after every swap of its
    /// runtime (`advance_generation`: module, manifest and permissions read
    /// before it may be from either side). Every instance carries the
    /// generation it was built in and is checked on every take from the
    /// pool and every return to it (`pool_return`): an instance of another
    /// generation is dropped, so a worker lent out across an update never
    /// serves another call. Raised and compared under the `instances` lock.
    pool_generations: Arc<Mutex<HashMap<String, PoolGeneration>>>,
    /// Addons whose runtime is being swapped or failed to come back, with a
    /// condvar a waiting `PanelOpen` sleeps on.
    runtime_states: (Mutex<HashMap<String, RuntimeState>>, parking_lot::Condvar),
    /// Cancels the write-behind state flusher (A2). Spawned once in `new`,
    /// cancelled in `shutdown` so the flusher does its final drain and exits
    /// cleanly - mirrors how `service_tasks` tokens are cancelled on shutdown.
    state_flusher_shutdown: tokio_util::sync::CancellationToken,
    /// JoinHandle of the spawned flusher task. `await_state_flusher_drain`
    /// awaits it after cancel so graceful shutdown does NOT exit before the
    /// final drain persists all dirty durable state (bounded by a timeout so a
    /// stuck DB can never hang shutdown).
    state_flusher_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// The data-directory half of a removal that reached this node through sync,
/// and the end of this node's teardown record. Returns whether the removal
/// finished.
///
/// `keep_on_refusal`: the app's teardown can REFUSE (`NativeAppHooks::
/// refusable_teardown`, TentaNas) and a refused teardown keeps the data
/// directory, exactly as the uninstall on the node where the admin clicked
/// does (`lifecycle::uninstall_instance` aborts before the wipe): the refusal
/// protects exactly that state (the Elastic Arrays it supervises). Any other
/// app's failed hook is an error, not a refusal, and its directory is removed
/// as it always was - keeping it would leave an orphan with no instance row
/// and no cleanup path.
fn remove_data_after_remote_teardown(
    addon_id: &str,
    hook_failed: bool,
    keep_on_refusal: bool,
    keeps_unknown_data: bool,
    dirs: &[std::path::PathBuf],
) -> bool {
    let mut dir_failed = false;
    if hook_failed && keep_on_refusal {
        warn!("sync reconcile: '{addon_id}' teardown refused - data directory kept");
    } else {
        native_apps::teardown_status::phase(addon_id, "data_dir");
        // An app that keeps unknown data has each directory removed only
        // when empty, also after a failed hook (review S3-6-3 B5).
        for dir in dirs {
            if let Err(e) = native_apps::remove_instance_data_dir(addon_id, dir, keeps_unknown_data)
            {
                warn!("sync reconcile: usuwanie danych '{addon_id}' {dir:?} nieudane: {e}");
                dir_failed = true;
            }
        }
    }
    let finished = !hook_failed && !dir_failed;
    native_apps::teardown_status::finish(addon_id, finished);
    finished
}

#[cfg(test)]
mod remote_teardown_tests {
    use super::*;

    /// A replicated removal whose teardown REFUSED leaves the data directory
    /// where it is (the app's refusal protects exactly that state) and reads
    /// 'failed' in the uninstall dialog; one whose teardown ran removes it.
    #[test]
    fn a_refused_remote_teardown_keeps_the_data_directory() {
        let root =
            std::env::temp_dir().join(format!("tf-remote-teardown-{}", uuid::Uuid::new_v4()));
        let dir = root.join("tentanas-1a2b3c4d");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("tentanas.db"), b"state").expect("file");

        let id = "wave9b-remote-teardown-1a2b3c4d";
        native_apps::teardown_status::begin(id);
        assert!(!remove_data_after_remote_teardown(
            id,
            true,
            true,
            false,
            std::slice::from_ref(&dir)
        ));
        assert!(
            dir.join("tentanas.db").exists(),
            "a refused teardown keeps the data"
        );
        assert_eq!(
            native_apps::teardown_status::get(id).expect("record").state,
            "failed"
        );

        // An app whose teardown cannot refuse: a failed hook is an error, and
        // the directory goes as it always did (no orphan without a row).
        let other = root.join("tentaquant-1a2b3c4d");
        std::fs::create_dir_all(&other).expect("dir");
        native_apps::teardown_status::begin(id);
        assert!(!remove_data_after_remote_teardown(
            id,
            true,
            false,
            false,
            std::slice::from_ref(&other)
        ));
        assert!(
            !other.exists(),
            "only an app that asks for it keeps its directory"
        );

        native_apps::teardown_status::begin(id);
        assert!(remove_data_after_remote_teardown(
            id,
            false,
            true,
            false,
            std::slice::from_ref(&dir)
        ));
        assert!(!dir.exists(), "a teardown that ran removes the directory");
        assert_eq!(
            native_apps::teardown_status::get(id).expect("record").state,
            "done"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Review S3-6-3 B5 with a data directory per organization: a replicated
    /// removal of an app that keeps unknown data, whose hook failed, removes
    /// the empty directories and keeps every one that still holds a volume,
    /// never recursing into it.
    #[test]
    fn a_remote_teardown_keeps_every_directory_that_holds_unknown_data() {
        let root = std::env::temp_dir().join(format!("tf-remote-b5-{}", uuid::Uuid::new_v4()));
        let empty = root.join("org-default/addons/s3-1a2b3c4d");
        let with_volume = root.join("org-lab/addons/s3-1a2b3c4d");
        std::fs::create_dir_all(&empty).expect("dir");
        std::fs::create_dir_all(with_volume.join("volume/data")).expect("dir");
        std::fs::write(with_volume.join("volume/data/object"), b"held").expect("file");

        let id = "s3-1a2b3c4d";
        native_apps::teardown_status::begin(id);
        assert!(!remove_data_after_remote_teardown(
            id,
            true,
            false,
            true,
            &[empty.clone(), with_volume.clone()]
        ));
        assert!(!empty.exists(), "an empty directory goes");
        assert_eq!(
            std::fs::read(with_volume.join("volume/data/object")).expect("volume kept"),
            b"held"
        );
        let status = native_apps::teardown_status::get(id).expect("record");
        assert_eq!(status.state, "failed");
        assert_eq!(status.warnings, vec!["data_dir_kept"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

impl crate::sync::runtime::AddonSyncReconciler for AddonManager {
    fn reconcile_addon(&self, addon_id: &str) {
        self.reconcile_synced_addon(addon_id);
    }

    fn refresh_addon_permissions(&self, addon_id: &str) {
        self.permission_checker.refresh_addon(addon_id);
    }

    fn prepare_org_storage(
        &self,
        addon_id: &str,
        org_id: &str,
    ) -> std::result::Result<(), crate::sync::runtime::OrgStorageError> {
        self.prepare_org_for_sync(addon_id, org_id)
    }
}

/// Returns the subset of `owned` alias names that should be activated on
/// addon start: every name owned by the addon **except** the ones the
/// manifest marks with `[gate]`. Pure function - separated out so the
/// gated-skip invariant is unit-testable without standing up an
/// AddonManager (and its WASM engine).
fn pick_aliases_to_activate<'a>(
    owned: &'a [String],
    manifest_aliases: &[manifest::AliasSpec],
) -> Vec<&'a str> {
    let gated: std::collections::HashSet<&str> = manifest_aliases
        .iter()
        .filter(|a| a.gate.is_some())
        .map(|a| a.id.as_str())
        .collect();
    owned
        .iter()
        .map(|s| s.as_str())
        .filter(|name| !gated.contains(name))
        .collect()
}

/// Principal pod jaki wykonywane jest wywołanie narzędzia. Rozstrzyga tożsamość
/// `AddonState` workera (a więc decyzję `check_permission`): `User` = konkretny
/// principal z per-user grantami; `System` = core-internal trusted call bez
/// principala (CR-006: `user_id=None` + `is_system_call=true`).
#[derive(Clone, Copy)]
enum CallIdentity<'a> {
    MeetingOwner(&'a str),
    User(&'a str),
    System,
}

impl AddonManager {
    /// Klucz ustawien tego wezla. Jeden wlasciciel na proces, wiec inne warstwy
    /// (Code Studio vault w bloku `delegate_cli`) pytaja o niego tutaj zamiast
    /// tworzyc drugi cipher z tym samym kluczem.
    pub fn settings_cipher(&self) -> &Arc<crate::crypto::SettingsCipher> {
        &self.settings_cipher
    }

    /// Tworzy nowy AddonManager z podana baza danych
    pub fn new(db: DbPool, settings_cipher: Arc<crate::crypto::SettingsCipher>) -> Result<Self> {
        let engine = runtime::create_engine()?;

        // Zbuduj Linker raz - host-funkcje + WASI rejestrowane jednokrotnie,
        // reużywane przy każdym instantiate (anty-narzut na ścieżce tworzenia
        // instancji).
        let mut linker = runtime::create_linker(&engine);
        host_functions::register_host_functions(&mut linker)?;

        let event_bus = Arc::new(EventBus::new());
        // Publish a process-global handle so core flow nodes (camera_alert) can
        // emit events to subscribed addons without threading the bus through.
        event_bus::set_global_event_bus(event_bus.clone());
        let permission_checker = Arc::new(PermissionChecker::new(db.clone()));

        lifecycle::seed_installed_modules(&db)?;

        // Warm-up cache uprawnien - zaladuj wszystko z DB do cache
        permission_checker.refresh_all();

        // Uruchom background refresh co 5 minut
        permission_checker.start_background_refresh();

        // plan-app-platform §7 W6: stash the SAME checker where a native app's
        // lifecycle hooks (only ever handed a `NativeAppContext`, never this
        // manager) can reach it - `permissions::set_global_permission_checker`'s
        // own doc explains why this must be a `Weak`-backed cell overwritten on
        // every call, not a `OnceLock::set`.
        permissions::set_global_permission_checker(&permission_checker);
        // The node's cipher for the same hooks (`native_apps::global_settings_cipher`).
        native_apps::set_global_settings_cipher(&settings_cipher);

        // A2: spawn the write-behind state flusher once. It drains the shared
        // `AddonStateStore` Durable tier into the `addon_state` SQLite table on
        // a fixed cadence and does a final drain when cancelled in `shutdown`.
        let state_flusher_shutdown = tokio_util::sync::CancellationToken::new();
        let state_flusher_handle = state_flusher::spawn_flusher(
            db.clone(),
            state_store::AddonStateStore::global(),
            state_flusher::DEFAULT_FLUSH_INTERVAL,
            state_flusher_shutdown.clone(),
        );

        info!("AddonManager zainicjalizowany");

        Ok(Self {
            db,
            instances: Arc::new(Mutex::new(HashMap::new())),
            event_bus,
            engine,
            linker,
            permission_checker,
            settings_cipher,
            compiled_modules: Arc::new(PlRwLock::new(HashMap::new())),
            server_rates: Arc::default(),
            oauth_refresh_guard: Arc::new(oauth_refresh_guard::OAuthRefreshGuard::new()),
            registered_tools: Arc::new(PlRwLock::new(Vec::new())),
            router: Arc::new(PlRwLock::new(None)),
            flow_blocks_registry: Arc::new(flow_blocks::AddonFlowRegistry::new()),
            service_tasks: Arc::new(Mutex::new(HashMap::new())),
            addon_op_locks: Arc::new(Mutex::new(HashMap::new())),
            enabled_gates: Mutex::new(HashMap::new()),
            apply_gates: Mutex::new(HashMap::new()),
            activation_locks: Mutex::new(HashMap::new()),
            reconciled_rows: Mutex::new(HashMap::new()),
            service_instance_ids: Arc::new(Mutex::new(std::collections::HashSet::new())),
            instance_total: Arc::new(Mutex::new(HashMap::new())),
            pool_generations: Arc::new(Mutex::new(HashMap::new())),
            runtime_states: (Mutex::new(HashMap::new()), parking_lot::Condvar::new()),
            state_flusher_shutdown,
            state_flusher_handle: Mutex::new(Some(state_flusher_handle)),
        })
    }

    /// Zwraca per-instancyjny mutex operacji lifecycle (lazy-create po addon_id).
    /// Trzymany przez uninstall_instance/update_instance i start_addon, zeby
    /// serializowac operacje na tej samej instancji.
    fn addon_op_lock(&self, addon_id: &str) -> Arc<Mutex<()>> {
        self.addon_op_locks
            .lock()
            .entry(addon_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn enabled_gate(&self, addon_id: &str) -> Arc<Mutex<()>> {
        self.enabled_gates
            .lock()
            .entry(addon_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Writes an instance's enabled flag and sets the collab closed marker to
    /// match it, even when the flag already held that value: two toggles
    /// racing cannot leave the instance enabled with its documents closed.
    /// Returns whether the instance exists.
    pub fn write_enabled(&self, addon_id: &str, enabled: bool) -> Result<bool> {
        // Serialized with an update and a sync reconcile of the instance: a
        // disable waits for a swap and ends the panels it reset.
        let op = self.addon_op_lock(addon_id);
        let _op_guard = op.lock();
        let updated = {
            let gate = self.enabled_gate(addon_id);
            let _held = gate.lock();
            // A failed runtime stays failed either way, and a removed one
            // removed: an uninstall that failed after taking the runtime down
            // kept the row, and only a registration brings it back.
            let marked = !matches!(
                self.runtime_state(addon_id),
                Some(RuntimeState::Failed | RuntimeState::Removed)
            );
            // An enable ends `Disabled` before the flag says enabled, so a
            // PanelOpen never reads the new flag and the old state; one that
            // reads the old flag is refused by it. A failed write puts the
            // state back.
            let was_disabled =
                enabled && marked && self.runtime_state(addon_id) == Some(RuntimeState::Disabled);
            if was_disabled {
                self.set_runtime_state(addon_id, None);
            }
            let updated = crate::db::repository::set_addon_enabled(&self.db, addon_id, enabled);
            #[cfg(test)]
            test_hooks::after_enabled_write();
            if was_disabled && !matches!(updated, Ok(true)) {
                self.set_runtime_state(addon_id, Some(RuntimeState::Disabled));
            }
            let updated = updated?;
            // A disable marks the runtime before its panels close: a
            // PanelOpen admitted meanwhile reads it after registering its
            // epoch, a pinned start reads it under the op lock held here.
            if updated && marked && !enabled {
                knowledge::invalidate(Some(addon_id));
                self.set_runtime_state(addon_id, Some(RuntimeState::Disabled));
            }
            if updated && enabled {
                crate::collab::global().reopen_addon(addon_id);
            } else {
                // Panels first (§2.8 step 1): their documents close `Expired`
                // and their pending opens `Cancelled`, not `Revoked`, which
                // would start the revocation flow and shelve unsaved edits.
                if updated {
                    self.unload_panels(addon_id);
                }
                crate::collab::global().close_addon(addon_id);
            }
            updated
        };
        // Outside the enabled gate: the registration takes it itself.
        if updated && enabled {
            self.retry_outage_failure(addon_id);
        }
        Ok(updated)
    }

    /// Registers again the runtime of an enabled addon that a database which
    /// did not answer left `Failed`: nothing is recorded against its package
    /// then, and the outage may be over. Without this only a restart brought
    /// it back, and every panel heard `AddonUnloaded` until then. A failure
    /// the package caused (`runtime_failed`, `wire_rev_refused`) is no
    /// outage and stays until an update, a reconcile or a restart registers
    /// the runtime. Called under the op lock.
    fn retry_outage_failure(&self, addon_id: &str) {
        if self.runtime_state(addon_id) != Some(RuntimeState::Failed)
            || matches!(
                native_apps::node_status(&self.db, addon_id).as_deref(),
                Some(RUNTIME_FAILED_STATUS | WIRE_REV_REFUSED_STATUS)
            )
        {
            return;
        }
        // The failed swap may have died before the derived state of the new
        // version (flow templates, `[[engine_flow]]`, skill) was written: a
        // registration alone would bring back a runtime without them.
        let registered = self.load_addon_manifest(addon_id).and_then(|manifest| {
            let (package_id, version) = self.addon_package_ref(addon_id)?;
            let pkg_dir = bundled::package_dir(&package_id, &version);
            if !manifest.is_native() {
                self.materialize_derived_state(&manifest, &pkg_dir)?;
            }
            self.register_admitted(&manifest, &pkg_dir)
        });
        if let Err(e) = registered {
            warn!(addon = %addon_id, "the runtime is still not registered: {e:#}");
        }
    }

    /// Opens collab documents of an instance whose runtime registered only
    /// when its row is enabled; a disabled one (an update of a disabled
    /// instance) stays closed.
    fn reconcile_collab_marker(&self, addon_id: &str) {
        let gate = self.enabled_gate(addon_id);
        let _held = gate.lock();
        match crate::db::repository::get_addon_enabled(&self.db, addon_id) {
            Ok(Some(true)) => crate::collab::global().reopen_addon(addon_id),
            _ => {
                crate::collab::global().close_addon(addon_id);
            }
        }
    }

    /// Current pool generation of `addon_id` (see `pool_generations`).
    fn pool_generation(&self, addon_id: &str) -> u64 {
        current_generation(&self.pool_generations, addon_id)
    }

    /// The generation of the addon's current code, which a UI call pins at
    /// its admission (see [`PoolGeneration::code_since`]).
    pub fn code_generation(&self, addon_id: &str) -> u64 {
        self.pool_generations
            .lock()
            .get(addon_id)
            .map_or(0, |g| g.code_since)
    }

    /// Whether a worker of pool generation `worker` runs the code `pin`
    /// names: the code did not change since and the worker was built after
    /// it started.
    fn runs_pinned_code(&self, addon_id: &str, pin: u64, worker: u64) -> bool {
        self.code_generation(addon_id) == pin && worker >= pin
    }

    /// Whether a call pinned to `pin` may run on a worker of generation
    /// `worker` now: the code is the pinned one and no swap is under way.
    fn pin_admits(&self, addon_id: &str, pin: u64, worker: u64) -> bool {
        self.runtime_state(addon_id).is_none() && self.runs_pinned_code(addon_id, pin, worker)
    }

    /// Where the addon's runtime is (`None` = ready).
    pub fn runtime_state(&self, addon_id: &str) -> Option<RuntimeState> {
        self.runtime_states.0.lock().get(addon_id).copied()
    }

    /// Waits up to `timeout` while the addon's runtime is being swapped and
    /// returns where it is then.
    pub fn wait_runtime(&self, addon_id: &str, timeout: std::time::Duration) -> Option<RuntimeState> {
        let deadline = std::time::Instant::now() + timeout;
        let (states, ready) = &self.runtime_states;
        let mut states = states.lock();
        while states.get(addon_id) == Some(&RuntimeState::Updating) {
            if ready.wait_until(&mut states, deadline).timed_out() {
                break;
            }
        }
        states.get(addon_id).copied()
    }

    fn set_runtime_state(&self, addon_id: &str, state: Option<RuntimeState>) {
        let (states, ready) = &self.runtime_states;
        {
            let mut states = states.lock();
            match state {
                Some(state) => states.insert(addon_id.to_owned(), state),
                None => states.remove(addon_id),
            };
        }
        ready.notify_all();
    }

    /// Step 1 of a runtime swap: the addon is `updating`, and its open
    /// panels close on Core's side (their collab handles with them). Returns
    /// the panels, which hear how the swap ended ([`Self::finish_swap`]).
    /// Called under the addon's op lock.
    fn begin_swap(&self, addon_id: &str) -> Vec<(u64, String)> {
        self.set_runtime_state(addon_id, Some(RuntimeState::Updating));
        ui_session::global_registry()
            .map(|registry| registry.close_addon_panels(addon_id))
            .unwrap_or_default()
    }

    /// The end of a runtime swap. A registered runtime (the new one, or the
    /// old one restored) makes the addon ready, or `Disabled` when its row
    /// is disabled; only a ready one tells its closed panels to open again
    /// (`PanelReset{addon_updated}`), the others end them
    /// (`PanelError{AddonUnloaded}`). None leaves it `Failed` until a
    /// registration succeeds (§2.8); the node status records
    /// `runtime_failed` against the package only when the reason is not a
    /// database that could not be read ([`AddonStoreUnavailable`]).
    fn finish_swap(
        &self,
        addon_id: &str,
        panels: Vec<(u64, String)>,
        registered: Result<(), &anyhow::Error>,
    ) {
        let ready = match registered {
            Ok(()) => self.mark_registered(addon_id),
            Err(e) => {
                self.set_runtime_state(addon_id, Some(RuntimeState::Failed));
                // A migration the database refused is the package's fault;
                // a connection the pool did not hand out is not.
                if !is_store_outage(e) {
                    self.record_runtime_failed(addon_id);
                }
                warn!(addon = %addon_id, "addon runtime failed to come back after a swap: {e:#}");
                false
            }
        };
        if let Some(registry) = ui_session::global_registry() {
            for (connection_id, panel_id) in panels {
                if ready {
                    registry.reset_closed_panel(connection_id, addon_id, &panel_id, ADDON_UPDATED);
                } else {
                    registry.unload_closed_panel(connection_id, addon_id, &panel_id);
                }
            }
        }
    }

    /// A registration of the addon's runtime succeeded: it is ready when its
    /// row is enabled and `Disabled` otherwise, and a `runtime_failed` left
    /// by an earlier swap or process ends. Returns whether it is ready.
    fn mark_registered(&self, addon_id: &str) -> bool {
        let enabled = matches!(
            crate::db::repository::get_addon_enabled(&self.db, addon_id),
            Ok(Some(true))
        );
        self.set_runtime_state(addon_id, (!enabled).then_some(RuntimeState::Disabled));
        native_apps::clear_node_status(&self.db, addon_id, RUNTIME_FAILED_STATUS);
        enabled
    }

    /// Persists `runtime_failed` as this node's status of the addon, unless
    /// it records `wire_rev_refused`: that one blocks every registration, so
    /// it says more and stays. The two never clear each other
    /// ([`native_apps::clear_node_status`] drops only its own status).
    fn record_runtime_failed(&self, addon_id: &str) {
        if native_apps::node_status(&self.db, addon_id).as_deref() != Some(WIRE_REV_REFUSED_STATUS) {
            native_apps::record_node_status(&self.db, addon_id, RUNTIME_FAILED_STATUS, "");
        }
    }

    /// At process start the runtime states are empty: an addon this node
    /// recorded as unable to run in an earlier process (persisted
    /// `runtime_failed` or `wire_rev_refused`) is `Failed` again, enabled or
    /// not, until a registration succeeds (§2.8 step 3).
    fn restore_runtime_failures(&self, addons: &[crate::db::models::Addon]) {
        for a in addons {
            if matches!(
                native_apps::node_status(&self.db, &a.addon_id).as_deref(),
                Some(RUNTIME_FAILED_STATUS | WIRE_REV_REFUSED_STATUS)
            ) {
                self.set_runtime_state(&a.addon_id, Some(RuntimeState::Failed));
            }
        }
    }

    /// [`Self::mark_registered`] outside a swap; a swap in progress ends
    /// the state itself.
    fn registered_outside_swap(&self, addon_id: &str) {
        if self.runtime_state(addon_id) != Some(RuntimeState::Updating) {
            self.mark_registered(addon_id);
        }
    }

    /// Ends every open panel of an addon that goes away (disabled,
    /// uninstalled): they close on Core's side and hear
    /// `PanelError{AddonUnloaded}`.
    fn unload_panels(&self, addon_id: &str) {
        let Some(registry) = ui_session::global_registry() else {
            return;
        };
        for (connection_id, panel_id) in registry.close_addon_panels(addon_id) {
            registry.unload_closed_panel(connection_id, addon_id, &panel_id);
        }
    }

    /// The current pool generation of `addon_id` with the starter of
    /// `org_id` in it, read together: a worker built from them belongs to
    /// that generation.
    fn pool_starter(&self, addon_id: &str, org_id: &str) -> (u64, Option<Starter>) {
        self.pool_generations
            .lock()
            .get(addon_id)
            .map_or((0, None), |g| (g.number, g.starters.get(org_id).cloned()))
    }

    /// Records the starter of `instance`'s organization in the current pool
    /// generation, unless that organization has one. The caller holds the
    /// `instances` lock.
    fn seed_starter(&self, addon_id: &str, instance: &AddonInstance) {
        let org = worker_org(instance.store.data().org_id.as_deref()).to_owned();
        let mut generations = self.pool_generations.lock();
        let generation = generations.entry(addon_id.to_string()).or_default();
        generation.starters.entry(org).or_insert_with(|| Starter {
            org_id: instance.store.data().org_id.clone(),
            background: instance.background.clone(),
        });
    }

    /// Ends the current pool generation of `addon_id` and drops its
    /// starters. The caller holds the `instances` lock, so no worker is
    /// pooled under the old generation after this returns.
    fn end_pool_generation(&self, addon_id: &str) {
        let mut generations = self.pool_generations.lock();
        let generation = generations.entry(addon_id.to_string()).or_default();
        generation.number += 1;
        generation.starters.clear();
        generation.activated.clear();
    }

    /// The lock an activation holds for its whole run. Whatever ends a pool
    /// generation or rewrites what an activation writes (a stop, an
    /// unregistration, an update's materialization) holds it too, so an
    /// activation either finishes before it or starts after it and finds the
    /// generation moved, before it writes anything. Taken before `instances`,
    /// never under it; an activation takes no `instances` lock.
    fn activation_gate(&self, addon_id: &str) -> Arc<Mutex<()>> {
        self.activation_locks
            .lock()
            .entry(addon_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// The runtime activation an organization's first worker of a pool
    /// generation needs, whether a start or a call builds it: the
    /// organization's SQL storage prepared (store declarations, migrations),
    /// the addon's durable state loaded before any `on_start` reads it, its
    /// aliases active, and the organization's collab store registered with
    /// its backfill. Runs once per (generation, organization), serialized per
    /// addon. A generation that moved on meanwhile publishes nothing and
    /// fails with [`GenerationMoved`].
    fn activate_for_org(
        &self,
        addon_id: &str,
        org_id: &str,
        generation: u64,
        manifest: &AddonManifest,
    ) -> Result<()> {
        let moved = || -> anyhow::Error { GenerationMoved { addon_id: addon_id.to_owned() }.into() };
        let lock = self.activation_gate(addon_id);
        let _activating = lock.lock();
        // An uninstall marks the runtime removed before its teardown takes
        // this gate, so an activation that gets the gate after it never
        // reopens the state store the teardown is closing. A missing row
        // stops it at `addon_package_ref`, also before the reopen.
        if self.runtime_state(addon_id) == Some(RuntimeState::Removed) {
            bail!("addon '{addon_id}' was removed");
        }
        {
            // The entry exists from the first on-demand call on, not only
            // after a start, so the initial generation records its
            // activations too.
            let mut generations = self.pool_generations.lock();
            let current = generations.entry(addon_id.to_string()).or_default();
            if current.number != generation {
                return Err(moved());
            }
            if current.activated.contains(org_id) {
                return Ok(());
            }
        }
        let (package_id, package_version) = self.addon_package_ref(addon_id)?;
        lifecycle::prepare_org_sql_storage(
            manifest,
            &bundled::package_dir(&package_id, &package_version),
            &self.db,
            org_id,
        )?;
        // An installed addon activates: a removal of an earlier install
        // under this id no longer refuses its writes.
        state_store::AddonStateStore::global().reopen_addon(addon_id);
        // A genuine database error stops the worker: running on
        // phantom-empty state would let on_start overwrite persisted durable
        // data (an empty store is Ok with 0 rows).
        let outcome =
            state_flusher::load_addon(&self.db, state_store::AddonStateStore::global(), addon_id, org_id)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "addon '{}' start aborted: cannot load persisted durable state: {}",
                        addon_id,
                        e
                    )
                })?;
        if !outcome.already_loaded
            && (outcome.loaded > 0
                || outcome.skipped_quota > 0
                || outcome.skipped_value_too_large > 0
                || outcome.skipped_present > 0)
        {
            info!(
                "addon state: loaded {} durable entr(ies) for '{}' (skipped: {} oversized, {} over-quota, {} already-present)",
                outcome.loaded,
                addon_id,
                outcome.skipped_value_too_large,
                outcome.skipped_quota,
                outcome.skipped_present
            );
        }
        // Non-gated aliases owned by this addon; gated ones stay parked until
        // the policy engine or an admin flips them on.
        self.activate_aliases_owned_by_addon(addon_id);
        // A collab store learns its declaration (replicated writes of this
        // addon feed its rooms) and gets the first updates of documents
        // written before collaborative editing.
        // Published under the generation lock a swap ends the generation
        // with: a stale activation never replaces the declaration of the
        // code that runs now.
        let mut generations = self.pool_generations.lock();
        let current = generations.entry(addon_id.to_string()).or_default();
        if current.number != generation {
            return Err(moved());
        }
        crate::collab::hooks::register_store(org_id, addon_id, manifest.collab_store.clone());
        if let Some(decl) = manifest.collab_store.clone() {
            crate::collab::store::spawn_backfill(org_id.to_owned(), addon_id.to_string(), decl);
        }
        current.activated.insert(org_id.to_owned());
        Ok(())
    }

    /// Prepares `org_id`'s SQL storage of an installed instance for a
    /// replicated write of that organization, from the manifest the instance
    /// row names now. Under the activation gate, like every preparation, so
    /// it neither runs a migration beside an activation nor writes store
    /// declarations over the ones an update wrote.
    ///
    /// A database that does not answer is an outage, whatever step met it;
    /// anything else (a removed instance, a migration SQLite refuses) is
    /// the addon's.
    fn prepare_org_for_sync(
        &self,
        addon_id: &str,
        org_id: &str,
    ) -> std::result::Result<(), crate::sync::runtime::OrgStorageError> {
        use crate::sync::runtime::OrgStorageError;
        let read = |e: anyhow::Error| {
            if is_store_unavailable(&e) {
                OrgStorageError::Outage(e)
            } else {
                OrgStorageError::Refused(e)
            }
        };
        let lock = self.activation_gate(addon_id);
        let _activating = lock.lock();
        if self.runtime_state(addon_id) == Some(RuntimeState::Removed) {
            return Err(OrgStorageError::Refused(anyhow::anyhow!(
                "addon '{addon_id}' was removed"
            )));
        }
        let manifest = self.load_addon_manifest(addon_id).map_err(read)?;
        let (package_id, package_version) = self.addon_package_ref(addon_id).map_err(read)?;
        lifecycle::prepare_org_sql_storage(
            &manifest,
            &bundled::package_dir(&package_id, &package_version),
            &self.db,
            org_id,
        )
        .map_err(|e| {
            if is_store_outage(&e) {
                OrgStorageError::Outage(e)
            } else {
                OrgStorageError::Refused(e)
            }
        })
    }

    /// Whether a service loop (`on_tick`) of the addon runs. Workers built on
    /// demand are no service: they never make a start or an enable skip it.
    pub fn service_running(&self, addon_id: &str) -> bool {
        self.service_tasks
            .lock()
            .keys()
            .any(|(addon, _)| addon == addon_id)
    }

    /// Whether the addon serves `org_id` now: its service runs for it, or the
    /// current generation has a start or a pooled worker of it.
    pub fn serves_org(&self, addon_id: &str, org_id: &str) -> bool {
        if self
            .service_tasks
            .lock()
            .contains_key(&(addon_id.to_owned(), org_id.to_owned()))
        {
            return true;
        }
        let instances = self.instances.lock();
        if self
            .pool_generations
            .lock()
            .get(addon_id)
            .is_some_and(|g| g.starters.contains_key(org_id))
        {
            return true;
        }
        instances.get(addon_id).is_some_and(|list| {
            list.iter()
                .any(|i| worker_org(i.store.data().org_id.as_deref()) == org_id)
        })
    }

    /// Graceful shutdown - wolane z main.rs przed wyjsciem. Bez tego:
    /// 1) dispatcher event_bus task wisi na `blocking_recv` (cykl
    ///    referencyjny Arc<AddonManager> trzymany przez spawn_blocking),
    /// 2) service tick tasks pętlowicze przez select (token nigdy nie
    ///    cancelled na shutdown), 3) running instances blokują WAL exit.
    ///
    /// Po `shutdown()` proces moze normalnie wyjsc. Idempotent - wielokrotne
    /// wolanie OK (np. signal handler + tests cleanup).
    pub fn shutdown(&self) {
        info!("AddonManager: shutdown initiated");

        // 1. Anuluj wszystkie service tick loops - token.cancel() wybudza
        //    `select!` w petli, ktora wychodzi cleanly.
        let task_count = {
            let mut tasks = self.service_tasks.lock();
            let count = tasks.len();
            for (_iid, task) in tasks.drain() {
                task.token.cancel();
            }
            count
        };
        if task_count > 0 {
            info!("AddonManager: anulowano {} service tick loops", task_count);
        }

        // 1b. Cancel the write-behind state flusher - it runs ONE final drain
        //     of pending durable writes into SQLite before exiting. The drain is
        //     AWAITED separately by `await_state_flusher_drain` (the caller must
        //     run it from an async context) so the process does not exit before
        //     the final flush completes and loses pending durable state.
        self.state_flusher_shutdown.cancel();

        // 2. Zamknij dispatcher event_bus - drop sender, blocking_recv
        //    zwroci None, spawn_blocking task wychodzi. To uwalnia ostatni
        //    Arc<AddonManager> trzymany w tasku.
        self.event_bus.close_dispatcher();

        // 3. Drop wszystkich instances - wasmtime cleanup, net connections
        //    closed, host functions zaktualizuja audit DB.
        let instance_count = {
            let mut instances = self.instances.lock();
            let count: usize = instances.values().map(|v| v.len()).sum();
            instances.clear();
            count
        };
        if instance_count > 0 {
            info!(
                "AddonManager: rozwalonio {} addon instances",
                instance_count
            );
        }
    }

    /// Await the write-behind flusher's final drain after `shutdown()` cancelled
    /// it. Guarantees that, once this returns `Ok`, all durable state dirty at
    /// cancel time has been persisted (or the failure surfaced in logs). Bounded
    /// by `timeout` so a stuck DB writer can never hang process shutdown - on
    /// timeout the handle is dropped (the task is detached) and `Err` is
    /// returned. Idempotent: a second call (no handle left) is a no-op `Ok`.
    pub async fn await_state_flusher_drain(&self, timeout: std::time::Duration) -> Result<()> {
        let handle = self.state_flusher_handle.lock().take();
        let Some(handle) = handle else {
            return Ok(());
        };
        match tokio::time::timeout(timeout, handle).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(join_err)) => {
                Err(anyhow::anyhow!("state flusher task join failed: {join_err}"))
            }
            Err(_) => Err(anyhow::anyhow!(
                "state flusher final drain timed out after {:?} - pending durable writes may be unflushed",
                timeout
            )),
        }
    }

    /// Czy addon ma przynajmniej jedna running instancje.
    pub fn has_running_instance(&self, addon_id: &str) -> bool {
        self.instances
            .lock()
            .get(addon_id)
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    }

    /// Zwraca rejestr flow blocks - dispatcher buduje z tego dynamic resolver
    /// dla `AdapterRegistry`, GUI handler dla listy bloków serializuje
    /// `list_all_blocks()`.
    pub fn flow_blocks_registry(&self) -> &Arc<flow_blocks::AddonFlowRegistry> {
        &self.flow_blocks_registry
    }

    /// The robot advertiser has a single owner per device. A later start
    /// in another organization must not change the first live loop's owner.
    pub fn service_org_id(&self, addon_id: &str) -> Option<String> {
        self.service_tasks
            .lock()
            .iter()
            .filter(|((addon, _), _)| addon == addon_id)
            .min_by_key(|(_, task)| task.started_at)
            .map(|((_, org), _)| org.clone())
    }

    /// Ustawia router do routowania requestow LLM z addonow
    pub fn set_router(&self, router: Arc<crate::routing::router::Router>) {
        *self.router.write() = Some(router);
        info!("AddonManager: router ustawiony dla host functions LLM");
    }

    /// Instaluje addon z podanego katalogu - czyta manifest.toml, waliduje,
    /// rejestruje w DB, kopiuje WASM
    pub fn install_addon(&self, addon_path: &Path) -> Result<()> {
        info!("Instalacja addonu z: {:?}", addon_path);

        // Parsuj manifest i zainstaluj
        let manifest = lifecycle::install(addon_path, &self.db)?;

        // Rejestracja runtime (toole, flow bloki, aliasy, [runtime] overrides).
        // blocks.json czytamy z katalogu zrodlowego addonu.
        self.register_addon_runtime(&manifest, addon_path)?;

        info!(
            "Addon '{}' v{} zainstalowany pomyslnie",
            manifest.addon_id, manifest.version
        );
        Ok(())
    }

    /// Rejestruje w pamieci managera wszystkie runtime'owe artefakty addonu/
    /// instancji z manifestu: toole, custom flow bloki (z `source_dir`), aliasy
    /// i [runtime] overrides. Wspolne dla install_addon, install_instance i
    /// re-rejestracji po update_instance. `source_dir` to katalog z plikami
    /// addonu (dla instancji: katalog wersjonowanego pakietu).
    fn register_addon_runtime(&self, manifest: &AddonManifest, source_dir: &Path) -> Result<()> {
        self.register_tools_from_manifest(manifest)?;

        // Custom flow bloki (jesli addon dostarcza blocks.json obok manifestu).
        // Brak blocks.json = addon ich nie deklaruje - graceful skip.
        match flow_blocks::load_blocks_from_addon(&manifest.addon_id, source_dir) {
            Ok(blocks) if !blocks.is_empty() => {
                let count = blocks.len();
                self.flow_blocks_registry
                    .register_addon_blocks(&manifest.addon_id, blocks);
                info!(
                    "Addon '{}': zarejestrowano {} flow block(s)",
                    manifest.addon_id, count
                );
            }
            Ok(_) => {}
            Err(e) => warn!(
                "Addon '{}': blad ladowania blocks.json: {}",
                manifest.addon_id, e
            ),
        }

        // Aliasy z [[alias]] + consumer-side [[uses_alias]]/[[uses_model]].
        // Jeden SQLite tx - czesciowa rejestracja rolluje sie czysto.
        if !manifest.aliases.is_empty()
            || !manifest.uses_aliases.is_empty()
            || !manifest.uses_models.is_empty()
        {
            self.install_manifest_aliases(manifest)?;
        }

        // [runtime] overrides → scheduler concurrency cap + service_call rate
        // limiter, zeby cap/limit dzialal od nastepnego wywolania. 0 = clear.
        if let Some(rt) = manifest.runtime_overrides.as_ref() {
            let sched = crate::flow_runtime::scheduler::FlowScheduler::global();
            match rt.max_concurrency {
                Some(n) if n > 0 => sched.set_addon_concurrency_cap(&manifest.addon_id, n),
                _ => sched.clear_addon_concurrency_cap(&manifest.addon_id),
            }
            let rl = crate::services::service_call_rate_limit::service_call_rate_limiter();
            match rt.rate_limit_per_min {
                Some(n) if n > 0 => rl.set_addon_rate_limit_per_min(&manifest.addon_id, n),
                _ => rl.clear_addon_rate_limit(&manifest.addon_id),
            }
        }
        self.reconcile_collab_marker(&manifest.addon_id);
        self.registered_outside_swap(&manifest.addon_id);
        Ok(())
    }

    /// Make the local runtime match the (possibly just-replicated) `addons` row:
    /// load + materialize derived state when the instance is installed & enabled,
    /// unload when it is disabled or removed. Idempotent. Called by the mesh-sync
    /// reconcile hook after a replicated `core.addon_instance` op commits.
    ///
    /// If the package files are not yet in the local store (an uploaded package
    /// whose blob has not arrived), this logs and skips - the row stays in the DB
    /// and the sync runtime re-reconciles once the package blob lands.
    fn reconcile_synced_addon(&self, addon_id: &str) {
        // Serialized with an update, a start and an enable toggle of the
        // instance, like every other swap of its runtime. A whole toggle in
        // flight finishes first (its gate comes before the op lock): a
        // disable waiting for a tick must not end the generation this swap
        // starts once the synced flag is back on.
        let toggle = self.toggle_gate(addon_id);
        let _toggle_guard = toggle.lock();
        let op = self.addon_op_lock(addon_id);
        let _op_guard = op.lock();
        #[cfg(test)]
        test_hooks::in_reconcile();
        let addon = match crate::db::repository::get_addon(&self.db, addon_id) {
            Ok(Some(a)) => a,
            Ok(None) => {
                // Uninstalled on origin (materializer already purged the scoped
                // DB rows) → unload runtime + drop the per-instance SQLite pool
                // and data dir here (fs cleanup the materializer can't do).
                self.set_runtime_state(addon_id, Some(RuntimeState::Removed));
                self.unregister_addon_runtime(addon_id);
                let org_id = crate::services::org::DEFAULT_ORG_ID;
                // This node's record for the uninstall dialog (MAJOR 22): the
                // removal reached it through sync, and the admin who started
                // it is watching every node's row.
                native_apps::teardown_status::begin(addon_id);
                let mut hook_failed = false;
                let mut keep_on_refusal = false;
                let mut keeps_unknown_data = false;
                // Native apps: run the teardown hook first - the row is gone,
                // so the package is recovered from the instance-id shape. The
                // plan is logged for the audit trail (removed vs kept paths).
                if let Some(pkg) = native_apps::package_of_instance(addon_id) {
                    if let Some(hooks) = native_apps::hooks_for(pkg) {
                        keeps_unknown_data = hooks.keeps_unknown_data;
                        if let Ok(dir) = crate::addon::fs_sandbox::addon_data_dir(org_id, addon_id)
                        {
                            let ctx = native_apps::NativeAppContext {
                                db: &self.db,
                                addon_id,
                                org_id,
                                data_dir: dir,
                            };
                            match (hooks.teardown_plan)(&ctx) {
                                Ok(entries) => {
                                    for e in &entries {
                                        info!(
                                            "sync reconcile: native '{}' teardown: {} {:?} ({})",
                                            addon_id,
                                            if e.removed { "removing" } else { "keeping" },
                                            e.path,
                                            e.description
                                        );
                                    }
                                }
                                Err(e) => {
                                    warn!("sync reconcile: native '{addon_id}' teardown plan: {e}")
                                }
                            }
                            if let Err(e) = (hooks.teardown)(&ctx) {
                                warn!("sync reconcile: native '{addon_id}' teardown hook: {e}");
                                hook_failed = true;
                                keep_on_refusal = hooks.refusable_teardown;
                            }
                        }
                    }
                }
                crate::addon::storage_sql::close_addon_dbs(addon_id);
                crate::addon::app_db::close(addon_id);
                crate::addon::host_functions::document::forget_instance_locks(addon_id);
                let dirs = crate::addon::fs_sandbox::addon_data_dirs_in_all_orgs(addon_id)
                    .unwrap_or_else(|e| {
                        warn!("sync reconcile: katalogi danych '{addon_id}' nieczytelne: {e:?}");
                        Vec::new()
                    });
                remove_data_after_remote_teardown(
                    addon_id,
                    hook_failed,
                    keep_on_refusal,
                    keeps_unknown_data,
                    &dirs,
                );
                // Like a local uninstall: the persisted and in-RAM state of
                // every organization goes with the instance.
                self.purge_addon_state(addon_id);
                // The materializer's cascade purged the matrix rows - drop the
                // checker's cached (stale-allow) entries for the instance too.
                self.permission_checker.refresh_addon(addon_id);
                info!("sync reconcile: addon '{addon_id}' usuniety - odladowano i wyczyszczono");
                return;
            }
            Err(e) => {
                warn!("sync reconcile addon '{addon_id}': blad odczytu wiersza: {e}");
                return;
            }
        };
        if !addon.is_enabled {
            // Native apps: a disable that reached this node through sync must
            // stop the instance HERE too, not only on the node where the
            // admin clicked the toggle - otherwise a follower's engine (or
            // scheduler, replication runner, ...) keeps running forever. The
            // row (and its `manifest_json`) is still present - only the flag
            // flipped, unlike the remote-removal branch above which has
            // nothing left to read. Best-effort: a missing/unparseable
            // manifest just skips the notify, same as every other manifest
            // read on this path.
            if let Ok(manifest) = self.load_addon_manifest(addon_id) {
                native_apps::notify_enabled(
                    &self.db,
                    addon_id,
                    &addon.package_id,
                    &manifest,
                    false,
                );
            }
            self.unregister_addon_runtime(addon_id);
            // A disabled instance is still an installed one: the node that
            // installed it materialized its aliases, limits and migrations right
            // away, so every other node must too - otherwise the aliases appear
            // only where the instance happens to be enabled.
            self.materialize_installed_instance(&addon);
            return;
        }
        let pkg_dir = crate::addon::bundled::package_dir(&addon.package_id, &addon.package_version);
        if !pkg_dir.join("manifest.toml").exists() {
            // Package bytes not here yet (uploaded package whose blob is still in
            // flight). The sync runtime re-reconciles this instance once the
            // package blob lands - so this is a transient skip, not a failure.
            tracing::debug!(
                "sync reconcile addon '{addon_id}': pakiet '{}' v{} jeszcze niedostepny - \
                 czekam na blob pakietu",
                addon.package_id,
                addon.package_version
            );
            return;
        }
        let manifest = match self.load_addon_manifest(addon_id) {
            Ok(m) => m,
            Err(e) => {
                warn!("sync reconcile addon '{addon_id}': blad manifestu: {e}");
                return;
            }
        };
        // Odladuj przed ponownym zaladowaniem - idempotentny, czysty stan runtime
        // (np. po zmianie enable albo ponownym reconcile tej samej instancji).
        // A WASM runtime is swapped like an update: its open panels close
        // first and hear how the swap ended.
        if !manifest.is_native() {
            // A runtime that is ready and built from this very row stays: a
            // swap would reset every open panel and end the service loops
            // for nothing.
            let row = crate::db::repository::get_package_bundle_hash(
                &self.db,
                &addon.package_id,
                &addon.package_version,
            )
            .ok()
            .map(|hash| ReconciledRow {
                package_id: addon.package_id.clone(),
                package_version: addon.package_version.clone(),
                manifest: addon.manifest_json.clone(),
                bundle_hash: hash.unwrap_or_default(),
            });
            if row.is_some()
                && self.runtime_state(addon_id).is_none()
                && self.reconciled_rows.lock().get(addon_id) == row.as_ref()
            {
                tracing::debug!("sync reconcile addon '{addon_id}': runtime unchanged - no swap");
                return;
            }
            let panels = self.begin_swap(addon_id);
            self.unregister_addon_runtime(addon_id);
            let registered = self.register_reconciled(addon_id, &manifest, &pkg_dir);
            self.finish_swap(addon_id, panels, registered.as_ref().map(|_| ()));
            if let (Ok(()), Some(row)) = (registered, row) {
                self.reconciled_rows.lock().insert(addon_id.to_owned(), row);
            }
            return;
        }
        self.unregister_addon_runtime(addon_id);
        if self.materialize_reconciled(addon_id, &manifest, &pkg_dir).is_err() {
            return;
        }
        // Native instance replicated from another node: instead of the WASM
        // runtime, run the app's init hook (creates the local data dir/db) and
        // seed the permission defaults. Global install = every supported node
        // reconciles; each node records its own outcome in the synced
        // `__node_status/` registry so the admin GUI shows the whole fleet.
        if manifest.is_native() {
            if let Some(refusal) = native_apps::local_platform_refusal(&addon.package_id) {
                info!(
                    "sync reconcile: native '{addon_id}' unsupported na tej platformie ({}) - pomijam init",
                    std::env::consts::OS
                );
                native_apps::record_node_status(&self.db, addon_id, "unsupported", &refusal);
                return;
            }
            let Some(hooks) = native_apps::hooks_for(&addon.package_id) else {
                warn!(
                    "sync reconcile: native '{addon_id}' - brak hookow pakietu '{}' w tym buildzie core",
                    addon.package_id
                );
                native_apps::record_node_status(
                    &self.db,
                    addon_id,
                    "init_error",
                    "package has no hooks in this core build",
                );
                return;
            };
            let org_id = crate::services::org::DEFAULT_ORG_ID;
            let data_dir = match crate::addon::fs_sandbox::addon_data_dir(org_id, addon_id) {
                Ok(d) => d,
                Err(e) => {
                    warn!("sync reconcile: native '{addon_id}' data dir: {e:?}");
                    native_apps::record_node_status(
                        &self.db,
                        addon_id,
                        "init_error",
                        &format!("data dir: {e:?}"),
                    );
                    return;
                }
            };
            if let Err(e) = (hooks.init)(&native_apps::NativeAppContext {
                db: &self.db,
                addon_id,
                org_id,
                data_dir,
            }) {
                warn!("sync reconcile: native '{addon_id}' init hook: {e}");
                native_apps::record_node_status(
                    &self.db,
                    addon_id,
                    "init_error",
                    &format!("init hook: {e}"),
                );
                return;
            }
            // Reaches every node this instance replicates to, so a
            // replicated enable runs the hook fleet-wide, not just where the
            // admin clicked the toggle. `is_enabled` is always true here - the
            // disable case returned above before reaching this branch.
            native_apps::notify_enabled(&self.db, addon_id, &addon.package_id, &manifest, true);
            if let Err(e) = crate::addon::lifecycle::seed_permission_defaults(&self.db, &manifest) {
                warn!("sync reconcile: native '{addon_id}' defaults seed: {e}");
            }
            self.permission_checker.refresh_addon(addon_id);
            native_apps::record_node_status(&self.db, addon_id, "ready", "");
            info!("sync reconcile: native app '{addon_id}' zsynchronizowany (init OK)");
        }
    }

    /// Rebuilds the instance's derived state from its package under the
    /// activation gate, as an update does: an activation preparing the same
    /// organization beside it would run the same migrations twice, and the
    /// second ALTER fails on the column the first one added.
    fn materialize_derived_state(&self, manifest: &AddonManifest, pkg_dir: &Path) -> Result<()> {
        let gate = self.activation_gate(&manifest.addon_id);
        let _activation = gate.lock();
        crate::addon::lifecycle::materialize_addon_derived_state(&self.db, manifest, pkg_dir)
    }

    /// Materialization must succeed BEFORE the runtime registers, or an
    /// enabled addon would load without its SQL migrations, metadata and
    /// flows.
    fn materialize_reconciled(
        &self,
        addon_id: &str,
        manifest: &AddonManifest,
        pkg_dir: &Path,
    ) -> Result<()> {
        self.materialize_derived_state(manifest, pkg_dir)
            .inspect_err(|e| {
                warn!(
                    "sync reconcile addon '{addon_id}': blad materializacji stanu - NIE laduje runtime: {e:#}"
                );
            })
    }

    /// The registration half of a reconcile of an enabled WASM instance.
    /// Fails with the reason its runtime is not registered.
    fn register_reconciled(&self, addon_id: &str, manifest: &AddonManifest, pkg_dir: &Path) -> Result<()> {
        self.materialize_reconciled(addon_id, manifest, pkg_dir)?;
        self.admit_for_registration(addon_id)?;
        self.register_addon_runtime(manifest, pkg_dir).inspect_err(|e| {
            warn!("sync reconcile addon '{addon_id}': blad rejestracji runtime: {e}");
        })?;
        // The reconcile may have rebuilt the permission catalog from a newer
        // manifest - drop the checker's cached matrix so it re-reads it.
        self.permission_checker.refresh_addon(addon_id);
        info!("sync reconcile: addon '{addon_id}' zsynchronizowany i zaladowany");
        Ok(())
    }

    /// Rebuilds the local derived state of an installed but disabled instance from
    /// its package. A package whose bytes have not arrived yet is skipped: the sync
    /// runtime reconciles the instance again once the blob lands.
    fn materialize_installed_instance(&self, addon: &crate::db::models::Addon) {
        let pkg_dir = crate::addon::bundled::package_dir(&addon.package_id, &addon.package_version);
        if !pkg_dir.join("manifest.toml").exists() {
            return;
        }
        let manifest = match self.load_addon_manifest(&addon.addon_id) {
            Ok(manifest) => manifest,
            Err(e) => {
                warn!(
                    "sync reconcile addon '{}': blad manifestu: {e}",
                    addon.addon_id
                );
                return;
            }
        };
        if let Err(e) = self.materialize_derived_state(&manifest, &pkg_dir) {
            warn!(
                "sync reconcile addon '{}': blad materializacji stanu wylaczonej instancji: {e}",
                addon.addon_id
            );
        }
    }

    /// Iterates `manifest.aliases` and registers each in `model_aliases`
    /// with `owner_type='addon'`. Gated aliases are deactivated until the
    /// policy engine (M2) or admin (M16) activates them.
    ///
    /// All alias writes for the manifest run inside a single SQLite
    /// transaction. On any per-alias failure the transaction is dropped
    /// uncommitted, which rolls back not just the `model_aliases` rows but
    /// also the `model_alias_owners` and `model_alias_changes` audit rows
    /// inserted in this call (the audit table has no FK on the alias, so
    /// a row-by-row `DELETE` style rollback would leave orphan audit
    /// entries that look like duplicate "create" events on the next try).
    ///
    /// Visibility note: kept `pub` (not `pub(crate)`) because integration
    /// tests under `tests/install_flow_e2e.rs` and `tests/abi_error_sweep.rs`
    /// are a separate crate from `tentaflow-core` and need direct access to
    /// drive the manifest install path without spinning up a full WASM
    /// instance. Moving these tests under `src/addon/mod.rs::tests` would
    /// pull in heavy fixtures (DB pool, cipher, runtime) that are already
    /// owned by the integration layer - the cost outweighs the surface
    /// reduction.
    pub fn install_manifest_aliases(&self, manifest: &AddonManifest) -> Result<()> {
        use crate::db::repository::{
            add_alias_consumer_within_tx, audit_consumer_revoked_by_manifest_within_tx,
            audit_reconcile_uses_alias_within_tx, lookup_alias_visibility_within_tx,
            reconcile_uses_alias_for_alias_within_tx, revoke_obsolete_manifest_consumers_within_tx,
            upsert_uses_alias_within_tx, upsert_uses_model_within_tx,
        };

        // 1. Owned [[alias]] rows (model_aliases + owner + visibility + methods +
        //    gate). Shared with install_core / mesh-sync reconcile so the alias
        //    exists no matter which path materializes the addon.
        crate::addon::lifecycle::materialize_addon_aliases(&self.db, manifest)?;

        let mut conn = self
            .db
            .write()
            .map_err(|e| anyhow::anyhow!("db write for alias install: {}", e))?;
        let tx = conn.transaction()?;

        // 1b. Consumer whitelist for `restricted` aliases (manager-only - the
        //     materializer creates the alias rows, this reconciles who may
        //     consume them). Drop manifest-granted consumers no longer listed;
        //     admin-granted rows (`granted_by_user_id IS NOT NULL`) are kept.
        for alias_spec in &manifest.aliases {
            let alias_id = match lookup_alias_visibility_within_tx(&tx, &alias_spec.id)? {
                Some((id, _)) => id,
                None => continue,
            };
            let desired_consumers: &[String] = match alias_spec.visibility {
                crate::addon::manifest::AliasVisibility::Restricted => {
                    &alias_spec.allowed_consumers
                }
                _ => &[],
            };
            let revoked =
                revoke_obsolete_manifest_consumers_within_tx(&tx, alias_id, desired_consumers)
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "addon '{}' alias '{}' consumer revoke failed: {}",
                            manifest.addon_id,
                            alias_spec.id,
                            e
                        )
                    })?;
            for consumer in &revoked {
                audit_consumer_revoked_by_manifest_within_tx(
                    &tx,
                    &manifest.addon_id,
                    &alias_spec.id,
                    consumer,
                )?;
            }

            for consumer in &alias_spec.allowed_consumers {
                add_alias_consumer_within_tx(&tx, alias_id, consumer, None).map_err(|e| {
                    anyhow::anyhow!(
                        "addon '{}' alias '{}' consumer '{}' write failed: {}",
                        manifest.addon_id,
                        alias_spec.id,
                        consumer,
                        e
                    )
                })?;
            }
        }

        // 2. Process consumer-side [[uses_alias]] declarations. Status is
        //    computed against the current view of model_alias_visibility /
        //    model_alias_consumers (which already includes this addon's
        //    own [[alias]] writes above).
        for uses in &manifest.uses_aliases {
            let status = upsert_uses_alias_within_tx(
                &tx,
                &manifest.addon_id,
                &uses.id,
                uses.required,
                &uses.reason,
            )?;
            if uses.required && status != "granted" && status != "auto_granted" {
                anyhow::bail!(
                    "addon '{}' requires alias '{}' but grant_status='{}'; install rejected",
                    manifest.addon_id,
                    uses.id,
                    status
                );
            }
        }

        // 3. Same for [[uses_model]].
        for uses in &manifest.uses_models {
            let status = upsert_uses_model_within_tx(
                &tx,
                &manifest.addon_id,
                &uses.id,
                uses.required,
                &uses.reason,
            )?;
            if uses.required && status != "granted" && status != "auto_granted" {
                anyhow::bail!(
                    "addon '{}' requires model '{}' but grant_status='{}'; install rejected",
                    manifest.addon_id,
                    uses.id,
                    status
                );
            }
        }

        // 4. Reconciliation. For each alias we just (re)installed, scan
        //    addon_uses_alias rows pointing at this alias and recompute
        //    statuses. Audit every transition as risk_class=A.
        for alias_spec in &manifest.aliases {
            // Only reconcile when the alias actually exists in this tx -
            // gated aliases are still inserted, but stay is_active=0.
            if lookup_alias_visibility_within_tx(&tx, &alias_spec.id)?.is_none() {
                continue;
            }
            let transitions = reconcile_uses_alias_for_alias_within_tx(&tx, &alias_spec.id)?;
            for (consumer, before, after) in transitions {
                audit_reconcile_uses_alias_within_tx(
                    &tx,
                    &consumer,
                    &alias_spec.id,
                    &before,
                    &after,
                )?;
            }
        }

        tx.commit()?;
        drop(conn);
        self.reload_router_alias_cache();
        Ok(())
    }

    /// Uninstalls an instance: removes it from the database, purges its
    /// state and its data directory (orgs/<org>/addons/<addon_id>/), which
    /// are its own. The shared package store is left alone. Serialized with
    /// every other lifecycle operation of the instance by its op lock.
    pub fn uninstall_instance(&self, addon_id: &str) -> Result<()> {
        info!("Odinstalowanie instancji: {}", addon_id);
        // A refresh may activate the addon while holding a storage read lock.
        let _knowledge = knowledge::STORAGE.write();
        knowledge::invalidate(Some(addon_id));
        let op = self.addon_op_lock(addon_id);
        let _guard = op.lock();
        self.set_runtime_state(addon_id, Some(RuntimeState::Removed));
        self.unregister_addon_runtime(addon_id);
        lifecycle::uninstall_instance(addon_id, &self.db)?;
        self.event_bus.unsubscribe_all(addon_id);
        // A2: instance data is its own - drop its RAM shard and purge its rows.
        self.purge_addon_state(addon_id);
        info!("Instancja '{}' odinstalowana", addon_id);
        Ok(())
    }

    /// A2 uninstall cleanup: drop the in-RAM state shard (any unflushed durable
    /// writes are intentionally discarded - the addon is being removed) and
    /// purge its persisted rows from SQLite. Best-effort: a purge failure is
    /// logged, not fatal, so it never blocks uninstall (orphaned rows are inert
    /// and a reinstall under the same id reloads them, which is acceptable).
    fn purge_addon_state(&self, addon_id: &str) {
        let store = state_store::AddonStateStore::global();
        store.drop_addon(addon_id);
        // L1: the addon is being removed - drop its latest LiDAR frame slot too
        // (keyed by addon_id == robot_id), matching the state shard's
        // best-effort purge-on-uninstall lifecycle above. Like `drop_addon`, this
        // is best-effort: on a force-uninstall while a service tick is still alive,
        // a later `lidar_publish_v1` can transiently recreate the slot (the hub
        // analog of the state store re-resolving a fresh, orphaned shard). It is
        // bounded - at most one latest-wins frame (≤4 MiB) until the tick dies.
        crate::services::lidar_hub::LidarStreamHub::global().remove(addon_id);
        crate::services::slam_scene::SlamSceneManager::global().remove(addon_id);
        crate::services::localization::LocalizationEngine::global().remove(addon_id);
        crate::services::mobile_camera::MobileCameraIngest::global().remove(addon_id);
        if let Err(e) = state_flusher::purge_addon(&self.db, addon_id) {
            warn!(
                "addon state: purge on uninstall failed for '{}': {}",
                addon_id, e
            );
        }
    }

    /// Starts a new pool generation after the addon's runtime was swapped
    /// (or taken down) and drops every pooled instance of the old one; an
    /// instance lent out now is dropped when it comes back (`pool_return`).
    fn advance_generation(&self, addon_id: &str) {
        let dropped = {
            let mut instances = self.instances.lock();
            self.end_pool_generation(addon_id);
            if let Some(generation) = self.pool_generations.lock().get_mut(addon_id) {
                generation.code_since = generation.number;
            }
            self.instance_total.lock().remove(addon_id);
            instances.remove(addon_id).unwrap_or_default()
        };
        self.compiled_modules.write().remove(addon_id);
        // Every service loop of the addon ends, also one whose instance is
        // out of the map in a tick right now: it would never be pooled again
        // and would report a missing instance on every interval.
        for instance_id in self.cancel_service_tasks(addon_id, None) {
            self.service_instance_ids.lock().remove(&instance_id);
        }
        for instance in dropped {
            self.service_instance_ids
                .lock()
                .remove(&instance.instance_id);
            self.abandon_instance(&instance.instance_id);
        }
    }

    /// Cancels and forgets the service loops of `addon_id` built in
    /// generation `up_to` or before it, every loop with `None`; returns their
    /// instance ids.
    fn cancel_service_tasks(&self, addon_id: &str, up_to: Option<u64>) -> Vec<String> {
        let mut ids = Vec::new();
        self.service_tasks.lock().retain(|(addon, _), task| {
            if addon != addon_id || up_to.is_some_and(|last| task.generation > last) {
                return true;
            }
            task.token.cancel();
            ids.push(task.instance_id.clone());
            false
        });
        ids
    }

    /// Ids of the addon's service instances, also one that is in a tick.
    fn service_instance_ids_of(&self, addon_id: &str) -> Vec<String> {
        self.service_tasks
            .lock()
            .iter()
            .filter(|((addon, _), _)| addon == addon_id)
            .map(|(_, task)| task.instance_id.clone())
            .collect()
    }

    /// The one return of a borrowed worker (a call, an event, a replacement):
    /// [`Self::pool_return`], except that a counted worker which is no
    /// service instance is dropped instead while its generation counts more
    /// workers than its cap, which service loops (one per organization) may
    /// hold over it. The decision and the count change happen under the pool
    /// lock, so two returns never both keep, or both drop, the last worker
    /// over the cap. Returns the worker when it is to be dropped.
    fn return_worker(&self, addon_id: &str, mut instance: AddonInstance) -> Option<AddonInstance> {
        let mut instances = self.instances.lock();
        // A service instance lent to an event or a call when a stop gave up
        // on it: the stop settled its loop and count, and only its `on_stop`
        // is left. Pooled, it would serve again beside its successor.
        let retired = self
            .pool_generations
            .lock()
            .get_mut(addon_id)
            .is_some_and(|current| current.retired.remove(&instance.instance_id).is_some());
        if retired {
            drop(instances);
            Self::stop_retired(&mut instance);
            return Some(instance);
        }
        if instance.generation != current_generation(&self.pool_generations, addon_id) {
            return Some(instance);
        }
        if instance.counted && !self.service_instance_ids.lock().contains(&instance.instance_id) {
            let mut totals = self.instance_total.lock();
            if let Some(count) = totals
                .get_mut(addon_id)
                .filter(|c| c.generation == instance.generation && c.count > c.cap)
            {
                count.count -= 1;
                return Some(instance);
            }
        }
        instances
            .entry(addon_id.to_string())
            .or_default()
            .push(instance);
        None
    }

    /// Puts `instance` back into the pool when it belongs to the current
    /// generation of `addon_id` and no stop retired it; otherwise hands it
    /// back to be dropped, with whether a stop retired it (its `on_stop` is
    /// still due). The check and the push happen under the `instances`
    /// lock, which a generation change and a retiring stop also hold. Only a
    /// service loop returns its own instance this way; every other return is
    /// [`Self::return_worker`].
    fn pool_return(
        instances_map: &Mutex<HashMap<String, Vec<AddonInstance>>>,
        generations: &Mutex<HashMap<String, PoolGeneration>>,
        addon_id: &str,
        instance: AddonInstance,
    ) -> Option<(AddonInstance, bool)> {
        let mut instances = instances_map.lock();
        {
            let mut generations = generations.lock();
            let current = generations.entry(addon_id.to_string()).or_default();
            // Retired first: a disable ends the generation right after the
            // stop that retired it, and `on_stop` is still due then.
            if current.retired.remove(&instance.instance_id).is_some() {
                return Some((instance, true));
            }
            if instance.generation != current.number {
                return Some((instance, false));
            }
        }
        instances
            .entry(addon_id.to_string())
            .or_default()
            .push(instance);
        None
    }

    /// Whether a retired service instance of `org` is still out, so a tick
    /// of that organization must not run beside it. A wait past
    /// [`RETIRED_TICK_REPORT_AFTER`] is logged once per retired instance.
    fn retired_service_out(
        generations: &Mutex<HashMap<String, PoolGeneration>>,
        addon_id: &str,
        org: &str,
    ) -> bool {
        let mut generations = generations.lock();
        let Some(current) = generations.get_mut(addon_id) else {
            return false;
        };
        let mut out = false;
        for (instance_id, retired) in current.retired.iter_mut().filter(|(_, r)| r.org == org) {
            out = true;
            if !retired.reported && retired.since.elapsed() >= RETIRED_TICK_REPORT_AFTER {
                retired.reported = true;
                warn!(
                    addon = addon_id,
                    org,
                    instance = %instance_id,
                    "service ticks wait for a retired instance still running after {:?}",
                    RETIRED_TICK_REPORT_AFTER
                );
            }
        }
        out
    }

    /// Runs the `on_stop` a stop could not run on a service instance it
    /// retired while the instance was out.
    fn stop_retired(instance: &mut AddonInstance) {
        instance.store.data().net_manager.clone().lock().close_all();
        let export = instance.language_adapter.export_on_stop();
        if let Ok(on_stop) = instance.instance.get_typed_func::<(), i32>(&mut instance.store, export) {
            if let Err(e) = on_stop.call(&mut instance.store, ()) {
                warn!("{export}() of retired service '{}': {e}", instance.instance_id);
            }
        }
    }

    /// Takes every runtime artifact of the addon out of the manager: stops
    /// its wasm instances, drops the module cache, unregisters tools and flow
    /// blocks, invalidates the FlowCache and deactivates aliases. Leaves the
    /// database and data to the caller (uninstall/update). Shared by
    /// uninstall_instance, rebind, a removal by sync and update_instance (hot
    /// reload).
    fn unregister_addon_runtime(&self, addon_id: &str) {
        // Anything that takes the runtime down outside a swap (disable,
        // uninstall, a removal by sync) ends the panels. A swap closed its
        // panels when it began, and a panel opened since waits for its end.
        // Panels first (§2.8 step 1): their documents close `Expired` and
        // their pending opens `Cancelled`; only what no panel held is left
        // to the addon's close.
        if self.runtime_state(addon_id) != Some(RuntimeState::Updating) {
            self.unload_panels(addon_id);
        }
        self.reconciled_rows.lock().remove(addon_id);
        crate::collab::global().close_addon(addon_id);
        if let Err(e) = self.stop_addon_instances(addon_id) {
            warn!(
                "stopping the instances of addon '{}' failed: {}",
                addon_id, e
            );
        }

        // An activation that began before the generation moves would
        // otherwise go on to re-activate the aliases deactivated below.
        let gate = self.activation_gate(addon_id);
        let _activation = gate.lock();

        // A worker still lent out runs the old module: it must not be pooled
        // or replaced when its call returns, and the cached module of this
        // generation is never used again.
        self.advance_generation(addon_id);

        // Usun zarejestrowane narzedzia.
        self.registered_tools
            .write()
            .retain(|t| t.addon_id != addon_id);

        // Usun custom flow bloki - adapter resolver natychmiast przestanie ich
        // znajdowac.
        self.flow_blocks_registry.unregister_addon_blocks(addon_id);

        // Invalidate FlowCache - cached `CompiledFlow` moze miec dangling
        // reference do bloku tego addonu, ktory wlasnie znika z resolvera.
        if let Some(router) = self.router.read().clone() {
            if let Some(dispatcher) = router.flow_dispatcher() {
                dispatcher.invalidate_cache();
            }
        }

        // Deaktywuj aliasy posiadane przez addon - czytamy owner table wprost
        // (manifest moze byc juz nieosiagalny). Owner rows zostaja dla audytu.
        self.deactivate_aliases_owned_by_addon(addon_id);

        // Zamknij i usun wszystkie kanaly WebRTC tego addonu (peer connections
        // nie moga przeciekac po unload/disable/uninstall).
        crate::addon::host_functions::webrtc::cleanup_addon_channels(addon_id);
    }

    /// Instaluje NOWA instancje pakietu z katalogu pod wlasnym addon_id i
    /// rejestruje jej runtime (toole, flow bloki z katalogu pakietu, aliasy).
    /// Zwraca addon_id utworzonej instancji. Nie startuje jej - start jest
    /// osobna akcja (jak przy install_addon).
    pub fn install_instance(
        &self,
        package_id: &str,
        version: &str,
        display_name: &str,
        config: &std::collections::BTreeMap<String, String>,
    ) -> Result<String> {
        info!(
            "Instalacja instancji pakietu '{}' v{} jako '{}'",
            package_id, version, display_name
        );
        let instance_id =
            lifecycle::install_instance(&self.db, package_id, version, display_name, config)?;
        self.permission_checker.refresh_addon(&instance_id);
        let manifest = self.load_addon_manifest(&instance_id)?;
        let pkg_dir = bundled::package_dir(package_id, version);
        self.register_addon_runtime(&manifest, &pkg_dir)?;
        info!(
            "Instancja '{}' (pakiet '{}' v{}) zainstalowana",
            instance_id, package_id, version
        );
        // New instances are disabled until permissions are configured. The
        // enable transition starts their services under the granted policy.
        Ok(instance_id)
    }

    /// Duplikuje istniejaca instancje: nowa instancja tego samego pakietu i
    /// wersji pod nowa nazwa, z pustymi danymi.
    pub fn duplicate_instance(
        &self,
        source_addon_id: &str,
        new_display_name: &str,
    ) -> Result<String> {
        let (package_id, version) =
            crate::db::repository::get_addon_instance_package_ref(&self.db, source_addon_id)?
                .ok_or_else(|| anyhow::anyhow!("instancja '{source_addon_id}' nie istnieje"))?;
        // Carry the source instance's connection-param values so the duplicate
        // passes required-param validation and points at the same robot.
        let config: std::collections::BTreeMap<String, String> =
            crate::db::repository::list_addon_config_rows(&self.db, source_addon_id)?
                .into_iter()
                .filter(|row| !row.is_secret)
                .map(|row| (row.key, row.value))
                .collect();
        self.install_instance(&package_id, &version, new_display_name, &config)
    }

    /// Hot-update instancji do innej (juz skatalogowanej) wersji jej pakietu,
    /// bez restartu glownego procesu TentaFlow i bez ruszania innych instancji.
    /// Zatrzymuje wasm instancji, podbija wersje + aplikuje brakujace migracje do
    /// jej wlasnego SQLite, przerejestrowuje toole/flow bloki/metadane z nowej
    /// wersji i restartuje instancje w trybie service (on-demand wstana leniwie
    /// z nowym modulem).
    pub fn update_instance(&self, addon_id: &str, target_version: &str) -> Result<()> {
        let Some(manifest) = self.swap_instance(addon_id, target_version)? else {
            return Ok(());
        };
        // Restart service-mode (on-demand instancje wstana leniwie przy
        // nastepnym wywolaniu, juz z nowym modulem).
        if let Some(service) = manifest.service.as_ref() {
            if service.enabled && service.tick_interval_ms.map(|i| i > 0).unwrap_or(false) {
                if let Err(e) = self.start_active_services(addon_id) {
                    warn!(
                        "Restart service instancji '{}' po update nie powiodl sie: {}",
                        addon_id, e
                    );
                }
            }
        }

        info!(
            "Instancja '{}' zaktualizowana do v{}",
            addon_id, target_version
        );
        Ok(())
    }

    /// [`Self::update_instance`] without starting its service: at boot the
    /// services start only after everything they call is up. `None` when the
    /// instance already runs this version with this content.
    fn swap_instance(&self, addon_id: &str, target_version: &str) -> Result<Option<AddonManifest>> {
        let (package_id, current) =
            crate::db::repository::get_addon_instance_package_ref(&self.db, addon_id)?
                .ok_or_else(|| anyhow::anyhow!("instancja '{addon_id}' nie istnieje"))?;
        if current == target_version {
            // Ta sama wersja: pomijamy TYLKO gdy tresc pakietu sie nie zmienila.
            // Bundled addony czesto wypuszczaja zmiany pod tym samym numerem wersji
            // - wtedy `bundle_hash` w katalogu rozni sie od zapisanego na instancji
            // i przeladowanie tej samej wersji odswieza manifest (uprawnienia, storage).
            let catalog_hash = crate::db::repository::get_package_bundle_hash(
                &self.db,
                &package_id,
                target_version,
            )?
            .unwrap_or_default();
            let installed_hash =
                crate::db::repository::get_instance_installed_bundle_hash(&self.db, addon_id)?;
            // A runtime the last swap left `Failed` is swapped again: a
            // repeated update is one of the ways out of that state.
            if (catalog_hash.is_empty() || catalog_hash == installed_hash)
                && self.runtime_state(addon_id) != Some(RuntimeState::Failed)
            {
                info!(
                    "Instancja '{}' juz na wersji {} bez zmian tresci - pomijam update",
                    addon_id, target_version
                );
                return Ok(None);
            }
            info!(
                "Instancja '{}' v{}: ta sama wersja, zmieniona tresc (bundle_hash) - przeladowuje",
                addon_id, target_version
            );
        }
        info!(
            "Hot-update instancji '{}': v{} -> v{}",
            addon_id, current, target_version
        );

        // Sekcja krytyczna pod per-instancyjnym lockiem: serializuje update
        // wzgledem rownoleglego startu/innego update tej samej instancji.
        // Restart service-mode robimy PO zwolnieniu locka, bo start_addon sam go
        // bierze (parking_lot Mutex nie jest reentrant).
        let manifest = {
            let op = self.addon_op_lock(addon_id);
            let _guard = op.lock();

            // Manifest sprzed update - do rollbacku gdy lifecycle zawiedzie.
            let old_manifest = self.load_addon_manifest(addon_id).ok();
            let old_ref = self.installed_ref(addon_id);
            let old_pkg_dir = bundled::package_dir(&package_id, &current);
            // A runtime already `Failed` has no working state to fall back to:
            // the derived state the failed swap left missing is rebuilt only by
            // a materialization that succeeds.
            let was_failed = self.runtime_state(addon_id) == Some(RuntimeState::Failed);
            let panels = self.begin_swap(addon_id);

            // 1. Zdejmij runtime: stop wasm instancji + czysc cache modulu +
            //    wyrejestruj toole/flow bloki + invalidate FlowCache.
            self.unregister_addon_runtime(addon_id);

            // 2. DB: podbij wersje, zaaplikuj brakujace migracje, zsynchronizuj
            //    metadane i flow templates. Zwraca docelowy manifest. Przy bledzie
            //    wiersz addons zostaje na starej wersji (migracje leca przed tx) -
            //    re-rejestrujemy stary runtime, zeby instancja nie zostala martwa.
            // No activation runs while the new manifest's SQL declarations
            // are written: one started before would write the old ones over
            // them, and one started meanwhile finds the generation moved.
            let result = {
                let gate = self.activation_gate(addon_id);
                let _activation = gate.lock();
                let result = lifecycle::update_instance(&self.db, addon_id, target_version);
                // The runtime was taken down before the swap, but a call that
                // came in meanwhile may have compiled the old module or read a
                // manifest from either side of it: none of that may survive.
                self.advance_generation(addon_id);
                result
            };
            // A swap can change the manifest even at the same version or
            // report an error after COMMIT. Publish the installed declarations
            // before a reopened panel can dispatch its first local action.
            self.permission_checker.refresh_addon(addon_id);
            let updated = match result {
                Ok(m) => m,
                Err(e) => {
                    // The upgrade may have failed after its COMMIT (metadata,
                    // engine flows): the row then names the new version and
                    // the old runtime is no rollback. Only a row still on the
                    // old version and content, read without error, is one.
                    let rolled_back = !was_failed
                        && old_ref.is_some()
                        && self.installed_ref(addon_id) == old_ref;
                    let restored = old_manifest
                        .filter(|_| rolled_back)
                        .map(|om| self.register_admitted(&om, &old_pkg_dir));
                    if let Some(Err(re)) = &restored {
                        warn!(
                            "Rollback re-rejestracji instancji '{}' po nieudanym update: {}",
                            addon_id, re
                        );
                    }
                    // Without a rollback the runtime stays down for the
                    // update's own failure, and that is its reason.
                    let outcome = match &restored {
                        Some(Ok(())) => Ok(()),
                        Some(Err(re)) => Err(re),
                        None => Err(&e),
                    };
                    self.finish_swap(addon_id, panels, outcome);
                    return Err(e);
                }
            };

            // 3. Zarejestruj runtime z nowej wersji (flow bloki z nowego katalogu
            //    pakietu). Gdy to zawiedzie, DB jest juz na nowej wersji -
            //    propagujemy blad; kolejny start/boot zarejestruje z DB.
            let pkg_dir = bundled::package_dir(&package_id, target_version);
            let registered = self.register_admitted(&updated, &pkg_dir);
            self.finish_swap(addon_id, panels, registered.as_ref().map(|_| ()));
            registered?;
            updated
        };
        Ok(Some(manifest))
    }

    /// Registers the runtime a swap ends with only after the check a
    /// registration at boot makes ([`Self::admit_for_registration`]): a swap
    /// that registered a module which cannot run would clear `Failed` for an
    /// addon every call then finds dead.
    fn register_admitted(&self, manifest: &AddonManifest, pkg_dir: &Path) -> Result<()> {
        if !manifest.is_native() {
            self.admit_for_registration(&manifest.addon_id)?;
        }
        self.register_addon_runtime(manifest, pkg_dir)
    }

    /// The version and content the instance row names, `None` when it cannot
    /// be read.
    fn installed_ref(&self, addon_id: &str) -> Option<(String, String)> {
        let version = crate::db::repository::get_addon_instance_package_ref(&self.db, addon_id)
            .ok()??
            .1;
        let hash =
            crate::db::repository::get_instance_installed_bundle_hash(&self.db, addon_id).ok()?;
        Some((version, hash))
    }

    /// Applies a connection-param config change (e.g. a new robot IP) to the
    /// instance's network rules and, when a rule target moved, swaps the
    /// runtime so host functions check the new manifest. A service instance
    /// that was running is started again; a stopped one stays stopped.
    /// Returns the hosts whose rules still await network approval (hosts, as
    /// the Network tab's allow list takes them).
    pub fn rebind_instance_connection(
        &self,
        addon_id: &str,
        acting_admin: Option<&str>,
    ) -> Result<Vec<String>> {
        let restart = {
            let op = self.addon_op_lock(addon_id);
            let _guard = op.lock();
            match lifecycle::rebind_instance_connection(&self.db, addon_id, acting_admin)? {
                None => None,
                Some(manifest) => {
                    let enabled = crate::db::repository::get_addon(&self.db, addon_id)?
                        .map(|a| a.is_enabled)
                        .unwrap_or(false);
                    let was_running = self.service_running(addon_id);
                    let (package_id, version) =
                        crate::db::repository::get_addon_instance_package_ref(&self.db, addon_id)?
                            .ok_or_else(|| {
                                anyhow::anyhow!("instancja '{addon_id}' nie istnieje")
                            })?;
                    self.unregister_addon_runtime(addon_id);
                    // A disabled instance has no runtime registered (boot restores
                    // only enabled rows); the new manifest is picked up on enable.
                    if enabled {
                        // Same admission as a restart: a module that cannot
                        // run leaves the addon Failed, it never clears it.
                        if let Err(e) = self.register_admitted(
                            &manifest,
                            &bundled::package_dir(&package_id, &version),
                        ) {
                            self.set_runtime_state(addon_id, Some(RuntimeState::Failed));
                            return Err(e);
                        }
                    }
                    Some(enabled && was_running)
                }
            }
        };
        // start_addon takes the per-instance op lock itself (not reentrant).
        if restart == Some(true) {
            self.start_active_services(addon_id)?;
        }
        let mut pending: Vec<String> =
            crate::db::repository::get_addon_declared_network_rules(&self.db, addon_id)?
                .into_iter()
                .filter(|r| !r.approved)
                .map(|r| r.host)
                .collect();
        pending.dedup();
        Ok(pending)
    }

    /// Buduje w pełni zainicjalizowaną instancję WASM: state → store →
    /// instantiate → WASI `_start`/`_initialize` → `on_start`. Wspólne dla
    /// `start_addon` (instancja główna/serwisowa) i puli workerów
    /// (`acquire_instance`). `on_start` to inicjalizacja PER-INSTANCJA, więc
    /// każdy worker przechodzi ją niezależnie - zamierzone (instancje są
    /// wymienne, stan trwały idzie przez scope-keyed storage, nie pamięć WASM).
    #[allow(clippy::too_many_arguments)]
    fn build_ready_instance(
        &self,
        addon_id: &str,
        user_id: Option<String>,
        org_id: Option<String>,
        module: &CompiledAddon,
        manifest: AddonManifest,
        permissions: Vec<String>,
        // §2.5 - the provenance of the call this worker is being built FOR.
        call_provenance: AddonCallProvenance,
        background: BackgroundPrincipal,
        // The pool generation read before on_start runs: a stop during it
        // makes this worker stale.
        generation: u64,
    ) -> Result<AddonInstance> {
        let instance_id = uuid::Uuid::new_v4().to_string();
        let (mut store, instance, adapter) = self.boot_instance(
            addon_id,
            &instance_id,
            user_id.clone(),
            org_id,
            module,
            manifest,
            permissions,
            call_provenance,
        )?;

        if let Ok(on_start) =
            instance.get_typed_func::<(), i32>(&mut store, adapter.export_on_start())
        {
            let started = match on_start.call(&mut store, ()) {
                Ok(0) => Ok(()),
                Ok(code) => Err(anyhow::anyhow!(
                    "{}() zwrócił błąd: {code}",
                    adapter.export_on_start()
                )),
                Err(e) => Err(anyhow::anyhow!(
                    "Błąd wywołania {}(): {e}",
                    adapter.export_on_start()
                )),
            };
            if let Err(e) = started {
                // `on_start` may have subscribed before it failed.
                self.abandon_instance(&instance_id);
                return Err(e);
            }
        }

        Ok(AddonInstance {
            addon_id: addon_id.to_string(),
            instance_id,
            user_id,
            store,
            instance,
            language_adapter: adapter,
            server_bundle: module.server_bundle,
            background,
            generation,
            counted: false,
            fresh: true,
        })
    }

    /// Only statically admitted modules reach the managed runtime bootstrap.
    /// No addon lifecycle export has run when this returns.
    #[allow(clippy::too_many_arguments)]
    fn boot_instance(
        &self,
        addon_id: &str,
        instance_id: &str,
        user_id: Option<String>,
        org_id: Option<String>,
        module: &CompiledAddon,
        manifest: AddonManifest,
        permissions: Vec<String>,
        call_provenance: AddonCallProvenance,
    ) -> Result<(
        WasmStore<AddonState>,
        WasmInstance,
        Box<dyn runtime::LanguageAdapter>,
    )> {
        let rt_id = manifest
            .runtime
            .clone()
            .unwrap_or_else(|| "wasmtime".to_string());
        let declares_collab_store = manifest.collab_store.is_some();
        let declares_file_store = !manifest.file_stores.is_empty();
        let is_system_call = user_id.is_none();
        let state = AddonState {
            addon_id: addon_id.to_string(),
            instance_id: instance_id.to_owned(),
            user_id: user_id.clone(),
            org_id,
            db: self.db.clone(),
            permissions,
            event_bus: self.event_bus.clone(),
            permission_checker: self.permission_checker.clone(),
            fuel_consumed: 0,
            is_system_call,
            call_provenance: call_provenance.for_code(module.code_generation),
            rate_limiter: None,
            net_manager: Arc::new(Mutex::new(
                host_functions::network::NetworkConnectionManager::new(),
            )),
            settings_cipher: self.settings_cipher.clone(),
            manifest: Arc::new(manifest),
            memory_limit: DEFAULT_MEMORY_LIMIT_BYTES,
            router: self.router.read().clone(),
            oauth_refresh_guard: self.oauth_refresh_guard.clone(),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            wasi: runtime::guest_wasi(addon_id),
            #[cfg(any(target_os = "ios", target_os = "android"))]
            store_limits: wasmi::StoreLimitsBuilder::new()
                .memory_size(DEFAULT_MEMORY_LIMIT_BYTES)
                .trap_on_grow_failure(true)
                .instances(10)
                .memories(1)
                .tables(10)
                .build(),
        };

        // WASI `_start` is guest code and may subscribe before a later step
        // fails; such an instance never serves.
        let booted = self.boot_store(addon_id, &rt_id, module, state, declares_collab_store, declares_file_store);
        if booted.is_err() {
            self.abandon_instance(instance_id);
        }
        booted
    }

    /// The fallible part of [`Self::boot_instance`] once its state is built.
    fn boot_store(
        &self,
        addon_id: &str,
        rt_id: &str,
        module: &CompiledAddon,
        state: AddonState,
        declares_collab_store: bool,
        declares_file_store: bool,
    ) -> Result<(
        WasmStore<AddonState>,
        WasmInstance,
        Box<dyn runtime::LanguageAdapter>,
    )> {
        let mut store = runtime::create_store(&self.engine, state)?;
        let adapter =
            runtime::adapter_for_runtime(rt_id).unwrap_or_else(|| Box::new(runtime::RustAdapter));
        let instance = runtime::instantiate(&self.linker, &mut store, &module.module)?;

        // .NET NativeAOT / CPython need _start or _initialize to bootstrap their
        // managed runtime before any lifecycle call.
        if adapter.needs_wasi_start() {
            let init_fuel = adapter.init_fuel_budget();
            if init_fuel > 0 {
                runtime::refuel_store(&mut store, init_fuel)?;
            }
            let wasi_start = instance
                .get_typed_func::<(), ()>(&mut store, "_start")
                .ok()
                .or_else(|| {
                    instance
                        .get_typed_func::<(), ()>(&mut store, "_initialize")
                        .ok()
                });
            if let Some(f) = wasi_start {
                f.call(&mut store, ())
                    .map_err(|e| anyhow::anyhow!("WASI _start/_initialize failed: {e}"))?;
            }
            runtime::refuel_store(&mut store, DEFAULT_FUEL_LIMIT)?;
        }
        collab_exports::check_collab_exports(
            addon_id,
            declares_collab_store,
            &instance,
            &mut store,
        )?;
        collab_exports::check_file_exports(addon_id, declares_file_store, &instance, &mut store)?;
        if !store.data().manifest.knowledge_sources.is_empty() {
            use tentaflow_sdk_spec::protocol::knowledge::{
                KNOWLEDGE_FETCH_EXPORT, KNOWLEDGE_MANIFEST_EXPORT,
            };
            for export in [KNOWLEDGE_MANIFEST_EXPORT, KNOWLEDGE_FETCH_EXPORT] {
                instance
                    .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut store, export)
                    .map_err(|_| {
                        anyhow::anyhow!("addon '{addon_id}' lacks knowledge export {export}")
                    })?;
            }
        }
        Ok((store, instance, adapter))
    }

    /// Registration gate of boot and sync reconcile: an enabled instance whose
    /// module does not speak this node's addon wire gets no tools or flow
    /// blocks, and this node records `wire_rev_refused` in the instance's
    /// `__node_status/` registry, which the dashboard shows on the addon. An
    /// admitted instance drops such a record. A package that cannot run at
    /// all ([`AddonPackageUnusable`]: module missing, unreadable, not
    /// compiling or not booting) is refused too and recorded
    /// `runtime_failed`. A database that could not be read
    /// ([`AddonStoreUnavailable`]) refuses this registration without
    /// recording anything against the package. A refusal is returned as the
    /// error that caused it, so a swap ending on it tells the two apart.
    fn admit_for_registration(&self, addon_id: &str) -> Result<()> {
        let Err(e) = self.verify_wire_rev(addon_id) else {
            native_apps::clear_node_status(&self.db, addon_id, WIRE_REV_REFUSED_STATUS);
            return Ok(());
        };
        if e.is::<AddonPackageUnusable>() {
            warn!("addon '{addon_id}' not registered: {e}");
            self.record_runtime_failed(addon_id);
        } else if e.is::<AddonStoreUnavailable>() {
            // Refused for now, recorded nowhere: the next registration
            // reads the package again.
            warn!("addon '{addon_id}' not registered, not a package fault: {e}");
        } else if let Some(refused) = e.downcast_ref::<AddonWireRevRefused>() {
            warn!("addon '{addon_id}' not registered: {refused}");
            native_apps::record_node_status(
                &self.db,
                addon_id,
                WIRE_REV_REFUSED_STATUS,
                &refused.to_string(),
            );
        } else {
            warn!("addon '{addon_id}' not registered: {e:#}");
        }
        Err(e)
    }

    /// Enable-time gate: boots the addon's module once, without `on_start`.
    /// Fails with [`AddonWireRevRefused`] when it does not speak this node's
    /// addon wire, and with the boot error when it cannot start for another
    /// reason. Every later start repeats the same check. A native app has
    /// no module and speaks no addon wire: it passes.
    pub fn verify_wire_rev(&self, addon_id: &str) -> Result<()> {
        // Every step reads the package the same way: a failed read of the
        // database says nothing about the package, anything else does.
        let unusable = |e: anyhow::Error| -> anyhow::Error {
            if e.is::<AddonWireRevRefused>() {
                return e;
            }
            let addon_id = addon_id.to_owned();
            let reason = format!("{e:#}");
            if is_store_unavailable(&e) {
                return AddonStoreUnavailable { addon_id, reason }.into();
            }
            AddonPackageUnusable { addon_id, reason }.into()
        };
        let manifest = self.load_addon_manifest(addon_id).map_err(unusable)?;
        if manifest.is_native() {
            return Ok(());
        }
        let module = self
            .get_or_compile_module(addon_id, self.pool_generation(addon_id))
            .map_err(unusable)?;
        let permissions = self.load_addon_permissions(addon_id).map_err(unusable)?;
        let probe_id = uuid::Uuid::new_v4().to_string();
        let booted = self.boot_instance(
            addon_id,
            &probe_id,
            None,
            None,
            &module,
            manifest,
            permissions,
            AddonCallProvenance::addon(),
        )
        .map(|_| ());
        // The probe never serves, also when it booted.
        self.abandon_instance(&probe_id);
        booted.map_err(unusable)
    }

    /// Górny limit instancji workerów per addon. Z manifestu `[runtime].max_concurrency`
    /// (jeśli >0), inaczej `min(8, liczba_rdzeni)`. Limit bounduje pamięć puli;
    /// pod chwilowym burstem powyżej limitu `acquire_instance` tworzy efemeryczne
    /// instancje (dropowane przy zwrocie), więc nigdy nie blokuje na twardo.
    fn pool_cap(&self, manifest: &AddonManifest) -> usize {
        manifest
            .runtime_overrides
            .as_ref()
            .and_then(|rt| rt.max_concurrency)
            .filter(|n| *n > 0)
            .map(|n| n as usize)
            .unwrap_or_else(|| num_cpus::get().clamp(1, 8))
    }

    /// Counts a new worker of `generation` against `cap`, the one check every
    /// creation path goes through. A generation other than the current one is
    /// never counted (its workers return to no pool). Returns whether the
    /// worker was counted.
    fn reserve_worker(&self, addon_id: &str, generation: u64, cap: usize) -> bool {
        self.count_worker(addon_id, generation, cap, false)
    }

    /// [`Self::reserve_worker`] that may go over `cap` when `over_cap`: the
    /// service instance of a start whose every place is lent out. The
    /// workers over the cap are dropped as they come back
    /// ([`Self::return_worker`]).
    fn count_worker(&self, addon_id: &str, generation: u64, cap: usize, over_cap: bool) -> bool {
        if generation != self.pool_generation(addon_id) {
            return false;
        }
        let mut totals = self.instance_total.lock();
        let entry = totals.entry(addon_id.to_string()).or_insert(WorkerCount {
            generation,
            count: 0,
            cap,
        });
        if entry.generation > generation {
            return false;
        }
        if entry.generation < generation {
            *entry = WorkerCount { generation, count: 0, cap };
        }
        entry.cap = cap;
        if entry.count >= cap && !over_cap {
            return false;
        }
        entry.count += 1;
        true
    }


    /// Takes a counted worker of `generation` out of the count. A count of
    /// another generation is left alone: it was reset since the worker was
    /// counted. Returns the workers still counted in `generation`, `None`
    /// when its count is gone.
    fn unreserve_worker(&self, addon_id: &str, generation: u64) -> Option<usize> {
        let mut totals = self.instance_total.lock();
        let entry = totals.get_mut(addon_id)?;
        if entry.generation != generation {
            return None;
        }
        entry.count = entry.count.saturating_sub(1);
        Some(entry.count)
    }

    /// Workers counted in the current pool generation of `addon_id`.
    #[cfg(test)]
    fn counted_workers(&self, addon_id: &str) -> usize {
        let generation = self.pool_generation(addon_id);
        self.instance_total
            .lock()
            .get(addon_id)
            .filter(|c| c.generation == generation)
            .map_or(0, |c| c.count)
    }

    /// Lends a ready worker for a call (a tool, a panel open, a store
    /// export), and is the one lazy start of an addon: no caller starts the
    /// pool before it. The pool is keyed by organization: the worker lent
    /// serves exactly `org_id`, the organization the call acts for. In order:
    /// (1) an idle worker of that organization (service instances skipped),
    /// (2) a new one built for it up to `pool_cap`, taking the place of an
    /// idle worker of another organization when the cap is full, (3) a short
    /// wait for one of its own to come back, (4) a burst worker over the cap.
    /// A worker of another organization is never handed out. Returns
    /// `(instance, ephemeral)`; `release_instance` drops an ephemeral one and
    /// pools the rest.
    fn acquire_instance(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: Option<String>,
        system: bool,
        call_provenance: AddonCallProvenance,
        pool_wait: std::time::Duration,
    ) -> Result<(AddonInstance, bool)> {
        let call_provenance = call_provenance.on_behalf_of(user_id.as_deref());
        // A UI call pinned at admission runs on the code it was admitted
        // under, or not at all: no code of another generation may run for
        // it, `on_start` of a worker built for it included.
        let pin = call_provenance.ui.as_ref().and_then(|ui| ui.ticket.pinned());
        let unloaded = || -> anyhow::Error { AddonUnloaded { addon_id: addon_id.to_owned() }.into() };

        // (1) An idle worker of the call's organization.
        if let Some(inst) =
            self.take_idle_instance(addon_id, org_id, &user_id, system, &call_provenance)
        {
            if pin.is_some_and(|pin| !self.pin_admits(addon_id, pin, inst.generation)) {
                self.release_instance(addon_id, inst, false);
                return Err(unloaded());
            }
            return Ok((inst, false));
        }

        // A hot update swaps the module, manifest and permissions and starts
        // a new pool generation. The generation is read before them and
        // checked again once the worker is built: a worker that may hold
        // the old code under the new number, or the new code under the old
        // one, is dropped and built again.
        for _ in 0..GENERATION_RACE_RETRIES {
            // An organization's on-demand workers take its starter's org
            // value and background identity, so an event such a worker
            // subscribed to runs as the starter, not as the caller the worker
            // happens to be built for. Without a start of that organization
            // in this generation the worker is built for the organization
            // itself, its background work running as the addon's system
            // identity there (`BackgroundPrincipal::org_system`).
            let generation = self.pool_generation(addon_id);
            if pin.is_some_and(|pin| !self.pin_admits(addon_id, pin, generation)) {
                return Err(unloaded());
            }
            let module = self.get_or_compile_module(addon_id, generation)?;
            let manifest = self.load_addon_manifest(addon_id)?;
            let permissions = self.load_addon_permissions(addon_id)?;
            // A swap marks the addon `updating` before it touches its code,
            // so code read above while it was not marked is the pinned one.
            if pin.is_some_and(|pin| !self.pin_admits(addon_id, pin, generation)) {
                return Err(unloaded());
            }
            match self.activate_for_call(addon_id, org_id, generation, &manifest) {
                Ok(()) => {}
                Err(e) if e.is::<GenerationMoved>() => {
                    if pin.is_some() {
                        return Err(unloaded());
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
            let cap = self.pool_cap(&manifest);
            let (current, starter) = self.pool_starter(addon_id, org_id);
            if current != generation {
                if pin.is_some() {
                    return Err(unloaded());
                }
                continue;
            }
            let (worker_org_id, background) = match starter {
                Some(s) => (s.org_id, s.background),
                // No start of this organization: the worker's own background
                // work (the events it subscribes to) runs as the addon's
                // system identity in this organization, like a boot start.
                None => (Some(org_id.to_owned()), BackgroundPrincipal::org_system()),
            };

            // (2) Grow up to the cap; a full cap gives up an idle worker of
            // another organization, which would otherwise hold its place
            // while this organization's calls queue.
            let mut counted = self.reserve_or_evict(addon_id, org_id, generation, cap);
            // Dedicated loops never return a borrowable worker.
            if !counted
                && !pool_wait.is_zero()
                && self
                    .service_tasks
                    .lock()
                    .keys()
                    .filter(|(id, _)| id == addon_id)
                    .count()
                    < cap
            {
                // (3) At the cap: wait briefly for a worker of this
                // organization to come back, or for a place another
                // organization's worker gives up.
                let deadline = std::time::Instant::now() + pool_wait;
                while std::time::Instant::now() < deadline {
                    if let Some(inst) =
                        self.take_idle_instance(addon_id, org_id, &user_id, system, &call_provenance)
                    {
                        if pin.is_some_and(|pin| !self.pin_admits(addon_id, pin, inst.generation)) {
                            self.release_instance(addon_id, inst, false);
                            return Err(unloaded());
                        }
                        return Ok((inst, false));
                    }
                    if self.reserve_or_evict(addon_id, org_id, generation, cap) {
                        counted = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }

            // No guest code of a generation that ended while this call
            // waited: an update or a stop meanwhile would run the old
            // module's `on_start` for nothing, or for a pinned UI call run
            // code it was not admitted under.
            if self.pool_generation(addon_id) != generation
                || pin.is_some_and(|pin| !self.pin_admits(addon_id, pin, generation))
            {
                if counted {
                    self.unreserve_worker(addon_id, generation);
                }
                if pin.is_some() {
                    return Err(unloaded());
                }
                continue;
            }

            // (4) A burst worker over the cap, dropped when returned.
            let built = self.build_ready_instance(
                addon_id,
                user_id.clone(),
                worker_org_id,
                &module,
                manifest,
                permissions,
                call_provenance.clone(),
                background,
                generation,
            );
            let current = matches!(&built, Ok(_))
                && self.pool_generation(addon_id) == generation
                && !pin.is_some_and(|pin| !self.pin_admits(addon_id, pin, generation));
            if counted && !current {
                // Only the generation it was counted in: a newer one counts
                // its own workers.
                self.unreserve_worker(addon_id, generation);
            }
            let mut inst = built?;
            if current {
                inst.counted = counted;
                return Ok((inst, !counted));
            }
            self.abandon_instance(&inst.instance_id);
            if pin.is_some() {
                return Err(unloaded());
            }
        }
        bail!("addon {addon_id} kept being updated while a worker was built")
    }

    /// Reserves a place for a new worker, giving up an idle worker of another
    /// organization than `keep_org` when the cap is full.
    fn reserve_or_evict(&self, addon_id: &str, keep_org: &str, generation: u64, cap: usize) -> bool {
        self.reserve_worker(addon_id, generation, cap)
            || (self.evict_idle_worker(addon_id, keep_org, generation)
                && self.reserve_worker(addon_id, generation, cap))
    }

    /// Counts a service instance of `generation`, which the cap never keeps
    /// from running: a free place, else the place of an idle worker (any
    /// organization's), else one over the cap. Decided under the `instances`
    /// lock that a returning worker's over-cap check also holds
    /// ([`Self::return_worker`]): a worker coming back meanwhile is either
    /// idle here and gives up its place, or sees the count over the cap and
    /// is dropped. Returns false only for a generation that moved on.
    fn reserve_service(&self, addon_id: &str, generation: u64, cap: usize) -> bool {
        let evicted = {
            let mut map = self.instances.lock();
            if self.reserve_worker(addon_id, generation, cap) {
                return true;
            }
            if self.pool_generation(addon_id) != generation {
                return false;
            }
            let svc = self.service_instance_ids.lock();
            let idle = map.get_mut(addon_id).and_then(|list| {
                list.iter()
                    .position(|i| {
                        i.counted && i.generation == generation && !svc.contains(&i.instance_id)
                    })
                    .map(|pos| list.remove(pos))
            });
            drop(svc);
            // An evicted worker hands its counted place to the service.
            if idle.is_none() {
                self.count_worker(addon_id, generation, cap, true);
            }
            idle
        };
        if let Some(evicted) = evicted {
            self.abandon_instance(&evicted.instance_id);
        }
        true
    }

    /// Drops what an instance that never serves again left behind outside
    /// the pool: its event subscriptions. Every path that abandons an
    /// instance (a stale or burst worker, a failed start, an eviction) ends
    /// here.
    fn abandon_instance(&self, instance_id: &str) {
        host_functions::events::cleanup_instance_subscriptions(&self.event_bus, instance_id);
    }

    /// Takes one idle, counted worker of the current `generation` that does
    /// not serve `keep_org` out of the pool and out of the count. Service
    /// instances stay. Returns whether one was taken.
    fn evict_idle_worker(&self, addon_id: &str, keep_org: &str, generation: u64) -> bool {
        let evicted = {
            let mut map = self.instances.lock();
            if self.pool_generation(addon_id) != generation {
                return false;
            }
            let Some(list) = map.get_mut(addon_id) else {
                return false;
            };
            let svc = self.service_instance_ids.lock();
            let Some(pos) = list.iter().position(|i| {
                i.counted
                    && i.generation == generation
                    && !svc.contains(&i.instance_id)
                    && worker_org(i.store.data().org_id.as_deref()) != keep_org
            }) else {
                return false;
            };
            let evicted = list.remove(pos);
            self.unreserve_worker(addon_id, generation);
            evicted
        };
        self.abandon_instance(&evicted.instance_id);
        true
    }

    /// Drops the idle workers of `org_id` (service instances stay), so the
    /// next call of that organization builds a fresh one and runs its
    /// `on_start`.
    pub fn retire_idle_workers(&self, addon_id: &str, org_id: &str) {
        let retired: Vec<AddonInstance> = {
            let mut map = self.instances.lock();
            let generation = self.pool_generation(addon_id);
            let Some(list) = map.get_mut(addon_id) else {
                return;
            };
            let svc = self.service_instance_ids.lock();
            let retired: Vec<AddonInstance> = list
                .extract_if(.., |i| {
                    !svc.contains(&i.instance_id)
                        && worker_org(i.store.data().org_id.as_deref()) == org_id
                })
                .collect();
            for worker in &retired {
                if worker.counted && worker.generation == generation {
                    self.unreserve_worker(addon_id, generation);
                }
            }
            retired
        };
        for worker in retired {
            self.abandon_instance(&worker.instance_id);
        }
    }

    /// Takes an idle worker of `org_id` that is not the service instance and
    /// gives it the identity of this call; its organization is the one it
    /// was built for. `None` when there is no such worker.
    ///
    /// Workers serve calls of different principals, so the identity that
    /// decides permissions (`user_id` + `is_system_call`) is set for every
    /// call: a worker built for a user must not make a system call under that
    /// user, nor the other way round. `system = true` gives `user_id = None`
    /// and `is_system_call = true` (the CR-006 path); a user call gives its
    /// `user_id` and `is_system_call = false`.
    fn take_idle_instance(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &Option<String>,
        system: bool,
        call_provenance: &AddonCallProvenance,
    ) -> Option<AddonInstance> {
        // Lock order: ALWAYS instances before service_instance_ids (as in
        // stop_addon), or the two could deadlock.
        #[cfg(test)]
        test_hooks::before_idle_lock();
        let (taken, stale) = {
            let mut map = self.instances.lock();
            // Read under the lock a generation change also holds: read before
            // it, a swap in between would make every worker of the new
            // generation look stale here.
            let generation = self.pool_generation(addon_id);
            let list = map.get_mut(addon_id)?;
            let svc = self.service_instance_ids.lock();
            // A service instance belongs to its loop, which a stop renumbers
            // and a swap cancels: never this filter's to drop.
            let stale: Vec<AddonInstance> = list
                .extract_if(.., |i| {
                    i.generation != generation && !svc.contains(&i.instance_id)
                })
                .collect();
            let taken = list
                .iter()
                .position(|i| {
                    !svc.contains(&i.instance_id)
                        && worker_org(i.store.data().org_id.as_deref()) == org_id
                })
                .map(|pos| list.remove(pos));
            (taken, stale)
        };
        for old in stale {
            self.abandon_instance(&old.instance_id);
        }
        let mut inst = taken?;
        inst.fresh = false;
        let state = inst.store.data_mut();
        state.user_id = user_id.clone();
        state.is_system_call = system;
        // §2.5 - same reason as the two lines above: the worker last served a
        // different caller, and a stale origin would credit this call to them.
        // The worker's code stays its own whoever borrows it.
        state.call_provenance = call_provenance
            .clone()
            .for_code(state.call_provenance.code_generation);
        inst.user_id = user_id.clone();
        Some(inst)
    }

    /// Returns a borrowed worker. A burst worker (over the cap) was never
    /// counted and is dropped; a counted one goes back to the pool. A worker
    /// of a pool torn down while it was lent out is dropped without touching
    /// the count, which the teardown already reset.
    fn release_instance(&self, addon_id: &str, mut instance: AddonInstance, ephemeral: bool) {
        // A pooled worker also serves events, which take it without
        // `take_idle_instance`; an identity or UI stamp left behind would run
        // them as the caller that just finished and send their renders to
        // that caller's connection.
        instance.enter_background();
        if ephemeral {
            if instance.counted {
                self.unreserve_worker(addon_id, instance.generation);
            }
            self.abandon_instance(&instance.instance_id);
            return;
        }
        if let Some(old) = self.return_worker(addon_id, instance) {
            self.abandon_instance(&old.instance_id);
            tracing::debug!(addon = %addon_id, instance = %old.instance_id, "worker dropped on return");
        }
    }

    /// Drops a worker whose guest was cut off by its call deadline or
    /// interrupt, instead of pooling it. When it was the addon's last worker,
    /// a fresh one is built with the same organization and background
    /// identity: later workers
    /// copy both from a pooled one, and an empty pool would start them with
    /// none. Only while the addon still runs the pool the worker came from:
    /// a stop, an update or an uninstall since the call started (a newer pool
    /// generation) or a disabled addon gets no replacement.
    fn discard_instance(&self, addon_id: &str, instance: AddonInstance, ephemeral: bool) {
        // Serializes the replacement with start, update and uninstall of the
        // same addon, which swap its module and pool.
        let op = self.addon_op_lock(addon_id);
        let _op_guard = op.lock();
        let instance_id = instance.instance_id.clone();
        let org_id = instance.store.data().org_id.clone();
        let background = instance.background.clone();
        let generation = instance.generation;
        let counted = instance.counted;
        instance.end_call();
        drop(instance);
        self.abandon_instance(&instance_id);
        warn!(addon = %addon_id, instance = %instance_id, "worker discarded: its call was cut off");
        let remaining = {
            let _instances = self.instances.lock();
            if generation != self.pool_generation(addon_id) || !counted {
                // The teardown already reset the count and the addon is no
                // longer running this pool, or the worker was never counted.
                return;
            }
            self.unreserve_worker(addon_id, generation).unwrap_or(0)
        };
        if ephemeral || remaining > 0 {
            return;
        }
        match crate::db::repository::get_addon(&self.db, addon_id) {
            Ok(Some(addon)) if addon.is_enabled => {}
            _ => return,
        }
        if let Err(e) = self.replace_last_worker(addon_id, org_id, background, generation) {
            warn!(addon = %addon_id, "replacement worker not built: {e}");
        }
    }

    /// Builds the replacement of the addon's last worker and pools it, unless
    /// the pool generation moved past `generation` while it was built.
    fn replace_last_worker(
        &self,
        addon_id: &str,
        org_id: Option<String>,
        background: BackgroundPrincipal,
        generation: u64,
    ) -> Result<()> {
        let module = self.get_or_compile_module(addon_id, generation)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        let permissions = self.load_addon_permissions(addon_id)?;
        if !self.reserve_worker(addon_id, generation, self.pool_cap(&manifest)) {
            return Ok(());
        }
        let built = self.build_ready_instance(
            addon_id,
            background.user_id.clone(),
            org_id,
            &module,
            manifest,
            permissions,
            AddonCallProvenance::addon(),
            background,
            generation,
        );
        match built {
            Ok(mut instance) => {
                instance.counted = true;
                if let Some(old) = self.return_worker(addon_id, instance) {
                    self.abandon_instance(&old.instance_id);
                }
                Ok(())
            }
            Err(e) => {
                self.unreserve_worker(addon_id, generation);
                Err(e)
            }
        }
    }

    /// A first call in another organization also activates background work
    /// there. Only a cold start takes the lifecycle lock, before activation.
    fn activate_for_call(
        &self,
        addon_id: &str,
        org_id: &str,
        generation: u64,
        manifest: &AddonManifest,
    ) -> Result<()> {
        if !manifest.runs_service()
            || self
                .service_tasks
                .lock()
                .contains_key(&(addon_id.to_owned(), org_id.to_owned()))
        {
            return self.activate_for_org(addon_id, org_id, generation, manifest);
        }
        let op = self.addon_op_lock(addon_id);
        let _guard = op.lock();
        if self.pool_generation(addon_id) != generation {
            return Err(GenerationMoved {
                addon_id: addon_id.to_owned(),
            }
            .into());
        }
        self.start_locked(addon_id, None, Some(org_id.to_owned()), generation)?;
        Ok(())
    }

    /// Installation activates the default organization. A later call can
    /// activate another one even if it never writes durable state or SQL.
    fn start_active_services(&self, addon_id: &str) -> Result<()> {
        let op = self.addon_op_lock(addon_id);
        let _guard = op.lock();
        if !self.load_addon_manifest(addon_id)?.runs_service() {
            return Ok(());
        }
        let generation = self.pool_generation(addon_id);
        let orgs = {
            let conn = self.db.read()?;
            let mut query = conn.prepare(
                "SELECT org_id FROM addon_service_orgs WHERE addon_id = ?1 AND org_id <> ?2 ORDER BY org_id",
            )?;
            let rows = query
                .query_map([addon_id, crate::services::org::DEFAULT_ORG_ID], |row| {
                    row.get::<_, String>(0)
                })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut first_error = None;
        for org in std::iter::once(None).chain(orgs.into_iter().map(Some)) {
            if let Err(e) = self.start_locked(addon_id, None, org.clone(), generation) {
                warn!(
                    addon = addon_id,
                    org = worker_org(org.as_deref()),
                    "service start failed: {e:#}"
                );
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Uruchamia addon - tworzy instancje WASM, zwraca instance_id.
    ///
    /// F2 P1.b - `org_id` scopes the instance to its owning tenant. `None`
    /// means "system / boot start" (legacy single-tenant nodes) and gets
    /// recorded as `org-default` in downstream audit / sandbox paths.
    pub fn start_addon(
        &self,
        addon_id: &str,
        user_id: Option<String>,
        org_id: Option<String>,
    ) -> Result<String> {
        let op = self.addon_op_lock(addon_id);
        let _op_guard = op.lock();
        self.start_locked(addon_id, user_id, org_id, self.pool_generation(addon_id))
    }

    fn start_locked(
        &self,
        addon_id: &str,
        user_id: Option<String>,
        org_id: Option<String>,
        generation: u64,
    ) -> Result<String> {
        let t_total = std::time::Instant::now();
        let t0 = std::time::Instant::now();
        let module = self.get_or_compile_module(addon_id, generation)?;
        let dt_compile = t0.elapsed();

        let t0 = std::time::Instant::now();
        let permissions = self.load_addon_permissions(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        let dt_db = t0.elapsed();

        let tick = ServiceTick::of(&manifest);
        let cap = self.pool_cap(&manifest);
        let org_key = worker_org(org_id.as_deref()).to_owned();
        let service_key = (addon_id.to_owned(), org_key.clone());
        if tick.is_some() {
            if self.runtime_state(addon_id).is_some()
                || crate::db::repository::get_addon_enabled(&self.db, addon_id)? != Some(true)
            {
                bail!("addon '{addon_id}' is unavailable for service start");
            }
            if let Some(running) = self.service_tasks.lock().get(&service_key) {
                return Ok(running.instance_id.clone());
            }
        }
        let moved = || anyhow::anyhow!("addon '{addon_id}' was updated while it started");
        match self.activate_for_org(addon_id, &org_key, generation, &manifest) {
            Ok(()) => {}
            Err(e) if e.is::<GenerationMoved>() => return Err(moved()),
            Err(e) => return Err(e),
        }

        // Built by the same builder as the pool's workers (instances are
        // interchangeable) and counted against the same cap. An idle worker
        // gives up its place; a service, which the cap must never keep from
        // running, takes one over the cap when every place is lent out, and
        // the workers over it are dropped as they come back.
        let counted = if tick.is_some() {
            self.reserve_service(addon_id, generation, cap)
        } else {
            self.reserve_or_evict(addon_id, &org_key, generation, cap)
        };
        if !counted {
            if self.pool_generation(addon_id) != generation {
                return Err(moved());
            }
            bail!("addon '{addon_id}' already runs its limit of {cap} workers");
        }
        let built = self.build_ready_instance(
            addon_id,
            user_id.clone(),
            org_id.clone(),
            &module,
            manifest,
            permissions,
            // A freshly started instance has not been lent to a caller yet;
            // `take_idle_instance` rewrites this the moment it is.
            AddonCallProvenance::addon(),
            BackgroundPrincipal::started_for(&user_id),
            generation,
        );
        let mut addon_instance = match built {
            Ok(instance) => instance,
            Err(e) => {
                self.unreserve_worker(addon_id, generation);
                return Err(e);
            }
        };
        addon_instance.counted = true;
        let instance_id = addon_instance.instance_id.clone();

        info!(
            "start_addon '{}' timing: compile={:?} db={:?} total={:?}",
            addon_id,
            dt_compile,
            dt_db,
            t_total.elapsed()
        );

        // Zaktualizuj status instancji w DB
        let recorded = (|| -> Result<()> {
            let mut conn = self.db.write()?;
            let tx = conn.transaction()?;
            if tick.is_some() {
                tx.execute(
                    "INSERT INTO addon_service_orgs (addon_id, org_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                    [addon_id, &org_key],
                )?;
            }
            tx.execute(
                "INSERT INTO addon_instances (addon_id, instance_id, instance_name, status, created_by, started_at) \
                 VALUES (?1, ?2, ?3, 'running', ?4, datetime('now'))",
                rusqlite::params![addon_id, &instance_id, format!("{}-{}", addon_id, &instance_id[..8]), user_id],
            )?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(e) = recorded {
            self.unreserve_worker(addon_id, generation);
            drop(addon_instance);
            self.abandon_instance(&instance_id);
            bail!("Nie udało się zapisać instancji w DB: {e}");
        }

        // Pooled and counted against the pool cap (idle in the map plus lent
        // out) only while the generation it was built in is current: a
        // runtime swap during the start made it the old addon's. A service
        // instance enters the map together with its loop and its
        // reservation: published alone, it would be idle and open to a borrow
        // or an eviction before its loop owned it.
        let service_token = {
            let mut instances = self.instances.lock();
            if addon_instance.generation != self.pool_generation(addon_id) {
                drop(instances);
                drop(addon_instance);
                self.abandon_instance(&instance_id);
                return Err(moved());
            }
            self.seed_starter(addon_id, &addon_instance);
            let mut tasks = tick.map(|_| self.service_tasks.lock());
            let token = tasks.as_mut().map(|tasks| {
                let token = tokio_util::sync::CancellationToken::new();
                tasks.insert(
                    service_key,
                    ServiceTask {
                        instance_id: instance_id.clone(),
                        started_at: std::time::Instant::now(),
                        token: token.clone(),
                        generation: addon_instance.generation,
                    },
                );
                self.service_instance_ids.lock().insert(instance_id.clone());
                token
            });
            instances
                .entry(addon_id.to_string())
                .or_default()
                .push(addon_instance);
            token
        };

        // Opublikuj event
        self.event_bus.publish(Event {
            org_id: org_key.clone(),
            event_type: "addon.started".to_string(),
            source_addon: Some(addon_id.to_string()),
            source_user: user_id,
            payload: serde_json::json!({
                "addon_id": addon_id,
                "instance_id": &instance_id,
            }),
            timestamp: chrono::Utc::now(),
        });

        // Tryb ciagly (service mode) - manifest deklaruje sekcje [service] z
        // tick_interval_ms. AddonManager spawnuje dedykowany tokio task
        // ktory periodycznie wola `on_tick(timestamp_ms)` na trzymanej
        // instancji. Persistent state w guest memory zostaje miedzy tickami.
        // Cancel token w `service_tasks` pozwala stop_addon zatrzymac petle.
        if let (Some(token), Some(tick)) = (service_token, tick) {
            self.spawn_service_tick_loop(
                addon_id.to_string(),
                instance_id.clone(),
                org_key,
                token,
                tick,
            );
        }

        info!(
            "Addon '{}' uruchomiony, instance_id={}",
            addon_id, instance_id
        );
        Ok(instance_id)
    }

    /// Auto-start wszystkich zainstalowanych addonow w trybie service ktore
    /// maja `is_enabled = true` w DB. Wolane raz przy starcie binarki po
    /// `start_event_dispatcher` - bez tego addony service mode dzialaja tylko
    /// w sesji w ktorej zostaly explicit `start_addon`'em, a po reboocie
    /// tentaflow trzeba je rece startowac.
    pub fn auto_start_services(&self) {
        let addons = match crate::db::repository::list_addons(&self.db) {
            Ok(a) => a,
            Err(e) => {
                warn!("auto_start_services: list_addons: {}", e);
                return;
            }
        };
        for a in addons {
            if !a.is_enabled {
                continue;
            }
            // UWAGA: `manifest_json` w DB to RAW manifest.toml string
            // (nazwa kolumny myli, patrz lifecycle.rs:125). Parsujemy
            // przez `parse_manifest_toml`, NIE serde_json.
            let manifest: AddonManifest = match lifecycle::parse_manifest_toml(&a.manifest_json) {
                Ok(m) => m,
                Err(e) => {
                    warn!(
                        "auto_start_services: '{}' manifest_json niepoprawny: {}",
                        a.addon_id, e
                    );
                    continue;
                }
            };
            if !manifest.runs_service() {
                continue;
            }
            if let Err(e) = self.start_active_services(&a.addon_id) {
                warn!("auto_start_services: '{}' fail: {}", a.addon_id, e);
            }
        }
    }

    /// Boot-time re-registration of runtime artifacts (tools, custom flow
    /// blocks) for every ENABLED installed instance. The registries are
    /// in-memory and start empty each process - without this pass the agent
    /// tool catalog and the LLM tool dispatch lose every addon group after a
    /// restart until something reinstalls or sync-reconciles the instance.
    /// Deliberately narrower than `register_addon_runtime`: aliases stay as the
    /// DB left them (activation is durable state, not a boot side effect), and
    /// no instance is STARTED - service mode keeps its own auto-start path.
    pub fn register_installed_runtimes(&self) {
        let addons = match crate::db::repository::list_addons(&self.db) {
            Ok(a) => a,
            Err(e) => {
                warn!("register_installed_runtimes: list_addons: {}", e);
                return;
            }
        };
        self.restore_runtime_failures(&addons);
        let mut registered = 0usize;
        for a in &addons {
            if !a.is_enabled {
                continue;
            }
            // Idempotence guard: install/update/sync-reconcile may already have
            // populated this instance's entries earlier in the same process.
            if self
                .registered_tools
                .read()
                .iter()
                .any(|t| t.addon_id == a.addon_id)
                && self.flow_blocks_registry.has_addon_blocks(&a.addon_id)
            {
                continue;
            }
            // manifest_json to RAW manifest.toml (kolumna myli nazwą - patrz
            // lifecycle.rs), parsujemy jak auto_start_services.
            let manifest = match lifecycle::parse_manifest_toml(&a.manifest_json) {
                Ok(m) => m,
                Err(e) => {
                    warn!(
                        "register_installed_runtimes: '{}' manifest niepoprawny: {}",
                        a.addon_id, e
                    );
                    self.set_runtime_state(&a.addon_id, Some(RuntimeState::Failed));
                    continue;
                }
            };
            // Every refusal leaves the addon Failed: a PanelOpen then hears
            // AddonUnloaded instead of reaching a runtime that is not there.
            if !manifest.is_native() {
                if let Err(e) = self.admit_for_registration(&a.addon_id) {
                    self.set_runtime_state(&a.addon_id, Some(RuntimeState::Failed));
                    // The swap registers the runtime itself.
                    if e.is::<AddonWireRevRefused>() && self.move_to_bundled_version(a) {
                        registered += 1;
                    }
                    continue;
                }
            }
            let mut tools = self.registered_tools.write();
            if !tools.iter().any(|t| t.addon_id == a.addon_id) && !manifest.tools.is_empty() {
                let Ok((package_id, _)) = self.addon_package_ref(&a.addon_id) else {
                    drop(tools);
                    self.set_runtime_state(&a.addon_id, Some(RuntimeState::Failed));
                    continue;
                };
                for tool in &manifest.tools {
                    tools.push(ToolDefinition {
                        addon_id: a.addon_id.clone(),
                        package_id: package_id.clone(),
                        tool_name: tool.name.clone(),
                        description: tool.description.clone(),
                        parameters_schema: tool.parameters_schema.clone(),
                        return_schema: tool.return_schema.clone(),
                        keywords: tool.keywords.clone(),
                        read_only: tool.read_only,
                    });
                }
            }
            drop(tools);
            // Custom flow bloki czytamy z katalogu wersjonowanego pakietu; ich
            // brak jest normalny (addon ich nie deklaruje).
            let pkg_dir = bundled::package_dir(&a.package_id, &a.package_version);
            match flow_blocks::load_blocks_from_addon(&a.addon_id, &pkg_dir) {
                Ok(blocks) if !blocks.is_empty() => {
                    self.flow_blocks_registry
                        .register_addon_blocks(&a.addon_id, blocks);
                }
                Ok(_) => {}
                Err(e) => warn!(
                    "register_installed_runtimes: '{}': blocks.json: {}",
                    a.addon_id, e
                ),
            }
            self.registered_outside_swap(&a.addon_id);
            registered += 1;
        }
        info!(
            "register_installed_runtimes: przejście po {} włączonych instancjach zakończone",
            registered
        );
    }

    /// Moves an instance whose module speaks an earlier addon wire to the
    /// newest version of its package that comes with this program. After an
    /// update of the program its old module cannot run here at all, so the
    /// administrator who updated would find it dead. Only a package of the
    /// program moves: one the customer uploaded has no newer version here and
    /// stays refused. Returns whether the instance runs its new version.
    fn move_to_bundled_version(&self, addon: &crate::db::models::Addon) -> bool {
        let moved = self.newer_bundled_version(addon).and_then(|newer| {
            let Some(version) = newer else {
                return Ok(None);
            };
            self.swap_instance(&addon.addon_id, &version)?;
            Ok(Some(version))
        });
        let version = match moved {
            Ok(Some(version)) => version,
            Ok(None) => return false,
            Err(e) => {
                warn!(
                    addon = %addon.addon_id,
                    "the instance could not move to the version this program brings: {e:#}"
                );
                return false;
            }
        };
        info!(
            addon = %addon.addon_id,
            "moved from version {} to {version}: the old one cannot run in this program",
            addon.package_version
        );
        if let Err(e) =
            crate::db::repository::capture_addon_instance_insert(&self.db, &addon.addon_id)
        {
            warn!(addon = %addon.addon_id, "the new version was not captured for the mesh: {e}");
        }
        let details = serde_json::json!({
            "from_version": addon.package_version,
            "to_version": version,
            "reason": WIRE_REV_REFUSED_STATUS,
        });
        if let Err(e) = crate::db::repository::log_audit_full(
            &self.db,
            None,
            Some(&addon.addon_id),
            "addon_moved_to_program_version",
            Some("addon"),
            Some(&addon.addon_id),
            Some(&details.to_string()),
            "info",
            "unclassified",
            None,
            None,
            None,
            None,
        ) {
            warn!(addon = %addon.addon_id, "audit log failed: {e}");
        }
        true
    }

    /// The newest version above the installed one that a program brought.
    fn newer_bundled_version(&self, addon: &crate::db::models::Addon) -> Result<Option<String>> {
        let installed = semver::Version::parse(&addon.package_version)?;
        let mut newest: Option<semver::Version> = None;
        for package in crate::db::repository::list_addon_packages(&self.db)? {
            if package.package_id != addon.package_id || package.source != "bundled" {
                continue;
            }
            let version = semver::Version::parse(&package.version)?;
            if version > installed && newest.as_ref().is_none_or(|known| version > *known) {
                newest = Some(version);
            }
        }
        Ok(newest.map(|version| version.to_string()))
    }

    /// Boot-time start of every ENABLED native app instance. Mirrors the
    /// native arm of `reconcile_synced_addon` (platform check → `hooks.init`
    /// → `notify_enabled(.., true)` → node-status record) for the local-boot
    /// case: nothing else runs `hooks.init`/`on_enable` at process start -
    /// `register_installed_runtimes` above only re-registers WASM-runtime
    /// artifacts (tools, flow blocks), it never touches native hooks. Without
    /// this pass an enabled native instance (e.g. a running TentaBus engine)
    /// does not come back after a restart.
    ///
    /// One package failing must not abort the rest: each instance's error is
    /// caught, logged and recorded as `init_error` node status, and the loop
    /// moves on to the next row.
    pub fn start_installed_native_instances(&self) {
        let addons = match crate::db::repository::list_addons(&self.db) {
            Ok(a) => a,
            Err(e) => {
                warn!("start_installed_native_instances: list_addons: {}", e);
                return;
            }
        };
        let mut started = 0usize;
        for a in &addons {
            if !a.is_enabled {
                continue;
            }
            let manifest = match lifecycle::parse_manifest_toml(&a.manifest_json) {
                Ok(m) => m,
                Err(e) => {
                    warn!(
                        "start_installed_native_instances: '{}' manifest niepoprawny: {}",
                        a.addon_id, e
                    );
                    continue;
                }
            };
            if !manifest.is_native() {
                continue;
            }
            if let Some(refusal) = native_apps::local_platform_refusal(&a.package_id) {
                info!(
                    "start_installed_native_instances: native '{}' unsupported na tej platformie ({}) - pomijam init",
                    a.addon_id,
                    std::env::consts::OS
                );
                native_apps::record_node_status(&self.db, &a.addon_id, "unsupported", &refusal);
                continue;
            }
            let Some(hooks) = native_apps::hooks_for(&a.package_id) else {
                warn!(
                    "start_installed_native_instances: native '{}' - brak hookow pakietu '{}' w tym buildzie core",
                    a.addon_id, a.package_id
                );
                native_apps::record_node_status(
                    &self.db,
                    &a.addon_id,
                    "init_error",
                    "package has no hooks in this core build",
                );
                continue;
            };
            let org_id = crate::services::org::DEFAULT_ORG_ID;
            let data_dir = match crate::addon::fs_sandbox::addon_data_dir(org_id, &a.addon_id) {
                Ok(d) => d,
                Err(e) => {
                    warn!(
                        "start_installed_native_instances: native '{}' data dir: {e:?}",
                        a.addon_id
                    );
                    native_apps::record_node_status(
                        &self.db,
                        &a.addon_id,
                        "init_error",
                        &format!("data dir: {e:?}"),
                    );
                    continue;
                }
            };
            if let Err(e) = (hooks.init)(&native_apps::NativeAppContext {
                db: &self.db,
                addon_id: &a.addon_id,
                org_id,
                data_dir,
            }) {
                warn!(
                    "start_installed_native_instances: native '{}' init hook: {e}",
                    a.addon_id
                );
                native_apps::record_node_status(
                    &self.db,
                    &a.addon_id,
                    "init_error",
                    &format!("init hook: {e}"),
                );
                continue;
            }
            native_apps::notify_enabled(&self.db, &a.addon_id, &a.package_id, &manifest, true);
            native_apps::record_node_status(&self.db, &a.addon_id, "ready", "");
            started += 1;
        }
        info!(
            "start_installed_native_instances: {} wlaczonych instancji natywnych wystartowanych",
            started
        );
    }

    /// The lock one enable/disable toggle of `addon_id` holds as a unit: the
    /// read of the old flag, the write, [`Self::apply_enabled`] and the native
    /// hook. Taken before every other lock of the addon.
    pub fn toggle_gate(&self, addon_id: &str) -> Arc<Mutex<()>> {
        self.apply_gates
            .lock()
            .entry(addon_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Brings the addon's runtime in line with the enabled flag the caller
    /// already wrote ([`Self::write_enabled`]). A disable stops every running
    /// instance, its service loops included, and ends the pool generation;
    /// the configuration stays. An enable of a service-mode addon starts its
    /// service in the default organization and in every organization
    /// recorded in `addon_service_orgs`.
    ///
    /// `enabled` is the flag the caller wrote, holding [`Self::toggle_gate`]
    /// from its read of the old flag through this apply and its hooks, so
    /// toggles of one addon never interleave. The re-read below is only a
    /// safety net for a flag written outside a toggle: the apply acts while
    /// the stored flag still says what the caller wrote.
    pub fn apply_enabled(&self, addon_id: &str, enabled: bool) -> Result<()> {
        match crate::db::repository::get_addon_enabled(&self.db, addon_id) {
            Ok(current) if current != Some(enabled) => return Ok(()),
            Ok(_) => {}
            // A disable whose flag was just written stops even when the
            // re-read fails: a running service the database calls disabled
            // is the one outcome no retry would repair. A start re-reads the
            // flag itself, so an enable has nothing to fall back to.
            Err(e) if !enabled => {
                warn!("apply_enabled '{}': flag re-read failed, stopping: {e:#}", addon_id);
            }
            Err(e) => return Err(e.into()),
        }
        if !enabled {
            // Read before the stop, which may wait seconds for a tick.
            let disabled = self.pool_generation(addon_id);
            if let Err(e) = self.stop_addon_instances(addon_id) {
                warn!("apply_enabled stop '{}': {}", addon_id, e);
            }
            self.end_disabled_generation(addon_id, disabled);
            return Ok(());
        }
        self.start_active_services(addon_id)
    }

    /// The end of a disable's stop, whatever it found: with no instance in
    /// the map (every worker lent out, or none built yet) no stop ran, so
    /// nothing waited for an activation in flight or moved the generation.
    /// An activation finishes first and its aliases go after it; a worker
    /// lent out comes back to a newer generation and is dropped, with its
    /// subscriptions. A service loop the stop did not see (one an
    /// organization's first call started while the disable ran) ends with
    /// the generation, like at every other generation end: left registered,
    /// a later enable would take it for a running service.
    ///
    /// `disabled` is the generation the disable found before its stop. Only
    /// loops built in it or before end: a loop of a newer generation was
    /// started after the flag went back on (a sync swap of the runtime
    /// re-enabled it), and that generation is left running, its aliases
    /// with it.
    fn end_disabled_generation(&self, addon_id: &str, disabled: u64) {
        let gate = self.activation_gate(addon_id);
        let _activation = gate.lock();
        let ended = {
            let _instances = self.instances.lock();
            let newer_serves = self
                .service_tasks
                .lock()
                .iter()
                .any(|((addon, _), task)| addon == addon_id && task.generation > disabled);
            for instance_id in self.cancel_service_tasks(addon_id, Some(disabled)) {
                self.service_instance_ids.lock().remove(&instance_id);
            }
            if !newer_serves {
                self.end_pool_generation(addon_id);
                self.instance_total.lock().remove(addon_id);
            }
            !newer_serves
        };
        if ended {
            self.deactivate_aliases_owned_by_addon(addon_id);
        }
    }

    /// Spawnuje petle tickow dla addonu w trybie service. Loop dziala dopóki
    /// `stop_addon` nie anuluje tokenu w `service_tasks`. Kazdy tick:
    /// - sprawdza cancel token (select),
    /// - czeka `interval_ms`,
    /// - woluje `call_tick(addon_id, instance_id, fuel)` - bierze instancje
    ///   z mapy, refueluje store, wola WASM `on_tick(timestamp_ms)`.
    /// Bledy tick'a nie zabijaja petli - addon w trybie service ma szanse
    /// odzyskac sprawnosc przy nastepnym ticku. Crash z fuel exhaustion =
    /// trap, instancja zostaje porzucona, w przyszlosci moglibyśmy ja
    /// odtworzyc; MVP zostawia kierownikowi (admin) decyzje przez logi.
    ///
    /// The loop's task and the instance's service reservation are
    /// registered by `start_addon` together with the instance itself.
    fn spawn_service_tick_loop(
        &self,
        addon_id: String,
        instance_id: String,
        org_key: String,
        token: tokio_util::sync::CancellationToken,
        tick: ServiceTick,
    ) {
        let ServiceTick { interval_ms, fuel: fuel_per_tick, timeout_ms } = tick;
        let manager_instances = self.instances.clone();
        let manager_generations = self.pool_generations.clone();
        let event_bus = self.event_bus.clone();
        let addon_id_for_log = addon_id.clone();
        let instance_id_for_log = instance_id.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Pierwsze tick() wraca natychmiast - odpuscic, zeby addon mial
            // chwile na ustawienie sie po on_start.
            interval.tick().await;

            info!(
                "Service tick loop wystartowany dla '{}' (instance={}, interval={}ms, fuel={})",
                addon_id_for_log, instance_id_for_log, interval_ms, fuel_per_tick
            );

            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        info!(
                            "Service tick loop dla '{}' (instance={}) zatrzymany",
                            addon_id_for_log, instance_id_for_log
                        );
                        break;
                    }
                    _ = interval.tick() => {
                        let tick_started = std::time::Instant::now();
                        let res = tokio::task::block_in_place(|| {
                            Self::call_tick_static(
                                &manager_instances,
                                &manager_generations,
                                &event_bus,
                                &addon_id_for_log,
                                &instance_id_for_log,
                                fuel_per_tick,
                                timeout_ms,
                            )
                        });
                        crate::services::pipeline_rate::note_duration(
                            "addon.tick",
                            &addon_id_for_log,
                            tick_started.elapsed(),
                        );
                        if let Err(e) = res {
                            // A stop or a swap during this tick cancelled the
                            // loop and dropped its instance: no tick error.
                            if token.is_cancelled() {
                                break;
                            }
                            warn!(
                                "on_tick failed for '{}' (instance={}): {}",
                                addon_id_for_log, instance_id_for_log, e
                            );
                            event_bus.publish(Event {
                                org_id: org_key.clone(),
                                event_type: "addon.tick_error".to_string(),
                                source_addon: Some(addon_id_for_log.clone()),
                                source_user: None,
                                payload: serde_json::json!({
                                    "addon_id": &addon_id_for_log,
                                    "instance_id": &instance_id_for_log,
                                    "error": e.to_string(),
                                }),
                                timestamp: chrono::Utc::now(),
                            });
                        }
                    }
                }
            }
        });
    }

    /// Wykonanie pojedynczego ticka - wzorowane na `handle_event`: bierze
    /// instancje z mapy pod krotkim lockiem, refueluje store, wola
    /// `on_tick(timestamp_ms) -> i32` na guest, wklada instancje z powrotem.
    /// Static zeby uniknac trzymania referencji do `&self` w spawnowanym
    /// tasku - przekazujemy Arc'i pól bezposrednio.
    fn call_tick_static(
        instances_map: &Arc<Mutex<HashMap<String, Vec<AddonInstance>>>>,
        generations: &Mutex<HashMap<String, PoolGeneration>>,
        event_bus: &EventBus,
        addon_id: &str,
        instance_id: &str,
        fuel_per_tick: u64,
        timeout_ms: Option<u64>,
    ) -> Result<()> {
        let stale = || {
            host_functions::events::cleanup_instance_subscriptions(event_bus, instance_id);
            anyhow::anyhow!("instance '{instance_id}' belongs to an older pool generation, dropped")
        };
        // Wyciagnij instancje (lock briefly)
        let mut addon_instance = {
            let mut instances = instances_map.lock();
            let addon_instances = instances.get_mut(addon_id).ok_or_else(|| {
                anyhow::anyhow!("addon '{}' nie ma uruchomionych instancji", addon_id)
            })?;
            let pos = addon_instances
                .iter()
                .position(|i| i.instance_id == instance_id)
                .ok_or_else(|| {
                    anyhow::anyhow!("instance '{}' nie znaleziona w mapie", instance_id)
                })?;
            let instance = addon_instances.remove(pos);
            if instance.generation != current_generation(generations, addon_id) {
                drop(instances);
                drop(instance);
                return Err(stale());
            }
            // A stop that gave up on a tick does not end it: the retired
            // instance may still be in its guest, holding work the next tick
            // of the same organization would take again. This tick is
            // skipped, under the lock its return takes, until it is back.
            let org = worker_org(instance.store.data().org_id.as_deref());
            if Self::retired_service_out(generations, addon_id, org) {
                addon_instances.insert(pos, instance);
                return Ok(());
            }
            instance
        };

        // Refuel - kazdy tick dostaje swiezy budzet. Silent failure tutaj
        // by spowodowala ze on_tick natychmiast wytrapuje na fuel exhaustion
        // (przeniesione z poprzedniego ticka), wiec raportujemy i abort.
        if let Err(e) = runtime::refuel_store(&mut addon_instance.store, fuel_per_tick) {
            warn!(
                "refuel_store failed for '{}' (instance={}): {}",
                addon_id, instance_id, e
            );
            // Wloz instancje z powrotem zeby stop_addon mogl ja znalezc.
            if let Some((refused, retired)) =
                Self::pool_return(instances_map, generations, addon_id, addon_instance)
            {
                return Err(Self::drop_returned_service(refused, retired, stale));
            }
            return Err(anyhow::anyhow!("refuel_store: {e}"));
        }

        // Per-call epoch deadline: store wytrapuje po `timeout_ms` liczonych od
        // teraz, niezaleznie od innych instancji - steady epoch ticker (jeden
        // watek per silnik, patrz create_engine) bije epoke, a kazdy store ma
        // WLASNY wzgledny deadline. Brak watka-per-call i brak cross-trapu
        // miedzy addonami. Epoch jest wasmtime-only; mobile (wasmi) idzie przez
        // fuel (refuel_store powyzej), wiec na nim deadline jest pomijany.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::set_call_epoch_deadline(&mut addon_instance.store, timeout_ms);

        // A tick is the addon's own background work: it runs as the service's
        // starter and its UI messages go to every tab of that user with the
        // panel open, never to whichever caller the instance last served.
        addon_instance.enter_background();

        // Lifecycle on_tick (export name from language adapter)
        let tick_export = addon_instance.language_adapter.export_on_tick();
        let res: Result<()> = (|| {
            if let Ok(on_tick) = addon_instance
                .instance
                .get_typed_func::<i64, i32>(&mut addon_instance.store, tick_export)
            {
                let ts_ms = chrono::Utc::now().timestamp_millis();
                let code = on_tick
                    .call(&mut addon_instance.store, ts_ms)
                    .map_err(|e| anyhow::anyhow!("on_tick call: {e}"))?;
                if code != 0 {
                    bail!("on_tick zwrócił kod {}", code);
                }
            }
            Ok(())
        })();

        // Reset epoch deadline - store wraca do mapy i moze byc uzyty przez
        // handle_event lub call_tool; bez wlasnego limitu nie wytrapuje.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::clear_call_epoch_deadline(&mut addon_instance.store);
        addon_instance.enter_background();

        // Wloz z powrotem nawet przy bledzie - pojedyncza nieudana tura nie
        // zabija service (np. transient error w dispatch'u host_function).
        // An instance of an older generation is dropped instead.
        if let Some((refused, retired)) =
            Self::pool_return(instances_map, generations, addon_id, addon_instance)
        {
            return Err(Self::drop_returned_service(refused, retired, stale));
        }

        res
    }

    /// Drops a service instance its tick could not return to the pool. One a
    /// stop retired while the tick ran still gets the `on_stop` that stop
    /// could not run; its registries and count were settled by the stop.
    fn drop_returned_service(
        mut instance: AddonInstance,
        retired: bool,
        stale: impl FnOnce() -> anyhow::Error,
    ) -> anyhow::Error {
        if retired {
            Self::stop_retired(&mut instance);
        }
        drop(instance);
        stale()
    }

    /// Calls on_panel_open on a worker of `org_id`, built for this open when
    /// the organization has none idle. The addon emits
    /// PanelShell/SlotContent/StateSnapshot for the requested panel without
    /// restarting. Returns Ok(true) if the export was called, or the addon
    /// exports no `on_panel_open` at all but the worker was built for this
    /// open (its `on_start` rendered the panel); Ok(false) when it has no
    /// export and the worker had served before, and
    /// [`PanelOpenSignatureUnsupported`] for an export of
    /// any other shape than
    /// `on_panel_open(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len) -> i32`.
    pub fn call_panel_open(
        &self,
        addon_id: &str,
        panel_id: &str,
        epoch: u64,
        user_id: Option<String>,
        org_id: &str,
        stamp: Option<ui_session::UiCallStamp>,
        ctx: Option<&tentaflow_sdk_spec::protocol::ui::panel::PanelOpenContext>,
    ) -> Result<bool> {
        // The context the addon reads is the browser's, with the two fields
        // only Core knows for certain put right: the authenticated user (the
        // page's claim is not trusted) and the epoch Core just assigned. The
        // kept `__ui` values are browser input too: only `__ui` paths within
        // the spec's caps reach the addon.
        let ctx_bytes = match ctx {
            Some(ctx) => {
                let ctx = core_panel_open_context(ctx, epoch, user_id.as_deref());
                Some(
                    minicbor::to_vec(&ctx)
                        .map_err(|e| anyhow::anyhow!("PanelOpenContext encode: {e}"))?,
                )
            }
            None => None,
        };
        // Borrow a worker from the pool (it grows up to the cap). The service
        // instance is skipped, so a panel open never competes with on_tick.
        // The stamp sends the shell to the connection that opened the panel;
        // without one (tests, tools) the render goes to every tab of the user.
        let provenance = match stamp {
            Some(stamp) => AddonCallProvenance::ui(stamp),
            None => AddonCallProvenance::addon(),
        };
        let (mut addon_instance, ephemeral) =
            self.acquire_instance(addon_id, org_id, user_id, false, provenance, POOL_WAIT)?;
        let fresh = addon_instance.fresh;

        // All WASM work runs in this closure so the worker is RETURNED on every
        // path, errors included - otherwise the pool would shrink and its
        // count leak.
        let result = (|| -> Result<bool> {
            runtime::refuel_store(&mut addon_instance.store, DEFAULT_FUEL_LIMIT)?;

            let export_name = addon_instance.language_adapter.export_on_panel_open();
            if addon_instance
                .instance
                .get_func(&mut addon_instance.store, export_name)
                .is_none()
            {
                return Ok(fresh);
            }
            // `ctx` is the canonical CBOR of `PanelOpenContext` (len 0 when
            // the open came from no browser).
            let on_panel_open = addon_instance
                .instance
                .get_typed_func::<(i32, i32, i64, i32, i32), i32>(
                    &mut addon_instance.store,
                    export_name,
                )
                .map_err(|_| PanelOpenSignatureUnsupported {
                    addon_id: addon_id.to_owned(),
                })?;

            let alloc_fn = addon_instance
                .instance
                .get_typed_func::<i32, i32>(&mut addon_instance.store, "alloc")
                .map_err(|e| anyhow::anyhow!("alloc export missing: {e}"))?;
            let memory = addon_instance
                .instance
                .get_memory(&mut addon_instance.store, "memory")
                .ok_or_else(|| anyhow::anyhow!("memory export missing"))?;
            // Copies `bytes` into a fresh guest buffer; (0, 0) for none.
            let put = |store: &mut WasmStore<AddonState>, bytes: &[u8]| -> Result<(i32, i32)> {
                if bytes.is_empty() {
                    return Ok((0, 0));
                }
                let ptr = alloc_fn.call(&mut *store, bytes.len() as i32)?;
                let end = usize::try_from(ptr)
                    .ok()
                    .and_then(|start| start.checked_add(bytes.len()))
                    .filter(|end| *end <= memory.data(&*store).len())
                    .ok_or_else(|| anyhow::anyhow!("alloc returned an invalid buffer"))?;
                memory.data_mut(&mut *store)[ptr as usize..end].copy_from_slice(bytes);
                Ok((ptr, bytes.len() as i32))
            };
            let (panel_ptr, panel_len) = put(&mut addon_instance.store, panel_id.as_bytes())?;
            let (ctx_ptr, ctx_len) = match ctx_bytes.as_deref() {
                Some(bytes) => put(&mut addon_instance.store, bytes)?,
                None => (0, 0),
            };

            let call_result = on_panel_open.call(
                &mut addon_instance.store,
                (panel_ptr, panel_len, epoch as i64, ctx_ptr, ctx_len),
            )?;

            if let Ok(dealloc_fn) = addon_instance
                .instance
                .get_typed_func::<(i32, i32), ()>(&mut addon_instance.store, "dealloc")
            {
                for (ptr, len) in [(panel_ptr, panel_len), (ctx_ptr, ctx_len)] {
                    if len > 0 {
                        let _ = dealloc_fn.call(&mut addon_instance.store, (ptr, len));
                    }
                }
            }

            if call_result != 0 {
                warn!(
                    "on_panel_open('{}', '{}') returned error: {}",
                    addon_id, panel_id, call_result
                );
            }
            Ok(true)
        })();

        if result.is_ok() {
            knowledge::panel_opened(addon_instance.store.data());
        }
        self.release_instance(addon_id, addon_instance, ephemeral);
        result
    }

    /// Settles a service instance [`Self::stop_addon`] retired while its
    /// tick ran, after taking its loop out of `service_tasks` (`orgs` are
    /// the loop's organizations): its reservation goes, its organization
    /// loses the starter and the count of `generation` loses it now, since
    /// the tick's return drops it without touching either. The instance is
    /// recorded stopped like any other: no tick of it is pooled again.
    fn retire_service(&self, addon_id: &str, instance_id: &str, generation: u64, orgs: &[String]) {
        self.service_instance_ids.lock().remove(instance_id);
        self.unreserve_worker(addon_id, generation);
        if let Some(pool) = self.pool_generations.lock().get_mut(addon_id) {
            for org in orgs {
                pool.starters.remove(org);
            }
        }
        let recorded = self.db.write().map_err(anyhow::Error::new).and_then(|conn| {
            conn.execute(
                "UPDATE addon_instances SET status = 'stopped', stopped_at = datetime('now') WHERE instance_id = ?1",
                rusqlite::params![instance_id],
            )
            .map_err(anyhow::Error::new)
        });
        if let Err(e) = recorded {
            warn!(addon = addon_id, instance = instance_id, "retired service status: {e:#}");
        }
        for org in orgs {
            self.event_bus.publish(Event {
                org_id: org.clone(),
                event_type: "addon.stopped".to_string(),
                source_addon: Some(addon_id.to_string()),
                source_user: None,
                payload: serde_json::json!({
                    "addon_id": addon_id,
                    "instance_id": instance_id,
                }),
                timestamp: chrono::Utc::now(),
            });
        }
    }

    /// Stops every running instance of `addon_id` (pooled workers and the
    /// service instance) through [`Self::stop_addon`], which takes an
    /// INSTANCE id. Every instance is attempted; the first failure is
    /// returned after the others were stopped.
    pub fn stop_addon_instances(&self, addon_id: &str) -> Result<()> {
        let mut instance_ids: Vec<String> = {
            let instances = self.instances.lock();
            instances
                .get(addon_id)
                .map(|v| v.iter().map(|i| i.instance_id.clone()).collect())
                .unwrap_or_default()
        };
        // A service instance in a tick is out of the map; its loop is not.
        for id in self.service_instance_ids_of(addon_id) {
            if !instance_ids.contains(&id) {
                instance_ids.push(id);
            }
        }
        let mut first_error = None;
        for instance_id in &instance_ids {
            if let Err(e) = self.stop_addon(instance_id) {
                warn!("stopping instance '{}' failed: {}", instance_id, e);
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Zatrzymuje instancje addonu
    pub fn stop_addon(&self, instance_id: &str) -> Result<()> {
        info!("Zatrzymywanie instancji: {}", instance_id);

        // The activation gate comes before `instances`, so the addon is named
        // first from the service registry or the map, neither held after.
        // Two statements: a guard temporary lives to the end of its
        // statement, so one chain would lock `instances` under
        // `service_tasks`.
        let owner = self
            .service_tasks
            .lock()
            .iter()
            .find(|(_, task)| task.instance_id == instance_id)
            .map(|((addon, _), _)| addon.clone());
        let owner = owner.or_else(|| {
            self.instances
                .lock()
                .iter()
                .find(|(_, pooled)| pooled.iter().any(|i| i.instance_id == instance_id))
                .map(|(addon, _)| addon.clone())
        });
        let Some(owner) = owner else {
            return Ok(());
        };
        // An activation in flight finishes before the stop decides what is
        // left of the generation and its aliases, and none starts until then.
        // Not held while waiting for a tick: that tick may itself activate.
        let gate = self.activation_gate(&owner);

        // Keep the entry until the worker is back. A concurrent stop of a
        // sibling must not end the generation of a tick still in flight.
        let had_service_token = self
            .service_tasks
            .lock()
            .values()
            .find(|task| task.instance_id == instance_id)
            .is_some_and(|task| {
                task.token.cancel();
                true
            });
        // The service reservation stays until the instance is taken out of
        // the map under the same lock: dropped earlier, the idle instance
        // would be open to a borrow or an eviction in between.

        // P2 race fix (codex review): tick loop moze byc IN-FLIGHT, ze
        // wyciagnal juz instancje z mapy w call_tick_static. Cancel tokenu
        // zatrzyma kolejne iteracje, ale aktualnie running tick wciaz
        // konczy WASM call i odda instancje. Czekamy do 5s na powrot
        // instancji do mapy. Po timeout: surface error - user moze
        // wyowulac stop ponownie.
        let (_activation, mut instances, addon_id, pos) = {
            let mut attempt = 0u32;
            loop {
                {
                    let activation = gate.lock();
                    let mut instances = self.instances.lock();
                    let mut found = None;
                    for (aid, addon_instances) in instances.iter_mut() {
                        if let Some(p) = addon_instances
                            .iter()
                            .position(|i| i.instance_id == instance_id)
                        {
                            found = Some((aid.clone(), p));
                            break;
                        }
                    }
                    if let Some((aid, p)) = found {
                        break (activation, instances, aid, p);
                    }
                    if had_service_token && attempt >= SERVICE_STOP_ATTEMPTS {
                        // Retired under the lock the tick's return takes:
                        // the tick then stops the instance instead of
                        // pooling it. A service with a registered loop
                        // belongs to the current generation (every
                        // generation end cancels the loops first), so its
                        // count is that generation's. The loop's entry goes
                        // in the same step: of two stops giving up at once,
                        // only the one that took it settles the instance.
                        let mut orgs = Vec::new();
                        self.service_tasks.lock().retain(|(_, org), task| {
                            if task.instance_id == instance_id {
                                orgs.push(org.clone());
                                return false;
                            }
                            true
                        });
                        let generation = orgs.first().map(|org| {
                            let mut generations = self.pool_generations.lock();
                            let current = generations.entry(owner.clone()).or_default();
                            current.retired.insert(
                                instance_id.to_owned(),
                                RetiredService {
                                    org: org.clone(),
                                    since: std::time::Instant::now(),
                                    reported: false,
                                },
                            );
                            current.number
                        });
                        drop(instances);
                        drop(activation);
                        if let Some(generation) = generation {
                            self.retire_service(&owner, instance_id, generation, &orgs);
                        }
                        bail!(
                            "Instancja '{}' nie znaleziona po cancel tokenu \
                             (czekano 5s na powrót z tick loop)",
                            instance_id
                        );
                    }
                }
                // Nie w mapie. Tylko instancja serwisowa może być IN-FLIGHT w
                // ticku (call_tick_static ją wyjął) - wtedy czekamy do 5s na
                // powrót. Worker/nieznana instancja: nic do zatrzymania → Ok.
                if !had_service_token {
                    return Ok(());
                }
                attempt += 1;
                // 100ms × 50 = 5s window - wystarcza dla typowego tick
                // (fuel limit 5M instrukcji + tick_timeout_ms default 30s
                // jest watchdog ceiling). W praktyce tick wraca w ms.
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        };

        // Pobierz instancje
        let mut addon_instance = instances.get_mut(&addon_id).unwrap().remove(pos);
        let org = worker_org(addon_instance.store.data().org_id.as_deref()).to_owned();
        if had_service_token {
            self.service_tasks
                .lock()
                .retain(|_, t| t.instance_id != instance_id);
        }
        self.service_instance_ids.lock().remove(instance_id);
        let keep_generation = self.service_running(&addon_id);
        if keep_generation {
            if addon_instance.counted {
                self.unreserve_worker(&addon_id, addon_instance.generation);
            }
            if had_service_token {
                if let Some(pool) = self.pool_generations.lock().get_mut(&addon_id) {
                    pool.starters.remove(&org);
                }
            }
        }

        // VULN-046: Jawnie zamknij polaczenia sieciowe przed drop instancji
        {
            let net_mgr = addon_instance.store.data().net_manager.clone();
            let mut mgr = net_mgr.lock();
            let count = mgr.connection_count();
            mgr.close_all();
            if count > 0 {
                info!(
                    "stop_addon '{}': zamknieto {} polaczen sieciowych",
                    addon_id, count
                );
            }
        }

        if !keep_generation {
            host_functions::llm::cleanup_addon_streams(&addon_id);
            if let Some(registry) = ui_session::global_registry() {
                registry.streams().end_addon(&addon_id);
            }
            host_functions::bus::cleanup_addon_consumers(&addon_id);
        }

        // Lifecycle on_stop (export name from language adapter)
        let stop_export = addon_instance.language_adapter.export_on_stop();
        if let Some(on_stop) = addon_instance
            .instance
            .get_typed_func::<(), i32>(&mut addon_instance.store, stop_export)
            .ok()
        {
            if let Err(e) = on_stop.call(&mut addon_instance.store, ()) {
                warn!(
                    "Blad wywolania {}() dla '{}': {}",
                    stop_export, instance_id, e
                );
            }
        }

        // A failed status write is reported at the end: the instance is out
        // of the map already, and its subscriptions, the count and the
        // generation must be put right whatever the database says.
        let status = self
            .db
            .write()
            .map_err(anyhow::Error::new)
            .and_then(|conn| {
                conn.execute(
                    "UPDATE addon_instances SET status = 'stopped', stopped_at = datetime('now') WHERE instance_id = ?1",
                    rusqlite::params![instance_id],
                )
                .map_err(anyhow::Error::new)
            })
            .map(|_| ())
            .map_err(|e| e.context("Nie udało się zaktualizować statusu instancji"));

        self.abandon_instance(instance_id);

        // Opublikuj event
        self.event_bus.publish(Event {
            org_id: org,
            event_type: "addon.stopped".to_string(),
            source_addon: Some(addon_id.clone()),
            source_user: addon_instance.user_id,
            payload: serde_json::json!({
                "addon_id": &addon_id,
                "instance_id": instance_id,
            }),
            timestamp: chrono::Utc::now(),
        });

        if keep_generation {
            return status;
        }

        // Opróżnij workery puli tego addonu (POMIJAJĄC instancje serwisowe -
        // tych nie wolno wyrwać spod działającego ticka). Workery są wymienne,
        // stan trwały siedzi w scope-keyed storage, nie w pamięci WASM. Zamknij
        // ich połączenia i wywołaj on_stop (best-effort).
        if let Some(list) = instances.get_mut(&addon_id) {
            let svc = self.service_instance_ids.lock();
            let mut keep = Vec::new();
            let mut drained = Vec::new();
            for inst in list.drain(..) {
                if svc.contains(&inst.instance_id) {
                    keep.push(inst);
                } else {
                    drained.push(inst);
                }
            }
            *list = keep;
            drop(svc);
            for mut w in drained {
                w.store.data().net_manager.clone().lock().close_all();
                let se = w.language_adapter.export_on_stop();
                if let Ok(f) = w.instance.get_typed_func::<(), i32>(&mut w.store, se) {
                    let _ = f.call(&mut w.store, ());
                }
                self.abandon_instance(&w.instance_id);
            }
        }
        // Workers lent out right now belong to the pool just drained, its
        // starter with them; the service instances kept form the new pool
        // and give it their starter.
        let previous = self.pool_generation(&addon_id);
        self.end_pool_generation(&addon_id);
        let generation = self.pool_generation(&addon_id);
        // A stop swaps no code: the module compiled for the drained pool
        // serves the next one (a swap advances the generation once more).
        if let Some(entry) = self.compiled_modules.write().get_mut(&addon_id) {
            if entry.0 == previous {
                entry.0 = generation;
            }
        }
        // The kept service instances are the new generation's whole count.
        let kept_len = instances.get(&addon_id).map_or(0, Vec::len);
        if kept_len == 0 {
            self.instance_total.lock().remove(&addon_id);
        } else {
            let mut totals = self.instance_total.lock();
            let cap = totals.get(&addon_id).map_or(kept_len, |c| c.cap);
            totals.insert(
                addon_id.clone(),
                WorkerCount { generation, count: kept_len, cap },
            );
        }
        if let Some(kept) = instances.get_mut(&addon_id) {
            for inst in kept.iter_mut() {
                inst.generation = generation;
                inst.counted = true;
            }
            if let Some(first) = kept.first() {
                self.seed_starter(&addon_id, first);
            }
        }

        // Usun pusta liste jesli brak instancji
        let no_instances_left = instances.get(&addon_id).map_or(true, |v| v.is_empty());
        if no_instances_left {
            instances.remove(&addon_id);
        }

        // Deactivate aliases when the last instance of any addon is gone.
        if no_instances_left {
            self.deactivate_aliases_owned_by_addon(&addon_id);

            // L2: the addon's LAST instance is gone - drop its latest LiDAR frame
            // slot (keyed by addon_id == robot_id). Doing this here, not per-
            // instance, is the correct granularity: a single pooled-worker stop
            // must NOT wipe a slot the still-live service instance keeps feeding.
            crate::services::lidar_hub::LidarStreamHub::global().remove(&addon_id);
            crate::services::slam_scene::SlamSceneManager::global().remove(&addon_id);
            crate::services::localization::LocalizationEngine::global().remove(&addon_id);
            crate::services::mobile_camera::MobileCameraIngest::global().remove(&addon_id);

            // A2: the addon is fully stopped - flush any durable writes that
            // have not yet hit the periodic flush so a stop+exit before the next
            // tick does not lose them. The in-RAM shard is intentionally kept
            // (cheap; a restart re-seeds it) - only uninstall drops + purges it.
            if let Err(e) = state_flusher::flush_addon(
                &self.db,
                state_store::AddonStateStore::global(),
                &addon_id,
            ) {
                warn!(
                    "addon state: flush on stop failed for '{}': {} - periodic flusher will retry",
                    addon_id, e
                );
            }
        }

        info!("Instancja '{}' zatrzymana", instance_id);
        status
    }

    /// Only the meeting publisher may request a note with a host-selected id and ACL.
    pub(crate) fn publish_minutes(
        &self,
        addon_id: &str,
        user_id: &str,
        org_id: &str,
        params: &serde_json::Value,
    ) -> Result<()> {
        let mut provenance = AddonCallProvenance::addon();
        provenance.meeting_grant = Some(std::sync::Arc::new(MeetingGrant {
            addon: addon_id.into(),
            org: org_id.into(),
            owner: user_id.into(),
            note: serde_json::from_value(params["note_id"].clone())?,
            readers: serde_json::from_value(params["readers"].clone())?,
        }));
        let reply = self.call_tool_inner(
            addon_id,
            "meeting.publish_minutes",
            tool_params_from_json(params)?,
            CallIdentity::MeetingOwner(user_id),
            false,
            provenance,
            None,
            org_id,
            CallLimit::deadline(std::time::Duration::from_secs(60)),
        )?;
        let result = tool_result_to_json(&reply)?;
        anyhow::ensure!(result["ok"] == true && result["note_id"] == params["note_id"],
            "Notes did not confirm meeting publication");
        Ok(())
    }

    /// Calls an addon tool (LLM tool calling) for `user_id` in `org_id`, the
    /// organization whose data the call acts on; only a worker of that
    /// organization serves it. The worker is taken from the pool under a short
    /// lock and the guest runs outside it.
    pub fn call_tool(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: &str,
        org_id: &str,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::User(user_id),
            false,
            AddonCallProvenance::addon(),
            None,
            org_id,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Runs a panel action (`ui.<panel>.<action>`) for the connection named by
    /// `stamp`: the messages the action renders go to that connection only,
    /// stamped with its intent. The UI grant covers the action itself.
    /// Each host function still checks its own permission for this user.
    ///
    /// The guest runs under the deadline of the stamp's lane
    /// (`ui_lanes::action_deadline`). On desktop a guest still running at it
    /// is cut off: the call fails with [`CallDeadlineExceeded`] and the worker
    /// is discarded. A blocking host function is not interrupted; the cut
    /// comes when it returns to the guest. Mobile (wasmi) only measures.
    pub fn call_ui_action(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: tentaflow_sdk_spec::CborMap,
        user_id: &str,
        stamp: ui_session::UiCallStamp,
    ) -> Result<tentaflow_sdk_spec::Value> {
        let deadline = crate::dispatch::ui_lanes::action_deadline(stamp.lane);
        // The session's organization, fixed when the call was admitted.
        let org_id = stamp.org_id.clone();
        self.call_tool_inner(
            addon_id,
            tool_name,
            params,
            CallIdentity::User(user_id),
            false,
            AddonCallProvenance::ui(stamp),
            None,
            &org_id,
            CallLimit::deadline(deadline),
        )
    }

    /// [`Self::call_tool`] for a tool an agent run calls from inside a flow
    /// run: the call carries that run (origin, and its progress sink for the
    /// model calls the tool makes) and the organisation the run acts in,
    /// which the worker must belong to. `preauthorized` skips the addon
    /// permission check: the caller already adjudicated the grant.
    #[allow(clippy::too_many_arguments)]
    pub fn call_tool_in_run(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: &str,
        preauthorized: bool,
        parent: crate::flow_engine::dispatchers::ParentRun,
        org_id: &str,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::User(user_id),
            preauthorized,
            AddonCallProvenance::nested(parent),
            None,
            org_id,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Invokes a tool as a GENUINE system call: the worker's `AddonState` runs
    /// with `user_id = None` and `is_system_call = true`, so host-fn
    /// `check_permission` takes the CR-006 path and grants the addon's DECLARED
    /// permissions (still gated on the addon actually declaring them) WITHOUT a
    /// per-user grant. The tool-level `"llm"` check is skipped because there is no
    /// principal to adjudicate. This is for CORE-INTERNAL trusted reads only
    /// (e.g. the robot status refresh loop), NOT for LLM/user tool calls - those
    /// MUST keep per-user `permission_checker` gating via `call_tool` /
    /// `call_tool_in_run`.
    ///
    /// `org_id` is the organization whose data the call acts on.
    pub fn call_tool_system(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        org_id: &str,
    ) -> Result<serde_json::Value> {
        self.call_own_tool(addon_id, tool_name, params, org_id, None)
    }

    /// [`Self::call_tool_system`] for work an addon handed to the background
    /// while it served `behalf`. The person gives the call no rights: the
    /// models it uses are only recorded, and refused, as theirs.
    pub(crate) fn call_own_tool(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        org_id: &str,
        behalf: Option<crate::compliance::governance::jobs::Behalf>,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::System,
            true,
            AddonCallProvenance::addon().working_for(behalf),
            None,
            org_id,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Invokes a tool on behalf of an Admin Scheduler job.
    ///
    /// Identity handling is unchanged from `call_tool` / `call_tool_system`: a
    /// job an admin set up or started by hand runs under that user and keeps
    /// per-user ACL, a core auto-job (`behalf = None`) runs as a CR-006 system
    /// call. What this entry point changes is the §2.5 stamp - everything the
    /// tool starts inside core (llm / stt / ingest / document parse) is reported
    /// as `scheduler` with the JOB as the actor, instead of an addon acting on
    /// its own initiative; models used in a job started by hand are recorded
    /// under whoever started it.
    /// `org_id` is the job's organization: only a worker of it runs the job.
    pub(crate) fn call_tool_scheduled(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        behalf: Option<crate::compliance::governance::jobs::Behalf>,
        job_id: &str,
        org_id: &str,
    ) -> Result<serde_json::Value> {
        use crate::compliance::governance::jobs::Behalf;
        let (identity, skip_permission_check) = match &behalf {
            Some(Behalf::Request(uid) | Behalf::Schedule(uid)) => (CallIdentity::User(uid), false),
            None => (CallIdentity::System, true),
        };
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            identity,
            skip_permission_check,
            AddonCallProvenance::scheduler(job_id).working_for(behalf.clone()),
            None,
            org_id,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Invokes a tool for a BPMN Service task, as the instance initiator and
    /// under the per-user `"llm"` permission check.
    ///
    /// `stable_request_id` identifies ONE dispatch and is passed to the guest as
    /// `idempotency_key`. A direct retry of the same task is a new invocation
    /// with a fresh key, so the key lets a tool recognise a duplicate delivery
    /// of this dispatch, not a repeat of the task. The platform itself never
    /// repeats a call after the dispatch boundary. The call blocks inside
    /// wasmtime and cannot be interrupted from outside; callers race it
    /// against their own timeout and let the thread run out.
    pub fn call_tool_process(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: &str,
        org_id: &str,
        stable_request_id: &str,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::User(user_id),
            false,
            AddonCallProvenance::process(stable_request_id),
            Some(stable_request_id),
            org_id,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    #[allow(clippy::too_many_arguments)]
    fn call_tool_inner(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: tentaflow_sdk_spec::CborMap,
        identity: CallIdentity<'_>,
        skip_permission_check: bool,
        call_provenance: AddonCallProvenance,
        idempotency_key: Option<&str>,
        org_id: &str,
        limit: CallLimit,
    ) -> Result<tentaflow_sdk_spec::Value> {
        let meeting = matches!(identity, CallIdentity::MeetingOwner(_));
        anyhow::ensure!(meeting == (tool_name == "meeting.publish_minutes"), "Reserved meeting action");
        // System calls carry no principal; user calls carry their user_id.
        let acquire_user = match identity {
            CallIdentity::System => None,
            CallIdentity::User(uid) | CallIdentity::MeetingOwner(uid) => Some(uid.to_string()),
        };
        let system = matches!(identity, CallIdentity::System);
        // For audit + request JSON, system calls are tagged "system" (clearly a
        // system-originated call, not a real principal); user calls carry the uid.
        let audit_user = match identity {
            CallIdentity::System => "system",
            CallIdentity::User(uid) | CallIdentity::MeetingOwner(uid) => uid,
        };
        info!(
            "Wywolanie narzedzia '{}.{}' przez user_id={} (system={})",
            addon_id, tool_name, audit_user, system
        );

        // Check the user's permissions (skipped when the harness already
        // granted the call, or for a system call: it has no principal to
        // adjudicate, and host-fn permissions go through check_permission's
        // CR-006 path).
        if !skip_permission_check {
            // Panel actions and jobs share the guest's tool entry point.
            // Only a host-issued panel stamp can select the UI permission.
            // A tool invoked by a model remains a tool regardless of name.
            let permission = if meeting {
                "ui"
            } else if let Some(stamp) = &call_provenance.ui {
                use ui_session::UiCallKind;
                let suffix = match stamp.kind {
                    UiCallKind::Action | UiCallKind::StreamCompletion => tool_name
                        .strip_prefix("ui.")
                        .and_then(|s| s.strip_prefix(stamp.panel_id.as_str()))
                        .and_then(|s| s.strip_prefix('.')),
                    UiCallKind::Background => {
                        tool_name.strip_prefix(background::jobs::JOB_TOOL_PREFIX)
                    }
                    _ => None,
                };
                anyhow::ensure!(
                    suffix.is_some_and(|s| !s.is_empty()),
                    "tool does not belong to the calling panel"
                );
                "ui"
            } else {
                permissions::LLM_PERMISSION_ID
            };
            let perm_result = self
                .permission_checker
                .check(addon_id, audit_user, permission, None);
            if !perm_result.is_granted() {
                bail!(
                    "Brak uprawnień do wywołania narzędzia '{}.{}' dla user_id={}",
                    addon_id,
                    tool_name,
                    audit_user
                );
            }
        }

        // Borrow a worker from the pool: it grows up to the cap and skips the
        // service instance, so a tick holding the only instance no longer
        // makes the call fail as busy. `ephemeral` = a burst worker, dropped
        // when returned. `system` gives the worker user_id=None +
        // is_system_call=true for this call (the boot/service semantics).
        let (mut addon_instance, ephemeral) = self.acquire_instance(
            addon_id,
            org_id,
            acquire_user,
            system,
            call_provenance,
            POOL_WAIT,
        )?;

        // Refuel before the call: workers are reused, so every call gets a
        // fresh budget (refuel_store sets it, it does not add).
        if let Err(e) = runtime::refuel_store(&mut addon_instance.store, DEFAULT_FUEL_LIMIT) {
            self.release_instance(addon_id, addon_instance, ephemeral);
            return Err(anyhow::anyhow!("refuel_store: {e}"));
        }

        let request_bytes = match tool_request_bytes(tool_name, params, audit_user, idempotency_key)
        {
            Ok(bytes) => bytes,
            Err(e) => {
                self.release_instance(addon_id, addon_instance, ephemeral);
                return Err(e);
            }
        };

        // The deadline counts from here: borrowing and building the worker is
        // the host's time, not the handler's.
        let deadline_ms = limit.deadline.map(|d| d.as_millis() as u64);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        match &limit.interrupt {
            Some(interrupt) => runtime::set_call_interrupt(
                &mut addon_instance.store,
                interrupt.clone(),
                deadline_ms,
            ),
            None => runtime::set_call_epoch_deadline(&mut addon_instance.store, deadline_ms),
        }
        // A guest call cut off by the deadline becomes the typed error the UI
        // channel answers with `AddonTimeout`, one cut off by its interrupt
        // the error a cancelled job ends with; anything else keeps its text.
        let interrupted = || {
            limit
                .interrupt
                .as_ref()
                .is_some_and(CallInterrupt::is_raised)
        };
        let guest_err = |what: &str, e: runtime::WasmError| -> anyhow::Error {
            if !runtime::is_deadline_trap(&e) {
                anyhow::anyhow!("{what}: {e}")
            } else if interrupted() {
                anyhow::Error::new(CallInterrupted)
            } else {
                anyhow::Error::new(CallDeadlineExceeded {
                    limit_ms: deadline_ms.unwrap_or_default(),
                })
            }
        };

        // Run the WASM outside any lock.
        let result = (|| -> Result<tentaflow_sdk_spec::Value> {
            // The guest's alloc export.
            let alloc_fn = addon_instance
                .instance
                .get_typed_func::<i32, i32>(&mut addon_instance.store, "alloc")
                .map_err(|e| anyhow::anyhow!("Addon nie eksportuje funkcji alloc(): {e}"))?;

            // Allocate the input buffer in guest memory.
            let input_ptr = alloc_fn
                .call(&mut addon_instance.store, request_bytes.len() as i32)
                .map_err(|e| guest_err("Błąd alokacji pamięci guest", e))?;

            // CR-004: check the pointer.
            if input_ptr < 0 {
                bail!("alloc() zwrócił niepoprawny wskaźnik: {}", input_ptr);
            }

            // Write the request into guest memory.
            let memory = addon_instance
                .instance
                .get_memory(&mut addon_instance.store, "memory")
                .ok_or_else(|| anyhow::anyhow!("Brak eksportu 'memory' w module WASM"))?;

            // CR-005: bounds-check with checked_add.
            let input_end = (input_ptr as usize)
                .checked_add(request_bytes.len())
                .ok_or_else(|| {
                    anyhow::anyhow!("Przepełnienie przy obliczaniu końca bufora wejściowego")
                })?;
            let mem_size = memory.data(&addon_instance.store).len();
            if input_end > mem_size {
                bail!(
                    "Bufor wejściowy wykracza poza pamięć guest ({} > {})",
                    input_end,
                    mem_size
                );
            }

            memory.data_mut(&mut addon_instance.store)[input_ptr as usize..input_end]
                .copy_from_slice(&request_bytes);

            // Allocate the output buffer (64 KB at first; a retry after
            // ABI_OUTPUT_BUFFER_TOO_SMALL grows it to the size the guest
            // asks for).
            let mut out_cap: i32 = INITIAL_OUTPUT_CAP;
            let mut out_ptr = alloc_fn
                .call(&mut addon_instance.store, out_cap)
                .map_err(|e| guest_err("Błąd alokacji bufora wyjściowego", e))?;

            if out_ptr < 0 {
                bail!(
                    "alloc() zwrócił niepoprawny wskaźnik wyjściowy: {}",
                    out_ptr
                );
            }

            // Room for the result length (4 bytes).
            let out_len_ptr = alloc_fn
                .call(&mut addon_instance.store, 4)
                .map_err(|e| guest_err("Błąd alokacji out_len", e))?;

            if out_len_ptr < 0 {
                bail!(
                    "alloc() zwrócił niepoprawny wskaźnik out_len: {}",
                    out_len_ptr
                );
            }

            // Lifecycle on_request (export name from language adapter)
            let req_export = addon_instance.language_adapter.export_on_request();
            let on_request = addon_instance
                .instance
                .get_typed_func::<(i32, i32, i32, i32, i32), i32>(
                    &mut addon_instance.store,
                    req_export,
                )
                .map_err(|e| {
                    anyhow::anyhow!("Addon nie eksportuje funkcji {}(): {e}", req_export)
                })?;

            // Run on_request with retry semantics: code 3 = the guest found
            // the buffer too small and wrote the size it needs (u32 LE) to
            // out_len_ptr; the host reallocates and retries. A trap or fuel-out
            // on any attempt is a plain error; the loop is bounded to 3 tries.
            let mut attempts: u32 = 0;
            loop {
                attempts += 1;
                let result_code = on_request
                    .call(
                        &mut addon_instance.store,
                        (
                            input_ptr,
                            request_bytes.len() as i32,
                            out_ptr,
                            out_cap,
                            out_len_ptr,
                        ),
                    )
                    .map_err(|e| guest_err("Błąd wywołania on_request()", e))?;

                if result_code == 0 {
                    break;
                }
                if result_code != ABI_OUTPUT_BUFFER_TOO_SMALL {
                    bail!("on_request() zwrócił błąd: {result_code}");
                }

                // CR-005: bounds-check reading the required length.
                let mem_data = memory.data(&addon_instance.store);
                let out_len_end = (out_len_ptr as usize).checked_add(4).ok_or_else(|| {
                    anyhow::anyhow!("Przepełnienie przy obliczaniu końca out_len")
                })?;
                if out_len_end > mem_data.len() {
                    bail!("out_len_ptr wykracza poza pamięć guest");
                }
                let required = u32::from_le_bytes([
                    mem_data[out_len_ptr as usize],
                    mem_data[out_len_ptr as usize + 1],
                    mem_data[out_len_ptr as usize + 2],
                    mem_data[out_len_ptr as usize + 3],
                ]) as usize;

                if required > MAX_ON_REQUEST_OUTPUT_BYTES {
                    bail!(
                        "on_request() wymaga {required} bajtów odpowiedzi - \
                         przekracza limit {} MB",
                        MAX_ON_REQUEST_OUTPUT_BYTES / (1024 * 1024)
                    );
                }
                if required <= out_cap as usize {
                    bail!(
                        "on_request() zgłosił za mały bufor, ale wymagany rozmiar \
                         ({required}) nie przekracza alokowanego ({out_cap}) - \
                         błędny kontrakt guesta"
                    );
                }
                if attempts >= MAX_ON_REQUEST_ATTEMPTS {
                    bail!(
                        "on_request() po {attempts} próbach ponownie wymaga \
                         {required} bajtów - porzucam retry"
                    );
                }

                // Reallocation: the old buffer is freed before the new one.
                if let Ok(dealloc_fn) = addon_instance
                    .instance
                    .get_typed_func::<(i32, i32), ()>(&mut addon_instance.store, "dealloc")
                {
                    let _ = dealloc_fn.call(&mut addon_instance.store, (out_ptr, out_cap));
                }
                out_cap = required as i32;
                out_ptr = alloc_fn
                    .call(&mut addon_instance.store, out_cap)
                    .map_err(|e| guest_err("Błąd alokacji poszerzonego bufora wyjściowego", e))?;
                if out_ptr < 0 {
                    bail!(
                        "alloc() zwrócił niepoprawny wskaźnik wyjściowy: {}",
                        out_ptr
                    );
                }
            }

            // The handler is done; freeing its buffers below must not be cut
            // off half way, which would leave the guest allocator torn.
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            runtime::clear_call_epoch_deadline(&mut addon_instance.store);

            // Read the result length.
            let mem_data = memory.data(&addon_instance.store);

            // CR-005: bounds-check reading the length.
            let out_len_end = (out_len_ptr as usize)
                .checked_add(4)
                .ok_or_else(|| anyhow::anyhow!("Przepełnienie przy obliczaniu końca out_len"))?;
            if out_len_end > mem_data.len() {
                bail!("out_len_ptr wykracza poza pamięć guest");
            }

            let out_len_bytes = &mem_data[out_len_ptr as usize..out_len_end];
            let out_len = i32::from_le_bytes([
                out_len_bytes[0],
                out_len_bytes[1],
                out_len_bytes[2],
                out_len_bytes[3],
            ]);

            if out_len < 0 {
                bail!("out_len jest ujemny: {}", out_len);
            }
            // The reply must lie inside the buffer the host handed out; a length
            // past it would read guest memory the handler never wrote.
            if out_len > out_cap {
                bail!("out_len > out_cap ({} > {})", out_len, out_cap);
            }

            // CR-005: bounds-check reading the result.
            let result_end = (out_ptr as usize)
                .checked_add(out_len as usize)
                .ok_or_else(|| anyhow::anyhow!("Przepełnienie przy obliczaniu końca wyniku"))?;
            if result_end > mem_data.len() {
                bail!(
                    "Bufor wyniku wykracza poza pamięć guest ({} > {})",
                    result_end,
                    mem_data.len()
                );
            }

            // Read the result.
            let result_bytes = &mem_data[out_ptr as usize..result_end];
            let result: tentaflow_sdk_spec::Value =
                host_functions::cbor_io::decode_cbor_exact(result_bytes).map_err(|_| {
                    anyhow::anyhow!("addon reply of on_request is not one CBOR value")
                })?;

            // Free the guest buffers.
            if let Ok(dealloc_fn) = addon_instance
                .instance
                .get_typed_func::<(i32, i32), ()>(&mut addon_instance.store, "dealloc")
            {
                let _ = dealloc_fn.call(
                    &mut addon_instance.store,
                    (input_ptr, request_bytes.len() as i32),
                );
                let _ = dealloc_fn.call(&mut addon_instance.store, (out_ptr, out_cap));
                let _ = dealloc_fn.call(&mut addon_instance.store, (out_len_ptr, 4));
            }

            Ok(result)
        })();

        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::clear_call_epoch_deadline(&mut addon_instance.store);

        // A guest cut off mid-call may hold half-written memory (a lock flag,
        // an allocator, a statement of its own SQL), so it never serves
        // another call. Otherwise the worker goes back to the pool (or is
        // dropped when it was a burst worker over the limit).
        let cut_off = result.as_ref().err().is_some_and(|e| {
            e.downcast_ref::<CallDeadlineExceeded>().is_some()
                || e.downcast_ref::<CallInterrupted>().is_some()
        });
        if cut_off {
            self.discard_instance(addon_id, addon_instance, ephemeral);
        } else {
            self.release_instance(addon_id, addon_instance, ephemeral);
        }

        // Audit the call.
        self.log_audit(addon_id, audit_user, "tool.call", Some(tool_name), None);

        result
    }

    /// Wywoluje pojedynczy blok flow z addonu - fresh instancja per call,
    /// per-call fuel budget, opcjonalny deadline (epoch interruption z
    /// background task'a). Decyzje #6 i #7 z planu addonow:
    /// - fresh instance per call (zero state leakage miedzy invocations)
    /// - per-call fuel/memory/timeout (DoS protection przed addon z `while {}`).
    ///
    /// ABI guest: ten sam co `call_tool` (`on_request(in_ptr, in_len, out_ptr,
    /// out_cap, out_len_ptr) -> i32`), z konwencja tool name = "block.{block_type}".
    /// `envelope` is the serialized `FlowEnvelope`; it travels to the guest as
    /// the CBOR params of its `ToolRequest`, and the reply (the envelope after
    /// the block ran) comes back as JSON for the flow engine.
    #[allow(clippy::too_many_arguments)]
    pub fn invoke_block(
        &self,
        addon_id: &str,
        block_type: &str,
        envelope: &serde_json::Value,
        user_id: Option<String>,
        org_id: Option<String>,
        fuel_budget: u64,
        deadline: Option<std::time::Instant>,
        correlation_id: Option<String>,
        parent: Option<crate::flow_engine::dispatchers::ParentRun>,
    ) -> Result<serde_json::Value> {
        info!(
            "Wywolanie flow blocku '{}.{}' (user_id={:?}, fuel={}, deadline={:?})",
            addon_id, block_type, user_id, fuel_budget, deadline
        );

        // Permission: addon musi miec "flow_blocks" (opcjonalnie z resource =
        // block_type, ale dla MVP wystarczy ogolne). Brak uprawnien = bail.
        if let Some(uid) = user_id.as_deref() {
            let perm =
                self.permission_checker
                    .check(addon_id, uid, "flow_blocks", Some(block_type));
            if !perm.is_granted() {
                bail!(
                    "Brak uprawnień 'flow_blocks' dla addonu '{}' (user_id={})",
                    addon_id,
                    uid
                );
            }
        }

        let generation = self.pool_generation(addon_id);
        let module = self.get_or_compile_module(addon_id, generation)?;
        let permissions = self.load_addon_permissions(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        // A block runs guest code of `org_id` like any worker: its durable
        // state, storage and aliases must be ready before it does, also in
        // an organization no worker served since the restart.
        match self.activate_for_call(addon_id, worker_org(org_id.as_deref()), generation, &manifest) {
            Ok(()) => {}
            Err(e) if e.is::<GenerationMoved>() => {
                bail!("addon '{addon_id}' was updated while the block started")
            }
            Err(e) => return Err(e),
        }
        let block_rt_id = manifest
            .runtime
            .clone()
            .unwrap_or_else(|| "wasmtime".to_string());

        let instance_id = format!("block-{}", uuid::Uuid::new_v4());
        // The block instance lives for this call only: whatever it
        // subscribed (in `_start` or the block itself) goes with it on every
        // way out, a failed boot included.
        let _subscriptions = SubscriptionsOf {
            bus: &self.event_bus,
            instance_id: &instance_id,
        };

        // Fresh AddonState - odizolowane od running instances w `self.instances`.
        let state = AddonState {
            addon_id: addon_id.to_string(),
            instance_id: instance_id.clone(),
            user_id: user_id.clone(),
            org_id: org_id.clone(),
            db: self.db.clone(),
            permissions,
            event_bus: self.event_bus.clone(),
            permission_checker: self.permission_checker.clone(),
            fuel_consumed: 0,
            is_system_call: user_id.is_none(),
            // A flow `addon.*` block runs the addon on the flow's behalf. The
            // run's origin travels with the call, so a model call the block
            // makes stays that run's (a bus flow stays a bus call, and no second
            // run is opened for it); its correlation id keeps a
            // `bus_publish_v1` from the block in the run's chain.
            call_provenance: match parent {
                Some(parent) => AddonCallProvenance::nested(parent),
                None => AddonCallProvenance::addon(),
            }
            .on_behalf_of(user_id.as_deref())
            .with_correlation_id(correlation_id)
            .for_code(module.code_generation),
            rate_limiter: None,
            net_manager: Arc::new(Mutex::new(
                host_functions::network::NetworkConnectionManager::new(),
            )),
            settings_cipher: self.settings_cipher.clone(),
            manifest: Arc::new(manifest),
            memory_limit: DEFAULT_MEMORY_LIMIT_BYTES,
            router: self.router.read().clone(),
            oauth_refresh_guard: self.oauth_refresh_guard.clone(),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            wasi: runtime::guest_wasi(addon_id),
            #[cfg(any(target_os = "ios", target_os = "android"))]
            store_limits: wasmi::StoreLimitsBuilder::new()
                .memory_size(DEFAULT_MEMORY_LIMIT_BYTES)
                .trap_on_grow_failure(true)
                .instances(10)
                .memories(1)
                .tables(10)
                .build(),
        };

        let mut store = runtime::create_store(&self.engine, state)?;
        store
            .set_fuel(fuel_budget)
            .map_err(|e| anyhow::anyhow!("set_fuel({}): {e}", fuel_budget))?;

        // Per-call epoch deadline: store wytrapuje po pozostalym czasie do
        // `deadline`, niezaleznie od innych instancji (steady epoch ticker
        // bije epoke, store ma wlasny wzgledny deadline - brak cross-trapu i
        // watka-per-call). Epoch = wasmtime-only; mobile idzie przez fuel.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            let timeout_ms = deadline.map(|d| {
                d.saturating_duration_since(std::time::Instant::now())
                    .as_millis() as u64
            });
            runtime::set_call_epoch_deadline(&mut store, timeout_ms);
        }

        let instance = runtime::instantiate(&self.linker, &mut store, &module.module)?;

        // Language adapter for correct export names
        let block_adapter = runtime::adapter_for_runtime(&block_rt_id)
            .unwrap_or_else(|| Box::new(runtime::RustAdapter));

        // .NET / Python WASI init for ephemeral block instances
        if block_adapter.needs_wasi_start() {
            let init_fuel = block_adapter.init_fuel_budget();
            if init_fuel > 0 {
                runtime::refuel_store(&mut store, init_fuel)?;
            }
            let wasi_start = instance
                .get_typed_func::<(), ()>(&mut store, "_start")
                .ok()
                .or_else(|| {
                    instance
                        .get_typed_func::<(), ()>(&mut store, "_initialize")
                        .ok()
                });
            if let Some(f) = wasi_start {
                f.call(&mut store, ())
                    .map_err(|e| anyhow::anyhow!("WASI _start/_initialize failed: {e}"))?;
            }
            runtime::refuel_store(&mut store, fuel_budget)?;
        }

        // A block runs for its flow's user; without one it is a system call,
        // named like the system calls of `call_tool_inner`.
        let request_bytes = tool_request_bytes(
            &format!("block.{block_type}"),
            tool_params_from_json(envelope)?,
            user_id.as_deref().unwrap_or("system"),
            None,
        )?;

        let result = (|| -> Result<serde_json::Value> {
            let alloc_fn = instance
                .get_typed_func::<i32, i32>(&mut store, "alloc")
                .map_err(|e| anyhow::anyhow!("brak alloc(): {e}"))?;

            let input_ptr = alloc_fn
                .call(&mut store, request_bytes.len() as i32)
                .map_err(|e| anyhow::anyhow!("alloc(input): {e}"))?;
            if input_ptr < 0 {
                bail!("alloc(input) zwrócił {} ", input_ptr);
            }

            let memory = instance
                .get_memory(&mut store, "memory")
                .ok_or_else(|| anyhow::anyhow!("brak export 'memory'"))?;

            let input_end = (input_ptr as usize)
                .checked_add(request_bytes.len())
                .ok_or_else(|| anyhow::anyhow!("input range overflow"))?;
            if input_end > memory.data(&store).len() {
                bail!("input buffer poza guest memory");
            }
            memory.data_mut(&mut store)[input_ptr as usize..input_end]
                .copy_from_slice(&request_bytes);

            // Poczatkowo 64KB - ten sam retry kontrakt co call_tool: kod 3
            // = guest wpisal wymagany rozmiar do out_len_ptr, host realokuje
            // (flow bloki potrafi zwracac caly envelope z historia wiec
            // retry podnosi bufor do rozmiaru odpowiedzi).
            let mut out_cap: i32 = INITIAL_OUTPUT_CAP;
            let mut out_ptr = alloc_fn
                .call(&mut store, out_cap)
                .map_err(|e| anyhow::anyhow!("alloc(output): {e}"))?;
            if out_ptr < 0 {
                bail!("alloc(output) zwrócił {}", out_ptr);
            }
            let out_len_ptr = alloc_fn
                .call(&mut store, 4)
                .map_err(|e| anyhow::anyhow!("alloc(out_len): {e}"))?;
            if out_len_ptr < 0 {
                bail!("alloc(out_len) zwrócił {}", out_len_ptr);
            }

            let block_req_export = block_adapter.export_on_request();
            let on_request = instance
                .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut store, block_req_export)
                .map_err(|e| anyhow::anyhow!("brak {}: {e}", block_req_export))?;

            let mut attempts: u32 = 0;
            loop {
                attempts += 1;
                let result_code = on_request
                    .call(
                        &mut store,
                        (
                            input_ptr,
                            request_bytes.len() as i32,
                            out_ptr,
                            out_cap,
                            out_len_ptr,
                        ),
                    )
                    .map_err(|e| anyhow::anyhow!("{} fail: {e}", block_req_export))?;

                if result_code == 0 {
                    break;
                }
                if result_code != ABI_OUTPUT_BUFFER_TOO_SMALL {
                    bail!("{} zwrócił kod błędu: {}", block_req_export, result_code);
                }

                // CR-005: sprawdz granice pamieci przy odczycie wymaganej dlugosci
                let mem_data = memory.data(&store);
                let out_len_end = (out_len_ptr as usize)
                    .checked_add(4)
                    .ok_or_else(|| anyhow::anyhow!("out_len range overflow"))?;
                if out_len_end > mem_data.len() {
                    bail!("out_len_ptr poza guest memory");
                }
                let required = u32::from_le_bytes([
                    mem_data[out_len_ptr as usize],
                    mem_data[out_len_ptr as usize + 1],
                    mem_data[out_len_ptr as usize + 2],
                    mem_data[out_len_ptr as usize + 3],
                ]) as usize;

                if required > MAX_ON_REQUEST_OUTPUT_BYTES {
                    bail!(
                        "on_request() wymaga {required} bajtów - przekracza limit {} MB",
                        MAX_ON_REQUEST_OUTPUT_BYTES / (1024 * 1024)
                    );
                }
                if required <= out_cap as usize {
                    bail!(
                        "on_request() zgłosił za mały bufor, ale {required} <= {out_cap} - \
                         błędny kontrakt guesta"
                    );
                }
                if attempts >= MAX_ON_REQUEST_ATTEMPTS {
                    bail!(
                        "on_request() po {attempts} próbach ponownie wymaga \
                         {required} bajtów - porzucam retry"
                    );
                }

                // Realokacja: stary bufor schodzi przed nowa alokacja.
                if let Ok(dealloc_fn) =
                    instance.get_typed_func::<(i32, i32), ()>(&mut store, "dealloc")
                {
                    let _ = dealloc_fn.call(&mut store, (out_ptr, out_cap));
                }
                out_cap = required as i32;
                out_ptr = alloc_fn
                    .call(&mut store, out_cap)
                    .map_err(|e| anyhow::anyhow!("alloc(output): {e}"))?;
                if out_ptr < 0 {
                    bail!("alloc(output) zwrócił {}", out_ptr);
                }
            }

            let mem_data = memory.data(&store);
            let out_len_end = (out_len_ptr as usize)
                .checked_add(4)
                .ok_or_else(|| anyhow::anyhow!("out_len range overflow"))?;
            if out_len_end > mem_data.len() {
                bail!("out_len_ptr poza guest memory");
            }
            let out_len = i32::from_le_bytes([
                mem_data[out_len_ptr as usize],
                mem_data[out_len_ptr as usize + 1],
                mem_data[out_len_ptr as usize + 2],
                mem_data[out_len_ptr as usize + 3],
            ]);
            if out_len < 0 {
                bail!("out_len ujemny: {}", out_len);
            }
            if out_len > out_cap {
                bail!("out_len > out_cap ({} > {})", out_len, out_cap);
            }

            let result_end = (out_ptr as usize)
                .checked_add(out_len as usize)
                .ok_or_else(|| anyhow::anyhow!("output range overflow"))?;
            if result_end > mem_data.len() {
                bail!("output buffer poza guest memory");
            }

            let reply: tentaflow_sdk_spec::Value =
                host_functions::cbor_io::decode_cbor_exact(&mem_data[out_ptr as usize..result_end])
                    .map_err(|_| anyhow::anyhow!("block reply is not one CBOR value"))?;
            tool_result_to_json(&reply)
        })();

        // Reset epoch deadline - store jest efemeryczny (dropowany po bloku),
        // ale czyscimy dla spojnosci i bezpieczenstwa ewentualnego reuzycia.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::clear_call_epoch_deadline(&mut store);

        // Loguj do audit. Pusty user_id = system call (None mapuje na "").
        self.log_audit(
            addon_id,
            user_id.as_deref().unwrap_or(""),
            "flow_block.invoke",
            Some(block_type),
            None,
        );

        result
    }

    /// Rozsyla event do zasubskrybowanych addonow.
    /// K5: Minimalizacja lock contention - zbierz instancje pod lockiem,
    /// wykonaj WASM poza lockiem, wloz z powrotem.
    pub fn handle_event(&self, event: Event) -> Result<()> {
        let subscribers = self
            .event_bus
            .get_subscribers(&event.org_id, &event.event_type);
        if subscribers.is_empty() {
            return Ok(());
        }

        // Core keeps the payload as JSON; the guest reads one CBOR `EventDelivery`.
        let event_bytes = minicbor::to_vec(tentaflow_sdk_spec::EventDelivery {
            event_type: event.event_type.clone(),
            payload: tentaflow_sdk_spec::protocol::value_json::json_to_value(&event.payload)?,
            source_addon: event.source_addon.clone(),
            source_user: event.source_user.clone(),
            timestamp_ms: event.timestamp.timestamp_millis(),
        })
        .map_err(|e| anyhow::anyhow!("encode EventDelivery: {e}"))?;

        // K5: Zbierz instancje pod lockiem (krotko). An instance of an older
        // pool generation runs no event: it is dropped.
        let mut extracted: Vec<(String, usize, AddonInstance)> = Vec::new();
        let mut stale: Vec<AddonInstance> = Vec::new();
        {
            let mut instances = self.instances.lock();
            for subscriber in &subscribers {
                let generation = self.pool_generation(&subscriber.addon_id);
                if let Some(addon_instances) = instances.get_mut(&subscriber.addon_id) {
                    if let Some(pos) = addon_instances.iter().position(|i| {
                        i.instance_id == subscriber.instance_id
                            && worker_org(i.store.data().org_id.as_deref()) == event.org_id
                    }) {
                        let inst = addon_instances.remove(pos);
                        if inst.generation == generation {
                            extracted.push((subscriber.addon_id.clone(), pos, inst));
                        } else {
                            stale.push(inst);
                        }
                    }
                }
            }
        }
        for old in stale {
            self.abandon_instance(&old.instance_id);
        }
        // Write lock zwolniony - inne watki moga operowac na mapie

        // Wykonaj WASM poza lockiem
        let mut delivered = 0;
        for (addon_id, _pos, ref mut addon_instance) in &mut extracted {
            // Refuel - store wspoldzielony z tickami, ktore zostawiaja maly
            // budzet (patrz call_tool_inner).
            if let Err(e) = runtime::refuel_store(&mut addon_instance.store, DEFAULT_FUEL_LIMIT) {
                warn!(
                    "refuel_store przed on_event nieudany dla '{}': {e}",
                    addon_id
                );
                continue;
            }
            // An event is background work of the subscribing instance, not a
            // continuation of the call that last borrowed it.
            addon_instance.enter_background();
            let event_export = addon_instance.language_adapter.export_on_event();
            if let Ok(on_event) = addon_instance
                .instance
                .get_typed_func::<(i32, i32), i32>(&mut addon_instance.store, event_export)
            {
                if let Ok(alloc_fn) = addon_instance
                    .instance
                    .get_typed_func::<i32, i32>(&mut addon_instance.store, "alloc")
                {
                    if let Ok(ptr) =
                        alloc_fn.call(&mut addon_instance.store, event_bytes.len() as i32)
                    {
                        // CR-004: Sprawdz poprawnosc wskaznika
                        if ptr < 0 {
                            warn!("alloc() zwrocil niepoprawny wskaznik dla eventu: {}", ptr);
                            continue;
                        }
                        if let Some(memory) = addon_instance
                            .instance
                            .get_memory(&mut addon_instance.store, "memory")
                        {
                            let mem = memory.data_mut(&mut addon_instance.store);
                            // CR-005: Sprawdz granice z checked_add
                            let end = match (ptr as usize).checked_add(event_bytes.len()) {
                                Some(e) if e <= mem.len() => e,
                                _ => {
                                    warn!(
                                        "Event buffer wykracza poza pamiec guest dla '{}'",
                                        addon_id
                                    );
                                    continue;
                                }
                            };
                            mem[ptr as usize..end].copy_from_slice(&event_bytes);
                            if let Err(e) = on_event
                                .call(&mut addon_instance.store, (ptr, event_bytes.len() as i32))
                            {
                                warn!("Blad wywolania on_event() dla '{}': {}", addon_id, e);
                            } else {
                                delivered += 1;
                            }
                        }
                    }
                }
            }
        }

        // K5: Wloz instancje z powrotem do mapy - only those of the current
        // generation; an update during the event made the others stale.
        // A worker over the cap (service loops took its place meanwhile) is
        // dropped here like on any other return.
        for (addon_id, _pos, mut inst) in extracted {
            inst.enter_background();
            if let Some(old) = self.return_worker(&addon_id, inst) {
                self.abandon_instance(&old.instance_id);
            }
        }

        self.event_bus.record_delivery(delivered);

        Ok(())
    }

    /// Startuje dispatcher eventow - tworzy kanal mpsc, podpina sender do
    /// `EventBus` (kazdy `publish` trafia na ten kanal) i odpala dedykowany
    /// blocking-thread, ktory drenuje kanal i woluje `self.handle_event`
    /// dla kazdego eventu. Wywolaj raz po `AddonManager::new`.
    pub fn start_event_dispatcher(self: Arc<Self>) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<crate::addon::event_bus::Event>();
        self.event_bus.set_dispatch_sender(tx);

        let manager = self;
        tokio::task::spawn_blocking(move || {
            while let Some(event) = rx.blocking_recv() {
                let event_type = event.event_type.clone();
                if let Err(e) = manager.handle_event(event) {
                    warn!(
                        "Dispatcher: handle_event('{}') zwrocil blad: {}",
                        event_type, e
                    );
                }
            }
            info!("Dispatcher eventow zakonczony - kanal zamkniety");
        });

        info!("AddonManager: dispatcher eventow wystartowany");
    }

    /// Zwraca liste narzedzi ze wszystkich addonow (dla LLM)
    pub fn list_tools(&self) -> Vec<ToolDefinition> {
        self.registered_tools.read().clone()
    }

    /// Pakiet narzedzia zarejestrowanego przez instancje `addon_id`. `None` gdy
    /// narzedzie nie jest zarejestrowane (np. addon wylaczony).
    pub fn tool_package_id(&self, addon_id: &str, tool_name: &str) -> Option<String> {
        self.registered_tools
            .read()
            .iter()
            .find(|t| t.addon_id == addon_id && t.tool_name == tool_name)
            .map(|t| t.package_id.clone())
    }

    /// Installed names (`display_name`, else `name`) of the given instances;
    /// an unknown instance is absent.
    pub fn instance_labels(
        &self,
        addon_ids: &[String],
    ) -> Result<std::collections::HashMap<String, String>> {
        crate::db::repository::lookup_addon_names(&self.db, addon_ids)
    }

    /// Hash of the bundle the operator approved for `addon_id`; empty when the
    /// instance has none recorded.
    pub fn installed_bundle_hash(&self, addon_id: &str) -> Result<String> {
        crate::db::repository::get_instance_installed_bundle_hash(&self.db, addon_id)
    }

    /// Zwraca referencje do event bus
    pub fn event_bus(&self) -> &Arc<EventBus> {
        &self.event_bus
    }

    /// Zwraca referencje do permission checker
    pub fn permission_checker(&self) -> &Arc<PermissionChecker> {
        &self.permission_checker
    }

    // =========================================================================
    // Metody prywatne
    // =========================================================================

    /// Pobiera skompilowany modul z cache lub kompiluje z WASM z DB
    /// The module of `addon_id` for pool generation `generation`: cached when
    /// it was compiled in that generation, compiled from the package
    /// otherwise. Cached only while `generation` is current.
    fn get_or_compile_module(&self, addon_id: &str, generation: u64) -> Result<CompiledAddon> {
        if let Some((cached, module)) = self.compiled_modules.read().get(addon_id) {
            if *cached == generation {
                return Ok(module.clone());
            }
        }

        // Tabela `addon_wasm` jest martwa od pierwszego commita - lifecycle
        // nigdy do niej nie zapisuje. WASM zyje na dysku w wersjonowanym
        // pakiecie: packages/{package_id}/{package_version}/{wasm_file}.
        // Instancja przypina (package_id, package_version) w tabeli `addons`;
        // czytamy je i sciezke wasm z manifestu.
        // Read before the code: a swap after it can only make the stamp
        // older than the bytes, never newer.
        let code_generation = self.code_generation(addon_id);
        let manifest = self.load_addon_manifest(addon_id)?;
        let (package_id, package_version) = self.addon_package_ref(addon_id)?;

        // SECURITY GATE: an instance must never RUN code that differs from what the user
        // approved. The reconciler materializes the package on disk and can overwrite a
        // version's bytes IN PLACE (e.g. a bundled addon edited without a version bump),
        // so the on-disk wasm can change underneath a running instance. We refuse to load
        // unless the catalog's current bundle hash (= what's on disk now) equals the
        // instance's `installed_bundle_hash` (= what was approved at install/"Aktualizuj").
        // A content change without a manual update is rejected, not silently executed.
        let catalog_hash = crate::db::repository::get_package_bundle_hash(
            &self.db,
            &package_id,
            &package_version,
        )?;
        let approved_hash =
            crate::db::repository::get_instance_installed_bundle_hash(&self.db, addon_id)?;
        if let Some(catalog) = catalog_hash.as_deref() {
            if !approved_hash.is_empty() && approved_hash != catalog {
                bail!(
                    "Addon '{addon_id}': kod na dysku ({}…) różni się od zatwierdzonego ({}…) \
                     - pakiet zmieniono bez ręcznej aktualizacji. Kliknij 'Aktualizuj' aby \
                     zatwierdzić zanim instancja się uruchomi.",
                    &catalog[..catalog.len().min(8)],
                    &approved_hash[..approved_hash.len().min(8)],
                );
            }
        }

        let wasm_path =
            bundled::package_dir(&package_id, &package_version).join(&manifest.wasm_file);
        let wasm_bytes = std::fs::read(&wasm_path).with_context(|| {
            format!(
                "Nie znaleziono WASM dla addonu '{}' (oczekiwana ścieżka: {:?})",
                addon_id, wasm_path
            )
        })?;

        check_wire_rev(addon_id, &wasm_bytes)?;
        let bundle = bundled::local_bundle(&package_id, &package_version);
        let server_bundle = bundled::validate_executor(bundle, &wasm_bytes)?;
        let module = CompiledAddon {
            module: runtime::compile_module(&self.engine, &wasm_bytes)?,
            server_bundle,
            code_generation,
        };

        let mut cache = self.compiled_modules.write();
        if self.pool_generation(addon_id) == generation {
            cache.insert(addon_id.to_string(), (generation, module.clone()));
        }
        drop(cache);

        Ok(module)
    }

    /// Laduje manifest addonu z DB (z kolumny manifest_json)
    fn load_addon_manifest(&self, addon_id: &str) -> Result<AddonManifest> {
        // The pool error keeps its type: `is_store_unavailable` tells an
        // outage from a broken package by it.
        let conn = self.db.read()?;
        let manifest_content: String = conn
            .query_row(
                "SELECT manifest_json FROM addons WHERE addon_id = ?1",
                rusqlite::params![addon_id],
                |row| row.get(0),
            )
            .context(format!(
                "Nie znaleziono manifestu dla addonu '{}'",
                addon_id
            ))?;

        lifecycle::parse_manifest_toml(&manifest_content).context(format!(
            "Nie udało się sparsować manifestu addonu '{}'",
            addon_id
        ))
    }

    /// Zwraca (package_id, package_version) dla instancji - okresla z ktorej
    /// wersji pakietu na dysku zaladowac wasm/migracje. Fallback na
    /// (addon_id, version) gdy kolumny puste (defensywnie; backfill v60 wypelnia
    /// istniejace wiersze, a install ustawia je dla nowych).
    fn addon_package_ref(&self, addon_id: &str) -> Result<(String, String)> {
        let conn = self.db.read()?;
        let (pkg, ver, version): (String, String, String) = conn
            .query_row(
                "SELECT package_id, package_version, version FROM addons WHERE addon_id = ?1",
                rusqlite::params![addon_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .context(format!("Nie znaleziono instancji addonu '{}'", addon_id))?;
        let package_id = if pkg.is_empty() {
            addon_id.to_string()
        } else {
            pkg
        };
        let package_version = if ver.is_empty() { version } else { ver };
        Ok((package_id, package_version))
    }

    /// Zwraca uprawnienia deklarowane przez addon - zarowno kategorie (prefix
    /// przed kropka, np. "storage", "http", "llm") jak i pelne identyfikatory
    /// permission id w formie "kategoria.akcja" (np. "alias.read",
    /// "storage.read"). Host functions wolaja `check_permission` z roznymi
    /// granulacjami: starsze API z kategoria ("llm"), nowsze z pelnym id
    /// ("alias.read"). Zwracamy oba warianty, deduplikowane, zeby pojedyncze
    /// `state.permissions` pasowalo do obu konwencji.
    fn load_addon_permissions(&self, addon_id: &str) -> Result<Vec<String>> {
        let manifest = self.load_addon_manifest(addon_id)?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::with_capacity(manifest.declared_permissions.len() * 2);
        for perm in &manifest.declared_permissions {
            if seen.insert(perm.id.clone()) {
                out.push(perm.id.clone());
            }
            let category = perm.id.split('.').next().unwrap_or(perm.id.as_str());
            if !category.is_empty() && seen.insert(category.to_string()) {
                out.push(category.to_string());
            }
        }
        Ok(out)
    }

    /// Rejestruje narzedzia z manifestu addonu
    fn register_tools_from_manifest(&self, manifest: &AddonManifest) -> Result<()> {
        // Pakiet czytamy z wiersza instancji (`addons.package_id`) - manifest
        // zna tylko addon_id instancji, a allowlista agenta dopasowuje pakiet.
        let (package_id, _) = self.addon_package_ref(&manifest.addon_id)?;
        let mut tools = self.registered_tools.write();
        // Idempotencja: ponowna rejestracja tego samego addonu (boot restore,
        // hot-update, reconcile) najpierw schodzi jego stare wpisy, wiec
        // katalog agenta nigdy nie nosi duplikatow narzedzi.
        tools.retain(|t| t.addon_id != manifest.addon_id);

        for tool in &manifest.tools {
            tools.push(ToolDefinition {
                addon_id: manifest.addon_id.clone(),
                package_id: package_id.clone(),
                tool_name: tool.name.clone(),
                description: tool.description.clone(),
                parameters_schema: tool.parameters_schema.clone(),
                return_schema: tool.return_schema.clone(),
                keywords: tool.keywords.clone(),
                read_only: tool.read_only,
            });
        }

        Ok(())
    }

    /// Loguje operacje do audit log
    fn log_audit(
        &self,
        addon_id: &str,
        user_id: &str,
        action: &str,
        resource_id: Option<&str>,
        error_message: Option<&str>,
    ) {
        let result_str = if error_message.is_some() {
            "error"
        } else {
            "ok"
        };
        let action_hash = fnv1a_hash(action);

        if let Ok(conn) = self.db.write() {
            let _ = conn.execute(
                "INSERT INTO audit_log (user_id, addon_id, action, resource_id, result, error_message, action_hash) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![user_id, addon_id, action, resource_id, result_str, error_message, action_hash],
            );
        }
    }

    /// Returns the list of alias names registered to this addon in
    /// `model_alias_owners`. Used by start/stop lifecycle paths so the
    /// activate/deactivate logic is generic across addons.
    fn aliases_owned_by_addon(&self, addon_id: &str) -> Vec<String> {
        let conn = match self.db.read() {
            Ok(c) => c,
            Err(e) => {
                warn!("aliases_owned_by_addon: db lock: {}", e);
                return Vec::new();
            }
        };
        let mut stmt = match conn.prepare(
            "SELECT m.alias FROM model_aliases m \
             JOIN model_alias_owners o ON o.alias_id = m.id \
             WHERE o.owner_type = 'addon' AND o.owner_id = ?1",
        ) {
            Ok(s) => s,
            Err(e) => {
                warn!("aliases_owned_by_addon: prepare: {}", e);
                return Vec::new();
            }
        };
        let rows = stmt
            .query_map(rusqlite::params![addon_id], |row| row.get::<_, String>(0))
            .and_then(|it| it.collect::<rusqlite::Result<Vec<_>>>());
        rows.unwrap_or_default()
    }

    /// Reactivates aliases whose owner is this addon, skipping those with
    /// a manifest-declared `[gate]`. Called from `start_addon`. Gated
    /// aliases stay `is_active=0` until the policy engine (M2) or admin
    /// (M16) explicitly flips them on; activating them unconditionally on
    /// restart would bypass the gate. Failures are logged but do not
    /// abort startup - chain conflicts are operator-visible via the
    /// registry UI.
    fn activate_aliases_owned_by_addon(&self, addon_id: &str) {
        let owned = self.aliases_owned_by_addon(addon_id);
        if owned.is_empty() {
            return;
        }
        // Build the set of gated alias ids from the manifest. If the
        // manifest cannot be loaded (corrupt row, missing addon) we have
        // no way to tell gated from ungated, so skip activation entirely
        // rather than risk a bypass - admin can still toggle in M16.
        let manifest = match self.load_addon_manifest(addon_id) {
            Ok(m) => m,
            Err(e) => {
                warn!(
                    "Addon '{}': activate skipped - manifest load failed: {}",
                    addon_id, e
                );
                return;
            }
        };
        let to_activate = pick_aliases_to_activate(&owned, &manifest.aliases);
        let gated_count = owned.len() - to_activate.len();

        let mut activated = 0usize;
        for alias in &to_activate {
            if let Err(e) = crate::db::repository::set_model_alias_active_audited(
                &self.db,
                alias,
                true,
                Some(addon_id),
            ) {
                warn!(
                    "Addon '{}': failed to activate alias '{}': {}",
                    addon_id, alias, e
                );
            } else {
                activated += 1;
            }
        }
        self.reload_router_alias_cache();
        info!(
            "Addon '{}': activated {} of {} alias(es) ({} gated)",
            addon_id,
            activated,
            owned.len(),
            gated_count
        );
    }

    /// Deactivates every alias whose owner is this addon. Owner rows are
    /// preserved for audit and future reinstall.
    fn deactivate_aliases_owned_by_addon(&self, addon_id: &str) {
        let aliases = self.aliases_owned_by_addon(addon_id);
        if aliases.is_empty() {
            return;
        }
        for alias in &aliases {
            if let Err(e) = crate::db::repository::set_model_alias_active_audited(
                &self.db,
                alias,
                false,
                Some(addon_id),
            ) {
                warn!(
                    "Addon '{}': failed to deactivate alias '{}': {}",
                    addon_id, alias, e
                );
            }
        }
        self.reload_router_alias_cache();
        info!(
            "Addon '{}': deactivated {} alias(es)",
            addon_id,
            aliases.len()
        );
    }

    /// Odswieza alias cache w routerze (jesli router jest ustawiony)
    fn reload_router_alias_cache(&self) {
        if let Some(router) = self.router.read().as_ref() {
            router.reload_alias_cache();
        }
    }
}

/// D5: Reuzywany hash FNV-1a z utils
fn fnv1a_hash(s: &str) -> i64 {
    utils::fnv1a_hash(s)
}

/// A WASM addon whose UI handlers take as long as a test needs, for the call
/// deadline tests here and in `dispatch::ui_channel`.
#[cfg(test)]
pub(crate) mod deadline_fixture {
    use super::*;

    /// `on_request` looks at the request bytes:
    /// - a `Z` (in the tool name) spins for 3 s in guest code, sleeping 10 ms
    ///   per round through WASI so it burns no fuel;
    /// - a `Y` blocks in ONE 3 s WASI `poll_oneoff`, a host call;
    /// - otherwise it answers an empty CBOR map at once.
    pub(crate) fn slow_addon_wat() -> String {
        SLOW_ADDON_WAT.replace(
            "WIRE_REV",
            &revision_section(tentaflow_addon_wasm_check::WIRE_REV),
        )
    }

    pub(crate) fn revision_section(rev: u32) -> String {
        let bytes: String = rev
            .to_le_bytes()
            .iter()
            .map(|b| format!("\\{b:02x}"))
            .collect();
        format!(r#"(@custom "tentaflow.wire_rev" "{bytes}")"#)
    }

    const SLOW_ADDON_WAT: &str = r#"
(module
  (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "clock_time_get" (func $clock (param i32 i64 i32) (result i32)))
  (memory (export "memory") 2)
  (global $heap (mut i32) (i32.const 4096))
  (func (export "alloc") (param $n i32) (result i32)
    (local $p i32) (local $end i32)
    global.get $heap
    local.set $p
    local.get $p
    local.get $n
    i32.add
    i32.const 7
    i32.add
    i32.const -8
    i32.and
    local.set $end
    (block $ok
      (loop $grow
        local.get $end
        memory.size
        i32.const 16
        i32.shl
        i32.le_u
        br_if $ok
        i32.const 1
        memory.grow
        drop
        br $grow))
    local.get $end
    global.set $heap
    local.get $p)
  (func (export "dealloc") (param i32 i32))
  WIRE_REV
  (func $sleep (param $ns i64)
    (i64.store (i32.const 1024) (i64.const 0))
    (i32.store8 (i32.const 1032) (i32.const 0))
    (i32.store (i32.const 1040) (i32.const 1))
    (i64.store (i32.const 1048) (local.get $ns))
    (i64.store (i32.const 1056) (i64.const 0))
    (i32.store16 (i32.const 1064) (i32.const 0))
    (drop (call $poll (i32.const 1024) (i32.const 1152) (i32.const 1) (i32.const 1200))))
  (func $now (result i64)
    (drop (call $clock (i32.const 1) (i64.const 0) (i32.const 1208)))
    (i64.load (i32.const 1208)))
  (func $has (param $p i32) (param $n i32) (param $c i32) (result i32)
    (block $no
      (loop $scan
        (br_if $no (i32.eqz (local.get $n)))
        (if (i32.eq (i32.load8_u (local.get $p)) (local.get $c))
          (then (return (i32.const 1))))
        (local.set $p (i32.add (local.get $p) (i32.const 1)))
        (local.set $n (i32.sub (local.get $n) (i32.const 1)))
        (br $scan)))
    (i32.const 0))
  (func (export "on_request")
    (param $in i32) (param $len i32) (param $out i32) (param $cap i32) (param $outlen i32)
    (result i32)
    (local $until i64)
    (if (call $has (local.get $in) (local.get $len) (i32.const 90))
      (then
        (local.set $until (i64.add (call $now) (i64.const 3000000000)))
        (block $done
          (loop $spin
            (br_if $done (i64.ge_u (call $now) (local.get $until)))
            (call $sleep (i64.const 10000000))
            (br $spin)))))
    (if (call $has (local.get $in) (local.get $len) (i32.const 89))
      (then (call $sleep (i64.const 3000000000))))
    (i32.store8 (local.get $out) (i32.const 0xa0))
    (i32.store (local.get $outlen) (i32.const 1))
    (i32.const 0)))
"#;

    /// Installs the slow addon as `addon_id` (enabled, package on disk under
    /// the test HOME) with the `llm` default granted, so any user may call
    /// its tools. Call before `AddonManager::new`, which loads permissions.
    pub(crate) fn install(db: &DbPool, addon_id: &str) {
        install_module(db, addon_id, &slow_addon_wat());
    }

    /// The panel must run without enabling model calls for this user.
    pub(crate) fn install_ui(db: &DbPool, addon_id: &str) {
        install(db, addon_id);
        let conn = db.write().unwrap();
        conn.execute(
            "UPDATE addon_permission_defaults SET permission_id='ui' WHERE addon_id=?1 AND permission_id='llm'",
            [addon_id],
        )
        .unwrap();
    }

    /// A manager over a fresh database holding the slow addon as `addon_id`.
    pub(crate) fn manager(addon_id: &str) -> (DbPool, AddonManager) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        install(&db, addon_id);
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
        (db, manager)
    }

    /// [`install`] with another module text.
    pub(crate) fn install_module(db: &DbPool, addon_id: &str, wat: &str) {
        let dir = bundled::package_dir(addon_id, "1.0.0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("addon.wasm"), wat::parse_str(wat).unwrap()).unwrap();
        let manifest = format!(
            "[addon]\nid = \"{addon_id}\"\nname = \"Slow\"\nversion = \"1.0.0\"\n\
             wasm_file = \"addon.wasm\"\n"
        );
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO addons (addon_id, name, version, package_id, package_version, \
             manifest_json, is_enabled) VALUES (?1, 'Slow', '1.0.0', ?1, '1.0.0', ?2, 1)",
            rusqlite::params![addon_id, manifest],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO addon_permission_defaults (addon_id, permission_id, grant_mode) \
             VALUES (?1, 'llm', 'allow')",
            rusqlite::params![addon_id],
        )
        .unwrap();
    }

    /// Installs an addon with `[storage] sql` and one migration creating
    /// `notes (v TEXT)`. Its `on_request` inserts a row and reads the table
    /// back, and its `on_collab_access` reads the table and answers no
    /// access; both fail with the host's code when a SQL call is refused.
    /// Every worker subscribes to `probe.ping` in `on_start`, and its
    /// `on_event` inserts a row.
    pub(crate) fn install_sql(db: &DbPool, addon_id: &str) {
        const INSERT: &str = "INSERT INTO notes (v) VALUES ('x')";
        const SELECT: &str = "SELECT v FROM notes";
        let sql_call = |name: &str, at: usize, text: &str| {
            format!(
                "(local.set $rc (call ${name} (i32.const {at}) (i32.const {len}) (i32.const 0) \
                 (i32.const 0) (i32.const 100000) (i32.const 4096) (i32.const 600)))
    (if (local.get $rc) (then (return (local.get $rc))))",
                len = text.len()
            )
        };
        let answer = "(i32.store8 (local.get $out) (i32.const 0xa1))
    (i32.store8 (i32.add (local.get $out) (i32.const 1)) (i32.const 0x00))
    (i32.store8 (i32.add (local.get $out) (i32.const 2)) (i32.const 0x80))
    (i32.store (local.get $outlen) (i32.const 3))
    (i32.const 0)";
        let wat = format!(
            r#"(module
  (import "tentaflow" "sql_exec_v1" (func $exec (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
  (import "tentaflow" "sql_query_v1" (func $query (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
  (import "tentaflow" "event_subscribe" (func $subscribe (param i32 i32) (result i32)))
  (memory (export "memory") 2)
  (data (i32.const 512) "{INSERT}")
  (data (i32.const 768) "{SELECT}")
  (data (i32.const 896) "\a1\00\6aprobe.ping")
  (func (export "on_start") (result i32)
    (drop (call $subscribe (i32.const 896) (i32.const 13)))
    (i32.const 0))
  (func (export "on_event") (param i32 i32) (result i32)
    (local $rc i32)
    {insert}
    (i32.const 0))
  (global $heap (mut i32) (i32.const 4096))
  (func (export "alloc") (param $n i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (global.set $heap (i32.and (i32.add (i32.add (local.get $p) (local.get $n)) (i32.const 7)) (i32.const -8)))
    (local.get $p))
  (func (export "dealloc") (param i32 i32))
  {rev}
  (func (export "on_request")
    (param i32 i32) (param $out i32) (param i32) (param $outlen i32) (result i32)
    (local $rc i32)
    {insert}
    {select}
    (i32.store8 (local.get $out) (i32.const 0xa0))
    (i32.store (local.get $outlen) (i32.const 1))
    (i32.const 0))
  (func (export "on_collab_access")
    (param i32 i32) (param $out i32) (param i32) (param $outlen i32) (result i32)
    (local $rc i32)
    {select}
    {answer}))"#,
            rev = revision_section(tentaflow_addon_wasm_check::WIRE_REV),
            insert = sql_call("exec", 512, INSERT),
            select = sql_call("query", 768, SELECT),
        );
        install_module(db, addon_id, &wat);
        let migrations = bundled::package_dir(addon_id, "1.0.0").join("migrations");
        std::fs::create_dir_all(&migrations).unwrap();
        std::fs::write(migrations.join("001_init.sql"), "CREATE TABLE notes (v TEXT);").unwrap();
        db.write()
            .unwrap()
            .execute(
                "UPDATE addons SET manifest_json = manifest_json || ?2 WHERE addon_id = ?1",
                rusqlite::params![
                    addon_id,
                    "\n[storage]\nsql = true\nsql_backends = [\"sqlite\"]\n\
                     [[permission]]\nid = \"sql.read\"\ndisplay_name = \"Read\"\n\
                     [[permission]]\nid = \"sql.write\"\ndisplay_name = \"Write\"\n\
                     [[permission]]\nid = \"events.subscribe\"\ndisplay_name = \"Events\"\n"
                ],
            )
            .unwrap();
    }

    /// Rows of `notes` in the addon's SQL store of `org_id`.
    pub(crate) fn sql_rows(addon_id: &str, org_id: &str) -> i64 {
        let pool = crate::addon::storage_sql::open_addon_db(org_id, addon_id).expect("store");
        let conn = pool.get().expect("connection");
        conn.query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0)).expect("rows")
    }

    /// Replaces the code of the package [`install`] wrote; the next
    /// compile reads it.
    pub(crate) fn replace_code(addon_id: &str, wat: &str) {
        std::fs::write(
            bundled::package_dir(addon_id, "1.0.0").join("addon.wasm"),
            wat::parse_str(wat).unwrap(),
        )
        .unwrap();
    }

    /// Puts `version` of the addon's package into the catalog and the store:
    /// its manifest carries `extra`, and the code is there only `with_code`.
    pub(crate) fn catalog_version(
        db: &DbPool,
        addon_id: &str,
        version: &str,
        extra: &str,
        with_code: bool,
    ) {
        let dir = bundled::package_dir(addon_id, version);
        std::fs::create_dir_all(&dir).unwrap();
        if with_code {
            std::fs::write(
                dir.join("addon.wasm"),
                wat::parse_str(slow_addon_wat()).unwrap(),
            )
            .unwrap();
        }
        let manifest = format!(
            "[addon]\nid = \"{addon_id}\"\nname = \"Slow\"\nversion = \"{version}\"\n\
             wasm_file = \"addon.wasm\"\n{extra}"
        );
        std::fs::write(dir.join("manifest.toml"), &manifest).unwrap();
        db.write()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO addon_packages (package_id, version, name, manifest_json, \
                 bundle_hash) VALUES (?1, ?2, 'Slow', ?3, ?2)",
                rusqlite::params![addon_id, version, manifest],
            )
            .unwrap();
    }

    /// Swaps the addon's code the way an update does, without a package.
    pub(crate) fn swap_code(manager: &AddonManager, addon_id: &str) {
        manager.advance_generation(addon_id);
    }

    /// Sets `[runtime] max_concurrency` of an installed addon.
    pub(crate) fn set_cap(db: &DbPool, addon_id: &str, cap: u32) {
        db.write()
            .unwrap()
            .execute(
                "UPDATE addons SET manifest_json = manifest_json || ?2 WHERE addon_id = ?1",
                rusqlite::params![addon_id, format!("\n[runtime]\nmax_concurrency = {cap}\n")],
            )
            .unwrap();
    }

    /// Lends a worker of `org_id` the way a call does; give it back with
    /// [`give_back`].
    pub(crate) fn lend(
        manager: &AddonManager,
        addon_id: &str,
        org_id: &str,
    ) -> (AddonInstance, bool) {
        manager
            .acquire_instance(
                addon_id,
                org_id,
                None,
                true,
                AddonCallProvenance::addon(),
                POOL_WAIT,
            )
            .expect("worker")
    }

    pub(crate) fn give_back(manager: &AddonManager, addon_id: &str, lent: (AddonInstance, bool)) {
        manager.release_instance(addon_id, lent.0, lent.1);
    }

    /// `(instance id, organization)` of the pooled workers of `addon_id`.
    pub(crate) fn pooled_orgs(manager: &AddonManager, addon_id: &str) -> Vec<(String, String)> {
        manager
            .instances
            .lock()
            .get(addon_id)
            .map(|list| {
                list.iter()
                    .map(|i| {
                        (
                            i.instance_id.clone(),
                            worker_org(i.store.data().org_id.as_deref()).to_owned(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ids of the pooled workers of `addon_id`.
    pub(crate) fn pooled(manager: &AddonManager, addon_id: &str) -> Vec<String> {
        manager
            .instances
            .lock()
            .get(addon_id)
            .map(|list| list.iter().map(|i| i.instance_id.clone()).collect())
            .unwrap_or_default()
    }
}

/// Points where a test interleaves another thread's work with a pool
/// operation of its own thread.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::cell::RefCell;

    thread_local! {
        static BEFORE_IDLE_LOCK: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs, once, right before `take_idle_instance` takes the pool lock.
    pub(crate) fn set_before_idle_lock(hook: impl FnOnce() + 'static) {
        BEFORE_IDLE_LOCK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn before_idle_lock() {
        if let Some(hook) = BEFORE_IDLE_LOCK.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }

    thread_local! {
        static IN_RECONCILE: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs, once, right after a sync reconcile took its locks.
    pub(crate) fn set_in_reconcile(hook: impl FnOnce() + 'static) {
        IN_RECONCILE.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn in_reconcile() {
        if let Some(hook) = IN_RECONCILE.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }

    thread_local! {
        static AFTER_ENABLED_WRITE: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs, once, right after `write_enabled` wrote the flag.
    pub(crate) fn set_after_enabled_write(hook: impl FnOnce() + 'static) {
        AFTER_ENABLED_WRITE.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn after_enabled_write() {
        if let Some(hook) = AFTER_ENABLED_WRITE.with(|h| h.borrow_mut().take()) {
            hook();
        }
    }
}

/// The `PanelOpenContext` an addon reads: the browser's, with what only
/// Core knows for certain put right. `user_id` is the authenticated user or
/// empty when Core has none - the page's claim is never passed on. The epoch
/// is the one Core just assigned, and of the kept `__ui` values (browser
/// input too) only `__ui` paths within the spec's caps remain.
fn core_panel_open_context(
    ctx: &tentaflow_sdk_spec::protocol::ui::panel::PanelOpenContext,
    epoch: u64,
    user_id: Option<&str>,
) -> tentaflow_sdk_spec::protocol::ui::panel::PanelOpenContext {
    let mut ctx = ctx.clone();
    ctx.assigned_epoch = epoch;
    ctx.user_id = user_id.unwrap_or_default().to_owned();
    tentaflow_sdk_spec::protocol::ui::panel::retain_client_ui_state(&mut ctx.ui_state);
    ctx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page's `user_id` never reaches the addon: Core's user replaces
    /// it, and without one the field is empty rather than the page's claim.
    #[test]
    fn panel_open_context_carries_only_cores_user() {
        use tentaflow_sdk_spec::protocol::ui::panel::{PanelOpenContext, Viewport};
        let page = PanelOpenContext {
            user_id: "admin".into(),
            locale: "pl-PL".into(),
            theme: "dark".into(),
            viewport: Viewport {
                width_px: 800,
                height_px: 600,
                density: 1.0,
            },
            deep_link: None,
            prefers_reduced_motion: false,
            prefers_high_contrast: false,
            assigned_epoch: 999,
            collection_cursors: vec![],
            ui_state: vec![],
        };
        let ctx = core_panel_open_context(&page, 7, Some("u-1"));
        assert_eq!(ctx.user_id, "u-1");
        assert_eq!(ctx.assigned_epoch, 7);
        assert_eq!(ctx.locale, "pl-PL");
        let ctx = core_panel_open_context(&page, 8, None);
        assert_eq!(ctx.user_id, "");
        assert_eq!(ctx.assigned_epoch, 8);
    }

    /// `AddonManager::new` spawns its background refresh, so the caller
    /// enters a runtime first.
    fn deadline_manager(addon_id: &str) -> (DbPool, AddonManager) {
        deadline_fixture::manager(addon_id)
    }

    fn timed_call(
        manager: &AddonManager,
        addon_id: &str,
        tool: &str,
    ) -> (Result<tentaflow_sdk_spec::Value>, std::time::Duration) {
        let started = std::time::Instant::now();
        let result = manager.call_tool_inner(
            addon_id,
            tool,
            tentaflow_sdk_spec::CborMap::default(),
            CallIdentity::User("user-1"),
            false,
            AddonCallProvenance::addon(),
            None,
            crate::services::org::DEFAULT_ORG_ID,
            CallLimit::deadline(std::time::Duration::from_secs(2)),
        );
        (result, started.elapsed())
    }

    /// A guest still running at its deadline is cut off near the deadline,
    /// and the worker it ran on is never handed out again: a replacement
    /// serves the next call.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_guest_past_its_deadline_is_cut_off_and_its_worker_discarded() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            let (warm, _) = timed_call(&manager, "slow", "ui.main.quick");
            warm.expect("a quick call passes");
            let before = deadline_fixture::pooled(&manager, "slow");
            assert_eq!(before.len(), 1);

            let (cut, took) = timed_call(&manager, "slow", "ui.main.spinZ");
            let err = cut.expect_err("a 3 s handler under a 2 s deadline");
            assert_eq!(
                err.downcast_ref::<CallDeadlineExceeded>(),
                Some(&CallDeadlineExceeded { limit_ms: 2000 }),
                "{err:#}"
            );
            assert!(
                took >= std::time::Duration::from_millis(1950)
                    && took < std::time::Duration::from_millis(2700),
                "cut off after {took:?}"
            );

            let after = deadline_fixture::pooled(&manager, "slow");
            assert_eq!(after.len(), 1, "the pool keeps one (replacement) worker");
            assert_ne!(after, before, "the trapped worker is not pooled again");
            assert_eq!(manager.counted_workers("slow"), 1);

            let (next, took) = timed_call(&manager, "slow", "ui.main.quick");
            next.expect("the replacement serves the next call");
            assert!(took < std::time::Duration::from_millis(1000), "{took:?}");
            assert_eq!(deadline_fixture::pooled(&manager, "slow"), after);
        });
    }

    /// A call cut off after its addon was stopped returns its worker to no
    /// pool and builds no replacement: the stop stands, even though the
    /// addon row stays enabled.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_cut_off_call_does_not_revive_a_stopped_addon() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            manager
                .start_addon("slow", None, None)
                .expect("first worker");
            manager
                .start_addon("slow", None, None)
                .expect("second worker");
            assert_eq!(deadline_fixture::pooled(&manager, "slow").len(), 2);

            std::thread::scope(|scope| {
                let spin = scope.spawn(|| timed_call(&manager, "slow", "ui.main.spinZ").0);
                // The spinning call has taken one worker; the stop drains the
                // other and the pool, while that call is still running.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                while deadline_fixture::pooled(&manager, "slow").len() != 1 {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the call took no worker"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let idle = deadline_fixture::pooled(&manager, "slow").remove(0);
                manager.stop_addon(&idle).expect("stop");
                assert!(!manager.has_running_instance("slow"));

                let err = spin.join().unwrap().expect_err("cut off at its deadline");
                assert!(
                    err.downcast_ref::<CallDeadlineExceeded>().is_some(),
                    "{err:#}"
                );
            });

            assert!(
                deadline_fixture::pooled(&manager, "slow").is_empty(),
                "no replacement worker for a stopped addon"
            );
            assert!(!manager.has_running_instance("slow"));
            assert_eq!(manager.counted_workers("slow"), 0);
        });
    }

    /// An `on_panel_open` export of the retired three-argument shape is not
    /// called: the open fails with the stable reason, and the addon keeps
    /// running with its worker back in the pool.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_three_argument_panel_open_is_refused_without_a_restart() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let module = deadline_fixture::slow_addon_wat()
                .trim_end()
                .strip_suffix(')')
                .expect("module text ends the module")
                .to_owned()
                + "\n  (func (export \"on_panel_open\") (param i32 i32 i64) (result i32) \
                   (i32.const 0)))\n";
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            deadline_fixture::install_module(&db, "legacy", &module);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let worker = manager.start_addon("legacy", None, None).expect("start");

            let err = manager
                .call_panel_open("legacy", "main", 7, Some("user-1".into()), crate::services::org::DEFAULT_ORG_ID, None, None)
                .expect_err("the old shape is not called");
            let unsupported = err
                .downcast_ref::<PanelOpenSignatureUnsupported>()
                .expect("stable error type");
            assert_eq!(unsupported.addon_id, "legacy");
            assert!(
                err.to_string()
                    .starts_with("panel_open_signature_unsupported"),
                "{err}"
            );
            assert!(manager.has_running_instance("legacy"));
            assert_eq!(deadline_fixture::pooled(&manager, "legacy"), vec![worker]);
        });
    }

    /// A trapping start must not hide a missing or incompatible static revision.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_addon_of_another_wire_revision_is_refused() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let rev = tentaflow_addon_wasm_check::WIRE_REV;
            let good = deadline_fixture::slow_addon_wat();
            let section = deadline_fixture::revision_section(rev);
            let missing = good.replace(&section, "");
            let other = good.replace(
                &section,
                &format!(
                    "{} (func $trap unreachable) (start $trap)",
                    deadline_fixture::revision_section(rev + 1)
                ),
            );
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            // An old addon usually also imports a host function this node
            // no longer has: it is refused for its revision, not left with a
            // bare link error.
            let unknown_import = |wat: &str| {
                wat.replacen(
                    "(module\n",
                    "(module\n  (import \"tentaflow\" \"no_such_host_fn_v1\" \
                     (func (param i32) (result i32)))\n",
                    1,
                )
            };
            deadline_fixture::install_module(&db, "no-rev", &missing);
            deadline_fixture::install_module(&db, "other-rev", &other);
            deadline_fixture::install_module(&db, "old-import", &unknown_import(&missing));
            deadline_fixture::install_module(&db, "this-rev", &good);
            deadline_fixture::install_module(&db, "this-rev-import", &unknown_import(&good));
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");

            for (addon, found) in [
                ("no-rev", None),
                ("other-rev", Some(rev + 1)),
                ("old-import", None),
            ] {
                for err in [
                    manager
                        .verify_wire_rev(addon)
                        .expect_err("refused on enable"),
                    manager
                        .start_addon(addon, None, None)
                        .expect_err("refused on start"),
                ] {
                    let refused = err
                        .downcast_ref::<AddonWireRevRefused>()
                        .expect("stable error type");
                    assert_eq!(refused.found, found);
                    let found = found.map_or("missing".to_owned(), |n| n.to_string());
                    assert!(
                        err.to_string()
                            .starts_with(&format!("addon_wire_rev_refused:{found}:{rev}:")),
                        "{err}"
                    );
                }
                assert!(!manager.has_running_instance(addon));
            }
            // The same revision with a broken import is not a revision
            // refusal, but enabling it is refused all the same.
            let err = manager
                .verify_wire_rev("this-rev-import")
                .expect_err("does not link");
            assert!(err.downcast_ref::<AddonWireRevRefused>().is_none(), "{err}");
            manager
                .verify_wire_rev("this-rev")
                .expect("same revision passes");
            manager.start_addon("this-rev", None, None).expect("starts");
        });
    }

    /// After an update of the program an addon built for an earlier wire
    /// revision moves to the version the program brings, still enabled. One
    /// without such a version, one the customer uploaded and a disabled one
    /// stay as they are.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_refused_addon_moves_to_the_version_the_program_brings() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            let old = deadline_fixture::slow_addon_wat().replace(
                &deadline_fixture::revision_section(tentaflow_addon_wasm_check::WIRE_REV),
                "",
            );
            for addon in ["moves", "nothing-newer", "uploaded", "switched-off"] {
                deadline_fixture::install_module(&db, addon, &old);
                deadline_fixture::catalog_version(&db, addon, "0.9.0", "", true);
                if addon != "nothing-newer" {
                    deadline_fixture::catalog_version(&db, addon, "1.9.0", "", true);
                    deadline_fixture::catalog_version(&db, addon, "1.10.0", "", true);
                }
            }
            db.write()
                .unwrap()
                .execute_batch(
                    "UPDATE addon_packages SET source = 'uploaded' WHERE package_id = 'uploaded';
                     UPDATE addons SET is_enabled = 0 WHERE addon_id = 'switched-off';",
                )
                .unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");

            manager.register_installed_runtimes();

            let now = |addon: &str| {
                let row = crate::db::repository::get_addon(&db, addon)
                    .unwrap()
                    .unwrap();
                (
                    row.package_version,
                    row.is_enabled,
                    manager.runtime_state(addon),
                )
            };
            assert_eq!(now("moves"), ("1.10.0".to_owned(), true, None));
            manager
                .verify_wire_rev("moves")
                .expect("runs in this program");
            for addon in ["nothing-newer", "uploaded"] {
                assert_eq!(
                    now(addon),
                    ("1.0.0".to_owned(), true, Some(RuntimeState::Failed)),
                    "{addon}"
                );
            }
            assert_eq!(now("switched-off").0, "1.0.0");
            assert!(!now("switched-off").1);
            let recorded: Vec<String> = db
                .read()
                .unwrap()
                .prepare(
                    "SELECT resource_id FROM audit_log \
                     WHERE action = 'addon_moved_to_program_version'",
                )
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(recorded, ["moves"]);
        });
    }

    /// A worker lent out when its pool was drained does not come back into
    /// the pool that the next start builds.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_worker_returned_after_a_stop_is_not_pooled() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            manager
                .start_addon("slow", None, None)
                .expect("first worker");
            manager
                .start_addon("slow", None, None)
                .expect("second worker");
            let (lent, ephemeral) = manager
                .acquire_instance(
                    "slow",
                    crate::services::org::DEFAULT_ORG_ID,
                    Some("user-1".into()),
                    false,
                    AddonCallProvenance::addon(),
                    POOL_WAIT,
                )
                .expect("lend a worker");
            let idle = deadline_fixture::pooled(&manager, "slow").remove(0);
            manager.stop_addon(&idle).expect("stop");
            let fresh = manager.start_addon("slow", None, None).expect("restart");

            manager.release_instance("slow", lent, ephemeral);
            assert_eq!(deadline_fixture::pooled(&manager, "slow"), vec![fresh]);
            assert_eq!(manager.counted_workers("slow"), 1);
        });
    }

    /// A runtime swap (hot update) while a worker is lent out: neither that
    /// worker nor an idle one of the old generation serves the next call.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_worker_returned_during_an_update_never_serves_the_next_call() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            manager
                .start_addon("slow", None, None)
                .expect("first worker");
            manager
                .start_addon("slow", None, None)
                .expect("second worker");
            let (lent, ephemeral) = manager
                .acquire_instance(
                    "slow",
                    crate::services::org::DEFAULT_ORG_ID,
                    Some("user-1".into()),
                    false,
                    AddonCallProvenance::addon(),
                    POOL_WAIT,
                )
                .expect("lend a worker");
            let mut old = deadline_fixture::pooled(&manager, "slow");
            old.push(lent.instance_id.clone());

            manager.advance_generation("slow");
            manager.release_instance("slow", lent, ephemeral);
            assert!(deadline_fixture::pooled(&manager, "slow").is_empty());

            let (next, _) = manager
                .acquire_instance(
                    "slow",
                    crate::services::org::DEFAULT_ORG_ID,
                    Some("user-1".into()),
                    false,
                    AddonCallProvenance::addon(),
                    POOL_WAIT,
                )
                .expect("a worker of the new generation");
            assert!(
                !old.contains(&next.instance_id),
                "an old worker served the call"
            );
            assert_eq!(next.generation, manager.pool_generation("slow"));
        });
    }

    /// Measures the documented gap: an epoch deadline does not interrupt a
    /// host function. A guest blocked for 3 s in one WASI sleep keeps its
    /// worker the whole 3 s, and as it returns right after the sleep, with
    /// no loop or call left to check the epoch, it even finishes normally.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_blocking_host_call_is_not_interrupted_by_the_deadline() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            let (result, took) = timed_call(&manager, "slow", "ui.main.blockY");
            assert!(
                took >= std::time::Duration::from_millis(2950),
                "the host call ran to its end: {took:?}"
            );
            result.expect("no epoch check after the host call: the guest returns");
        });
    }

    /// Calls without a deadline (tools, blocks, agents) are not cut off.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_call_without_a_deadline_runs_to_its_end() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            let result = manager.call_tool_inner(
                "slow",
                "ui.main.spinZ",
                tentaflow_sdk_spec::CborMap::default(),
                CallIdentity::User("user-1"),
                false,
                AddonCallProvenance::addon(),
                None,
                crate::services::org::DEFAULT_ORG_ID,
                CallLimit::default(),
            );
            result.expect("no deadline, no cut");
        });
    }

    /// A synced instance that arrives disabled (the tentavision case) is still an
    /// installed one: its `[[alias]]` rows must exist on this node.
    #[tokio::test]
    async fn reconcile_of_a_disabled_synced_instance_materializes_its_aliases() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            let manifest = "[addon]\nid = \"syncpkg\"\nname = \"Sync Pkg\"\nversion = \"1.0.0\"\n\
                 wasm_file = \"addon.wasm\"\n\n\
                 [[alias]]\nid = \"syncpkg-detect\"\ndisplay_name = \"Detect\"\n\
                 methods = [\"detect\"]\nsuggested_default = \"some-model\"\nvisibility = \"private\"\n";
            // The instance row carries the manifest under the instance's own id.
            let instance_manifest = manifest.replace("id = \"syncpkg\"", "id = \"syncpkg-1\"");
            let dir = crate::addon::bundled::package_dir("syncpkg", "1.0.0");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("manifest.toml"), manifest).unwrap();
            std::fs::write(dir.join("addon.wasm"), b"\0asm\x01\0\0\0").unwrap();
            db.write()
                .unwrap()
                .execute(
                    "INSERT INTO addons (addon_id, name, version, package_id, package_version, \
                     manifest_json, is_enabled) \
                     VALUES ('syncpkg-1', 'Sync Pkg', '1.0.0', 'syncpkg', '1.0.0', ?1, 0)",
                    rusqlite::params![instance_manifest],
                )
                .unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");

            manager.reconcile_synced_addon("syncpkg-1");

            let owner: String = db
                .read()
                .unwrap()
                .query_row(
                    "SELECT o.owner_id FROM model_aliases a \
                     JOIN model_alias_owners o ON o.alias_id = a.id \
                     WHERE a.alias = 'syncpkg-detect'",
                    [],
                    |row| row.get(0),
                )
                .expect("alias materialized for the disabled instance");
            assert_eq!(owner, "syncpkg-1");
        });
    }

    /// An instance replicated from a build that did not list this node's
    /// platform carries that build's `platforms` on its row. This node runs
    /// the package anyway, because its OWN compiled manifest lists it, and an
    /// `unsupported` recorded by an earlier boot is replaced by `ready`.
    #[tokio::test]
    async fn a_stale_instance_manifest_does_not_keep_a_supported_node_unsupported() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            let package = "benchmark-studio";
            let addon_id = "benchmark-studio-0000beef";
            let compiled = native_apps::hooks_for(package)
                .expect("compiled app")
                .manifest;
            let compiled_platforms = lifecycle::parse_manifest_toml(compiled).unwrap().platforms;
            let line = format!("platforms = {compiled_platforms:?}");
            assert!(
                compiled.contains(&line),
                "manifest spells platforms as {line}"
            );
            let stale = lifecycle::rewrite_manifest_for_instance(
                &compiled.replace(&line, "platforms = [\"solaris\"]"),
                addon_id,
                "Benchmark",
                &std::collections::BTreeMap::new(),
            )
            .unwrap();
            db.write()
                .unwrap()
                .execute(
                    "INSERT INTO addons (addon_id, name, version, package_id, package_version, \
                     runtime, manifest_json, is_enabled) \
                     VALUES (?1, 'Benchmark', '1.0.0', ?2, '1.0.0', 'native', ?3, 1)",
                    rusqlite::params![addon_id, package, stale],
                )
                .unwrap();
            native_apps::record_node_status(
                &db,
                addon_id,
                "unsupported",
                "platform not in [\"solaris\"]",
            );
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");

            manager.start_installed_native_instances();

            let status = crate::db::repository::list_addon_config_prefixed(
                &db,
                addon_id,
                native_apps::NODE_STATUS_KEY_PREFIX,
            )
            .unwrap()
            .into_iter()
            .map(|(_, value, _)| serde_json::from_str::<serde_json::Value>(&value).unwrap())
            .next()
            .expect("node status recorded");
            assert_eq!(status["status"], "ready", "{status}");
        });
    }

    #[test]
    fn test_activate_skips_gated_aliases() {
        // Two aliases owned by the addon; only one is gated. The pure
        // helper that drives `activate_aliases_owned_by_addon` must drop
        // the gated id from the activate list so restart cannot bypass
        // the policy gate by flipping every owned alias back to active.
        let owned = vec!["normal-alias".to_string(), "gated-alias".to_string()];
        let manifest_aliases = vec![
            manifest::AliasSpec {
                id: "normal-alias".to_string(),
                display_name: "Normal".to_string(),
                methods: vec![],
                suggested_default: "model-a".to_string(),
                gate: None,
                visibility: manifest::AliasVisibility::Private,
                allowed_consumers: vec![],
            },
            manifest::AliasSpec {
                id: "gated-alias".to_string(),
                display_name: "Gated".to_string(),
                methods: vec![],
                suggested_default: "model-b".to_string(),
                gate: Some("require-dpia".to_string()),
                visibility: manifest::AliasVisibility::Private,
                allowed_consumers: vec![],
            },
        ];

        let to_activate = pick_aliases_to_activate(&owned, &manifest_aliases);
        assert_eq!(to_activate, vec!["normal-alias"]);
        assert!(!to_activate.contains(&"gated-alias"));
    }

    #[test]
    fn test_activate_returns_all_when_no_gates() {
        let owned = vec!["a".to_string(), "b".to_string()];
        let manifest_aliases = vec![
            manifest::AliasSpec {
                id: "a".to_string(),
                display_name: "A".to_string(),
                methods: vec![],
                suggested_default: String::new(),
                gate: None,
                visibility: manifest::AliasVisibility::Private,
                allowed_consumers: vec![],
            },
            manifest::AliasSpec {
                id: "b".to_string(),
                display_name: "B".to_string(),
                methods: vec![],
                suggested_default: String::new(),
                gate: None,
                visibility: manifest::AliasVisibility::Private,
                allowed_consumers: vec![],
            },
        ];
        let to_activate = pick_aliases_to_activate(&owned, &manifest_aliases);
        assert_eq!(to_activate.len(), 2);
    }

    #[test]
    fn resource_requirements_full_toml() {
        // Pelna sekcja [resources] z wszystkimi polami
        let toml_str = r#"
            [resources]
            storage_total_mb = 1024
            storage_value_mb = 50
            llm_tokens_per_minute = 10000
            http_requests_per_minute = 300
            memory_mb = 512
            fuel_limit = 20000000
        "#;

        #[derive(serde::Deserialize)]
        struct Wrapper {
            resources: ResourceRequirements,
        }

        let w: Wrapper = toml::from_str(toml_str).unwrap();
        assert_eq!(w.resources.storage_total_mb, Some(1024));
        assert_eq!(w.resources.storage_value_mb, Some(50));
        assert_eq!(w.resources.llm_tokens_per_minute, Some(10000));
        assert_eq!(w.resources.http_requests_per_minute, Some(300));
        assert_eq!(w.resources.memory_mb, Some(512));
        assert_eq!(w.resources.fuel_limit, Some(20_000_000));
    }

    #[test]
    fn process_tool_request_carries_the_key_only_when_given_and_process_provenance() {
        let params = tool_params_from_json(&serde_json::json!({"query": "cats"})).unwrap();
        let decode = |bytes: Vec<u8>| -> tentaflow_sdk_spec::ToolRequest {
            minicbor::decode(&bytes).unwrap()
        };
        let plain = decode(tool_request_bytes("search", params.clone(), "u1", None).unwrap());
        assert_eq!(plain.idempotency_key, None);
        assert_eq!(
            (plain.tool.as_str(), plain.user_id.as_str()),
            ("search", "u1")
        );
        assert_eq!(plain.params, params);
        let keyed = decode(tool_request_bytes("search", params, "u1", Some("req-7")).unwrap());
        assert_eq!(keyed.idempotency_key.as_deref(), Some("req-7"));
        let provenance = AddonCallProvenance::process("req-7");
        assert_eq!(
            provenance.origin,
            crate::flow_engine::dispatcher::FlowOrigin::Process
        );
        assert_eq!(
            provenance.actor_for("any-addon"),
            crate::flow_engine::dispatcher::FlowActor::system_component("req-7")
        );
    }

    /// The pool is keyed by organization (round 5): a call of an org is served
    /// by a worker of that org, built for it beside another org's running
    /// one, never by the other's; an org with no start in the generation is
    /// served too, in its own org (no default-org assumption).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn each_org_is_served_by_workers_of_its_own() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            let started = manager
                .start_addon("slow", None, Some("org-b".into()))
                .expect("worker of org-b");
            let (worker, ephemeral) = manager
                .acquire_instance(
                    "slow",
                    "org-a",
                    Some("user-1".into()),
                    false,
                    AddonCallProvenance::addon(),
                    POOL_WAIT,
                )
                .expect("a worker of org-a");
            assert_eq!(worker.store.data().org_id.as_deref(), Some("org-a"));
            assert_ne!(worker.instance_id, started);
            manager.release_instance("slow", worker, ephemeral);
            let mut orgs: Vec<String> = deadline_fixture::pooled_orgs(&manager, "slow")
                .into_iter()
                .map(|(_, org)| org)
                .collect();
            orgs.sort();
            assert_eq!(orgs, ["org-a", "org-b"]);

            // A flow of org-c on a generation nobody started for it.
            let (_db, fresh) = deadline_manager("flowed");
            fresh
                .call_tool_in_run(
                    "flowed",
                    "ui.main.quick",
                    serde_json::json!({}),
                    "user-1",
                    false,
                    crate::flow_engine::dispatchers::ParentRun::unrecorded(
                        crate::flow_engine::dispatcher::FlowOrigin::Chat,
                    ),
                    "org-c",
                )
                .expect("a flow of org-c runs");
            let orgs: Vec<String> = deadline_fixture::pooled_orgs(&fresh, "flowed")
                .into_iter()
                .map(|(_, org)| org)
                .collect();
            assert_eq!(orgs, ["org-c"]);
        });
    }

    /// Regression (round 5): `take_idle_instance` read the generation before
    /// it took the pool lock. A stop in between renumbered the kept service
    /// instance and started a new generation, whose workers the filter then
    /// dropped as stale (the service instance with them), their slots still
    /// counted. Read under the lock, and a service instance is never the
    /// filter's to drop.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_stop_between_the_generation_read_and_the_pool_lock_keeps_the_service() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_manager("slow");
            let manager = Arc::new(manager);
            let service = manager.start_addon("slow", None, None).expect("service");
            let worker = manager.start_addon("slow", None, None).expect("worker");
            manager.service_instance_ids.lock().insert(service.clone());
            let org = crate::services::org::DEFAULT_ORG_ID;
            let stopping = Arc::clone(&manager);
            let (built_tx, built_rx) = std::sync::mpsc::channel();
            test_hooks::set_before_idle_lock(move || {
                stopping.stop_addon(&worker).expect("stop");
                // A worker of the generation the stop started, back in the pool.
                let lent = deadline_fixture::lend(&stopping, "slow", org);
                built_tx.send(lent.0.instance_id.clone()).unwrap();
                deadline_fixture::give_back(&stopping, "slow", lent);
            });
            let taken = manager
                .take_idle_instance("slow", org, &None, true, &AddonCallProvenance::addon())
                .expect("the new generation's worker is handed out");
            assert_eq!(taken.instance_id, built_rx.recv().unwrap());
            assert_eq!(deadline_fixture::pooled(&manager, "slow"), vec![service]);
            assert_eq!(manager.counted_workers("slow"), 2);
        });
    }

    /// Regression (round 5): a swap while the service instance was out of the
    /// map in `on_tick` left its loop running: nothing cancelled its token,
    /// and every interval published `addon.tick_error`. The swap cancels
    /// every service loop of the addon, wherever its instance is.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_swap_during_a_tick_ends_the_service_loop() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let module = deadline_fixture::slow_addon_wat()
                .trim_end()
                .strip_suffix(')')
                .expect("module text ends the module")
                .to_owned()
                + "\n  (func (export \"on_tick\") (param i64) (result i32) \
                   (call $sleep (i64.const 300000000)) (i32.const 0)))\n";
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            deadline_fixture::install_module(&db, "ticker", &module);
            enable_ticks(&db, "ticker");
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let service = manager.start_addon("ticker", None, None).expect("service");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while deadline_fixture::pooled(&manager, "ticker").contains(&service) {
                assert!(std::time::Instant::now() < deadline, "no tick began");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            deadline_fixture::swap_code(&manager, "ticker");
            assert!(!manager.service_running("ticker"));
            std::thread::sleep(std::time::Duration::from_millis(600));
            let errors = manager
                .event_bus
                .recent_events(1000)
                .into_iter()
                .filter(|e| {
                    e.event_type == "addon.tick_error"
                        && e.source_addon.as_deref() == Some("ticker")
                })
                .count();
            assert_eq!(errors, 0, "the orphaned loop kept ticking");
            assert!(deadline_fixture::pooled(&manager, "ticker").is_empty());
        });
    }

    /// Regression (round 8): a stop that gave up waiting for a long tick
    /// (5 s) took the service out of the registries, but the tick's return
    /// checked only the generation and pooled the instance: a worker that
    /// never ran `on_stop`, still subscribed and counted. The stop retires
    /// it, and the return refuses it with `on_stop` due.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_stop_that_gave_up_on_a_tick_keeps_the_instance_out_of_the_pool() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let addon = "retired-service";
            let (_db, manager) = deadline_manager(addon);
            let service = manager.start_addon(addon, None, None).expect("service");
            let org = crate::services::org::DEFAULT_ORG_ID;
            manager.service_instance_ids.lock().insert(service.clone());
            manager.service_tasks.lock().insert(
                (addon.to_owned(), org.to_owned()),
                ServiceTask {
                    instance_id: service.clone(),
                    started_at: std::time::Instant::now(),
                    token: tokio_util::sync::CancellationToken::new(),
                    generation: manager.pool_generation(addon),
                },
            );
            // The tick holds the instance through the whole stop.
            let ticking = {
                let mut map = manager.instances.lock();
                let list = map.get_mut(addon).expect("pool");
                let pos = list.iter().position(|i| i.instance_id == service).expect("service");
                list.remove(pos)
            };
            assert!(manager.stop_addon(&service).is_err());
            assert!(!manager.service_running(addon));
            assert_eq!(manager.counted_workers(addon), 0);
            let returned =
                AddonManager::pool_return(&manager.instances, &manager.pool_generations, addon, ticking);
            assert!(matches!(returned, Some((_, true))), "the retired instance came back");
            assert!(deadline_fixture::pooled(&manager, addon).is_empty());
        });
    }

    /// Regression (round 8): a migration whose core-database read timed out
    /// came back as a plain operation error, so a swap ending on it blamed
    /// a healthy package with `runtime_failed`.
    #[test]
    fn a_migration_that_cannot_read_the_core_database_blames_no_package() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::with_unavailable_reads(conn));
            let dir = bundled::package_dir("outage-migration", "1.0.0");
            std::fs::create_dir_all(dir.join("migrations")).unwrap();
            std::fs::write(
                dir.join("migrations/001_init.sql"),
                "CREATE TABLE t (id INTEGER PRIMARY KEY);",
            )
            .unwrap();
            let manifest = lifecycle::parse_manifest_toml(
                "[addon]\nid = \"outage-migration\"\nname = \"Outage\"\nversion = \"1.0.0\"\n\
                 wasm_file = \"addon.wasm\"\n[storage]\nsql = true\nsql_backends = [\"sqlite\"]\n",
            )
            .unwrap();
            let err = lifecycle::prepare_org_sql_storage(
                &manifest,
                &dir,
                &db,
                crate::services::org::DEFAULT_ORG_ID,
            )
            .expect_err("the migration cannot read its record");
            assert!(is_store_outage(&err), "blamed the package: {err:#}");
        });
    }

    /// Regression (round 9): a connection the addon's own pool did not hand
    /// out became a plain operation error, in the store declarations and in
    /// a migration, which also recorded the migration failed: an overloaded
    /// node blamed a healthy package.
    #[test]
    fn an_addon_store_that_hands_out_no_connection_blames_no_package() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "busy-store";
            let org = crate::services::org::DEFAULT_ORG_ID;
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            let dir = bundled::package_dir(addon, "1.0.0");
            std::fs::create_dir_all(dir.join("migrations")).unwrap();
            std::fs::write(
                dir.join("migrations/001_init.sql"),
                "CREATE TABLE t (id INTEGER PRIMARY KEY);",
            )
            .unwrap();
            let manifest = lifecycle::parse_manifest_toml(&format!(
                "[addon]\nid = \"{addon}\"\nname = \"Busy\"\nversion = \"1.0.0\"\n\
                 wasm_file = \"addon.wasm\"\n[storage]\nsql = true\nsql_backends = [\"sqlite\"]\n"
            ))
            .unwrap();
            let pool = storage_sql::open_addon_db(org, addon).unwrap();
            let _held: Vec<_> = (0..storage_sql::POOL_MAX_SIZE)
                .map(|_| pool.get().expect("a free connection"))
                .collect();
            assert!(matches!(
                crate::addon::migrations::apply_migrations(
                    addon,
                    "1.0.0",
                    "migrations",
                    &dir,
                    &db,
                    org
                ),
                Err(crate::addon::errors::AbiError::Timeout)
            ));
            let recorded: i64 = db
                .write()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM addon_migrations_applied WHERE addon_id = ?1",
                    [addon],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(recorded, 0, "a migration that never ran was recorded");
            let err = lifecycle::prepare_org_sql_storage(&manifest, &dir, &db, org)
                .expect_err("the store hands out no connection");
            assert!(is_store_outage(&err), "blamed the package: {err:#}");
        });
    }

    /// Regression (round 10): a new addon database whose pool opened no
    /// connection in time failed as a plain operation error, so preparing
    /// an organization's store blamed the package for the node's outage.
    #[test]
    fn an_addon_store_whose_pool_cannot_start_blames_no_package() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "unopenable-store";
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            let manifest = lifecycle::parse_manifest_toml(&format!(
                "[addon]\nid = \"{addon}\"\nname = \"Unopenable\"\nversion = \"1.0.0\"\n\
                 wasm_file = \"addon.wasm\"\n[storage]\nsql = true\nsql_backends = [\"sqlite\"]\n"
            ))
            .unwrap();
            // After the file-level setup, the database path becomes a
            // directory: every connection the pool opens fails.
            storage_sql::open_hooks::set_before_pool_build(|path| {
                for suffix in ["", "-wal", "-shm"] {
                    let file = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
                    if file.exists() {
                        std::fs::remove_file(&file).unwrap();
                    }
                }
                std::fs::create_dir(path).unwrap();
            });
            let err = lifecycle::prepare_org_sql_storage(
                &manifest,
                &bundled::package_dir(addon, "1.0.0"),
                &db,
                crate::services::org::DEFAULT_ORG_ID,
            )
            .expect_err("the pool opens no connection");
            assert!(is_store_outage(&err), "blamed the package: {err:#}");
        });
    }

    /// Regression (round 8): a disable that found no instance in the map
    /// (the only worker lent out) stopped nothing, so the generation stayed
    /// and the worker went back to the pool of a disabled addon.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_disable_with_the_only_worker_lent_out_ends_the_generation() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let addon = "lent-disable";
            let (_db, manager) = deadline_manager(addon);
            let lent = deadline_fixture::lend(&manager, addon, crate::services::org::DEFAULT_ORG_ID);
            assert!(deadline_fixture::pooled(&manager, addon).is_empty());
            assert!(manager.write_enabled(addon, false).unwrap());
            manager.apply_enabled(addon, false).unwrap();
            deadline_fixture::give_back(&manager, addon, lent);
            assert!(
                deadline_fixture::pooled(&manager, addon).is_empty(),
                "a worker of the disabled addon was pooled"
            );
        });
    }

    /// Regression (round 10): an organization's service loop registered
    /// while a disable ran was not seen by its stop, and the generation end
    /// left it registered on the old generation; a later enable took the dead
    /// loop for a running service and started none.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_disable_ends_a_service_loop_its_stop_did_not_see() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let addon = "unseen-loop";
            let (db, manager) = deadline_manager(addon);
            enable_ticks(&db, addon);
            manager.start_addon(addon, None, Some("org-b".to_owned())).unwrap();
            assert!(manager.service_running(addon));
            let disabled = manager.pool_generation(addon);
            assert!(manager.write_enabled(addon, false).unwrap());
            manager.end_disabled_generation(addon, disabled);
            assert!(!manager.service_running(addon), "a loop of the ended generation stayed");
        });
    }

    /// Regression (round 11): a local disable waited for a tick while a sync
    /// turned the addon back on, swapped its runtime and a panel open
    /// started the new generation's service; the disable's end then cancelled
    /// every loop, the new one too, and the addon stayed on without ticks.
    /// The sync reconcile waits for a toggle in flight, and a disable ends
    /// only the generation it found.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_late_disable_leaves_the_service_a_sync_started() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let addon = "sync-reenabled";
            let (db, manager) = deadline_manager(addon);
            enable_ticks(&db, addon);
            manager.start_addon(addon, None, None).unwrap();
            let disabled = manager.pool_generation(addon);
            assert!(manager.write_enabled(addon, false).unwrap());
            // The sync's write and swap, then the panel open's start.
            assert!(manager.write_enabled(addon, true).unwrap());
            deadline_fixture::swap_code(&manager, addon);
            manager.start_addon(addon, None, None).unwrap();
            let serving = manager.pool_generation(addon);
            manager.end_disabled_generation(addon, disabled);
            assert!(manager.service_running(addon), "the late disable cancelled the new service");
            assert_eq!(manager.pool_generation(addon), serving);
            // And the reconcile holds the toggle gate, so it never runs
            // inside a toggle.
            let probe = manager.toggle_gate(addon);
            test_hooks::set_in_reconcile(move || {
                assert!(probe.try_lock().is_none(), "the sync reconcile ran beside a toggle");
            });
            manager.reconcile_synced_addon(addon);
        });
    }

    /// Regression (round 8): a disable and an enable racing left the addon
    /// enabled without its service: the enable kept the old service as
    /// started, then the disable's late apply stopped it. An apply acts only
    /// while the stored flag still says what it wrote.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_disable_that_lost_to_a_later_enable_keeps_the_service() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let addon = "toggle-race";
            let (db, manager) = deadline_manager(addon);
            enable_ticks(&db, addon);
            assert!(manager.write_enabled(addon, false).unwrap());
            assert!(manager.write_enabled(addon, true).unwrap());
            manager.apply_enabled(addon, true).unwrap();
            assert!(manager.service_running(addon));
            manager.apply_enabled(addon, false).unwrap();
            assert!(manager.service_running(addon), "the late disable stopped the service");
            assert_eq!(crate::db::repository::get_addon_enabled(&db, addon).unwrap(), Some(true));
        });
    }

    /// Regression (round 9): a stop that gave up on a long tick left it
    /// running, and the next service of the same organization ticked beside
    /// it, both taking the same queued work. An event worker that was the
    /// retired instance went back into the pool. A tick waits until the
    /// retired instance is back, and that instance is never pooled again.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn no_tick_of_an_organization_runs_beside_its_retired_service() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            let addon = "retired-beside";
            // `on_tick` fails, so a tick that ran says so.
            let module = deadline_fixture::slow_addon_wat()
                .trim_end()
                .strip_suffix(')')
                .expect("module text ends the module")
                .to_owned()
                + "\n  (func (export \"on_tick\") (param i64) (result i32) (i32.const 1)))\n";
            deadline_fixture::install_module(&db, addon, &module);
            deadline_fixture::set_cap(&db, addon, 4);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).unwrap();
            let ticking = deadline_fixture::lend(&manager, addon, "org-a");
            let retired = deadline_fixture::lend(&manager, addon, "org-a");
            assert!(!ticking.1 && !retired.1, "both workers are counted");
            let (ticking_id, retired_id) =
                (ticking.0.instance_id.clone(), retired.0.instance_id.clone());
            deadline_fixture::give_back(&manager, addon, ticking);
            manager.pool_generations.lock().entry(addon.to_owned()).or_default().retired.insert(
                retired_id.clone(),
                RetiredService {
                    org: "org-a".to_owned(),
                    since: std::time::Instant::now(),
                    reported: false,
                },
            );
            let tick = || {
                AddonManager::call_tick_static(
                    &manager.instances,
                    &manager.pool_generations,
                    &manager.event_bus,
                    addon,
                    &ticking_id,
                    DEFAULT_FUEL_LIMIT,
                    None,
                )
            };
            assert!(tick().is_ok(), "a tick ran beside the retired instance");
            assert!(deadline_fixture::pooled(&manager, addon).contains(&ticking_id));
            deadline_fixture::give_back(&manager, addon, retired);
            assert!(
                !deadline_fixture::pooled(&manager, addon).contains(&retired_id),
                "the retired instance was pooled again"
            );
            assert!(tick().is_err(), "the tick did not run once the instance was back");
        });
    }

    /// Regression (round 9): an activation that got the activation gate
    /// after an uninstall's teardown reopened the state store the teardown
    /// had closed, so writes of the removed addon landed again.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_activation_after_an_uninstall_keeps_its_state_closed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let addon = "activate-removed";
            let (_db, manager) = deadline_manager(addon);
            let store = state_store::AddonStateStore::global();
            manager.set_runtime_state(addon, Some(RuntimeState::Removed));
            store.drop_addon(addon);
            let manifest = manager.load_addon_manifest(addon).unwrap();
            let generation = manager.pool_generation(addon);
            assert!(manager.activate_for_org(addon, "org-a", generation, &manifest).is_err());
            assert_eq!(
                store.set(
                    &state_store::StateScope::new(addon, "org-a"),
                    "k",
                    b"v".to_vec(),
                    state_store::Tier::Durable,
                ),
                Err(state_store::StateStoreError::AddonRemoved)
            );
        });
    }

    /// Regression (round 5): a restart with the row and manifest in place but
    /// the module file gone took the boot error as no refusal, registered the
    /// runtime and cleared `Failed`; a PanelOpen then hit a dead runtime with
    /// a start error. A package that cannot run is refused and stays Failed.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_restart_without_the_module_stays_failed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "module-gone";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            deadline_fixture::install(&db, addon);
            native_apps::record_node_status(&db, addon, RUNTIME_FAILED_STATUS, "");
            std::fs::remove_file(bundled::package_dir(addon, "1.0.0").join("addon.wasm")).unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            manager.register_installed_runtimes();
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert_eq!(
                native_apps::node_status(&db, addon).as_deref(),
                Some(RUNTIME_FAILED_STATUS)
            );
        });
    }

    /// Regression (round 6): an organization's activation did not prepare
    /// its SQL store, and the applied-migrations registry was one per addon,
    /// so a worker of a second organization found no table. Every
    /// organization gets its schema before guest code runs, a flow block's
    /// included.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn each_org_gets_its_sql_schema_before_guest_code_runs() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "sql-per-org";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            deadline_fixture::install_sql(&state.db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(state.db.clone(), cipher).expect("addon manager");
            for org in ["org-a", "org-b"] {
                manager
                    .call_tool_system(addon, "write", serde_json::json!({}), org)
                    .unwrap_or_else(|e| panic!("{org} writes and reads: {e:#}"));
            }
            manager
                .invoke_block(
                    addon,
                    "write",
                    &serde_json::json!({}),
                    None,
                    Some("org-c".into()),
                    DEFAULT_FUEL_LIMIT,
                    None,
                    None,
                    None,
                )
                .expect("a block of a fresh org writes and reads");
            for org in ["org-a", "org-b", "org-c"] {
                assert_eq!(deadline_fixture::sql_rows(addon, org), 1, "{org}");
            }
        });
    }

    /// Regression (independent review, 2): a sync reconcile ran the
    /// instance's migrations without the activation gate, so an activation
    /// of the same organization (a panel closed during the swap saves its
    /// collab rooms) ran them beside it, and the second ALTER recorded the
    /// migration failed. Enabled and disabled rows alike.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_reconcile_runs_its_migrations_under_the_activation_gate() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "reconcile-gated";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install_sql(&db, addon);
            let manifest: String = db
                .read()
                .unwrap()
                .query_row("SELECT manifest_json FROM addons WHERE addon_id = ?1", [addon], |r| {
                    r.get(0)
                })
                .unwrap();
            std::fs::write(bundled::package_dir(addon, "1.0.0").join("manifest.toml"), manifest)
                .unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            for enabled in [true, false] {
                crate::db::repository::set_addon_enabled(&db, addon, enabled).unwrap();
                let gate = manager.activation_gate(addon);
                let ran = std::rc::Rc::new(std::cell::Cell::new(false));
                let seen = ran.clone();
                crate::addon::migrations::hooks::set_after_prior_read(move || {
                    assert!(gate.try_lock().is_none(), "a migration ran outside the activation gate");
                    seen.set(true);
                });
                manager.reconcile_synced_addon(addon);
                assert!(ran.get(), "the reconcile (enabled = {enabled}) ran no migration");
            }
        });
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn install_ticker(db: &DbPool, addon: &str) {
        let module = deadline_fixture::slow_addon_wat()
            .trim_end()
            .strip_suffix(')')
            .expect("module text ends the module")
            .to_owned()
            + "\n  (func (export \"on_tick\") (param i64) (result i32) \
               (i32.store8 (i32.const 16) (i32.const 1)) (i32.const 1)))\n";
        deadline_fixture::install_module(db, addon, &module);
        deadline_fixture::set_cap(db, addon, 1);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn enable_ticks(db: &DbPool, addon: &str) {
        db.write()
            .unwrap()
            .execute(
                "UPDATE addons SET manifest_json = manifest_json || \
                 '\n[service]\nenabled = true\ntick_interval_ms = 20\n' WHERE addon_id = ?1",
                [addon],
            )
            .unwrap();
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn service_ticks_in_each_organization_after_restart() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db = Arc::new(crate::db::Db::from_connection(conn));
            let addon = "org-ticker";
            let default = crate::services::org::DEFAULT_ORG_ID;
            install_ticker(&db, addon);
            enable_ticks(&db, addon);
            for boot in 0..2 {
                let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
                let manager = AddonManager::new(db.clone(), cipher).unwrap();
                manager.auto_start_services();
                if boot == 0 {
                    let worker = deadline_fixture::lend(&manager, addon, "org-b");
                    deadline_fixture::give_back(&manager, addon, worker);
                }
                let wait_tick = |org: &str| {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    loop {
                        if let Some(worker) =
                            manager.instances.lock().get_mut(addon).and_then(|list| {
                                list.iter_mut()
                                    .find(|i| worker_org(i.store.data().org_id.as_deref()) == org)
                            })
                        {
                            let memory = worker
                                .instance
                                .get_memory(&mut worker.store, "memory")
                                .unwrap();
                            if memory.data(&worker.store)[16] == 1 {
                                return worker.instance_id.clone();
                            }
                        }
                        assert!(
                            std::time::Instant::now() < deadline,
                            "boot {boot}: no tick in {org}"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                };
                let a = wait_tick(default);
                let b = wait_tick("org-b");
                assert_ne!(a, b);
                assert_eq!(
                    manager
                        .start_addon(addon, None, Some("org-b".into()))
                        .unwrap(),
                    b
                );
                assert_eq!(manager.counted_workers(addon), 2);
                manager.stop_addon(&a).unwrap();
                assert_eq!(manager.service_instance_ids_of(addon), [b]);
                manager.stop_addon_instances(addon).unwrap();
                assert!(!manager.service_running(addon));
            }
        });
    }

    /// Regression (round 7): a worker built on demand, with no start of its
    /// organization behind it, had a background identity of nobody. It
    /// subscribed in `on_start`, but its `on_event` was then refused every
    /// SQL write. It runs as the addon's system identity in its own
    /// organization.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_event_of_a_worker_built_on_demand_writes_its_sql_store() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "sql-on-event";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            deadline_fixture::install_sql(&state.db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(state.db.clone(), cipher).expect("addon manager");
            manager
                .call_tool_system(addon, "write", serde_json::json!({}), "org-a")
                .expect("a call builds the worker");
            manager
                .handle_event(Event {
                    org_id: "org-a".into(),
                    event_type: "probe.ping".into(),
                    source_addon: None,
                    source_user: None,
                    payload: serde_json::json!({}),
                    timestamp: chrono::Utc::now(),
                })
                .expect("event delivered");
            assert_eq!(deadline_fixture::sql_rows(addon, "org-a"), 2);

            // Round 7: a service loop took a place over the cap of 1 while
            // the worker was idle. The event's return drops it like any
            // other return, so the count comes back to the cap.
            let generation = manager.pool_generation(addon);
            assert!(manager.count_worker(addon, generation, 1, true));
            manager
                .handle_event(Event {
                    org_id: "org-a".into(),
                    event_type: "probe.ping".into(),
                    source_addon: None,
                    source_user: None,
                    payload: serde_json::json!({}),
                    timestamp: chrono::Utc::now(),
                })
                .expect("event delivered");
            assert_eq!(deadline_fixture::sql_rows(addon, "org-a"), 3);
            assert!(deadline_fixture::pooled(&manager, addon).is_empty());
            assert_eq!(manager.counted_workers(addon), 1);
        });
    }

    /// Regression (round 6): with `max_concurrency = 1` a worker an
    /// on-demand call built held the only place, and the service start
    /// failed "already runs its limit". The service takes the place of an
    /// idle worker, or one over the cap while the worker is lent out; that
    /// worker is dropped when it comes back. Each tick fails on purpose, so
    /// `addon.tick_error` proves the loop runs.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_service_starts_at_the_cap_after_an_on_demand_call() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            for addon in ["lent-out", "idle"] {
                install_ticker(&db, addon);
            }
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let org = crate::services::org::DEFAULT_ORG_ID;

            // The service instance may be in a tick, out of the map: only the
            // worker's absence is asserted.
            let lent = deadline_fixture::lend(&manager, "lent-out", org);
            enable_ticks(&db, "lent-out");
            let worker = lent.0.instance_id.clone();
            manager.start_addon("lent-out", None, None).expect("service at the cap");
            assert!(manager.service_running("lent-out"));
            deadline_fixture::give_back(&manager, "lent-out", lent);
            assert!(!deadline_fixture::pooled(&manager, "lent-out").contains(&worker));
            assert_eq!(manager.counted_workers("lent-out"), 1);

            let idle = deadline_fixture::lend(&manager, "idle", org);
            let worker = idle.0.instance_id.clone();
            deadline_fixture::give_back(&manager, "idle", idle);
            enable_ticks(&db, "idle");
            manager.start_addon("idle", None, None).expect("service at the cap");
            assert!(!deadline_fixture::pooled(&manager, "idle").contains(&worker));
            assert_eq!(manager.counted_workers("idle"), 1);

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            for addon in ["lent-out", "idle"] {
                while !manager.event_bus.recent_events(1000).iter().any(|e| {
                    e.event_type == "addon.tick_error" && e.source_addon.as_deref() == Some(addon)
                }) {
                    assert!(std::time::Instant::now() < deadline, "{addon}: no tick ran");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        });
    }

    /// Regression (round 6): an update that failed before its COMMIT
    /// registered the old runtime again without checking it could run, and
    /// cleared `Failed` of an addon whose module was missing. The rollback
    /// passes the check a restart makes, and the addon stays Failed.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_failed_update_of_an_addon_without_its_module_stays_failed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "update-module-gone";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            std::fs::remove_file(bundled::package_dir(addon, "1.0.0").join("addon.wasm")).unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            manager.register_installed_runtimes();
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            deadline_fixture::catalog_version(&db, addon, "2.0.0", "", false);
            assert!(manager.update_instance(addon, "2.0.0").is_err());
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert_eq!(
                native_apps::node_status(&db, addon).as_deref(),
                Some(RUNTIME_FAILED_STATUS)
            );
        });
    }

    /// Regression (round 7): a rebind after a connection-param change
    /// registered the runtime without the admission check, so an addon
    /// whose module is gone was ready again.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_rebind_of_an_addon_without_its_module_stays_failed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "rebind-module-gone";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            // The rebind rebuilds the instance manifest from its catalog row.
            deadline_fixture::catalog_version(&db, addon, "1.0.0", "", false);
            std::fs::remove_file(bundled::package_dir(addon, "1.0.0").join("addon.wasm")).unwrap();
            // A rule row the manifest no longer declares: the rebind sees a
            // moved connection and swaps the runtime.
            db.write()
                .unwrap()
                .execute(
                    "INSERT INTO addon_network_rules \
                     (addon_id, rule_id, protocol, host, port, description, required, approved) \
                     VALUES (?1, 'robot', 'tcp', '10.0.0.9', 9000, '', 0, 0)",
                    rusqlite::params![addon],
                )
                .unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            manager.register_installed_runtimes();
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert!(manager.rebind_instance_connection(addon, None).is_err());
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
        });
    }

    /// Regression (round 5): `write_enabled` kept only `Failed`, so an
    /// enable after an uninstall that took the runtime down and then failed
    /// (the row stays) cleared `Removed`, and calls reached a runtime whose
    /// registries were gone. Only a registration brings it back.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_enable_keeps_a_removed_runtime_removed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (_db, manager) = deadline_fixture::manager("removed");
            manager.set_runtime_state("removed", Some(RuntimeState::Removed));
            assert!(manager.write_enabled("removed", true).unwrap());
            assert_eq!(manager.runtime_state("removed"), Some(RuntimeState::Removed));
        });
    }

    /// Regression (round 4): a burst worker was never counted but left the
    /// count when it was dropped, so with a cap of 1 the pool grew a second
    /// counted worker; and the rollback of a reservation of an older
    /// generation took a worker out of the newer one's count.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn the_pool_cap_counts_only_counted_workers_of_their_generation() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (db, manager) = deadline_manager("slow");
            db.write()
                .unwrap()
                .execute(
                    "UPDATE addons SET manifest_json = manifest_json || '\n[runtime]\nmax_concurrency = 1\n' \
                     WHERE addon_id = 'slow'",
                    [],
                )
                .unwrap();
            let acquire = || {
                manager
                    .acquire_instance(
                        "slow",
                        "org-default",
                        None,
                        true,
                        AddonCallProvenance::addon(),
                        POOL_WAIT,
                    )
                    .expect("worker")
            };
            let (first, first_burst) = acquire();
            assert!(!first_burst);
            let (burst, is_burst) = acquire();
            assert!(is_burst, "past the cap of 1 the worker is a burst one");
            manager.release_instance("slow", burst, is_burst);
            manager.release_instance("slow", first, first_burst);
            assert_eq!(manager.counted_workers("slow"), 1);

            let (again, _) = acquire();
            let (second, second_burst) = acquire();
            assert!(second_burst, "the burst worker's return freed no place");
            manager.release_instance("slow", second, second_burst);
            manager.release_instance("slow", again, false);
            assert_eq!(deadline_fixture::pooled(&manager, "slow").len(), 1);
            assert_eq!(manager.counted_workers("slow"), 1);

            let old = manager.pool_generation("slow");
            deadline_fixture::swap_code(&manager, "slow");
            let (fresh, fresh_burst) = acquire();
            assert!(!fresh_burst);
            assert_eq!(manager.unreserve_worker("slow", old), None);
            assert_eq!(manager.counted_workers("slow"), 1);
            manager.release_instance("slow", fresh, fresh_burst);
        });
    }

    /// Regression (round 4): a registration refused for the wire revision
    /// left the runtime state empty, and a restart restored only
    /// `runtime_failed`, so a PanelOpen reached a runtime that was not there.
    /// Both persisted refusals come back `Failed`, across two restarts, the
    /// second with the instance disabled (skipped by the registration).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_wire_rev_refusal_stays_failed_across_restarts() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "wire-rev-restart";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
            let current = deadline_fixture::revision_section(tentaflow_addon_wasm_check::WIRE_REV);
            let wat = deadline_fixture::slow_addon_wat();
            assert!(wat.contains(&current));
            deadline_fixture::install_module(
                &db,
                addon,
                &wat.replace(&current, &deadline_fixture::revision_section(9999)),
            );
            let boot = || {
                let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
                let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
                manager.register_installed_runtimes();
                manager
            };
            let first = boot();
            assert_eq!(
                native_apps::node_status(&db, addon).as_deref(),
                Some(WIRE_REV_REFUSED_STATUS)
            );
            assert_eq!(first.runtime_state(addon), Some(RuntimeState::Failed));
            drop(first);
            assert_eq!(boot().runtime_state(addon), Some(RuntimeState::Failed));
            crate::db::repository::set_addon_enabled(&db, addon, false).unwrap();
            assert_eq!(boot().runtime_state(addon), Some(RuntimeState::Failed));
        });
    }

    #[test]
    fn resource_requirements_partial_toml() {
        // Czesciowa sekcja - tylko niektore pola
        let toml_str = r#"
            [resources]
            memory_mb = 256
            fuel_limit = 5000000
        "#;

        #[derive(serde::Deserialize)]
        struct Wrapper {
            resources: ResourceRequirements,
        }

        let w: Wrapper = toml::from_str(toml_str).unwrap();
        assert_eq!(w.resources.memory_mb, Some(256));
        assert_eq!(w.resources.fuel_limit, Some(5_000_000));
        assert!(w.resources.storage_total_mb.is_none());
        assert!(w.resources.storage_value_mb.is_none());
        assert!(w.resources.llm_tokens_per_minute.is_none());
        assert!(w.resources.http_requests_per_minute.is_none());
    }

    #[test]
    fn resource_requirements_empty_section() {
        // Pusta sekcja [resources] - wszystkie pola None
        let toml_str = r#"
            [resources]
        "#;

        #[derive(serde::Deserialize)]
        struct Wrapper {
            resources: ResourceRequirements,
        }

        let w: Wrapper = toml::from_str(toml_str).unwrap();
        assert!(w.resources.storage_total_mb.is_none());
        assert!(w.resources.memory_mb.is_none());
        assert!(w.resources.fuel_limit.is_none());
    }

    #[test]
    fn resource_requirements_missing_section() {
        // Brak sekcji [resources] - Option<ResourceRequirements> = None
        let toml_str = r#"
            addon_id = "sdk-showcase"
            version = "1.0.0"
            display_name = "Test"
            permissions = []
            platforms = []
            wasm_file = "test.wasm"
            tools = []
        "#;

        #[derive(serde::Deserialize)]
        struct MinManifest {
            resources: Option<ResourceRequirements>,
        }

        let m: MinManifest = toml::from_str(toml_str).unwrap();
        assert!(m.resources.is_none());
    }

    #[test]
    fn resource_requirements_default() {
        // Default trait - wszystkie pola None
        let req = ResourceRequirements::default();
        assert!(req.storage_total_mb.is_none());
        assert!(req.storage_value_mb.is_none());
        assert!(req.llm_tokens_per_minute.is_none());
        assert!(req.http_requests_per_minute.is_none());
        assert!(req.memory_mb.is_none());
        assert!(req.fuel_limit.is_none());
    }

    /// Task C - a scheduled tool call must NOT report as an addon acting on its
    /// own. `AddonCallProvenance` is what the llm / stt / ingest / doc-parse
    /// host functions stamp with, so this is the switch that decides whether a
    /// scheduled LLM call shows up under `scheduler` or under `addon`.
    ///
    /// `actor_for` is the interesting part: the scheduler names the JOB, and the
    /// addon variant falls back to the addon instance. Getting this backwards
    /// would attribute every scheduled run to whichever addon the job happens to
    /// call.
    #[test]
    fn scheduled_calls_report_the_job_not_the_addon() {
        use crate::auth::actor::ActorKind;
        use crate::flow_engine::dispatcher::FlowOrigin;

        let scheduled = AddonCallProvenance::scheduler("job-42");
        assert_eq!(scheduled.origin, FlowOrigin::Scheduler);
        let actor = scheduled.actor_for("notes-inst-1");
        // No user behind a schedule, and the JOB is what an operator looks up.
        assert_eq!(actor.kind(), ActorKind::System);
        assert_eq!(actor.id(), Some("job-42"));
        assert_eq!(actor.user_id(), None);

        let ordinary = AddonCallProvenance::addon();
        assert_eq!(ordinary.origin, FlowOrigin::Addon);
        let actor = ordinary.actor_for("notes-inst-1");
        assert_eq!(actor.kind(), ActorKind::Addon);
        assert_eq!(actor.id(), Some("notes-inst-1"));
        assert_eq!(actor.user_id(), None);
    }

    fn worker_state(user_id: Option<String>, system: bool) -> AddonState {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        AddonState {
            addon_id: "background-test".to_string(),
            instance_id: "w".to_string(),
            user_id,
            org_id: None,
            db: db.clone(),
            permissions: vec!["ui".to_string()],
            event_bus: Arc::new(EventBus::new()),
            permission_checker: Arc::new(PermissionChecker::new(db)),
            fuel_consumed: 0,
            is_system_call: system,
            call_provenance: AddonCallProvenance::addon(),
            rate_limiter: None,
            net_manager: Arc::new(Mutex::new(
                host_functions::network::NetworkConnectionManager::new(),
            )),
            settings_cipher: Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32])),
            manifest: Arc::new(AddonManifest::default()),
            memory_limit: DEFAULT_MEMORY_LIMIT_BYTES,
            router: None,
            oauth_refresh_guard: Arc::new(oauth_refresh_guard::OAuthRefreshGuard::new()),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
            #[cfg(any(target_os = "ios", target_os = "android"))]
            store_limits: wasmi::StoreLimitsBuilder::new().build(),
        }
    }

    /// A pooled worker that served user B's panel action must not run the
    /// next tick or event as B: background work runs as the addon's starter,
    /// with no UI stamp, so its renders reach the starter's tabs only.
    #[test]
    fn background_work_drops_the_identity_of_the_last_caller() {
        let starter = BackgroundPrincipal::started_for(&Some("user-a".to_string()));
        let mut state = worker_state(Some("user-b".to_string()), false);
        state.call_provenance = AddonCallProvenance::ui(ui_session::UiCallStamp {
            connection_id: 9,
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            panel_id: "main".into(),
            panel_epoch: 3,
            intent: 40,
            kind: ui_session::UiCallKind::Action,
            lane: tentaflow_sdk_spec::protocol::ui::handler::ActionLane::Serial,
            supersede_key: Some(crate::addon::ui_session::SupersedeKey::Action("save".into())),
            ticket: ui_session::LaneTicket::new(),
        });

        state.enter_background(&starter);
        assert_eq!(state.user_id.as_deref(), Some("user-a"));
        assert!(!state.is_system_call);
        assert!(state.call_provenance.ui.is_none());

        // A boot-started service runs its background work as the system.
        let mut state = worker_state(Some("user-b".to_string()), false);
        state.enter_background(&BackgroundPrincipal::started_for(&None));
        assert_eq!(
            (state.user_id.as_deref(), state.is_system_call),
            (None, true)
        );
    }

    /// §2.8: how an update ends is read from the database. Refused before
    /// its COMMIT, the old runtime comes back and the panel is reset; failed
    /// after it, the old runtime is no rollback: the addon is
    /// `runtime_failed` and the panel ends with `AddonUnloaded`, until a
    /// registration succeeds and clears it.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_update_ends_by_what_the_database_holds() {
        use tentaflow_sdk_spec::{Envelope, UiPayload};
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "update-outcome";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let registry = ui_session::global_registry().expect("registry");
            let conn = uuid::Uuid::new_v4().as_u64_pair().0;
            let outbox = registry.register(conn, "u", false, ui_session::SessionRegistry::test_org());
            let last = |outbox: &ui_session::UiOutbox| {
                std::iter::from_fn(|| outbox.pop_encoded())
                    .map(|b| minicbor::decode::<Envelope<UiPayload>>(&b).unwrap().payload)
                    .last()
            };
            let failed = || {
                crate::db::repository::list_addon_config_rows(&db, addon)
                    .unwrap()
                    .iter()
                    .any(|row| row.value.contains(RUNTIME_FAILED_STATUS))
            };

            deadline_fixture::catalog_version(&db, addon, "2.0.0", "", false);
            registry.open_panel(conn, addon, "main").unwrap();
            assert!(manager.update_instance(addon, "2.0.0").is_err());
            assert_eq!(manager.runtime_state(addon), None);
            assert!(matches!(
                last(&outbox),
                Some(UiPayload::PanelReset(r)) if r.reason == ADDON_UPDATED
            ));

            deadline_fixture::catalog_version(
                &db,
                addon,
                "3.0.0",
                "[[permission]]\nid = \"refused.perm\"\ndisplay_name = \"Refused\"\n",
                true,
            );
            db.write()
                .unwrap()
                .execute_batch(&format!(
                    "CREATE TRIGGER refuse_catalog BEFORE INSERT ON addon_permission_catalog \
                     WHEN NEW.addon_id = '{addon}' BEGIN SELECT RAISE(ABORT, 'refused'); END;"
                ))
                .unwrap();
            registry.open_panel(conn, addon, "main").unwrap();
            assert!(manager.update_instance(addon, "3.0.0").is_err());
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert!(failed());
            assert!(matches!(
                last(&outbox),
                Some(UiPayload::PanelError(e))
                    if e.code == tentaflow_sdk_spec::ErrorCode::AddonUnloaded
            ));

            let manifest = manager.load_addon_manifest(addon).expect("manifest");
            manager
                .register_addon_runtime(&manifest, &bundled::package_dir(addon, "3.0.0"))
                .expect("registration");
            assert_eq!(manager.runtime_state(addon), None);
            assert!(!failed());
            registry.remove(conn);
        });
    }

    /// Regression (round 7): a failed SQL preparation in the shared
    /// materialization uninstalled the instance, also during an update, which
    /// took its row, configuration, permissions and the migration registry of
    /// every organization. An update keeps the existing install.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_failed_sql_migration_of_an_update_keeps_the_install() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "update-bad-migration";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            deadline_fixture::catalog_version(
                &db,
                addon,
                "2.0.0",
                "[storage]\nsql = true\nsql_backends = [\"sqlite\"]\n",
                true,
            );
            let migrations = bundled::package_dir(addon, "2.0.0").join("migrations");
            std::fs::create_dir_all(&migrations).unwrap();
            std::fs::write(migrations.join("001_init.sql"), "NOT SQL AT ALL;").unwrap();
            assert!(manager.update_instance(addon, "2.0.0").is_err());
            let row = crate::db::repository::get_addon(&db, addon)
                .unwrap()
                .expect("the instance row is kept");
            assert_eq!(row.version, "1.0.0");
        });
    }

    /// An update of a disabled instance registers its new runtime and
    /// leaves it disabled, not `runtime_failed`; enabling it makes it ready.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_update_of_a_disabled_instance_is_not_a_failure() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "update-disabled";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            assert!(manager.write_enabled(addon, false).unwrap());
            deadline_fixture::catalog_version(
                &db,
                addon,
                "2.0.0",
                "[local_capabilities]\ndeclarations = [\"toggle\"]\n",
                true,
            );

            manager.update_instance(addon, "2.0.0").expect("update");
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Disabled));
            let actions = manager
                .permission_checker
                .approved_local_capabilities(addon);
            assert!(actions.contains(&crate::addon::permissions::LocalActionKind::Toggle));
            assert!(!actions.contains(&crate::addon::permissions::LocalActionKind::Focus));
            assert!(!crate::db::repository::list_addon_config_rows(&db, addon)
                .unwrap()
                .iter()
                .any(|row| row.value.contains(RUNTIME_FAILED_STATUS)));
            assert!(manager.write_enabled(addon, true).unwrap());
            assert_eq!(manager.runtime_state(addon), None);
        });
    }

    /// Regression (independent review, 3): an update whose registration
    /// found the database unavailable left the addon `Failed` in memory, and
    /// only a restart cleared it: a repeated update of the same version and
    /// content answered ok doing nothing, and a disable and enable kept
    /// `Failed`, so every panel heard `AddonUnloaded`. The enable's retry
    /// registered without the derived state of the version (verification
    /// review, 3).
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_runtime_an_outage_left_failed_comes_back_on_enable_and_on_update() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "outage-failed";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            deadline_fixture::catalog_version(&db, addon, "1.0.0", "", true);
            db.write()
                .unwrap()
                .execute(
                    "UPDATE addons SET installed_bundle_hash = '1.0.0' WHERE addon_id = ?1",
                    [addon],
                )
                .unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let outage: anyhow::Error = AddonStoreUnavailable {
                addon_id: addon.to_owned(),
                reason: "pool timed out".to_owned(),
            }
            .into();

            manager.finish_swap(addon, Vec::new(), Err(&outage));
            assert!(manager.write_enabled(addon, false).unwrap());
            // The swap may have died before the derived state was written;
            // its resource-limit row stands for all of it.
            let limits = || -> i64 {
                db.read()
                    .unwrap()
                    .query_row(
                        "SELECT COUNT(*) FROM addon_resource_limits WHERE addon_id = ?1",
                        [addon],
                        |r| r.get(0),
                    )
                    .unwrap()
            };
            db.write()
                .unwrap()
                .execute("DELETE FROM addon_resource_limits WHERE addon_id = ?1", [addon])
                .unwrap();
            assert!(manager.write_enabled(addon, true).unwrap());
            assert_eq!(manager.runtime_state(addon), None, "an enable after the outage");
            assert_eq!(limits(), 1, "the retry registered without the derived state");

            manager.finish_swap(addon, Vec::new(), Err(&outage));
            manager.update_instance(addon, "1.0.0").expect("update");
            assert_eq!(manager.runtime_state(addon), None, "a repeated update after the outage");
        });
    }

    /// Regression (final review, 3): a repeated update of a `Failed` runtime
    /// whose materialization failed again left the row on its version and
    /// content, was taken for a rollback, and made the addon ready without
    /// the migrations and metadata that update was to write.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_failed_retry_of_an_update_keeps_the_runtime_failed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "failed-update-retry";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            deadline_fixture::catalog_version(
                &db,
                addon,
                "1.0.0",
                "[storage]\nsql = true\nsql_backends = [\"sqlite\"]\n",
                true,
            );
            let migrations = bundled::package_dir(addon, "1.0.0").join("migrations");
            std::fs::create_dir_all(&migrations).unwrap();
            std::fs::write(migrations.join("001_init.sql"), "NOT SQL AT ALL;").unwrap();
            db.write()
                .unwrap()
                .execute(
                    "UPDATE addons SET installed_bundle_hash = '1.0.0' WHERE addon_id = ?1",
                    [addon],
                )
                .unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let outage: anyhow::Error = AddonStoreUnavailable {
                addon_id: addon.to_owned(),
                reason: "pool timed out".to_owned(),
            }
            .into();
            manager.finish_swap(addon, Vec::new(), Err(&outage));

            assert!(manager.update_instance(addon, "1.0.0").is_err());
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
        });
    }

    /// Regression (verification review, 2): preparing an organization for a
    /// replicated write tells a database that did not answer from a refusal
    /// of the addon, so the sync drain retries the first and parks the second.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_read_the_pool_refused_is_an_outage_of_the_org_preparation() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "org-prep-outage";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("core.db");
            let writer = rusqlite::Connection::open(&path).unwrap();
            crate::db::migrations::run(&writer).unwrap();
            let db: DbPool = Arc::new(crate::db::Db::with_one_reader(
                writer,
                &path,
                std::time::Duration::from_millis(50),
            ));
            deadline_fixture::install(&db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let held = db.read().expect("the one reader");
            assert!(matches!(
                manager.prepare_org_for_sync(addon, "org-b"),
                Err(crate::sync::runtime::OrgStorageError::Outage(_))
            ));
            drop(held);
            assert!(matches!(
                manager.prepare_org_for_sync("not-installed", "org-b"),
                Err(crate::sync::runtime::OrgStorageError::Refused(_))
            ));
            // A busy addon database met by a schema check (final review
            // follow-up, E), or a full disk (round 7).
            for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_FULL] {
                let outage =
                    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
                assert!(is_store_outage(&anyhow::Error::from(outage).context("schema check")));
            }
        });
    }

    /// Regression (independent review, 5): enabling an enabled addon wrote
    /// and replicated the unchanged flag, and every other node swapped the
    /// runtime for it: its panels got `PanelReset`, its collab handles closed
    /// and its service loops ended. The unchanged flag is not captured, and a
    /// reconcile of an unchanged row keeps the runtime.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_repeated_enable_neither_replicates_nor_swaps() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "repeated-enable";
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            deadline_fixture::catalog_version(&db, addon, "1.0.0", "", true);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            let captures = || -> i64 {
                db.read()
                    .unwrap()
                    .query_row(
                        "SELECT COUNT(*) FROM __tentaflow_core_sync_captures \
                         WHERE resource_type = 'core.addon_instance' AND resource_id = ?1",
                        [addon],
                        |r| r.get(0),
                    )
                    .unwrap()
            };
            let before = captures();
            assert!(manager.write_enabled(addon, true).unwrap());
            assert_eq!(captures(), before, "an unchanged flag was replicated");

            manager.reconcile_synced_addon(addon);
            assert_eq!(manager.runtime_state(addon), None);
            let registry = ui_session::global_registry().expect("registry");
            let conn = uuid::Uuid::new_v4().as_u64_pair().0;
            let outbox = registry.register(conn, "u", false, ui_session::SessionRegistry::test_org());
            registry.open_panel(conn, addon, "main").unwrap();
            while outbox.pop_encoded().is_some() {}
            let generation = manager.pool_generation(addon);
            manager.reconcile_synced_addon(addon);
            assert!(outbox.pop_encoded().is_none(), "the panel heard of a swap");
            assert!(registry.get(conn).unwrap().lock().has_open_panel_for_addon(addon));
            assert_eq!(manager.pool_generation(addon), generation);
            registry.remove(conn);
        });
    }

    /// Regression (independent review, 7): an enable wrote the flag before it
    /// ended `Disabled`, so a `PanelOpen` in between passed the flag check
    /// and was refused by the stale state.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_enable_never_shows_the_new_flag_beside_disabled() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let (db, manager) = deadline_fixture::manager("enable-order");
            let manager = Arc::new(manager);
            assert!(manager.write_enabled("enable-order", false).unwrap());
            assert_eq!(manager.runtime_state("enable-order"), Some(RuntimeState::Disabled));
            let probe = manager.clone();
            test_hooks::set_after_enabled_write(move || {
                assert_eq!(
                    crate::db::repository::get_addon_enabled(&db, "enable-order").unwrap(),
                    Some(true)
                );
                assert_eq!(
                    probe.runtime_state("enable-order"),
                    None,
                    "the flag says enabled while the runtime is still Disabled"
                );
            });
            assert!(manager.write_enabled("enable-order", true).unwrap());
        });
    }

    /// A `runtime_failed` the previous process left in the node status ends
    /// with the registration at the next start.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_restart_that_registers_the_runtime_clears_runtime_failed() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "restart-failed";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            native_apps::record_node_status(&db, addon, RUNTIME_FAILED_STATUS, "");
            let failed = || {
                crate::db::repository::list_addon_config_rows(&db, addon)
                    .unwrap()
                    .iter()
                    .any(|row| row.value.contains(RUNTIME_FAILED_STATUS))
            };
            assert!(failed());
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            manager.register_installed_runtimes();
            assert!(!failed());
            assert_eq!(manager.runtime_state(addon), None);
        });
    }

    /// Regression (round 3): a restart began with no runtime states, so an
    /// addon left `runtime_failed` by an earlier process opened panels again,
    /// and a disabled one (skipped by the registration) never got the state
    /// back. `wire_rev_refused` and `runtime_failed` share one status key:
    /// the refusal wins, and clearing one never clears the other.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_restart_restores_runtime_failed_and_a_wire_rev_refusal_wins() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "restart-failed-disabled";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            crate::db::repository::set_addon_enabled(&db, addon, false).unwrap();
            native_apps::record_node_status(&db, addon, RUNTIME_FAILED_STATUS, "");
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
            manager.register_installed_runtimes();
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert!(manager.write_enabled(addon, true).unwrap());
            assert_eq!(
                manager.runtime_state(addon),
                Some(RuntimeState::Failed),
                "an enable is no registration"
            );

            native_apps::record_node_status(&db, addon, WIRE_REV_REFUSED_STATUS, "rev");
            manager.record_runtime_failed(addon);
            assert_eq!(
                native_apps::node_status(&db, addon).as_deref(),
                Some(WIRE_REV_REFUSED_STATUS)
            );
            native_apps::clear_node_status(&db, addon, RUNTIME_FAILED_STATUS);
            assert_eq!(
                native_apps::node_status(&db, addon).as_deref(),
                Some(WIRE_REV_REFUSED_STATUS)
            );
        });
    }

    /// A swap that ends unregistered leaves the addon Failed whatever the
    /// reason (§2.8), but only a package fault is recorded `runtime_failed`:
    /// a database that could not be read says nothing about the package.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_swap_refused_by_an_unreadable_database_blames_no_package() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let addon = "swap-store-unavailable";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let state = crate::dispatch::state::AppState::for_test();
            let db = state.db.clone();
            deadline_fixture::install(&db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");

            let outage: anyhow::Error = AddonStoreUnavailable {
                addon_id: addon.to_owned(),
                reason: "pool timed out".to_owned(),
            }
            .into();
            manager.finish_swap(addon, Vec::new(), Err(&outage));
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert_eq!(native_apps::node_status(&db, addon), None);

            let broken: anyhow::Error = AddonPackageUnusable {
                addon_id: addon.to_owned(),
                reason: "module missing".to_owned(),
            }
            .into();
            manager.finish_swap(addon, Vec::new(), Err(&broken));
            assert_eq!(manager.runtime_state(addon), Some(RuntimeState::Failed));
            assert_eq!(
                native_apps::node_status(&db, addon).as_deref(),
                Some(RUNTIME_FAILED_STATUS)
            );
        });
    }

    /// An `addon.*` block inside a flow run reports the run's origin and marks
    /// the call as nested, so a model call it makes is the run's own: a bus flow
    /// stays a bus call (no bodies anywhere), a chat flow opens no second run.
    #[test]
    fn a_block_inside_a_run_carries_the_runs_origin_and_is_nested() {
        use crate::flow_engine::dispatcher::FlowOrigin;

        for origin in [FlowOrigin::Bus, FlowOrigin::Chat] {
            let provenance = AddonCallProvenance::nested(
                crate::flow_engine::dispatchers::ParentRun::unrecorded(origin),
            );
            assert_eq!(provenance.origin, origin);
            assert!(provenance.parent.is_some());
        }
        assert!(AddonCallProvenance::addon().parent.is_none());
        assert!(AddonCallProvenance::scheduler("job").parent.is_none());
        assert!(AddonCallProvenance::process("req").parent.is_none());
    }
}
