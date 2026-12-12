// =============================================================================
// Plik: addon/mod.rs
// Opis: Centralny modul systemu addonow WASM - eksporty publiczne, AddonManager
//       zarzadzajacy cyklem zycia addonow, instancjami i eventami.
// =============================================================================

pub mod app_db;
pub mod background;
pub mod bundled;
pub mod native_apps;
pub mod errors;
pub mod event_bus;
pub mod event_publish;
pub mod flow_blocks;
pub mod fs_sandbox;
pub mod host_functions;
pub mod i18n;
pub(crate) mod i18n_tables;
pub mod install_steps;
pub mod lifecycle;
pub mod manifest;
pub mod migrations;
pub mod oauth;
pub mod oauth_cleanup;
pub mod oauth_crypto;
pub mod oauth_master_key;
pub mod oauth_refresh_guard;
pub mod permissions;
pub mod rate_limiter;
pub mod runtime;
pub mod sdk_version;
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
    /// Manifest and wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Workspace => "workspace",
        }
    }

    /// Parses the manifest value; `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Default, Self::Workspace]
            .into_iter()
            .find(|layout| layout.as_str() == value)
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
    /// Deny-by-default keeps the addon behavior unchanged; native apps seed
    /// `<app>.read = allow` so a retrofit never locks existing users out.
    #[serde(rename = "default", default = "default_perm_grant")]
    pub default_grant: String,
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
}

impl AddonCallProvenance {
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
        }
    }

    /// A call the dashboard made for one panel of one connection.
    pub fn ui(stamp: ui_session::UiCallStamp) -> Self {
        Self {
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

/// Refuses a worker that belongs to another organization than the caller was
/// authorized for. A worker without an organization (started at boot) serves the
/// default one. `None` expected: the caller made no organization claim.
fn ensure_worker_org(worker_org: Option<&str>, expected_org: Option<&str>) -> Result<()> {
    let Some(expected) = expected_org else {
        return Ok(());
    };
    crate::processes::tool_host::check_addon_organization(true, worker_org, expected)
        .map_err(|error| anyhow::anyhow!("{error}"))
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

    /// No known starter: permission checks fail closed and UI messages reach
    /// nobody.
    fn unknown() -> Self {
        Self {
            user_id: None,
            system: false,
        }
    }
}

impl AddonState {
    /// Gives the state the identity of background work about to start (or of
    /// an idle worker): the instance's background principal and an addon
    /// provenance stamped now. A pooled worker otherwise keeps the user,
    /// system flag and UI stamp of the call it served last, and a tick or
    /// event would act - and paint the tabs of - that caller.
    pub fn enter_background(&mut self, principal: &BackgroundPrincipal) {
        self.user_id = principal.user_id.clone();
        self.is_system_call = principal.system;
        self.call_provenance = AddonCallProvenance::addon();
    }
}

/// Pojedyncza uruchomiona instancja addonu WASM
pub struct AddonInstance {
    pub addon_id: String,
    pub instance_id: String,
    pub user_id: Option<String>,
    pub store: WasmStore<AddonState>,
    pub instance: WasmInstance,
    /// Language-specific export name mapping (Rust / .NET / Python).
    pub language_adapter: Box<dyn runtime::LanguageAdapter>,
    /// See [`BackgroundPrincipal`].
    pub background: BackgroundPrincipal,
    /// Pool generation of the addon when this worker was built (see
    /// `AddonManager::pool_generations`). A worker of an older generation
    /// returns to no pool.
    generation: u64,
}

impl AddonInstance {
    /// Resets the instance to its background identity (see
    /// [`AddonState::enter_background`]).
    fn enter_background(&mut self) {
        self.store.data_mut().enter_background(&self.background);
        self.user_id = self.background.user_id.clone();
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

/// The module does not speak this node's addon wire: it lacks the
/// `tentaflow_wire_rev() -> i32` export or returns another revision than
/// [`tentaflow_sdk_spec::ADDON_WIRE_REV`]. The instance is not started; there
/// is no compatibility mode. The message starts with a stable
/// `addon_wire_rev_refused:<found|missing>:<expected>:` prefix that the
/// dashboard turns into a localized text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonWireRevRefused {
    pub addon_id: String,
    /// What the module returned; `None` when it has no such export or the
    /// revision could not be read (getter trapped, imports do not link).
    pub found: Option<i32>,
    /// Why the revision could not be read, for the log; not shown localized.
    pub detail: Option<String>,
}

impl std::fmt::Display for AddonWireRevRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let expected = tentaflow_sdk_spec::ADDON_WIRE_REV;
        let export = tentaflow_sdk_spec::ADDON_WIRE_REV_EXPORT;
        match self.found {
            None => write!(
                f,
                "addon_wire_rev_refused:missing:{expected}: addon '{}' does not export \
                 {export}() -> i32; it was built with an older SDK and cannot run here",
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

/// Refuses a module whose wire revision is not this node's. Called after
/// the runtime bootstrap (`_initialize` of a managed runtime) and before any
/// lifecycle export, so an incompatible addon runs none of its own code
/// beyond the revision getter.
fn check_wire_rev<T>(
    addon_id: &str,
    instance: &WasmInstance,
    store: &mut WasmStore<T>,
) -> Result<()> {
    let refused = |found, detail| AddonWireRevRefused {
        addon_id: addon_id.to_owned(),
        found,
        detail,
    };
    let Ok(get) = instance
        .get_typed_func::<(), i32>(&mut *store, tentaflow_sdk_spec::ADDON_WIRE_REV_EXPORT)
    else {
        return Err(refused(None, None).into());
    };
    // A getter that traps tells no revision: the module is refused as one
    // without it, never left enabled and unstartable.
    let found = get
        .call(&mut *store, ())
        .map_err(|e| refused(None, Some(format!("the getter failed: {e}"))))?;
    if found != tentaflow_sdk_spec::ADDON_WIRE_REV {
        return Err(refused(Some(found), None).into());
    }
    Ok(())
}

/// Turns a failed instantiation into the reason a user can act on. An addon
/// built for another wire usually also imports host functions this node no
/// longer has (or has with another signature), and the linker error alone
/// says nothing about that. The module is instantiated once more with the
/// unknown imports as traps and its revision read: another or no revision is
/// the refusal; the same revision leaves the original link error.
fn link_failure(
    addon_id: &str,
    link_error: anyhow::Error,
    adapter: &dyn runtime::LanguageAdapter,
    linker: &WasmLinker<AddonState>,
    store: &mut WasmStore<AddonState>,
    module: &WasmModule,
) -> anyhow::Error {
    let instance = match runtime::instantiate_with_trap_imports(linker, store, module) {
        Ok(instance) => instance,
        Err(_) => {
            return AddonWireRevRefused {
                addon_id: addon_id.to_owned(),
                found: None,
                detail: Some(format!("its imports do not link: {link_error}")),
            }
            .into()
        }
    };
    if adapter.needs_wasi_start() {
        let start = instance
            .get_typed_func::<(), ()>(&mut *store, "_start")
            .ok()
            .or_else(|| {
                instance
                    .get_typed_func::<(), ()>(&mut *store, "_initialize")
                    .ok()
            });
        if let Some(start) = start {
            if let Err(e) = start.call(&mut *store, ()) {
                return AddonWireRevRefused {
                    addon_id: addon_id.to_owned(),
                    found: None,
                    detail: Some(format!("its runtime did not start: {e}")),
                }
                .into();
            }
        }
    }
    match check_wire_rev(addon_id, &instance, store) {
        Err(refused) => refused,
        Ok(()) => link_error,
    }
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
    /// Skompilowane moduly WASM - cache po addon_id
    compiled_modules: Arc<PlRwLock<HashMap<String, WasmModule>>>,
    /// Per-account mutex map used to serialize OAuth refresh_token calls.
    oauth_refresh_guard: Arc<oauth_refresh_guard::OAuthRefreshGuard>,
    /// Zarejestrowane narzedzia ze wszystkich addonow
    registered_tools: Arc<PlRwLock<Vec<ToolDefinition>>>,
    /// Router do routowania requestow LLM z addonow
    router: Arc<PlRwLock<Option<Arc<crate::routing::router::Router>>>>,
    /// Rejestr custom flow blocks z addonow. Resolver `AdapterRegistry` woła
    /// `find_block` po prefiksowanym node_type ("addon.{id}.{name}").
    flow_blocks_registry: Arc<flow_blocks::AddonFlowRegistry>,
    /// Tokens anulujace petle service tasków per instance_id. Stop_addon
    /// wola `cancel()` na tokenie - tick loop wychodzi po nastepnym
    /// `select!`, zwalnia uchwyt do instancji.
    service_tasks: Arc<Mutex<HashMap<String, tokio_util::sync::CancellationToken>>>,
    /// Per-instance (addon_id) lock serializing lifecycle ops - uninstall_instance,
    /// update_instance - and `start_addon` against each other, so a hot update
    /// can't interleave with a concurrent start of the SAME instance. The hot
    /// invoke path (invoke_block/call_tool) intentionally does NOT take this lock;
    /// a call landing inside the brief update swap may transiently fail with
    /// "tool not found" until re-register completes - acceptable for a hot update
    /// (no corruption), and keeping it lock-free avoids penalizing invocations.
    addon_op_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// instance_id'y zarezerwowane dla pętli serwisowej (on_tick). Ścieżki
    /// user-facing (call_tool/call_panel_open) pomijają je przy wyborze z puli,
    /// żeby tick nie kolidował z obsługą żądań (i odwrotnie).
    service_instance_ids: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Liczba ŻYWYCH instancji per addon (idle w puli + wypożyczone). Limit
    /// wzrostu puli - patrz `pool_cap`. Reset w stop_addon/disable.
    instance_total: Arc<Mutex<HashMap<String, usize>>>,
    /// Pool generation per addon, raised whenever its pool is torn down
    /// (`stop_addon` draining the workers, `unregister_addon_runtime` dropping
    /// the module). A worker lent out across such a teardown belongs to the
    /// old addon: it is dropped when it comes back instead of being pooled or
    /// replaced, so a call that outlives a stop cannot revive the addon.
    /// Raised and compared under the `instances` lock.
    pool_generations: Arc<Mutex<HashMap<String, u64>>>,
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
    dir: Option<&std::path::Path>,
) -> bool {
    let mut dir_failed = false;
    if hook_failed && keep_on_refusal {
        warn!("sync reconcile: '{addon_id}' teardown refused - data directory kept");
    } else if let Some(dir) = dir {
        native_apps::teardown_status::phase(addon_id, "data_dir");
        if dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(dir) {
                warn!("sync reconcile: usuwanie danych '{addon_id}' nieudane: {e}");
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
        let root = std::env::temp_dir().join(format!("tf-remote-teardown-{}", uuid::Uuid::new_v4()));
        let dir = root.join("tentanas-1a2b3c4d");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("tentanas.db"), b"state").expect("file");

        let id = "wave9b-remote-teardown-1a2b3c4d";
        native_apps::teardown_status::begin(id);
        assert!(!remove_data_after_remote_teardown(id, true, true, Some(&dir)));
        assert!(dir.join("tentanas.db").exists(), "a refused teardown keeps the data");
        assert_eq!(native_apps::teardown_status::get(id).expect("record").state, "failed");

        // An app whose teardown cannot refuse: a failed hook is an error, and
        // the directory goes as it always did (no orphan without a row).
        let other = root.join("tentaquant-1a2b3c4d");
        std::fs::create_dir_all(&other).expect("dir");
        native_apps::teardown_status::begin(id);
        assert!(!remove_data_after_remote_teardown(id, true, false, Some(&other)));
        assert!(!other.exists(), "only an app that asks for it keeps its directory");

        native_apps::teardown_status::begin(id);
        assert!(remove_data_after_remote_teardown(id, false, true, Some(&dir)));
        assert!(!dir.exists(), "a teardown that ran removes the directory");
        assert_eq!(native_apps::teardown_status::get(id).expect("record").state, "done");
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
            oauth_refresh_guard: Arc::new(oauth_refresh_guard::OAuthRefreshGuard::new()),
            registered_tools: Arc::new(PlRwLock::new(Vec::new())),
            router: Arc::new(PlRwLock::new(None)),
            flow_blocks_registry: Arc::new(flow_blocks::AddonFlowRegistry::new()),
            service_tasks: Arc::new(Mutex::new(HashMap::new())),
            addon_op_locks: Arc::new(Mutex::new(HashMap::new())),
            service_instance_ids: Arc::new(Mutex::new(std::collections::HashSet::new())),
            instance_total: Arc::new(Mutex::new(HashMap::new())),
            pool_generations: Arc::new(Mutex::new(HashMap::new())),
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

    /// Current pool generation of `addon_id` (see `pool_generations`).
    fn pool_generation(&self, addon_id: &str) -> u64 {
        self.pool_generations
            .lock()
            .get(addon_id)
            .copied()
            .unwrap_or(0)
    }

    /// Ends the current pool generation of `addon_id`. The caller holds the
    /// `instances` lock, so no worker is pooled under the old generation
    /// after this returns.
    fn end_pool_generation(&self, addon_id: &str) {
        *self
            .pool_generations
            .lock()
            .entry(addon_id.to_string())
            .or_insert(0) += 1;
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
            for (_iid, token) in tasks.drain() {
                token.cancel();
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

    /// Owning org of a running addon instance, read from its `AddonState`. The
    /// org context is fixed at start and lives only on the wasmtime Store (never
    /// on the DB `addons` row, which is org-agnostic), so the mesh robot
    /// advertiser must read it here to tenant-scope a robot's camera. Returns
    /// `None` when the addon has no running instance, or the instance pre-dates a
    /// real org context (system/boot start with `org_id == None`).
    pub fn instance_org_id(&self, addon_id: &str) -> Option<String> {
        let instances = self.instances.lock();
        let list = instances.get(addon_id)?;
        let first = list.first()?;
        first.store.data().org_id.clone()
    }

    /// Background principal of the addon's running instances (see
    /// [`BackgroundPrincipal`]); unknown when no instance is idle in the map.
    fn instance_background(&self, addon_id: &str) -> BackgroundPrincipal {
        self.instances
            .lock()
            .get(addon_id)
            .and_then(|list| list.first())
            .map(|first| first.background.clone())
            .unwrap_or_else(BackgroundPrincipal::unknown)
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
        let addon = match crate::db::repository::get_addon(&self.db, addon_id) {
            Ok(Some(a)) => a,
            Ok(None) => {
                // Uninstalled on origin (materializer already purged the scoped
                // DB rows) → unload runtime + drop the per-instance SQLite pool
                // and data dir here (fs cleanup the materializer can't do).
                self.unregister_addon_runtime(addon_id);
                let org_id = crate::services::org::DEFAULT_ORG_ID;
                // This node's record for the uninstall dialog (MAJOR 22): the
                // removal reached it through sync, and the admin who started
                // it is watching every node's row.
                native_apps::teardown_status::begin(addon_id);
                let mut hook_failed = false;
                let mut keep_on_refusal = false;
                // Native apps: run the teardown hook first - the row is gone,
                // so the package is recovered from the instance-id shape. The
                // plan is logged for the audit trail (removed vs kept paths).
                if let Some(pkg) = native_apps::package_of_instance(addon_id) {
                    if let Some(hooks) = native_apps::hooks_for(pkg) {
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
                                Err(e) => warn!(
                                    "sync reconcile: native '{addon_id}' teardown plan: {e}"
                                ),
                            }
                            if let Err(e) = (hooks.teardown)(&ctx) {
                                warn!("sync reconcile: native '{addon_id}' teardown hook: {e}");
                                hook_failed = true;
                                keep_on_refusal = hooks.refusable_teardown;
                            }
                        }
                    }
                }
                crate::addon::storage_sql::close_addon_db(org_id, addon_id);
                crate::addon::app_db::close(addon_id);
                let dir = crate::addon::fs_sandbox::addon_data_dir(org_id, addon_id).ok();
                remove_data_after_remote_teardown(
                    addon_id,
                    hook_failed,
                    keep_on_refusal,
                    dir.as_deref(),
                );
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
        self.unregister_addon_runtime(addon_id);
        // Materializacja musi sie udac PRZED rejestracja runtime - inaczej
        // zaladowalibysmy enabled addon bez migracji SQL / metadanych / flow.
        if let Err(e) =
            crate::addon::lifecycle::materialize_addon_derived_state(&self.db, &manifest, &pkg_dir)
        {
            warn!(
                "sync reconcile addon '{addon_id}': blad materializacji stanu - NIE laduje runtime: {e}"
            );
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
            if let Err(e) =
                crate::addon::lifecycle::seed_permission_defaults(&self.db, &manifest)
            {
                warn!("sync reconcile: native '{addon_id}' defaults seed: {e}");
            }
            self.permission_checker.refresh_addon(addon_id);
            native_apps::record_node_status(&self.db, addon_id, "ready", "");
            info!("sync reconcile: native app '{addon_id}' zsynchronizowany (init OK)");
            return;
        }
        if !self.admit_for_registration(addon_id) {
            return;
        }
        if let Err(e) = self.register_addon_runtime(&manifest, &pkg_dir) {
            warn!("sync reconcile addon '{addon_id}': blad rejestracji runtime: {e}");
            return;
        }
        // The reconcile may have rebuilt the permission catalog from a newer
        // manifest - drop the checker's cached matrix so it re-reads it.
        self.permission_checker.refresh_addon(addon_id);
        info!("sync reconcile: addon '{addon_id}' zsynchronizowany i zaladowany");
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
                warn!("sync reconcile addon '{}': blad manifestu: {e}", addon.addon_id);
                return;
            }
        };
        if let Err(e) =
            crate::addon::lifecycle::materialize_addon_derived_state(&self.db, &manifest, &pkg_dir)
        {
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

    /// Odinstalowuje addon - usuwa z DB, czysci storage, zatrzymuje instancje
    pub fn uninstall_addon(&self, addon_id: &str) -> Result<()> {
        info!("Odinstalowanie addonu: {}", addon_id);
        self.unregister_addon_runtime(addon_id);
        lifecycle::uninstall(addon_id, &self.db)?;
        self.event_bus.unsubscribe_all(addon_id);
        // A2: an uninstalled addon's persisted state must not survive - drop the
        // RAM shard and purge the SQLite rows. Done after lifecycle teardown so a
        // failed uninstall never strands an addon with no state.
        self.purge_addon_state(addon_id);
        info!("Addon '{}' odinstalowany pomyslnie", addon_id);
        Ok(())
    }

    /// Odinstalowuje INSTANCJE - jak uninstall_addon, ale dodatkowo usuwa
    /// katalog danych instancji (orgs/<org>/addons/<addon_id>/). Dane instancji
    /// sa jej wlasnoscia i nie powinny zostawac po deinstalacji. Nie rusza
    /// wspoldzielonego store'u pakietow.
    pub fn uninstall_instance(&self, addon_id: &str) -> Result<()> {
        info!("Odinstalowanie instancji: {}", addon_id);
        let op = self.addon_op_lock(addon_id);
        let _guard = op.lock();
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

    /// Zdejmuje z pamieci managera wszystkie runtime'owe artefakty addonu:
    /// zatrzymuje uruchomione instancje wasm, czysci cache modulu, wyrejestrowuje
    /// toole i flow bloki, invaliduje FlowCache i deaktywuje aliasy. NIE rusza
    /// DB ani danych - to robi caller (uninstall/update). Wspolne dla
    /// uninstall_addon, uninstall_instance i update_instance (hot reload).
    fn unregister_addon_runtime(&self, addon_id: &str) {
        // Zatrzymaj wszystkie instancje wasm tego addonu.
        if let Err(e) = self.stop_addon_instances(addon_id) {
            warn!("stopping the instances of addon '{}' failed: {}", addon_id, e);
        }

        // Usun skompilowany modul z cache (nastepny start skompiluje aktualny
        // wasm - istotne dla update_instance).
        self.compiled_modules.write().remove(addon_id);
        // A worker still lent out runs the old module: it must not be pooled
        // or replaced when its call returns.
        {
            let _instances = self.instances.lock();
            self.end_pool_generation(addon_id);
        }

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
        let manifest = self.load_addon_manifest(&instance_id)?;
        let pkg_dir = bundled::package_dir(package_id, version);
        self.register_addon_runtime(&manifest, &pkg_dir)?;
        info!(
            "Instancja '{}' (pakiet '{}' v{}) zainstalowana",
            instance_id, package_id, version
        );
        // A new instance is enabled; a service-mode addon (a robot driver) must
        // start ticking now, not at the next process start. A failed start does
        // not undo the install - boot auto-start and the toggle retry it.
        if manifest.runs_service() {
            if let Err(e) = self.start_addon(&instance_id, None, None) {
                warn!("install_instance: start '{}' failed: {}", instance_id, e);
            }
        }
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
            if catalog_hash.is_empty() || catalog_hash == installed_hash {
                info!(
                    "Instancja '{}' juz na wersji {} bez zmian tresci - pomijam update",
                    addon_id, target_version
                );
                return Ok(());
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
            let old_pkg_dir = bundled::package_dir(&package_id, &current);

            // 1. Zdejmij runtime: stop wasm instancji + czysc cache modulu +
            //    wyrejestruj toole/flow bloki + invalidate FlowCache.
            self.unregister_addon_runtime(addon_id);

            // 2. DB: podbij wersje, zaaplikuj brakujace migracje, zsynchronizuj
            //    metadane i flow templates. Zwraca docelowy manifest. Przy bledzie
            //    wiersz addons zostaje na starej wersji (migracje leca przed tx) -
            //    re-rejestrujemy stary runtime, zeby instancja nie zostala martwa.
            let updated = match lifecycle::update_instance(&self.db, addon_id, target_version) {
                Ok(m) => m,
                Err(e) => {
                    if let Some(om) = old_manifest {
                        if let Err(re) = self.register_addon_runtime(&om, &old_pkg_dir) {
                            warn!(
                                "Rollback re-rejestracji instancji '{}' po nieudanym update: {}",
                                addon_id, re
                            );
                        }
                    }
                    return Err(e);
                }
            };

            // 3. Zarejestruj runtime z nowej wersji (flow bloki z nowego katalogu
            //    pakietu). Gdy to zawiedzie, DB jest juz na nowej wersji -
            //    propagujemy blad; kolejny start/boot zarejestruje z DB.
            let pkg_dir = bundled::package_dir(&package_id, target_version);
            self.register_addon_runtime(&updated, &pkg_dir)?;
            updated
        };

        // 4. Restart service-mode (on-demand instancje wstana leniwie przy
        //    nastepnym wywolaniu, juz z nowym modulem).
        if let Some(service) = manifest.service.as_ref() {
            if service.enabled && service.tick_interval_ms.map(|i| i > 0).unwrap_or(false) {
                if let Err(e) = self.start_addon(addon_id, None, None) {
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
                    let was_running = self.has_running_instance(addon_id);
                    let (package_id, version) =
                        crate::db::repository::get_addon_instance_package_ref(&self.db, addon_id)?
                            .ok_or_else(|| anyhow::anyhow!("instancja '{addon_id}' nie istnieje"))?;
                    self.unregister_addon_runtime(addon_id);
                    // A disabled instance has no runtime registered (boot restores
                    // only enabled rows); the new manifest is picked up on enable.
                    if enabled {
                        self.register_addon_runtime(
                            &manifest,
                            &bundled::package_dir(&package_id, &version),
                        )?;
                    }
                    Some(enabled && was_running)
                }
            }
        };
        // start_addon takes the per-instance op lock itself (not reentrant).
        if restart == Some(true) {
            self.start_addon(addon_id, None, None)?;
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
        module: &WasmModule,
        manifest: AddonManifest,
        permissions: Vec<String>,
        // §2.5 - the provenance of the call this worker is being built FOR.
        call_provenance: AddonCallProvenance,
        background: BackgroundPrincipal,
    ) -> Result<AddonInstance> {
        let instance_id = uuid::Uuid::new_v4().to_string();
        // Read before on_start runs: a stop during it makes this worker stale.
        let generation = self.pool_generation(addon_id);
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
            let result = on_start.call(&mut store, ()).map_err(|e| {
                anyhow::anyhow!("Błąd wywołania {}(): {e}", adapter.export_on_start())
            })?;
            if result != 0 {
                bail!("{}() zwrócił błąd: {}", adapter.export_on_start(), result);
            }
        }

        Ok(AddonInstance {
            addon_id: addon_id.to_string(),
            instance_id,
            user_id,
            store,
            instance,
            language_adapter: adapter,
            background,
            generation,
        })
    }

    /// Instantiates the module, runs a managed runtime's WASI bootstrap and
    /// refuses a module of another addon wire revision ([`check_wire_rev`]).
    /// No addon lifecycle export has run when this returns.
    #[allow(clippy::too_many_arguments)]
    fn boot_instance(
        &self,
        addon_id: &str,
        instance_id: &str,
        user_id: Option<String>,
        org_id: Option<String>,
        module: &WasmModule,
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
            call_provenance,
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
        let adapter =
            runtime::adapter_for_runtime(&rt_id).unwrap_or_else(|| Box::new(runtime::RustAdapter));
        let instance = match runtime::instantiate(&self.linker, &mut store, module) {
            Ok(instance) => instance,
            Err(link_error) => {
                runtime::refuel_store(&mut store, adapter.init_fuel_budget().max(DEFAULT_FUEL_LIMIT))?;
                return Err(link_failure(
                    addon_id,
                    link_error,
                    adapter.as_ref(),
                    &self.linker,
                    &mut store,
                    module,
                ));
            }
        };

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
        check_wire_rev(addon_id, &instance, &mut store)?;
        Ok((store, instance, adapter))
    }

    /// Registration gate of boot and sync reconcile: an enabled instance whose
    /// module does not speak this node's addon wire gets no tools or flow
    /// blocks, and this node records `wire_rev_refused` in the instance's
    /// `__node_status/` registry, which the dashboard shows on the addon. An
    /// admitted instance drops such a record. Other boot errors do not stop
    /// registration here; they surface on the first call as before.
    fn admit_for_registration(&self, addon_id: &str) -> bool {
        match self.verify_wire_rev(addon_id) {
            Ok(()) => {
                native_apps::clear_node_status(&self.db, addon_id, WIRE_REV_REFUSED_STATUS);
                true
            }
            Err(e) => match e.downcast_ref::<AddonWireRevRefused>() {
                Some(refused) => {
                    warn!("addon '{addon_id}' not registered: {refused}");
                    native_apps::record_node_status(
                        &self.db,
                        addon_id,
                        WIRE_REV_REFUSED_STATUS,
                        &refused.to_string(),
                    );
                    false
                }
                None => {
                    warn!("addon '{addon_id}': boot check failed: {e:#}");
                    true
                }
            },
        }
    }

    /// Enable-time gate: boots the addon's module once, without `on_start`.
    /// Fails with [`AddonWireRevRefused`] when it does not speak this node's
    /// addon wire, and with the boot error when it cannot start for another
    /// reason. Every later start repeats the same check.
    pub fn verify_wire_rev(&self, addon_id: &str) -> Result<()> {
        let module = self.get_or_compile_module(addon_id)?;
        let permissions = self.load_addon_permissions(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        self.boot_instance(
            addon_id,
            &uuid::Uuid::new_v4().to_string(),
            None,
            None,
            &module,
            manifest,
            permissions,
            AddonCallProvenance::addon(),
        )
        .map(|_| ())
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

    /// Wypożycza gotowy worker dla wywołania user-facing (call_tool/panel_open).
    /// Kolejność: (1) wolny worker z puli (pomijając instancje serwisowe),
    /// (2) budowa nowego do `pool_cap`, (3) krótkie oczekiwanie na zwrot,
    /// (4) fallback: efemeryczny worker ponad limit. Zwraca `(instancja,
    /// ephemeral)`; `release_instance` dropuje efemeryczne, a resztę oddaje do
    /// puli. Zastępuje dawny 3-sekundowy busy-loop, który padał „zajęty".
    fn acquire_instance(
        &self,
        addon_id: &str,
        user_id: Option<String>,
        system: bool,
        call_provenance: AddonCallProvenance,
    ) -> Result<(AddonInstance, bool)> {
        // (1) wolny, nie-serwisowy worker z puli.
        if let Some(inst) = self.take_idle_instance(addon_id, &user_id, system, &call_provenance) {
            return Ok((inst, false));
        }

        let module = self.get_or_compile_module(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        let permissions = self.load_addon_permissions(addon_id)?;
        let cap = self.pool_cap(&manifest);
        // On-demand workery dziedziczą org instancji głównej (start_addon), żeby
        // scope-keyed storage trafiał do właściwego najemcy.
        let org_id = self.instance_org_id(addon_id);
        // The same goes for the identity of background work: an event this
        // worker subscribed to runs as the addon's starter, not as the caller
        // the worker happens to be built for.
        let background = self.instance_background(addon_id);

        // (2) rośnij do limitu.
        {
            let mut totals = self.instance_total.lock();
            let n = totals.entry(addon_id.to_string()).or_insert(0);
            if *n < cap {
                *n += 1;
                drop(totals);
                return match self.build_ready_instance(
                    addon_id,
                    user_id.clone(),
                    org_id.clone(),
                    &module,
                    manifest,
                    permissions,
                    call_provenance,
                    background,
                ) {
                    Ok(inst) => Ok((inst, false)),
                    Err(e) => {
                        let mut t = self.instance_total.lock();
                        let c = t.entry(addon_id.to_string()).or_insert(0);
                        *c = c.saturating_sub(1);
                        Err(e)
                    }
                };
            }
        }

        // (3) przy limicie - krótkie oczekiwanie aż ktoś zwróci worker.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Some(inst) =
                self.take_idle_instance(addon_id, &user_id, system, &call_provenance)
            {
                return Ok((inst, false));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // (4) burst fallback - efemeryczny worker ponad limit (drop przy zwrocie).
        let inst = self.build_ready_instance(
            addon_id,
            user_id,
            org_id,
            &module,
            manifest,
            permissions,
            call_provenance,
            background,
        )?;
        Ok((inst, true))
    }

    /// Bierze wolny, nie-serwisowy worker z puli i ustawia tożsamość wywołania na
    /// czas wywołania (org zostaje - worker zna swojego najemcę z budowy). `None`
    /// gdy brak wolnego workera nie-serwisowego.
    ///
    /// Workery są reużywane między wywołaniami różnych principalów, więc tożsamość
    /// decydująca o uprawnieniach (`user_id` + `is_system_call`) MUSI być
    /// nadpisana PER WYWOŁANIE - inaczej worker zbudowany dla usera mógłby wykonać
    /// system call ze starym user_id (lub odwrotnie), psując decyzję permission.
    /// `system=true` ⇒ `user_id=None` + `is_system_call=true` (ścieżka CR-006);
    /// wywołanie user-facing ⇒ konkretny `user_id` + `is_system_call=false`.
    fn take_idle_instance(
        &self,
        addon_id: &str,
        user_id: &Option<String>,
        system: bool,
        call_provenance: &AddonCallProvenance,
    ) -> Option<AddonInstance> {
        // Kolejność locków: ZAWSZE instances przed service_instance_ids (ta sama
        // co w stop_addon) - inaczej groziłoby zakleszczenie.
        let mut map = self.instances.lock();
        let list = map.get_mut(addon_id)?;
        let pos = {
            let svc = self.service_instance_ids.lock();
            list.iter().position(|i| !svc.contains(&i.instance_id))?
        };
        let mut inst = list.remove(pos);
        let state = inst.store.data_mut();
        state.user_id = user_id.clone();
        state.is_system_call = system;
        // §2.5 - same reason as the two lines above: the worker last served a
        // different caller, and a stale origin would credit this call to them.
        state.call_provenance = call_provenance.clone();
        inst.user_id = user_id.clone();
        Some(inst)
    }

    /// Returns a borrowed worker. A burst worker (over the cap) is dropped
    /// and leaves the count; a regular one goes back to the pool. A worker
    /// of a pool torn down while it was lent out is dropped without touching
    /// the count, which the teardown already reset.
    fn release_instance(&self, addon_id: &str, mut instance: AddonInstance, ephemeral: bool) {
        // A pooled worker also serves events, which take it without
        // `take_idle_instance`; an identity or UI stamp left behind would run
        // them as the caller that just finished and send their renders to
        // that caller's connection.
        instance.enter_background();
        let mut instances = self.instances.lock();
        if instance.generation != self.pool_generation(addon_id) {
            drop(instances);
            self.event_bus.unsubscribe_instance(&instance.instance_id);
            tracing::debug!(addon = %addon_id, instance = %instance.instance_id, "worker of a stopped pool dropped");
            return;
        }
        if ephemeral {
            drop(instances);
            let mut t = self.instance_total.lock();
            let c = t.entry(addon_id.to_string()).or_insert(0);
            *c = c.saturating_sub(1);
            return;
        }
        instances
            .entry(addon_id.to_string())
            .or_default()
            .push(instance);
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
        drop(instance);
        self.event_bus.unsubscribe_instance(&instance_id);
        warn!(addon = %addon_id, instance = %instance_id, "worker discarded: its call was cut off");
        let remaining = {
            let _instances = self.instances.lock();
            if generation != self.pool_generation(addon_id) {
                // The teardown already reset the count and the addon is no
                // longer running this pool.
                return;
            }
            let mut totals = self.instance_total.lock();
            let count = totals.entry(addon_id.to_string()).or_insert(0);
            *count = count.saturating_sub(1);
            *count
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
        let module = self.get_or_compile_module(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        let permissions = self.load_addon_permissions(addon_id)?;
        {
            let _instances = self.instances.lock();
            if generation != self.pool_generation(addon_id) {
                return Ok(());
            }
            *self
                .instance_total
                .lock()
                .entry(addon_id.to_string())
                .or_insert(0) += 1;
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
        );
        match built {
            Ok(instance) => {
                let mut instances = self.instances.lock();
                if instance.generation == generation
                    && generation == self.pool_generation(addon_id)
                {
                    instances
                        .entry(addon_id.to_string())
                        .or_default()
                        .push(instance);
                }
                Ok(())
            }
            Err(e) => {
                let _instances = self.instances.lock();
                if generation == self.pool_generation(addon_id) {
                    let mut totals = self.instance_total.lock();
                    let count = totals.entry(addon_id.to_string()).or_insert(0);
                    *count = count.saturating_sub(1);
                }
                Err(e)
            }
        }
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
        let t_total = std::time::Instant::now();

        // Serializuj start wzgledem hot-update/uninstall tej samej instancji
        // (per-instancyjny lock). Zapobiega skompilowaniu/uruchomieniu starego
        // modulu w trakcie wymiany wersji. Update bierze ten lock tylko w swojej
        // sekcji krytycznej i zwalnia go przed wywolaniem start_addon, wiec brak
        // reentrancy.
        let op = self.addon_op_lock(addon_id);
        let _op_guard = op.lock();

        let t0 = std::time::Instant::now();
        let module = self.get_or_compile_module(addon_id)?;
        let dt_compile = t0.elapsed();

        let t0 = std::time::Instant::now();
        let permissions = self.load_addon_permissions(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        let dt_db = t0.elapsed();

        // A2: seed the shared in-RAM Durable state from SQLite BEFORE on_start
        // runs (inside build_ready_instance), so the addon observes its
        // persisted state. The store is per-addon shared RAM keyed by addon_id;
        // the load-once guard makes the seed idempotent so a second instance
        // start of the same addon does not reload/clobber live state. A genuine
        // DB ERROR FAILS start: running on phantom-empty state would let on_start
        // overwrite/invalidate persisted durable data (an empty store is Ok with
        // 0 rows, which is fine - only a real read failure aborts start).
        let outcome =
            state_flusher::load_addon(&self.db, state_store::AddonStateStore::global(), addon_id)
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

        // Buduj w pełni zainicjalizowaną instancję główną przez wspólny builder
        // (ta sama ścieżka co workery puli - instancje są wymienne).
        let addon_instance = self.build_ready_instance(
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
        )?;
        let instance_id = addon_instance.instance_id.clone();

        info!(
            "start_addon '{}' timing: compile={:?} db={:?} total={:?}",
            addon_id,
            dt_compile,
            dt_db,
            t_total.elapsed()
        );

        // Zaktualizuj status instancji w DB
        {
            let conn = self.db.write().unwrap();
            conn.execute(
                "INSERT INTO addon_instances (addon_id, instance_id, instance_name, status, created_by, started_at) \
                 VALUES (?1, ?2, ?3, 'running', ?4, datetime('now'))",
                rusqlite::params![addon_id, &instance_id, format!("{}-{}", addon_id, &instance_id[..8]), user_id],
            ).map_err(|e| anyhow::anyhow!("Nie udało się zapisać instancji w DB: {e}"))?;
        }

        // Policz instancję główną w limicie puli (idle w mapie + wypożyczone).
        *self
            .instance_total
            .lock()
            .entry(addon_id.to_string())
            .or_insert(0) += 1;

        // Dodaj do mapy instancji
        self.instances
            .lock()
            .entry(addon_id.to_string())
            .or_default()
            .push(addon_instance);

        // Opublikuj event
        self.event_bus.publish(Event {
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
        let manifest_for_service = self.load_addon_manifest(addon_id).ok();
        if let Some(manifest) = manifest_for_service.as_ref() {
            if let Some(service) = manifest.service.as_ref() {
                if service.enabled {
                    if let Some(interval_ms) = service.tick_interval_ms {
                        if interval_ms > 0 {
                            let fuel = service.tick_fuel_budget.unwrap_or(DEFAULT_TICK_FUEL_BUDGET);
                            let timeout_ms = service.tick_timeout_ms;
                            self.spawn_service_tick_loop(
                                addon_id.to_string(),
                                instance_id.clone(),
                                interval_ms,
                                fuel,
                                timeout_ms,
                            );
                        }
                    }
                }
            }
        }

        // Reactivate non-gated aliases owned by this addon. Gated aliases
        // stay parked until policy engine / admin flips them on.
        self.activate_aliases_owned_by_addon(addon_id);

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
            match self.start_addon(&a.addon_id, None, None) {
                Ok(iid) => info!(
                    "auto_start_services: '{}' uruchomiony, instance_id={}",
                    a.addon_id, iid
                ),
                Err(e) => warn!("auto_start_services: '{}' fail: {}", a.addon_id, e),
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
                    continue;
                }
            };
            if !manifest.is_native() && !self.admit_for_registration(&a.addon_id) {
                continue;
            }
            let mut tools = self.registered_tools.write();
            if !tools.iter().any(|t| t.addon_id == a.addon_id) && !manifest.tools.is_empty() {
                let Ok((package_id, _)) = self.addon_package_ref(&a.addon_id) else {
                    drop(tools);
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
            registered += 1;
        }
        info!(
            "register_installed_runtimes: przejście po {} włączonych instancjach zakończone",
            registered
        );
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

    /// Toggle `is_enabled` flagi w DB + runtime side-effects:
    /// - `enabled = false`: zatrzymuje wszystkie running instances tego addonu
    ///   (anulujac service tick loops). Konfiguracja zostaje w DB, mozna
    ///   wlaczyc z powrotem bez deinstalacji.
    /// - `enabled = true`: aktualizuje flage; jezeli addon ma service mode,
    ///   startuje swiezo instancje.
    /// Brings a service-mode addon's background tick in line with its enabled
    /// flag (already written by the caller): stops every running instance on
    /// disable, starts one on enable. Without this a toggle only flipped the DB
    /// row - a disabled addon kept ticking and an enabled one stayed idle until
    /// the next process start.
    pub fn apply_enabled(&self, addon_id: &str, enabled: bool) -> Result<()> {
        if !enabled {
            if let Err(e) = self.stop_addon_instances(addon_id) {
                warn!("apply_enabled stop '{}': {}", addon_id, e);
            }
            return Ok(());
        }
        if self.load_addon_manifest(addon_id)?.runs_service() {
            self.start_addon(addon_id, None, None)?;
        }
        Ok(())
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
    fn spawn_service_tick_loop(
        &self,
        addon_id: String,
        instance_id: String,
        interval_ms: u64,
        fuel_per_tick: u64,
        timeout_ms: Option<u64>,
    ) {
        let token = tokio_util::sync::CancellationToken::new();
        self.service_tasks
            .lock()
            .insert(instance_id.clone(), token.clone());
        // Rezerwuj tę instancję dla pętli serwisowej - user-calls (call_tool/
        // call_panel_open) jej nie wezmą, więc tick i obsługa żądań się nie biją.
        self.service_instance_ids.lock().insert(instance_id.clone());

        let manager_instances = self.instances.clone();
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
                            warn!(
                                "on_tick failed for '{}' (instance={}): {}",
                                addon_id_for_log, instance_id_for_log, e
                            );
                            event_bus.publish(Event {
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
        addon_id: &str,
        instance_id: &str,
        fuel_per_tick: u64,
        timeout_ms: Option<u64>,
    ) -> Result<()> {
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
            addon_instances.remove(pos)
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
            instances_map
                .lock()
                .entry(addon_id.to_string())
                .or_default()
                .push(addon_instance);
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

        // Wloz z powrotem nawet przy bledzie - pojedyncza nieudana tura nie
        // zabija service (np. transient error w dispatch'u host_function).
        instances_map
            .lock()
            .entry(addon_id.to_string())
            .or_default()
            .push(addon_instance);

        res
    }

    /// Calls on_panel_open on a running addon instance. The addon emits
    /// PanelShell/SlotContent/StateSnapshot for the requested panel without
    /// restarting. Returns Ok(true) if the export was called, Ok(false) if
    /// the addon exports no `on_panel_open` at all (it renders from
    /// `on_start`), and [`PanelOpenSignatureUnsupported`] for an export of
    /// any other shape than
    /// `on_panel_open(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len) -> i32`.
    pub fn call_panel_open(
        &self,
        addon_id: &str,
        panel_id: &str,
        epoch: u64,
        user_id: Option<String>,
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
            self.acquire_instance(addon_id, user_id, false, provenance)?;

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
                return Ok(false);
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

        self.release_instance(addon_id, addon_instance, ephemeral);
        result
    }

    /// Stops every running instance of `addon_id` (pooled workers and the
    /// service instance) through [`Self::stop_addon`], which takes an
    /// INSTANCE id. Every instance is attempted; the first failure is
    /// returned after the others were stopped.
    pub fn stop_addon_instances(&self, addon_id: &str) -> Result<()> {
        let instance_ids: Vec<String> = {
            let instances = self.instances.lock();
            instances
                .get(addon_id)
                .map(|v| v.iter().map(|i| i.instance_id.clone()).collect())
                .unwrap_or_default()
        };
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

        // Anuluj service tick loop (jesli ten instance ma service mode).
        // Token wyzwala `select` w petli, ktora wychodzi cleanly bez
        // szarpania trzymanej instancji - po cancel mozemy bezpiecznie
        // wyciagnac instancje z mapy ponizej.
        let had_service_token = if let Some(token) = self.service_tasks.lock().remove(instance_id) {
            token.cancel();
            true
        } else {
            false
        };
        // Zdejmij rezerwację instancji serwisowej (no-op dla workerów puli).
        self.service_instance_ids.lock().remove(instance_id);

        // P2 race fix (codex review): tick loop moze byc IN-FLIGHT, ze
        // wyciagnal juz instancje z mapy w call_tick_static. Cancel tokenu
        // zatrzyma kolejne iteracje, ale aktualnie running tick wciaz
        // konczy WASM call i odda instancje. Czekamy do 5s na powrot
        // instancji do mapy. Po timeout: surface error - user moze
        // wyowulac stop ponownie.
        let (mut instances, addon_id, pos) = {
            let mut attempt = 0u32;
            loop {
                {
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
                        break (instances, aid, p);
                    }
                }
                // Nie w mapie. Tylko instancja serwisowa może być IN-FLIGHT w
                // ticku (call_tick_static ją wyjął) - wtedy czekamy do 5s na
                // powrót. Worker/nieznana instancja: nic do zatrzymania → Ok.
                if !had_service_token {
                    return Ok(());
                }
                attempt += 1;
                if attempt > 50 {
                    bail!(
                        "Instancja '{}' nie znaleziona po cancel tokenu \
                         (czekano 5s na powrót z tick loop)",
                        instance_id
                    );
                }
                // 100ms × 50 = 5s window - wystarcza dla typowego tick
                // (fuel limit 5M instrukcji + tick_timeout_ms default 30s
                // jest watchdog ceiling). W praktyce tick wraca w ms.
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        };

        // Pobierz instancje
        let mut addon_instance = instances.get_mut(&addon_id).unwrap().remove(pos);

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

        // Anuluj aktywne strumienie LLM addonu - pump-taski sa abortowane, a
        // porzucone strumienie backendu przerywaja generacje.
        host_functions::llm::cleanup_addon_streams(&addon_id);
        // Streams Core writes into panels for this addon stop with it too: a
        // stopped, disabled or uninstalled addon must not keep generating.
        if let Some(registry) = ui_session::global_registry() {
            registry.streams().end_addon(&addon_id);
        }

        // M3b - porzucone konsumenty bus zwalniamy tak samo jak strumienie LLM:
        // ich `bus_groups` DB row + fetch cursor musi zniknac natychmiast, nie
        // czekac na idle-reaper (do 300s, patrz CONSUMER_IDLE_TIMEOUT).
        host_functions::bus::cleanup_addon_consumers(&addon_id);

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

        // Zaktualizuj status w DB
        {
            let conn = self.db.write().unwrap();
            conn.execute(
                "UPDATE addon_instances SET status = 'stopped', stopped_at = datetime('now') WHERE instance_id = ?1",
                rusqlite::params![instance_id],
            ).map_err(|e| anyhow::anyhow!("Nie udało się zaktualizować statusu instancji: {e}"))?;
        }

        // Opublikuj event
        self.event_bus.publish(Event {
            event_type: "addon.stopped".to_string(),
            source_addon: Some(addon_id.clone()),
            source_user: addon_instance.user_id,
            payload: serde_json::json!({
                "addon_id": &addon_id,
                "instance_id": instance_id,
            }),
            timestamp: chrono::Utc::now(),
        });

        // Opróżnij workery puli tego addonu (POMIJAJĄC instancje serwisowe -
        // tych nie wolno wyrwać spod działającego ticka). Workery są wymienne,
        // stan trwały siedzi w scope-keyed storage, nie w pamięci WASM. Zamknij
        // ich połączenia i wywołaj on_stop (best-effort). Licznik puli ustaw na
        // liczbę zachowanych instancji serwisowych.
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
            let keep_len = keep.len();
            *list = keep;
            drop(svc);
            for mut w in drained {
                w.store.data().net_manager.clone().lock().close_all();
                let se = w.language_adapter.export_on_stop();
                if let Ok(f) = w.instance.get_typed_func::<(), i32>(&mut w.store, se) {
                    let _ = f.call(&mut w.store, ());
                }
            }
            let mut totals = self.instance_total.lock();
            if keep_len == 0 {
                totals.remove(&addon_id);
            } else {
                totals.insert(addon_id.clone(), keep_len);
            }
            drop(totals);
            // Workers lent out right now belong to the pool just drained.
            self.end_pool_generation(&addon_id);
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
        Ok(())
    }

    /// Wywoluje narzedzie addonu (dla LLM tool calling).
    /// K4: Minimalizacja czasu trzymania lock - instancja jest wyjmowana z mapy
    /// pod lockiem (krotko), WASM jest wykonywany poza lockiem, potem wkladana z powrotem.
    pub fn call_tool(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: &str,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::User(user_id),
            false,
            AddonCallProvenance::addon(),
            None,
            None,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Runs a panel action (`ui.<panel>.<action>`) for the connection named by
    /// `stamp`: the messages the action renders go to that connection only,
    /// stamped with its intent. Permission checks are those of [`Self::call_tool`].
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
        self.call_tool_inner(
            addon_id,
            tool_name,
            params,
            CallIdentity::User(user_id),
            false,
            AddonCallProvenance::ui(stamp),
            None,
            None,
            CallLimit::deadline(deadline),
        )
    }

    /// [`Self::call_tool`] / [`Self::call_tool_preauthorized`] for a tool an agent
    /// run calls from inside a flow run: the call carries that run (origin, and
    /// its progress sink for the model calls the tool makes) and the
    /// organisation the run acts in, which the worker must belong to.
    #[allow(clippy::too_many_arguments)]
    pub fn call_tool_in_run(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: &str,
        preauthorized: bool,
        parent: crate::flow_engine::dispatchers::ParentRun,
        expected_org: Option<&str>,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::User(user_id),
            preauthorized,
            AddonCallProvenance::nested(parent),
            None,
            expected_org,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Like `call_tool` but skips the per-addon `"llm"` permission check because
    /// the caller already adjudicated it (§3.13 B: the harness raised a grant
    /// card and the operator chose AllowOnce / AllowForRun - neither persists a
    /// grant the checker would see, so the in-line check is bypassed for this
    /// pre-authorized retry). NEVER call without first gating the permission
    /// yourself; the only caller is the harness tool_exec permission path.
    pub fn call_tool_preauthorized(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: &str,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::User(user_id),
            true,
            AddonCallProvenance::addon(),
            None,
            None,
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
    /// `call_tool_preauthorized`.
    pub fn call_tool_system(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            CallIdentity::System,
            true,
            AddonCallProvenance::addon(),
            None,
            None,
            CallLimit::default(),
        )
        .and_then(|result| tool_result_to_json(&result))
    }

    /// Invokes a tool on behalf of an Admin Scheduler job.
    ///
    /// Identity handling is unchanged from `call_tool` / `call_tool_system`: a
    /// job an admin created runs under that user and keeps per-user ACL, a core
    /// auto-job (`user_id = None`) runs as a CR-006 system call. What this entry
    /// point changes is the §2.5 stamp - everything the tool starts inside core
    /// (llm / stt / ingest / document parse) is reported as `scheduler` with the
    /// JOB as the actor, instead of an addon acting on its own initiative.
    pub fn call_tool_scheduled(
        &self,
        addon_id: &str,
        tool_name: &str,
        params: serde_json::Value,
        user_id: Option<&str>,
        job_id: &str,
    ) -> Result<serde_json::Value> {
        let (identity, skip_permission_check) = match user_id {
            Some(uid) => (CallIdentity::User(uid), false),
            None => (CallIdentity::System, true),
        };
        self.call_tool_inner(
            addon_id,
            tool_name,
            tool_params_from_json(&params)?,
            identity,
            skip_permission_check,
            AddonCallProvenance::scheduler(job_id),
            None,
            None,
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
            Some(org_id),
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
        expected_org: Option<&str>,
        limit: CallLimit,
    ) -> Result<tentaflow_sdk_spec::Value> {
        // System calls carry no principal; user calls carry their user_id.
        let acquire_user = match identity {
            CallIdentity::System => None,
            CallIdentity::User(uid) => Some(uid.to_string()),
        };
        let system = matches!(identity, CallIdentity::System);
        // For audit + request JSON, system calls are tagged "system" (clearly a
        // system-originated call, not a real principal); user calls carry the uid.
        let audit_user = match identity {
            CallIdentity::System => "system",
            CallIdentity::User(uid) => uid,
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
            let perm_result = self
                .permission_checker
                .check(addon_id, audit_user, "llm", None);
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
        let (mut addon_instance, ephemeral) =
            self.acquire_instance(addon_id, acquire_user, system, call_provenance)?;

        // The caller checked the addon's organization some time ago; the worker
        // just borrowed is what actually runs, and an addon restarted under
        // another organization in between would touch that organization's data.
        if let Err(error) =
            ensure_worker_org(addon_instance.store.data().org_id.as_deref(), expected_org)
        {
            self.release_instance(addon_id, addon_instance, ephemeral);
            return Err(error);
        }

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
        let interrupted = || limit.interrupt.as_ref().is_some_and(CallInterrupt::is_raised);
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

        let module = self.get_or_compile_module(addon_id)?;
        let permissions = self.load_addon_permissions(addon_id)?;
        let manifest = self.load_addon_manifest(addon_id)?;
        let block_rt_id = manifest
            .runtime
            .clone()
            .unwrap_or_else(|| "wasmtime".to_string());

        let instance_id = format!("block-{}", uuid::Uuid::new_v4());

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
            .with_correlation_id(correlation_id),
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

        let instance = runtime::instantiate(&self.linker, &mut store, &module)?;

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
        let subscribers = self.event_bus.get_subscribers(&event.event_type);

        // Core keeps the payload as JSON; the guest reads one CBOR `EventDelivery`.
        let event_bytes = minicbor::to_vec(tentaflow_sdk_spec::EventDelivery {
            event_type: event.event_type.clone(),
            payload: tentaflow_sdk_spec::protocol::value_json::json_to_value(&event.payload)?,
            source_addon: event.source_addon.clone(),
            source_user: event.source_user.clone(),
            timestamp_ms: event.timestamp.timestamp_millis(),
        })
        .map_err(|e| anyhow::anyhow!("encode EventDelivery: {e}"))?;

        // K5: Zbierz instancje pod lockiem (krotko)
        let mut extracted: Vec<(String, usize, AddonInstance)> = Vec::new();
        {
            let mut instances = self.instances.lock();
            for subscriber in &subscribers {
                if let Some(addon_instances) = instances.get_mut(&subscriber.addon_id) {
                    if let Some(pos) = addon_instances
                        .iter()
                        .position(|i| i.instance_id == subscriber.instance_id)
                    {
                        let inst = addon_instances.remove(pos);
                        extracted.push((subscriber.addon_id.clone(), pos, inst));
                    }
                }
            }
        }
        // Write lock zwolniony - inne watki moga operowac na mapie

        // Wykonaj WASM poza lockiem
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
                            }
                        }
                    }
                }
            }
        }

        // K5: Wloz instancje z powrotem do mapy
        {
            let mut instances = self.instances.lock();
            for (addon_id, _pos, inst) in extracted {
                instances.entry(addon_id).or_default().push(inst);
            }
        }

        self.event_bus.record_delivery(subscribers.len() as u64);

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
    fn get_or_compile_module(&self, addon_id: &str) -> Result<WasmModule> {
        // Sprawdz cache
        if let Some(module) = self.compiled_modules.read().get(addon_id) {
            return Ok(module.clone());
        }

        // Tabela `addon_wasm` jest martwa od pierwszego commita - lifecycle
        // nigdy do niej nie zapisuje. WASM zyje na dysku w wersjonowanym
        // pakiecie: packages/{package_id}/{package_version}/{wasm_file}.
        // Instancja przypina (package_id, package_version) w tabeli `addons`;
        // czytamy je i sciezke wasm z manifestu.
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

        // Kompiluj modul
        let module = runtime::compile_module(&self.engine, &wasm_bytes)?;

        // Zapisz w cache
        self.compiled_modules
            .write()
            .insert(addon_id.to_string(), module.clone());

        Ok(module)
    }

    /// Laduje manifest addonu z DB (z kolumny manifest_json)
    fn load_addon_manifest(&self, addon_id: &str) -> Result<AddonManifest> {
        let conn = self.db.read().unwrap();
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
        let conn = self.db.read().unwrap();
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
            &tentaflow_sdk_spec::ADDON_WIRE_REV.to_string(),
        )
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
  (func (export "tentaflow_wire_rev") (result i32) (i32.const WIRE_REV))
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

    /// [`install`] with another module text.
    pub(crate) fn install_module(db: &DbPool, addon_id: &str, wat: &str) {
        let dir = bundled::package_dir(addon_id, "1.0.0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("addon.wasm"), wat).unwrap();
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
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        deadline_fixture::install(&db, addon_id);
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let manager = AddonManager::new(db.clone(), cipher).expect("addon manager");
        (db, manager)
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
            None,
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
            assert_eq!(manager.instance_total.lock().get("slow"), Some(&1));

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
            assert_eq!(manager.instance_total.lock().get("slow"), None);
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
                .call_panel_open("legacy", "main", 7, Some("user-1".into()), None, None)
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

    /// ABI gate: a module without `tentaflow_wire_rev`, or returning another
    /// revision, is refused on enable and on every start, before `on_start`,
    /// with the stable reason the dashboard localizes; nothing keeps running.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn an_addon_of_another_wire_revision_is_refused() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let rev = tentaflow_sdk_spec::ADDON_WIRE_REV;
            let export = format!("(export \"tentaflow_wire_rev\") (result i32) (i32.const {rev})");
            let good = deadline_fixture::slow_addon_wat();
            assert!(good.contains(&export), "fixture carries the export");
            let missing = good.replace("\"tentaflow_wire_rev\"", "\"wire_rev\"");
            let other = good.replace(
                &export,
                &format!("(export \"tentaflow_wire_rev\") (result i32) (i32.const {})", rev + 1),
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
                    manager.verify_wire_rev(addon).expect_err("refused on enable"),
                    manager.start_addon(addon, None, None).expect_err("refused on start"),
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
            manager.verify_wire_rev("this-rev").expect("same revision passes");
            manager.start_addon("this-rev", None, None).expect("starts");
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
                    Some("user-1".into()),
                    false,
                    AddonCallProvenance::addon(),
                )
                .expect("lend a worker");
            let idle = deadline_fixture::pooled(&manager, "slow").remove(0);
            manager.stop_addon(&idle).expect("stop");
            let fresh = manager.start_addon("slow", None, None).expect("restart");

            manager.release_instance("slow", lent, ephemeral);
            assert_eq!(deadline_fixture::pooled(&manager, "slow"), vec![fresh]);
            assert_eq!(manager.instance_total.lock().get("slow"), Some(&1));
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
                None,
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
            let compiled = native_apps::hooks_for(package).expect("compiled app").manifest;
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
        assert_eq!((plain.tool.as_str(), plain.user_id.as_str()), ("search", "u1"));
        assert_eq!(plain.params, params);
        let keyed = decode(tool_request_bytes("search", params, "u1", Some("req-7")).unwrap());
        assert_eq!(keyed.idempotency_key.as_deref(), Some("req-7"));
        let provenance = AddonCallProvenance::process("req-7");
        assert_eq!(provenance.origin, crate::flow_engine::dispatcher::FlowOrigin::Process);
        assert_eq!(
            provenance.actor_for("any-addon"),
            crate::flow_engine::dispatcher::FlowActor::system_component("req-7")
        );
    }

    #[test]
    fn a_worker_of_another_organization_is_refused() {
        assert!(ensure_worker_org(Some("org-a"), Some("org-a")).is_ok());
        assert!(ensure_worker_org(None, Some(crate::services::org::DEFAULT_ORG_ID)).is_ok());
        assert!(ensure_worker_org(Some("org-b"), Some("org-a")).is_err());
        assert!(ensure_worker_org(None, Some("org-a")).is_err());
        // Callers that make no organization claim keep their behaviour.
        assert!(ensure_worker_org(Some("org-b"), None).is_ok());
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
            panel_id: "main".into(),
            panel_epoch: 3,
            intent: 40,
            kind: ui_session::UiCallKind::Action,
            lane: tentaflow_sdk_spec::protocol::ui::handler::ActionLane::Serial,
            action_id: Some("save".into()),
            ticket: ui_session::LaneTicket::new(),
        });

        state.enter_background(&starter);
        assert_eq!(state.user_id.as_deref(), Some("user-a"));
        assert!(!state.is_system_call);
        assert!(state.call_provenance.ui.is_none());

        // A boot-started service runs its background work as the system ...
        let mut state = worker_state(Some("user-b".to_string()), false);
        state.enter_background(&BackgroundPrincipal::started_for(&None));
        assert_eq!((state.user_id.as_deref(), state.is_system_call), (None, true));

        // ... and a worker with no known starter fails closed, never as a
        // leftover system call.
        let mut state = worker_state(None, true);
        state.enter_background(&BackgroundPrincipal::unknown());
        assert_eq!((state.user_id.as_deref(), state.is_system_call), (None, false));
    }

    /// An `addon.*` block inside a flow run reports the run's origin and marks
    /// the call as nested, so a model call it makes is the run's own: a bus flow
    /// stays a bus call (no bodies anywhere), a chat flow opens no second run.
    #[test]
    fn a_block_inside_a_run_carries_the_runs_origin_and_is_nested() {
        use crate::flow_engine::dispatcher::FlowOrigin;

        for origin in [FlowOrigin::Bus, FlowOrigin::Chat] {
            let provenance =
                AddonCallProvenance::nested(crate::flow_engine::dispatchers::ParentRun::unrecorded(origin));
            assert_eq!(provenance.origin, origin);
            assert!(provenance.parent.is_some());
        }
        assert!(AddonCallProvenance::addon().parent.is_none());
        assert!(AddonCallProvenance::scheduler("job").parent.is_none());
        assert!(AddonCallProvenance::process("req").parent.is_none());
    }
}
