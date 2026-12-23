// =============================================================================
// Plik: addon/permissions.rs
// Opis: PermissionChecker - proaktywny cache uprawnien addonow.
//       Cache jest ZAWSZE pelny - check() nigdy nie trafia do DB.
//       Odswiezanie: co 5 minut w tle + natychmiast po zmianie z UI.
//       Hierarchia (trzystanowy grant_mode allow/deny/inherit):
//         admin bypass > user explicit > group explicit > default > deny.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use arc_swap::{ArcSwap, ArcSwapOption};
use serde::{Deserialize, Serialize};
use tentaflow_sdk_spec::protocol::ui::handler::LocalAction;
use tracing::{debug, error, warn};

use crate::db::DbPool;

// =============================================================================
// Typy uprawnien
// =============================================================================

/// Permission id gating "may a model/agent call this addon's tools" and the
/// addon's own `llm_*` host functions. Addons do not declare it in
/// `[[permission]]`; `sync_manifest_metadata` synthesizes a catalog entry for
/// every addon that exposes at least one `[[tool]]`, so an admin can grant it
/// in the permission matrix. Never granted by default.
pub const LLM_PERMISSION_ID: &str = "llm";

/// Wynik sprawdzenia uprawnienia
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionResult {
    /// Przyznano - uzytkownik ma uprawnienie
    Granted,
    /// Jawnie odmowiono (explicit deny)
    Denied,
    /// Nie skonfigurowano - domyslnie odmowiono
    NotConfigured,
}

impl PermissionResult {
    /// Sprawdza czy uprawnienie zostalo przyznane
    pub fn is_granted(&self) -> bool {
        *self == PermissionResult::Granted
    }
}

// =============================================================================
// Local UI capabilities ([B] §10.3.1)
// =============================================================================

/// Prefix of the catalog permission that approves a local capability for an
/// addon (`ui.local.copy`). Only the addon's DEFAULT row of the matrix
/// (`addon_permission_defaults`) counts: the approval is per addon, so a
/// per-user or per-group row of this permission has no effect.
pub const LOCAL_CAPABILITY_PERMISSION_PREFIX: &str = "ui.local.";

/// Kind of a client-side `LocalAction`, as the manifest declares it and the
/// admin approves it. The manifest and the permission id spell it by name;
/// a UI tree names it by its wire discriminant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalActionKind {
    ShowModal,
    HideModal,
    ToggleSlot,
    SetState,
    DeleteState,
    Toggle,
    Increment,
    Navigate,
    Focus,
    Scroll,
    Copy,
    Confirm,
    Validate,
    Debounce,
    Sequence,
    Conditional,
    Noop,
    ListAdd,
    ListRemove,
    ListMove,
    FlushDebounce,
    ListReplace,
}

impl LocalActionKind {
    pub const ALL: [LocalActionKind; 22] = [
        Self::ShowModal,
        Self::HideModal,
        Self::ToggleSlot,
        Self::SetState,
        Self::DeleteState,
        Self::Toggle,
        Self::Increment,
        Self::Navigate,
        Self::Focus,
        Self::Scroll,
        Self::Copy,
        Self::Confirm,
        Self::Validate,
        Self::Debounce,
        Self::Sequence,
        Self::Conditional,
        Self::Noop,
        Self::ListAdd,
        Self::ListRemove,
        Self::ListMove,
        Self::FlushDebounce,
        Self::ListReplace,
    ];

    /// Manifest and permission-id spelling (`"set_state"`).
    pub fn name(self) -> &'static str {
        match self {
            Self::ShowModal => "show_modal",
            Self::HideModal => "hide_modal",
            Self::ToggleSlot => "toggle_slot",
            Self::SetState => "set_state",
            Self::DeleteState => "delete_state",
            Self::Toggle => "toggle",
            Self::Increment => "increment",
            Self::Navigate => "navigate",
            Self::Focus => "focus",
            Self::Scroll => "scroll",
            Self::Copy => "copy",
            Self::Confirm => "confirm",
            Self::Validate => "validate",
            Self::Debounce => "debounce",
            Self::Sequence => "sequence",
            Self::Conditional => "conditional",
            Self::Noop => "noop",
            Self::ListAdd => "list_add",
            Self::ListRemove => "list_remove",
            Self::ListMove => "list_move",
            Self::FlushDebounce => "flush_debounce",
            Self::ListReplace => "list_replace",
        }
    }

    /// Parses a manifest declaration (`"set_state"`); `None` for anything else.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }

    /// Kind of a wire discriminant (`TreeReport::local_actions`); `None` for
    /// a number this node does not know. The number is resolved through the
    /// spec's pinned variant table, whose names are the manifest spelling.
    pub fn from_discriminant(discriminant: u16) -> Option<Self> {
        LocalAction::META
            .variants
            .iter()
            .find(|v| v.discriminant == discriminant)
            .and_then(|v| Self::from_name(v.name))
    }

    /// Kind of an action. Exhaustive on purpose: a new `LocalAction` variant
    /// must be given a kind (and an approval rule) before Core compiles.
    pub fn of(action: &LocalAction) -> Self {
        match action {
            LocalAction::ShowModal { .. } => Self::ShowModal,
            LocalAction::HideModal { .. } => Self::HideModal,
            LocalAction::ToggleSlot { .. } => Self::ToggleSlot,
            LocalAction::SetState { .. } => Self::SetState,
            LocalAction::DeleteState { .. } => Self::DeleteState,
            LocalAction::Toggle { .. } => Self::Toggle,
            LocalAction::Increment { .. } => Self::Increment,
            LocalAction::Navigate { .. } => Self::Navigate,
            LocalAction::Focus { .. } => Self::Focus,
            LocalAction::Scroll { .. } => Self::Scroll,
            LocalAction::Copy { .. } => Self::Copy,
            LocalAction::Confirm { .. } => Self::Confirm,
            LocalAction::Validate { .. } => Self::Validate,
            LocalAction::Debounce { .. } => Self::Debounce,
            LocalAction::Sequence { .. } => Self::Sequence,
            LocalAction::Conditional { .. } => Self::Conditional,
            LocalAction::Noop => Self::Noop,
            LocalAction::ListAdd { .. } => Self::ListAdd,
            LocalAction::ListRemove { .. } => Self::ListRemove,
            LocalAction::ListMove { .. } => Self::ListMove,
            LocalAction::FlushDebounce => Self::FlushDebounce,
            LocalAction::ListReplace { .. } => Self::ListReplace,
        }
    }

    /// Whether a declared use still needs the admin's approval. `Copy` writes
    /// to the user's clipboard, which the page cannot take back; every other
    /// kind - `Confirm` included, by the owner's decision - only changes the
    /// panel itself and is on once declared.
    pub fn needs_approval(self) -> bool {
        matches!(self, Self::Copy)
    }

    /// Catalog permission id of the approval (`ui.local.copy`).
    pub fn permission_id(self) -> String {
        format!("{LOCAL_CAPABILITY_PERMISSION_PREFIX}{}", self.name())
    }

    /// Name and description of the approval in the admin permission matrix;
    /// `None` for kinds that need no approval.
    pub fn approval_label(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Copy => Some((
                "Kopiowanie do schowka z panelu",
                "Pozwala panelom addonu kopiować tekst do schowka użytkownika bez udziału \
                 serwera. Zgoda dotyczy całego addonu: liczy się wyłącznie wiersz domyślny.",
            )),
            _ => None,
        }
    }
}

/// Kinds an addon may use, given what its manifest declares (`None` = no
/// `[local_capabilities]` table) and whether the admin approved a kind that
/// needs it. Without a declaration every kind that needs no approval is on;
/// a declaration narrows the set to what it lists.
pub fn approved_local_kinds(
    declared: Option<&[LocalActionKind]>,
    admin_approved: impl Fn(LocalActionKind) -> bool,
) -> HashSet<LocalActionKind> {
    match declared {
        None => LocalActionKind::ALL
            .into_iter()
            .filter(|k| !k.needs_approval())
            .collect(),
        Some(kinds) => kinds
            .iter()
            .copied()
            .filter(|k| !k.needs_approval() || admin_approved(*k))
            .collect(),
    }
}

/// Local capabilities `addon_id` may use in its panels, read through the
/// process-wide permission checker. Without a checker, or for an addon the
/// checker has not loaded yet, the addon gets the kinds that need no
/// approval: what needs one (Copy) stays closed until an approval is read.
pub fn approved_local_capabilities(addon_id: &str) -> HashSet<LocalActionKind> {
    global_permission_checker()
        .map(|checker| checker.approved_local_capabilities(addon_id))
        .unwrap_or_else(|| approved_local_kinds(None, |_| false))
}

// =============================================================================
// Klucz cache
// =============================================================================

/// Klucz cache uprawnien
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CacheKey {
    addon_id: String,
    user_id: String,
    permission_type: String,
    resource: String,
}

// =============================================================================
// Interwaly odswiezania
// =============================================================================

/// Interwal odswiezania cache w tle (5 minut)
const BACKGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// How long the rights read last still answer after the database could not be
/// read. A right taken away in that time is not seen, so once it has passed
/// every question is refused until the rights are read again.
pub const LAST_KNOWN_RIGHTS: Duration = Duration::from_secs(60);

/// How often the rights are read again while the database cannot be read.
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

// =============================================================================
// PermissionChecker - proaktywny cache
// =============================================================================

/// Checker uprawnien z proaktywnym cache w pamieci.
/// Cache jest ZAWSZE pelny - check() NIGDY nie trafia do DB.
/// Odswiezanie odbywa sie w tle co 5 minut oraz natychmiast po zmianie z UI.
///
/// Hierarchia sprawdzania (trzystanowy grant_mode: allow/deny/inherit):
/// 1. Admin bypass (rola "admin"/flaga is_admin LUB grupa "admins")
/// 2. User explicit: allow → Granted; deny → Denied; inherit → nastepny poziom
/// 3. Group explicit: dowolna deny → Denied; dowolna allow → Granted; wszystkie inherit → nastepny
/// 4. Default (addon_permission_defaults): allow → Granted; deny → Denied
/// 5. Fallback: Denied (deny-by-default)
pub struct PermissionChecker {
    db: DbPool,
    /// Cache uprawnien: CacheKey → PermissionResult. ArcSwap = lock-free readers,
    /// refresh kopiuje mape i atomowo podmienia (COW).
    cache: ArcSwap<HashMap<CacheKey, PermissionResult>>,
    /// Cache default uprawnien per (addon_id, permission_id) → grant_mode
    defaults_cache: ArcSwap<HashMap<DefaultKey, PermissionResult>>,
    /// Cache listy adminow (user_id)
    admin_cache: ArcSwap<Vec<String>>,
    /// `[local_capabilities]` declarations per installed addon (`None` = the
    /// manifest has no such table). Approvals live in `defaults_cache`.
    local_declarations: ArcSwap<HashMap<String, Option<Vec<LocalActionKind>>>>,
    /// Licznik trafien cache - monitoring
    cache_hits: AtomicU64,
    /// Licznik odpytan - monitoring
    cache_lookups: AtomicU64,
    /// Bumped on every `refresh_addon` - lets a long-lived caller (e.g. an
    /// open bus consumer) detect "my addon's matrix changed" without polling
    /// `check` on a timer. Process-global, not per-addon: cheap and correct
    /// (a caller re-checks its own addon; a bump for a different addon is a
    /// harmless spurious re-check).
    generation: AtomicU64,
    /// Serializes load-then-store across `refresh_all` and `refresh_addon`.
    /// Without it two refreshes each read the DB and the slower one stores an
    /// older snapshot over a newer one (a demoted admin keeps the bypass until
    /// the next background refresh), and `refresh_addon`'s copy of the cache
    /// can drop a concurrent `refresh_all`. Both functions are synchronous, so
    /// the guard is never held across an `.await`. Lock order: this guard
    /// before the DB connection.
    refresh_lock: parking_lot::Mutex<()>,
    /// Since when the rights could not be read, `None` while they can. The
    /// cache is never replaced by a part of the rights: a row that is missing
    /// may be the one that forbids.
    unread_since: ArcSwapOption<Instant>,
    /// Wakes the background refresh when a read failed, so it tries again soon
    /// and not after the whole interval.
    unread: tokio::sync::Notify,
    /// The UI sessions a refresh ends hidden panels on. Every write that can
    /// hide an addon from a user (visibility, `admin_only`, membership, role)
    /// refreshes this checker, so this is the one place such a write reaches
    /// the open panels. Unset (no dashboard served) means nothing to end.
    ui_sessions: OnceLock<Weak<super::ui_session::SessionRegistry>>,
}

/// Klucz cache defaults - poziom (addon, permission), bez user_id.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct DefaultKey {
    addon_id: String,
    permission_id: String,
}

/// What one read of the database gives the checker.
struct Rights {
    entries: HashMap<CacheKey, PermissionResult>,
    defaults: HashMap<DefaultKey, PermissionResult>,
    local_declarations: HashMap<String, Option<Vec<LocalActionKind>>>,
}

/// Process-global handle to the ONE `PermissionChecker` `AddonManager::new`
/// builds and warms (`refresh_all` + the background refresh loop) -
/// plan-app-platform §7 W6's `native_on_enable` needs a checker to build
/// `InstanceBusAuthorizer`, but only ever receives a `NativeAppContext`
/// (db/addon_id/org_id/data_dir), never an `AddonManager` reference:
/// widening that struct for one native app's authorizer would leak a
/// bus-specific concern into every other native app's hook contract. Same
/// shape of problem, same fix as `bus::replication::router::MESH_MANAGER`
/// (`Weak`, `RwLock`, set-on-every-call rather than `OnceLock::set`'s
/// keep-the-first-value-forever semantics - a real requirement here too:
/// many tests build their own throwaway `AddonManager` over their own
/// throwaway db in the SAME process, and a `OnceLock` would pin the very
/// first one's checker as "the" global one for the rest of that process's
/// tests). Every OTHER `PermissionChecker` built elsewhere in this codebase
/// (test fixtures, the LLM/HTTP/storage/events host-function helpers that
/// build their own throwaway instance) is deliberately NOT reachable
/// through this cell - it exists so a lifecycle hook, and a writer of
/// identity rows that holds no `AppState` (`refresh_global_identity`), can
/// reach the SAME warm, cached checker `AppState`/dispatch requests already
/// authorize through, not a second, cold, empty-cache one.
static GLOBAL_PERMISSION_CHECKER: std::sync::OnceLock<
    parking_lot::RwLock<std::sync::Weak<PermissionChecker>>,
> = std::sync::OnceLock::new();

fn global_permission_checker_cell(
) -> &'static parking_lot::RwLock<std::sync::Weak<PermissionChecker>> {
    GLOBAL_PERMISSION_CHECKER.get_or_init(|| parking_lot::RwLock::new(std::sync::Weak::new()))
}

/// Called once from `AddonManager::new`, right after its own checker is
/// built (and, in production, warmed) - before any native app's boot pass
/// can possibly call `native_on_enable`.
pub fn set_global_permission_checker(checker: &Arc<PermissionChecker>) {
    *global_permission_checker_cell().write() = Arc::downgrade(checker);
}

/// `None` means no `AddonManager` has been constructed yet in this process
/// (or the one that was has since been dropped) - `native_on_enable`'s own
/// doc names the fallback for that case.
pub fn global_permission_checker() -> Option<Arc<PermissionChecker>> {
    global_permission_checker_cell().read().upgrade()
}

/// Reloads the process checker after an account, role or group membership
/// changed through a path that holds no `AppState` (replicated identity rows,
/// SSO auto-provisioning). Must run after the write committed: `refresh_all`
/// reads through its own connection.
pub fn refresh_global_identity() {
    if let Some(checker) = global_permission_checker() {
        checker.refresh_all();
    }
}

/// Runs `refresh_all` on the given checker when dropped, so a request that
/// wrote identity rows refreshes the cache on every exit path, including an
/// early `?` after some of its writes already committed.
pub struct RefreshOnDrop<'a> {
    checker: Option<&'a PermissionChecker>,
    members_changed: std::cell::Cell<bool>,
}

impl<'a> RefreshOnDrop<'a> {
    pub fn new(checker: Option<&'a PermissionChecker>) -> Self {
        Self {
            checker,
            members_changed: std::cell::Cell::new(false),
        }
    }

    /// The request committed a change of who belongs to a group. The open pages
    /// of S3 read their rights again as soon as they are told, so they are told
    /// after the refresh: before it they would get the old answer.
    pub fn members_changed(&self) {
        self.members_changed.set(true);
    }
}

impl Drop for RefreshOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(checker) = self.checker {
            checker.refresh_all();
        }
        if self.members_changed.get() {
            crate::db::repository::s3::s3_access_changed();
        }
    }
}

impl PermissionChecker {
    /// Tworzy nowy PermissionChecker z podana baza danych
    pub fn new(db: DbPool) -> Self {
        Self {
            db,
            cache: ArcSwap::from_pointee(HashMap::with_capacity(256)),
            defaults_cache: ArcSwap::from_pointee(HashMap::new()),
            admin_cache: ArcSwap::from_pointee(Vec::new()),
            local_declarations: ArcSwap::from_pointee(HashMap::new()),
            cache_hits: AtomicU64::new(0),
            cache_lookups: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            refresh_lock: parking_lot::Mutex::new(()),
            unread_since: ArcSwapOption::empty(),
            unread: tokio::sync::Notify::new(),
            ui_sessions: OnceLock::new(),
        }
    }

    /// Binds the UI sessions this checker's refreshes end hidden panels on.
    /// A node serves one registry; a second bind keeps the first.
    pub fn attach_ui_sessions(&self, registry: &Arc<super::ui_session::SessionRegistry>) {
        let _ = self.ui_sessions.set(Arc::downgrade(registry));
    }

    /// Ends the panels a refreshed matrix no longer lets their session see,
    /// after the refresh dropped its own connection and lock: the visibility
    /// lookups take a read connection of their own.
    fn unload_hidden_panels(&self, addon: Option<&str>) {
        if let Some(registry) = self.ui_sessions.get().and_then(Weak::upgrade) {
            registry.unload_hidden_panels(&self.db, addon);
        }
    }

    /// Current generation. Bumps on every `refresh_addon` call (any addon -
    /// see the field doc). A caller that cached this value earlier and sees
    /// it change knows its own permission state may be stale.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Whether the cached rights may still answer: they are what the database
    /// says, or the database stopped answering less than `LAST_KNOWN_RIGHTS`
    /// ago.
    fn rights_known(&self) -> bool {
        self.unread_since
            .load()
            .as_ref()
            .is_none_or(|since| since.elapsed() < LAST_KNOWN_RIGHTS)
    }

    fn rights_unread(&self, error: &dyn std::fmt::Display) {
        if self.unread_since.load().is_none() {
            self.unread_since.store(Some(Arc::new(Instant::now())));
            self.unread.notify_one();
            error!(
                "module rights cannot be read, the last known ones answer for {} s: {error}",
                LAST_KNOWN_RIGHTS.as_secs()
            );
        }
        // An open consumer asks again only when the generation moves.
        if !self.rights_known() {
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    /// Sprawdza uprawnienie addonu dla uzytkownika.
    /// ZAWSZE z cache - nigdy nie trafia do DB.
    pub fn check(
        &self,
        addon_id: &str,
        user_id: &str,
        permission_type: &str,
        resource: Option<&str>,
    ) -> PermissionResult {
        self.cache_lookups.fetch_add(1, Ordering::Relaxed);
        if !self.rights_known() {
            return PermissionResult::Denied;
        }

        // 1. Admin bypass - cache adminow (rola admin/is_admin lub grupa admins)
        {
            let admins = self.admin_cache.load();
            if admins.iter().any(|a| a == user_id) {
                self.cache_hits.fetch_add(1, Ordering::Relaxed);
                return PermissionResult::Granted;
            }
        }

        // 2. Sprawdz z cache uprawnien
        let resource_str = resource.unwrap_or("*").to_string();
        let cache_key = CacheKey {
            addon_id: addon_id.to_string(),
            user_id: user_id.to_string(),
            permission_type: permission_type.to_string(),
            resource: resource_str,
        };

        {
            let cache = self.cache.load();
            if let Some(result) = cache.get(&cache_key) {
                self.cache_hits.fetch_add(1, Ordering::Relaxed);
                return *result;
            }
        }

        // Brak wpisu per-user/group - sprawdz default addona
        let default_key = DefaultKey {
            addon_id: addon_id.to_string(),
            permission_id: permission_type.to_string(),
        };
        let defaults = self.defaults_cache.load();
        if let Some(result) = defaults.get(&default_key) {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
            return *result;
        }

        // Brak wpisu per-user, per-group i default - deny-by-default
        PermissionResult::NotConfigured
    }

    /// True gdy `user_id` jest adminem (rola "admin"/is_admin lub grupa
    /// "admins") - ta sama lista, ktorej `check` uzywa do admin bypass.
    /// Pozwala host functions jawnie bramkowac
    /// operacje admin-only (np. edycje wspoldzielonych zasobow org), zamiast
    /// polegac wylacznie na per-user grantach uprawnienia.
    pub fn is_admin(&self, user_id: &str) -> bool {
        self.rights_known() && self.admin_cache.load().iter().any(|a| a == user_id)
    }

    /// Local capabilities `addon_id` may use in its panels: its manifest
    /// declarations, with each kind that needs approval kept only when the
    /// addon's default row of the matrix allows it. From cache, like `check`;
    /// an addon the cache does not know yet (installed since the last
    /// refresh) gets the kinds that need no approval.
    pub fn approved_local_capabilities(&self, addon_id: &str) -> HashSet<LocalActionKind> {
        let declarations = self.local_declarations.load();
        let Some(declared) = declarations.get(addon_id) else {
            return approved_local_kinds(None, |_| false);
        };
        let known = self.rights_known();
        let defaults = self.defaults_cache.load();
        approved_local_kinds(declared.as_deref(), |kind| {
            known
                && defaults.get(&DefaultKey {
                    addon_id: addon_id.to_string(),
                    permission_id: kind.permission_id(),
                }) == Some(&PermissionResult::Granted)
        })
    }

    /// Reloads the whole cache (at start, every 5 minutes and after every
    /// identity or RBAC write), then ends the open panels it hides.
    pub fn refresh_all(&self) {
        if self.reload_all() {
            self.unload_hidden_panels(None);
        }
    }

    fn reload_all(&self) -> bool {
        let _serialized = self.refresh_lock.lock();
        let read = self.read_rights(None);
        let (admins, rights) = match read {
            Ok(read) => read,
            Err(e) => {
                self.rights_unread(&e);
                return false;
            }
        };
        self.unread_since.store(None);

        // Zamien cache atomowo (swap)
        self.admin_cache.store(Arc::new(admins));
        self.cache.store(Arc::new(rights.entries));
        self.defaults_cache.store(Arc::new(rights.defaults));
        self.local_declarations
            .store(Arc::new(rights.local_declarations));

        // `admin_cache` is only ever reloaded here, never in `refresh_addon`
        // - an admin demotion/promotion changes every effective permission
        // (the admin bypass in `check`), so it must bump the same generation
        // counter a per-addon refresh does.
        self.generation.fetch_add(1, Ordering::Release);
        debug!("Cache uprawnien odswiezony (refresh_all)");
        true
    }

    /// Reloads one addon's entries after an edit of its matrix, visibility or
    /// instance row, then ends the open panels of it that the edit hid.
    pub fn refresh_addon(&self, addon_id: &str) {
        // One addon read again does not make up for a change of another one
        // that could not be read.
        if self.unread_since.load().is_some() {
            return self.refresh_all();
        }
        if self.reload_addon(addon_id) {
            self.unload_hidden_panels(Some(addon_id));
        }
    }

    fn reload_addon(&self, addon_id: &str) -> bool {
        let _serialized = self.refresh_lock.lock();
        let rights = match self.read_rights(Some(addon_id)) {
            Ok((_, rights)) => rights,
            Err(e) => {
                self.rights_unread(&e);
                return false;
            }
        };

        // Zaktualizuj wpisy w cache dla tego addonu - COW: kopiuj, zmien, zamien
        let mut new_cache = (**self.cache.load()).clone();
        new_cache.retain(|key, _| key.addon_id != addon_id);
        new_cache.extend(rights.entries);
        self.cache.store(Arc::new(new_cache));

        let mut new_defaults = (**self.defaults_cache.load()).clone();
        new_defaults.retain(|key, _| key.addon_id != addon_id);
        new_defaults.extend(rights.defaults);
        self.defaults_cache.store(Arc::new(new_defaults));

        // An uninstalled addon has no row, so it leaves the map here too.
        let mut new_declarations = (**self.local_declarations.load()).clone();
        new_declarations.remove(addon_id);
        new_declarations.extend(rights.local_declarations);
        self.local_declarations.store(Arc::new(new_declarations));

        self.generation.fetch_add(1, Ordering::Release);
        debug!("Cache uprawnien odswiezony dla addonu '{}'", addon_id);
        true
    }

    /// Uruchom background task odswiezajacy cache co 5 minut, a gdy bazy nie da
    /// sie odczytac - co kilka sekund.
    /// Nie blokuje - dziala w tle jako tokio task.
    pub fn start_background_refresh(self: &Arc<Self>) {
        let checker = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let wait = if checker.unread_since.load().is_none() {
                    BACKGROUND_REFRESH_INTERVAL
                } else {
                    RETRY_INTERVAL
                };
                tokio::select! {
                    _ = tokio::time::sleep(wait) => checker.refresh_all(),
                    _ = checker.unread.notified() => {}
                }
            }
        });
    }

    /// Uniewaznij caly cache (kompatybilnosc wsteczna - wywoluje refresh_all)
    pub fn invalidate_cache(&self) {
        self.refresh_all();
    }

    /// Uniewaznij cache dla konkretnego addonu (kompatybilnosc - wywoluje refresh_addon)
    pub fn invalidate_addon(&self, addon_id: &str) {
        self.refresh_addon(addon_id);
    }

    /// Zwraca statystyki cache (hits, lookups)
    pub fn cache_stats(&self) -> (u64, u64) {
        (
            self.cache_hits.load(Ordering::Relaxed),
            self.cache_lookups.load(Ordering::Relaxed),
        )
    }

    // =========================================================================
    // Metody prywatne - ladowanie z DB
    // =========================================================================

    /// The administrators and the rights of every addon, or of `only`. All of
    /// it or an error: an entry left out could be the one that forbids.
    fn read_rights(&self, only: Option<&str>) -> anyhow::Result<(Vec<String>, Rights)> {
        let conn = self.db.read()?;
        Ok((
            Self::load_admins(&conn)?,
            Rights {
                entries: Self::resolve_permissions(Self::load_entries(&conn, only)?),
                defaults: Self::load_defaults(&conn, only)?,
                local_declarations: Self::load_local_declarations(&conn, only)?,
            },
        ))
    }

    /// Laduje liste user_id adminow z admin-bypass do uprawnien addonow.
    /// Admin = kanoniczna definicja reszty core (`user_accounts.role='admin'`
    /// lub flaga `is_admin`, patrz `dispatch::SessionAuthKind::Admin` i
    /// `auth::acl::UserContext::is_admin`) LUB czlonkostwo w grupie `admins`.
    /// UNION nie zaweza dotychczasowego dostepu grupowego - dodaje adminow po
    /// roli, ktorzy wczesniej nie dostawali bypassu, mimo ze reszta systemu
    /// traktowala ich jako adminow.
    fn load_admins(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
        conn.prepare(
            "SELECT gm.user_id FROM group_members gm \
             JOIN user_groups g ON g.id = gm.group_id \
             WHERE g.name = 'admins' \
             UNION \
             SELECT id FROM user_accounts \
             WHERE is_admin = 1 OR role = 'admin'",
        )?
        .query_map([], |row| row.get(0))?
        .collect()
    }

    /// `[local_capabilities]` declarations of every installed addon, or of
    /// `only` when given. A manifest that no longer parses declares nothing,
    /// so the addon keeps no local capability (fail closed).
    fn load_local_declarations(
        conn: &rusqlite::Connection,
        only: Option<&str>,
    ) -> rusqlite::Result<HashMap<String, Option<Vec<LocalActionKind>>>> {
        let rows: Vec<(String, String)> = conn
            .prepare(
                "SELECT addon_id, manifest_json FROM addons WHERE ?1 IS NULL OR addon_id = ?1",
            )?
            .query_map(rusqlite::params![only], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut map = HashMap::with_capacity(rows.len());
        for (addon_id, manifest) in rows {
            let declared = match crate::addon::lifecycle::local_capabilities_of_manifest(&manifest)
            {
                Ok(declared) => declared,
                Err(e) => {
                    warn!(addon = %addon_id, "local capabilities unreadable: {e}");
                    Some(Vec::new())
                }
            };
            map.insert(addon_id, declared);
        }
        Ok(map)
    }

    /// Laduje defaults (`addon_permission_defaults`) wszystkich addonow albo
    /// tylko `only`.
    fn load_defaults(
        conn: &rusqlite::Connection,
        only: Option<&str>,
    ) -> rusqlite::Result<HashMap<DefaultKey, PermissionResult>> {
        let rows: Vec<(DefaultKey, String)> = conn
            .prepare(
                "SELECT addon_id, permission_id, grant_mode FROM addon_permission_defaults \
                 WHERE ?1 IS NULL OR addon_id = ?1",
            )?
            .query_map(rusqlite::params![only], |row| {
                Ok((
                    DefaultKey {
                        addon_id: row.get(0)?,
                        permission_id: row.get(1)?,
                    },
                    row.get(2)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(key, grant_mode)| match grant_mode.as_str() {
                "allow" => Some((key, PermissionResult::Granted)),
                "deny" => Some((key, PermissionResult::Denied)),
                _ => None,
            })
            .collect())
    }

    /// Pobiera surowe wpisy uprawnien (z kolumny grant_mode) wszystkich addonow
    /// albo tylko `only`: per user, a grupowe rozwiniete na user_id przez
    /// group_members.
    fn load_entries(
        conn: &rusqlite::Connection,
        only: Option<&str>,
    ) -> rusqlite::Result<Vec<RawEntry>> {
        let mut entries = Vec::new();
        for (source, query) in [
            (
                EntrySource::User,
                "SELECT addon_id, subject_id, permission_id, grant_mode \
                 FROM addon_permissions \
                 WHERE subject_type = 'user' AND (?1 IS NULL OR addon_id = ?1)",
            ),
            (
                EntrySource::Group,
                "SELECT ap.addon_id, gm.user_id, ap.permission_id, ap.grant_mode \
                 FROM addon_permissions ap \
                 JOIN group_members gm ON gm.group_id = ap.subject_id \
                 WHERE ap.subject_type = 'group' AND (?1 IS NULL OR ap.addon_id = ?1)",
            ),
        ] {
            for entry in conn
                .prepare(query)?
                .query_map(rusqlite::params![only], |row| {
                    Ok(RawEntry {
                        addon_id: row.get(0)?,
                        user_id: row.get(1)?,
                        permission_id: row.get(2)?,
                        source,
                        grant_mode: row.get(3)?,
                    })
                })?
            {
                entries.push(entry?);
            }
        }
        Ok(entries)
    }

    /// Rozwiazuje hierarchie uprawnien z surowych wpisow.
    /// Priorytet: user deny/allow > group deny > group allow > inherit (pomijamy w cache).
    /// Wpisy 'inherit' NIE sa materializowane w cache - fallback do defaults robi check().
    fn resolve_permissions(raw: Vec<RawEntry>) -> HashMap<CacheKey, PermissionResult> {
        // Grupuj po kluczu
        let mut grouped: HashMap<CacheKey, Vec<&RawEntry>> = HashMap::new();
        for entry in &raw {
            let key = CacheKey {
                addon_id: entry.addon_id.clone(),
                user_id: entry.user_id.clone(),
                permission_type: entry.permission_id.clone(),
                resource: "*".to_string(),
            };
            grouped.entry(key).or_default().push(entry);
        }

        let mut result = HashMap::with_capacity(grouped.len());

        for (key, entries) in grouped {
            // Faza 1: User explicit ma pierwszenstwo
            if let Some(user_entry) = entries.iter().find(|e| e.source == EntrySource::User) {
                match user_entry.grant_mode.as_str() {
                    "allow" => {
                        result.insert(key, PermissionResult::Granted);
                        continue;
                    }
                    "deny" => {
                        result.insert(key, PermissionResult::Denied);
                        continue;
                    }
                    _ => {} // inherit - spadek do grup
                }
            }

            // Faza 2: Group - dowolna deny wygrywa
            let group_entries: Vec<&&RawEntry> = entries
                .iter()
                .filter(|e| e.source == EntrySource::Group)
                .collect();
            if group_entries.iter().any(|e| e.grant_mode == "deny") {
                result.insert(key, PermissionResult::Denied);
                continue;
            }
            if group_entries.iter().any(|e| e.grant_mode == "allow") {
                result.insert(key, PermissionResult::Granted);
                continue;
            }

            // Wszystko inherit - NIE dodawaj do cache, check() spadnie do defaults.
        }

        result
    }
}

/// Zrodlo wpisu uprawnienia - user-level lub group-level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntrySource {
    User,
    Group,
}

/// Surowy wpis z DB przed rozwiazaniem hierarchii
struct RawEntry {
    addon_id: String,
    user_id: String,
    permission_id: String,
    source: EntrySource,
    grant_mode: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Sprawdza czy wzorzec glob pasuje do zasobu.
    /// Obsluguje wzorce: "*" (wszystko), "prefix*" (prefix match), "exact" (dokladne).
    fn pattern_matches(pattern: &str, resource: &str) -> bool {
        if pattern == "*" {
            return true;
        }

        if let Some(prefix) = pattern.strip_suffix('*') {
            return resource.starts_with(prefix);
        }

        // Dokladne dopasowanie
        pattern == resource
    }

    /// Confirm is on once declared (owner decision), Copy only with the
    /// admin's approval; no declaration = every kind that needs none.
    #[test]
    fn approved_local_kinds_follow_declaration_and_approval() {
        use LocalActionKind as K;
        let none = approved_local_kinds(None, |_| true);
        assert!(none.contains(&K::Confirm) && none.contains(&K::SetState));
        assert!(!none.contains(&K::Copy), "an undeclared Copy stays off");
        assert_eq!(none.len(), LocalActionKind::ALL.len() - 1);

        let declared = [K::Confirm, K::Copy];
        assert_eq!(
            approved_local_kinds(Some(&declared), |_| false),
            HashSet::from([K::Confirm])
        );
        assert_eq!(
            approved_local_kinds(Some(&declared), |k| k == K::Copy),
            HashSet::from([K::Confirm, K::Copy])
        );
        assert!(approved_local_kinds(Some(&[]), |_| true).is_empty());
    }

    /// The checker reads declarations from the stored manifest and the
    /// approval from the addon's default row.
    #[test]
    fn checker_approves_copy_only_through_the_default_row() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let manifest = "[addon]\nid = \"clip\"\nname = \"Clip\"\nversion = \"1.0.0\"\n\n\
             [local_capabilities]\ndeclarations = [\"confirm\", \"copy\"]\n";
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, name, version, manifest_json, is_enabled) \
                 VALUES ('clip', 'Clip', '1.0.0', ?1, 1)",
                rusqlite::params![manifest],
            )
            .unwrap();
        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();
        assert_eq!(
            checker.approved_local_capabilities("clip"),
            HashSet::from([LocalActionKind::Confirm])
        );
        // Unknown to the cache: no Copy, the rest of the defaults.
        assert_eq!(
            checker.approved_local_capabilities("missing"),
            approved_local_kinds(None, |_| false)
        );

        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addon_permission_defaults (addon_id, permission_id, grant_mode) \
                 VALUES ('clip', 'ui.local.copy', 'allow')",
                [],
            )
            .unwrap();
        checker.refresh_addon("clip");
        assert_eq!(
            checker.approved_local_capabilities("clip"),
            HashSet::from([LocalActionKind::Confirm, LocalActionKind::Copy])
        );
    }

    /// A read that fails never leaves out an entry that forbids: the rights
    /// read last answer for a minute, then nobody is let in until the rights
    /// are read again.
    #[test]
    fn unreadable_rights_let_nobody_in() {
        let db = create_test_db();
        let barred = insert_test_user(&db, "barred");
        let allowed = insert_test_user(&db, "allowed");
        let admin = insert_test_user(&db, "head");
        let run = |sql: &str| db.write().unwrap().execute_batch(sql).unwrap();
        run(&format!(
            "UPDATE user_accounts SET role = 'admin' WHERE id = '{admin}';
             INSERT INTO addons (addon_id, name, version) VALUES ('clip', 'Clip', '1');
             INSERT INTO addon_permission_defaults (addon_id, permission_id, grant_mode)
                 VALUES ('clip', 'clip.read', 'allow');
             INSERT INTO addon_permissions
                 (addon_id, subject_type, subject_id, permission_id, grant_mode)
                 VALUES ('clip', 'user', '{barred}', 'clip.read', 'deny');"
        ));
        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();
        let may = |user: &str| checker.check("clip", user, "clip.read", None).is_granted();
        assert!(may(&allowed) && may(&admin) && !may(&barred));

        run("ALTER TABLE addon_permissions RENAME TO lost;");
        checker.refresh_addon("clip");
        assert!(!may(&barred), "the prohibition cannot be read");
        checker.refresh_all();
        assert!(!may(&barred), "the prohibition cannot be read");
        assert!(
            may(&allowed),
            "a moment without the database locks nobody out"
        );

        let long_ago = Instant::now().checked_sub(LAST_KNOWN_RIGHTS).unwrap();
        checker.unread_since.store(Some(Arc::new(long_ago)));
        let seen = checker.generation();
        checker.refresh_all();
        assert!(!may(&allowed) && !may(&admin) && !checker.is_admin(&admin));
        assert_ne!(seen, checker.generation(), "open readers ask again");

        run("ALTER TABLE lost RENAME TO addon_permissions;");
        checker.refresh_addon("clip");
        assert!(may(&allowed) && checker.is_admin(&admin) && !may(&barred));
    }

    #[test]
    fn test_pattern_matches() {
        assert!(pattern_matches("*", "anything"));
        assert!(pattern_matches("bielik-*", "bielik-11b"));
        assert!(pattern_matches("bielik-*", "bielik-7b"));
        assert!(!pattern_matches("bielik-*", "llama-70b"));
        assert!(pattern_matches("exact", "exact"));
        assert!(!pattern_matches("exact", "other"));
        assert!(pattern_matches("*.microsoft.com", "*.microsoft.com"));
    }

    // =========================================================================
    // Funkcje pomocnicze - tworzenie in-memory DB z pelnym schematem
    // =========================================================================

    /// Tworzy in-memory DB z migracjami i seedem - prawdziwa baza do testow
    fn create_test_db() -> DbPool {
        crate::db::init(Path::new(":memory:")).expect("Nie udalo sie utworzyc test DB")
    }

    /// Wstawia uzytkownika do bazy testowej, zwraca user_id (UUID)
    fn insert_test_user(db: &DbPool, username: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT INTO user_accounts (id, username, password_hash, display_name) VALUES (?1, ?2, 'hash', ?2)",
            rusqlite::params![id, username],
        ).expect("Nie udalo sie wstawic uzytkownika");
        id
    }

    /// Tworzy grupe i zwraca group_id (UUID)
    fn insert_test_group(db: &DbPool, name: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO user_groups (id, name, description) VALUES (?1, ?2, ?2)",
            rusqlite::params![id, name],
        )
        .expect("Nie udalo sie wstawic grupy");
        conn.query_row(
            "SELECT id FROM user_groups WHERE name = ?1",
            rusqlite::params![name],
            |row| row.get(0),
        )
        .expect("Nie udalo sie pobrac group_id")
    }

    /// Dodaje uzytkownika do grupy
    fn add_user_to_group(db: &DbPool, group_id: &str, user_id: &str) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO group_members (group_id, user_id) VALUES (?1, ?2)",
            rusqlite::params![group_id, user_id],
        )
        .expect("Nie udalo sie dodac uzytkownika do grupy");
    }

    /// Ustawia uprawnienie addonu (per user lub per group) - zapisuje grant_mode.
    /// `grant_mode`: "allow" | "deny" | "inherit". Pole `granted` trzymane spojne dla kompatybilnosci.
    fn set_permission_mode(
        db: &DbPool,
        addon_id: &str,
        subject_type: &str,
        subject_id: &str,
        permission_id: &str,
        grant_mode: &str,
    ) {
        let conn = db.write().unwrap();
        let granted = if grant_mode == "allow" { 1 } else { 0 };
        conn.execute(
            "INSERT INTO addon_permissions (addon_id, subject_type, subject_id, permission_id, granted, grant_mode) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(addon_id, subject_type, subject_id, permission_id) \
             DO UPDATE SET granted = excluded.granted, grant_mode = excluded.grant_mode",
            rusqlite::params![addon_id, subject_type, subject_id, permission_id, granted, grant_mode],
        ).expect("Nie udalo sie ustawic uprawnienia");
    }

    /// Wrapper kompatybilnosciowy dla starych testow - bool granted mapuje na allow/deny.
    fn set_permission(
        db: &DbPool,
        addon_id: &str,
        subject_type: &str,
        subject_id: &str,
        permission_id: &str,
        granted: bool,
    ) {
        let mode = if granted { "allow" } else { "deny" };
        set_permission_mode(db, addon_id, subject_type, subject_id, permission_id, mode);
    }

    /// Ustawia default addona w tabeli addon_permission_defaults.
    fn set_permission_default(db: &DbPool, addon_id: &str, permission_id: &str, grant_mode: &str) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT INTO addon_permission_defaults (addon_id, permission_id, grant_mode) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(addon_id, permission_id) \
             DO UPDATE SET grant_mode = excluded.grant_mode",
            rusqlite::params![addon_id, permission_id, grant_mode],
        )
        .expect("Nie udalo sie ustawic default uprawnienia");
    }

    /// Wstawia surowy wiersz addon_permissions z rozbieznymi wartosciami granted vs grant_mode.
    /// Uzywane do testu weryfikujacego, ze logika CZYTA wylacznie grant_mode.
    fn insert_raw_permission(
        db: &DbPool,
        addon_id: &str,
        subject_type: &str,
        subject_id: &str,
        permission_id: &str,
        granted: i32,
        grant_mode: &str,
    ) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT INTO addon_permissions (addon_id, subject_type, subject_id, permission_id, granted, grant_mode) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(addon_id, subject_type, subject_id, permission_id) \
             DO UPDATE SET granted = excluded.granted, grant_mode = excluded.grant_mode",
            rusqlite::params![addon_id, subject_type, subject_id, permission_id, granted, grant_mode],
        ).expect("Nie udalo sie wstawic surowego wpisu");
    }

    // =========================================================================
    // Test 1: Invalidacja cache uprawnien
    // =========================================================================

    #[test]
    fn permission_cache_invalidation() {
        // Arrange - in-memory DB z uzytkownikiem i uprawnieniem
        let db = create_test_db();
        let user_id = insert_test_user(&db, "test_user_cache");
        let addon_id = "sdk-showcase";

        // Ustaw uprawnienie granted=true per user
        set_permission(&db, addon_id, "user", &user_id, "chat_read", true);

        let checker = PermissionChecker::new(db.clone());
        // Warm-up cache
        checker.refresh_all();

        // Act 1 - sprawdzenie (z cache)
        let result1 = checker.check(addon_id, &user_id, "chat_read", None);

        // Assert 1 - powinno zwrocic Granted
        assert_eq!(
            result1,
            PermissionResult::Granted,
            "Pierwsze sprawdzenie powinno zwrocic Granted"
        );

        // Arrange - zmien uprawnienie na granted=false
        set_permission(&db, addon_id, "user", &user_id, "chat_read", false);

        // Act 2 - sprawdz BEZ invalidacji cache (powinno zwrocic stary wynik z cache)
        let result2 = checker.check(addon_id, &user_id, "chat_read", None);

        // Assert 2 - cache nadal zwraca Granted (stary wynik)
        assert_eq!(
            result2,
            PermissionResult::Granted,
            "Cache powinien zwrocic stary wynik Granted"
        );

        // Act 3 - invaliduj cache i sprawdz ponownie
        checker.invalidate_cache();
        let result3 = checker.check(addon_id, &user_id, "chat_read", None);

        // Assert 3 - teraz powinno zwrocic Denied (granted=false → explicit deny)
        assert_eq!(
            result3,
            PermissionResult::Denied,
            "Po invalidacji cache powinno zwrocic Denied"
        );

        // Assert - statystyki cache: 2 hity (oba sprawdzenia z cache), 3 odpytania
        let (hits, lookups) = checker.cache_stats();
        assert!(
            hits >= 2,
            "Powinny byc przynajmniej 2 cache hity, jest: {}",
            hits
        );
        assert!(
            lookups >= 3,
            "Powinny byc przynajmniej 3 odpytania, jest: {}",
            lookups
        );
    }

    // =========================================================================
    // Test 2: Suma uprawnien z wielu grup (OR)
    // =========================================================================

    #[test]
    fn permission_group_union() {
        // Arrange - DB z 2 grupami, user w obu
        let db = create_test_db();
        let user_id = insert_test_user(&db, "test_user_groups");

        let group_a_id = insert_test_group(&db, "group_a");
        let group_b_id = insert_test_group(&db, "group_b");

        add_user_to_group(&db, &group_a_id, &user_id);
        add_user_to_group(&db, &group_b_id, &user_id);

        // Grupa A: granted=true dla "chat_read"
        set_permission(&db, "teams", "group", &group_a_id, "chat_read", true);
        // Grupa B: brak uprawnien dla "chat_read" (nie ustawiamy nic)

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("teams", &user_id, "chat_read", None);

        // Assert - user powinien miec Granted (suma grup, OR - jedna grupa przyznaje)
        assert_eq!(
            result,
            PermissionResult::Granted,
            "Suma grup powinna dac Granted jesli chociaz jedna grupa przyznaje"
        );
    }

    // =========================================================================
    // Test 3: Admin bypass - admin ma dostep do wszystkiego
    // =========================================================================

    #[test]
    fn permission_admin_bypass() {
        // Arrange - DB z userem w grupie "admins"
        let db = create_test_db();
        let user_id = insert_test_user(&db, "admin_user");

        // Grupa "admins" jest tworzona przez seed - pobierz jej ID
        let admins_group_id = {
            let conn = db.read().unwrap();
            conn.query_row(
                "SELECT id FROM user_groups WHERE name = 'admins'",
                [],
                |row| row.get::<_, String>(0),
            )
            .expect("Grupa 'admins' powinna istniec po seedzie")
        };

        add_user_to_group(&db, &admins_group_id, &user_id);

        // NIE ustawiaj zadnych uprawnien addonu
        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act - sprawdz dowolne uprawnienie
        let result = checker.check("nieistniejacy-addon", &user_id, "cokolwiek", None);

        // Assert - admin bypass powinien przyznac dostep
        assert_eq!(
            result,
            PermissionResult::Granted,
            "Admin powinien miec dostep do wszystkiego bez jawnych uprawnien"
        );
    }

    // =========================================================================
    // Test 4: Brak konfiguracji uprawnien → NotConfigured
    // =========================================================================

    #[test]
    fn permission_not_configured() {
        // Arrange - DB z userem NIE w zadnej grupie, bez uprawnien
        let db = create_test_db();
        let user_id = insert_test_user(&db, "lonely_user");

        // NIE dodawaj do zadnej grupy, NIE ustawiaj uprawnien
        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("sdk-showcase", &user_id, "chat_read", None);

        // Assert - powinno zwrocic NotConfigured (default deny)
        assert_eq!(
            result,
            PermissionResult::NotConfigured,
            "Brak uprawnien powinien dac NotConfigured"
        );
    }

    // =========================================================================
    // Test 5: Wydajnosc cache - 10000 sprawdzen
    // =========================================================================

    #[test]
    fn permission_cache_performance() {
        // Arrange
        let db = create_test_db();
        let user_id = insert_test_user(&db, "perf_user");
        set_permission(&db, "perf-addon", "user", &user_id, "llm", true);

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act - sprawdz 10000 razy
        let start = std::time::Instant::now();
        for _ in 0..10_000 {
            let result = checker.check("perf-addon", &user_id, "llm", None);
            assert_eq!(result, PermissionResult::Granted);
        }
        let elapsed = start.elapsed();

        // Assert - cache powinien byc szybki (zero DB queries)
        let (hits, lookups) = checker.cache_stats();
        assert_eq!(lookups, 10000, "Powinno byc 10000 odpytan");
        assert_eq!(
            hits, 10000,
            "Powinno byc 10000 cache hitow (zero DB queries)"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "10000 sprawdzen powinno zajac < 100ms, zajelo: {:?}",
            elapsed
        );
    }

    // =========================================================================
    // Test 6: Cykl zycia - instalacja i deinstalacja addonu
    // =========================================================================

    #[test]
    fn lifecycle_install_uninstall() {
        // Arrange - tymczasowy katalog z minimalnym addonem
        let tmp_dir = std::env::temp_dir().join(format!("tentaflow_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).expect("Nie udalo sie utworzyc katalogu tymczasowego");

        // Manifest testowy - kanoniczny format
        let manifest_content = r#"
[addon]
id = "test-lifecycle"
version = "1.0.0"
name = "Test Lifecycle"
description = "Lifecycle test addon"
author = "Test"
wasm_file = "addon.wasm"
platforms = []
"#;
        std::fs::write(tmp_dir.join("manifest.toml"), manifest_content)
            .expect("Nie udalo sie zapisac manifestu");

        // An empty module carrying only the wire revision section that every
        // uploaded addon needs.
        const REV_SECTION: &[u8] = b"tentaflow.wire_rev";
        let mut wasm_bytes: Vec<u8> = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
        wasm_bytes.push(0x00);
        wasm_bytes.push((1 + REV_SECTION.len() + 4) as u8);
        wasm_bytes.push(REV_SECTION.len() as u8);
        wasm_bytes.extend_from_slice(REV_SECTION);
        wasm_bytes.extend_from_slice(&tentaflow_sdk_spec::ADDON_WIRE_REV.to_le_bytes());
        std::fs::write(tmp_dir.join("addon.wasm"), &wasm_bytes)
            .expect("Nie udalo sie zapisac WASM");

        let db = create_test_db();

        // Act 1 - instalacja
        let manifest = crate::addon::lifecycle::install(&tmp_dir, &db)
            .expect("Instalacja addonu powinna sie udac");

        // Assert - manifest sparsowany poprawnie
        assert_eq!(manifest.addon_id, "test-lifecycle");
        assert_eq!(manifest.version, "1.0.0");
        assert_eq!(manifest.display_name, "Test Lifecycle");

        // Assert - addon w DB
        let addon = crate::db::repository::get_addon(&db, "test-lifecycle")
            .expect("Blad pobierania addonu")
            .expect("Addon powinien byc w DB po instalacji");
        assert_eq!(addon.addon_id, "test-lifecycle");
        assert_eq!(addon.version, "1.0.0");

        // Arrange - dodaj dane powiazane (uprawnienia, config) zeby sprawdzic czyszczenie
        set_permission(&db, "test-lifecycle", "user", "1", "chat_read", true);
        {
            let conn = db.write().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO addon_config (addon_id, key, value) VALUES ('test-lifecycle', 'test_key', 'test_val')",
                [],
            ).ok();
        }

        // Act 2 - deinstalacja
        crate::addon::lifecycle::uninstall("test-lifecycle", &db)
            .expect("Deinstalacja addonu powinna sie udac");

        // Assert - addon usuniety z DB
        let addon_after = crate::db::repository::get_addon(&db, "test-lifecycle")
            .expect("Blad pobierania addonu");
        assert!(
            addon_after.is_none(),
            "Addon powinien byc usuniety z DB po deinstalacji"
        );

        // Assert - powiazane dane wyczyszczone
        {
            let conn = db.read().unwrap();
            let perm_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM addon_permissions WHERE addon_id = 'test-lifecycle'",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(-1);
            assert_eq!(
                perm_count, 0,
                "Uprawnienia powinny byc wyczyszczone po deinstalacji"
            );

            let config_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM addon_config WHERE addon_id = 'test-lifecycle'",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(-1);
            assert_eq!(
                config_count, 0,
                "Konfiguracja powinna byc wyczyszczona po deinstalacji"
            );
        }

        // Cleanup
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    // =========================================================================
    // Test 7: Invalidacja cache per addon po zmianie uprawnien
    // =========================================================================

    #[test]
    fn permission_invalidate_on_change() {
        // Arrange
        let db = create_test_db();
        let user_id = insert_test_user(&db, "invalidate_user");
        let addon_id = "addon-invalidate-test";

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act 1 - sprawdz uprawnienie (brak konfiguracji → NotConfigured)
        let result1 = checker.check(addon_id, &user_id, "chat_read", None);
        assert_eq!(
            result1,
            PermissionResult::NotConfigured,
            "Brak uprawnien → NotConfigured"
        );

        // Arrange - ustaw uprawnienie granted=true
        set_permission(&db, addon_id, "user", &user_id, "chat_read", true);

        // Act 2 - sprawdz bez invalidacji (cache nie ma wpisu → nadal NotConfigured)
        let result2 = checker.check(addon_id, &user_id, "chat_read", None);
        assert_eq!(
            result2,
            PermissionResult::NotConfigured,
            "Cache powinien zwrocic stary wynik NotConfigured"
        );

        // Act 3 - invaliduj cache dla tego addonu i sprawdz ponownie
        checker.invalidate_addon(addon_id);
        let result3 = checker.check(addon_id, &user_id, "chat_read", None);
        assert_eq!(
            result3,
            PermissionResult::Granted,
            "Po invalidacji powinno zwrocic Granted"
        );

        // Assert - statystyki
        let (hits, lookups) = checker.cache_stats();
        assert!(
            hits >= 1,
            "Powinien byc przynajmniej 1 cache hit, jest: {}",
            hits
        );
        assert!(
            lookups >= 3,
            "Powinny byc przynajmniej 3 odpytania, jest: {}",
            lookups
        );
    }

    // =========================================================================
    // Testy trzystanowego modelu grant_mode (allow/deny/inherit)
    // =========================================================================

    /// Pomocnik: pobiera ID grupy 'admins' utworzonej przez seed.
    fn admins_group_id(db: &DbPool) -> String {
        let conn = db.read().unwrap();
        conn.query_row(
            "SELECT id FROM user_groups WHERE name = 'admins'",
            [],
            |row| row.get::<_, String>(0),
        )
        .expect("Grupa 'admins' powinna istniec po seedzie")
    }

    #[test]
    fn test_permission_checker_admin_bypass_allows() {
        // Arrange - admin user bez zadnych jawnych uprawnien
        let db = create_test_db();
        let user_id = insert_test_user(&db, "admin_bypass_user");
        add_user_to_group(&db, &admins_group_id(&db), &user_id);

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act + Assert - admin dostaje Granted na wszystko
        let result = checker.check("dowolny-addon", &user_id, "dowolne.uprawnienie", None);
        assert_eq!(
            result,
            PermissionResult::Granted,
            "Admin powinien dostac Granted"
        );
    }

    #[test]
    fn test_permission_checker_admin_bypass_by_role() {
        // Admin po roli `user_accounts.role='admin'`, BEZ czlonkostwa w grupie
        // 'admins' - dostaje bypass tak samo jak reszta core (SessionAuthKind).
        let db = create_test_db();
        let user_id = insert_test_user(&db, "role_admin_user");
        {
            let conn = db.write().unwrap();
            conn.execute(
                "UPDATE user_accounts SET role = 'admin' WHERE id = ?1",
                rusqlite::params![user_id],
            )
            .expect("ustaw role admin");
        }

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        assert_eq!(
            checker.check("dowolny-addon", &user_id, "dowolne.uprawnienie", None),
            PermissionResult::Granted,
            "Admin po roli (spoza grupy 'admins') powinien dostac bypass"
        );
        assert!(
            checker.is_admin(&user_id),
            "is_admin musi tez uwzgledniac role admin"
        );
    }

    #[test]
    fn test_permission_checker_admin_bypass_by_is_admin_flag() {
        // Flaga `is_admin=1` (rola moze zostac 'user') tez daje bypass - parytet
        // z derywacja sesji w dashboard/server (`is_admin || role=='admin'`).
        let db = create_test_db();
        let user_id = insert_test_user(&db, "flag_admin_user");
        {
            let conn = db.write().unwrap();
            conn.execute(
                "UPDATE user_accounts SET is_admin = 1 WHERE id = ?1",
                rusqlite::params![user_id],
            )
            .expect("ustaw is_admin");
        }

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        assert_eq!(
            checker.check("dowolny-addon", &user_id, "dowolne.uprawnienie", None),
            PermissionResult::Granted,
            "User z is_admin=1 powinien dostac bypass"
        );
    }

    #[test]
    fn test_permission_checker_non_admin_no_bypass() {
        // Zwykly user (role='user', is_admin=0, poza grupa) NIE dostaje bypassu -
        // fix nie moze rozszerzyc admina na wszystkich.
        let db = create_test_db();
        let user_id = insert_test_user(&db, "plain_user");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        assert_eq!(
            checker.check("dowolny-addon", &user_id, "dowolne.uprawnienie", None),
            PermissionResult::NotConfigured,
            "Zwykly user nie moze dostac admin bypass"
        );
        assert!(!checker.is_admin(&user_id));
    }

    #[test]
    fn test_permission_checker_user_allow_wins() {
        // Arrange - user-level allow na konkretne uprawnienie
        let db = create_test_db();
        let user_id = insert_test_user(&db, "user_allow_user");
        set_permission_mode(&db, "addon-x", "user", &user_id, "x.y", "allow");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("addon-x", &user_id, "x.y", None);

        // Assert
        assert_eq!(
            result,
            PermissionResult::Granted,
            "User allow powinien dac Granted"
        );
    }

    #[test]
    fn test_permission_checker_user_deny_overrides_group_allow() {
        // Arrange - user deny wygrywa z group allow
        let db = create_test_db();
        let user_id = insert_test_user(&db, "user_deny_over_group");
        let group_id = insert_test_group(&db, "grupa_pozwalajaca");
        add_user_to_group(&db, &group_id, &user_id);

        set_permission_mode(&db, "addon-x", "group", &group_id, "x.y", "allow");
        set_permission_mode(&db, "addon-x", "user", &user_id, "x.y", "deny");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("addon-x", &user_id, "x.y", None);

        // Assert
        assert_eq!(
            result,
            PermissionResult::Denied,
            "User deny ma priorytet nad group allow"
        );
    }

    #[test]
    fn test_permission_checker_group_deny_overrides_group_allow() {
        // Arrange - user w dwoch grupach: jedna deny, druga allow
        let db = create_test_db();
        let user_id = insert_test_user(&db, "two_groups_user");
        let g_allow = insert_test_group(&db, "grupa_allow");
        let g_deny = insert_test_group(&db, "grupa_deny");
        add_user_to_group(&db, &g_allow, &user_id);
        add_user_to_group(&db, &g_deny, &user_id);

        set_permission_mode(&db, "addon-x", "group", &g_allow, "x.y", "allow");
        set_permission_mode(&db, "addon-x", "group", &g_deny, "x.y", "deny");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("addon-x", &user_id, "x.y", None);

        // Assert
        assert_eq!(
            result,
            PermissionResult::Denied,
            "W grupach deny wygrywa z allow"
        );
    }

    #[test]
    fn test_permission_checker_inherit_falls_through_to_default() {
        // Arrange - user ma grant_mode='inherit', default='allow'
        let db = create_test_db();
        let user_id = insert_test_user(&db, "inherit_user");
        set_permission_mode(&db, "addon-x", "user", &user_id, "x.y", "inherit");
        set_permission_default(&db, "addon-x", "x.y", "allow");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("addon-x", &user_id, "x.y", None);

        // Assert
        assert_eq!(
            result,
            PermissionResult::Granted,
            "Inherit powinno spasc do default allow"
        );
    }

    #[test]
    fn test_permission_checker_default_deny_fallback() {
        // Arrange - nic nie skonfigurowane dla tego addona/uprawnienia
        let db = create_test_db();
        let user_id = insert_test_user(&db, "no_config_user");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("addon-nieskonfigurowany", &user_id, "x.y", None);

        // Assert - deny-by-default (NotConfigured)
        assert_eq!(
            result,
            PermissionResult::NotConfigured,
            "Brak konfiguracji → NotConfigured (deny)"
        );
        assert!(!result.is_granted(), "NotConfigured NIE jest granted");
    }

    #[test]
    fn test_permission_checker_reads_grant_mode_not_granted() {
        // Arrange - wiersz z niespojnymi wartosciami: granted=1 (stare), grant_mode='deny' (nowe).
        // Nowy checker MUSI czytac z grant_mode.
        let db = create_test_db();
        let user_id = insert_test_user(&db, "mismatch_user");
        insert_raw_permission(&db, "addon-mismatch", "user", &user_id, "x.y", 1, "deny");

        let checker = PermissionChecker::new(db.clone());
        checker.refresh_all();

        // Act
        let result = checker.check("addon-mismatch", &user_id, "x.y", None);

        // Assert - czyta grant_mode='deny', ignoruje stare granted=1
        assert_eq!(
            result,
            PermissionResult::Denied,
            "Checker musi czytac grant_mode, nie granted"
        );
    }
}
