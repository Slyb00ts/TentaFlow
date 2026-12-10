// ============ File: mesh_registry.rs - In-memory aggregator of services from all known mesh nodes ============

// Cross-node `services` projection. Local node snapshot zywie obok zdalnych -
// supervisor odswiezza go (krok N7.2) z `services_repo::list_all`, zdalne
// snapshoty docieraja przez `MeshServicesGet`/`Announce`/`Update` (krok N3a).
// Czytelnicy uzywaja `visible_services` / `unique_models` dostac globalny
// widok bez jawnego mergeowania DB-list w call sites.

use std::sync::Arc;
use std::time::Instant;

use arc_swap::ArcSwap;
use dashmap::DashMap;
use parking_lot::RwLock;
use tentaflow_protocol::{ServiceChange, ServiceInfo};

/// R3e (F10): callback wywolywany po kazdej mutacji registry. Router
/// rejestruje tu `rebuild_catalog` zeby peer announce/remove/update odswiezyl
/// publiczny katalog w sub-second zamiast czekac na nastepny tick supervisora.
/// `Send + Sync + 'static` bo mutacje moga lecieć z dowolnego watka mesh
/// pipeline'u.
pub type RegistryChangeCallback = Arc<dyn Fn() + Send + Sync>;

/// Force every advertised service's `node_id` to the transport-authenticated
/// sender. A node only legitimately advertises its OWN services, so the
/// per-service `node_id` is never trusted from the wire: a peer that stamped
/// its snapshot before its identity loaded (empty `node_id`) or embedded a
/// foreign id would otherwise have the resolver mistake a remote-owned model
/// for a local one and dispatch chat to a local supervisor port that means
/// nothing to us. Normalizing at the receive site guarantees the catalog can
/// never hold a service whose `node_id` differs from the peer that announced
/// it. Mirrors `snapshot_builder::project_service_row`, which stamps
/// `node_id = local_node_id` for locally owned rows, and the robot dispatch
/// `normalize_advertised_node_id`. PURE.
pub fn normalize_advertised_service_node_id(
    mut services: Vec<ServiceInfo>,
    sender_node_id: &str,
) -> Vec<ServiceInfo> {
    for svc in &mut services {
        svc.node_id = sender_node_id.to_string();
    }
    services
}

/// Re-own a single incremental change's `ServiceInfo` to the authenticated
/// sender, mirroring `normalize_advertised_service_node_id`. `Removed` carries
/// no `node_id`, so it passes through unchanged.
pub fn normalize_advertised_service_change(
    change: ServiceChange,
    sender_node_id: &str,
) -> ServiceChange {
    match change {
        ServiceChange::Added(mut svc) => {
            svc.node_id = sender_node_id.to_string();
            ServiceChange::Added(svc)
        }
        ServiceChange::Updated(mut svc) => {
            svc.node_id = sender_node_id.to_string();
            ServiceChange::Updated(svc)
        }
        ServiceChange::Removed { service_id } => ServiceChange::Removed { service_id },
    }
}

/// Snapshot kept per remote node: the last full vector of `ServiceInfo`
/// received and the wallclock instant we received it. `last_seen_at` is used
/// only for diagnostics - eviction is driven by explicit `remove_node` calls
/// from the disconnect handler, so the registry never quietly drops a
/// reachable peer's services because of a stale timer.
#[derive(Debug, Clone)]
pub struct RemoteNodeSnapshot {
    pub services: Vec<ServiceInfo>,
    pub last_seen_at: Instant,
}

/// Local node snapshot - populated by the supervisor (krok N7.2) every tick
/// from `services_repo::list_all`. Default is an empty vector with an empty
/// `node_id` so cross-node lookups during boot (before supervisor first tick)
/// return nothing rather than crashing.
#[derive(Debug, Clone, Default)]
pub struct LocalNodeSnapshot {
    pub node_id: String,
    pub services: Vec<ServiceInfo>,
}

/// Unified entry zwracany przez `unique_models`. Sklejony z `ServiceInfo` +
/// `ServiceModelEntry` z konkretnego serwisu, ktory go eksponuje. Kolejnosc
/// pol odpowiada szybkiemu lookup'owi po `model_name`; wlasciciel widoczny
/// w `node_id`/`service_id`.
#[derive(Debug, Clone)]
pub struct UnifiedModelEntry {
    pub model_name: String,
    pub display_name: Option<String>,
    pub service_id: i64,
    pub node_id: String,
    pub engine_id: String,
    pub category: String,
    pub status: String,
    pub transport: String,
    pub endpoint_url: Option<String>,
    pub capabilities: Vec<String>,
    pub context_length: Option<u32>,
    pub quantization: Option<String>,
    pub is_default: bool,
}

/// In-memory aggregator of services advertised by every reachable mesh node
/// plus the local node. Readers (routing, GUI aggregate) operate purely on
/// this struct and never touch the SQLite `services` table directly anymore.
pub struct MeshServicesRegistry {
    /// Local node snapshot. ArcSwap zeby readers byli lock-free; supervisor
    /// publikuje pelen vector na kazdym tick przez `replace_local`.
    local: ArcSwap<LocalNodeSnapshot>,
    /// Per-peer snapshots adwertyzowane przez zaufane nody.
    remote: Arc<DashMap<String, RemoteNodeSnapshot>>,
    /// R3e (F10): callback observer wywolywany po kazdej mutacji. Router
    /// subskrybuje tu `rebuild_catalog` przy `Router::start` zeby peer
    /// announce/remove/update odswiezyl publiczny katalog natychmiast.
    on_change: RwLock<Option<RegistryChangeCallback>>,
}

impl Default for MeshServicesRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl MeshServicesRegistry {
    pub fn new() -> Self {
        Self {
            local: ArcSwap::from_pointee(LocalNodeSnapshot::default()),
            remote: Arc::new(DashMap::new()),
            on_change: RwLock::new(None),
        }
    }

    /// Rejestruje callback wywolywany po kazdej mutacji. Idempotentne - kolejny
    /// `set_on_change` nadpisuje poprzedni; czysci ustawiajac `None`.
    pub fn set_on_change(&self, callback: Option<RegistryChangeCallback>) {
        *self.on_change.write() = callback;
    }

    /// Wywoluje observer, jesli zarejestrowany. Wszystkie mutator-y wolaja
    /// po zmianie. Zostaje cichy gdy callback panicuje - supervisor `tick`
    /// i tak odswiezy katalog w `<5s`.
    fn notify_change(&self) {
        let cb = self.on_change.read().clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    // -------------------------------------------------------------------------
    // Local node
    // -------------------------------------------------------------------------

    /// Replace lokalnego node'a snapshot. Wolany przez supervisor po kazdym
    /// tick'u (full repo dump) oraz przez nawiezujacy snapshot publisher na
    /// startup.
    pub fn replace_local(&self, node_id: String, services: Vec<ServiceInfo>) {
        self.local
            .store(Arc::new(LocalNodeSnapshot { node_id, services }));
        self.notify_change();
    }

    /// Inkrementalna zmiana lokalnego snapshotu (po deploy, pause, delete itp.).
    /// `node_id` musi pasowac do aktualnego `local.node_id` - w przeciwnym
    /// wypadku zmiana jest ignorowana (dispatcher kierowal do remote).
    pub fn apply_local_change(&self, node_id: &str, change: ServiceChange) {
        let current = self.local.load();
        if current.node_id != node_id {
            return;
        }
        let mut services = current.services.clone();
        match change {
            ServiceChange::Added(svc) | ServiceChange::Updated(svc) => {
                if let Some(slot) = services.iter_mut().find(|s| s.id == svc.id) {
                    *slot = svc;
                } else {
                    services.push(svc);
                }
            }
            ServiceChange::Removed { service_id } => {
                services.retain(|s| s.id != service_id);
            }
        }
        self.local.store(Arc::new(LocalNodeSnapshot {
            node_id: current.node_id.clone(),
            services,
        }));
        self.notify_change();
    }

    /// Snapshot lokalnego node'a. Read-only; lock-free dzieki ArcSwap.
    pub fn local(&self) -> Arc<LocalNodeSnapshot> {
        self.local.load_full()
    }

    // -------------------------------------------------------------------------
    // Remote nodes
    // -------------------------------------------------------------------------

    /// Replace the snapshot stored for `node_id`. Used for full-state messages
    /// (`MeshServicesGetResponse`, `MeshServicesAnnounce`). Bumps `last_seen_at`.
    pub fn replace_node(&self, node_id: String, services: Vec<ServiceInfo>) {
        self.remote.insert(
            node_id,
            RemoteNodeSnapshot {
                services,
                last_seen_at: Instant::now(),
            },
        );
        self.notify_change();
    }

    /// Apply an incremental change to `node_id`'s snapshot. If `node_id`
    /// is the local node, deleguje na `apply_local_change`. Dla zdalnych
    /// nodow gdy entry nie istnieje (no prior `replace_node`), `Added`/
    /// `Updated` tworzy nowy entry; `Removed` jest no-op. `last_seen_at`
    /// jest bumpowany za kazdym razem kiedy entry sie zmienia.
    pub fn apply_change(&self, node_id: String, change: ServiceChange) {
        if self.local.load().node_id == node_id {
            self.apply_local_change(&node_id, change);
            return;
        }
        match change {
            ServiceChange::Added(svc) => {
                let mut entry = self
                    .remote
                    .entry(node_id)
                    .or_insert_with(|| RemoteNodeSnapshot {
                        services: Vec::new(),
                        last_seen_at: Instant::now(),
                    });
                // Replace if same id already there (idempotent re-deliver),
                // else append.
                if let Some(slot) = entry.services.iter_mut().find(|s| s.id == svc.id) {
                    *slot = svc;
                } else {
                    entry.services.push(svc);
                }
                entry.last_seen_at = Instant::now();
            }
            ServiceChange::Updated(svc) => {
                let mut entry = self
                    .remote
                    .entry(node_id)
                    .or_insert_with(|| RemoteNodeSnapshot {
                        services: Vec::new(),
                        last_seen_at: Instant::now(),
                    });
                if let Some(slot) = entry.services.iter_mut().find(|s| s.id == svc.id) {
                    *slot = svc;
                } else {
                    entry.services.push(svc);
                }
                entry.last_seen_at = Instant::now();
            }
            ServiceChange::Removed { service_id } => {
                if let Some(mut entry) = self.remote.get_mut(&node_id) {
                    let before = entry.services.len();
                    entry.services.retain(|s| s.id != service_id);
                    if entry.services.len() != before {
                        entry.last_seen_at = Instant::now();
                    }
                }
            }
        }
        self.notify_change();
    }

    /// Drop everything we know about `node_id`. Called from the
    /// `PeerDisconnected` handler so a node going offline disappears from the
    /// aggregate immediately instead of lingering until a stale-timer fires.
    pub fn remove_node(&self, node_id: &str) {
        self.remote.remove(node_id);
        self.notify_change();
    }

    /// Snapshot of all remote nodes' services. Used by the GUI aggregate
    /// (krok N3b) and by tests.
    pub fn all_remote(&self) -> Vec<(String, Vec<ServiceInfo>)> {
        self.remote
            .iter()
            .map(|e| (e.key().clone(), e.value().services.clone()))
            .collect()
    }

    /// Snapshot for a single node, when known. Used by cross-node action
    /// forwarding (krok N3b) to find which peer owns a given service id.
    pub fn for_node(&self, node_id: &str) -> Option<RemoteNodeSnapshot> {
        self.remote.get(node_id).map(|e| e.value().clone())
    }

    /// Find which remote node currently advertises `service_id`. Returns the
    /// first match - within one mesh `(node_id, service_id)` is unique because
    /// the id comes from the owning node's local SQLite rowid.
    pub fn find_node_for_service(&self, service_id: i64) -> Option<String> {
        for entry in self.remote.iter() {
            if entry.value().services.iter().any(|s| s.id == service_id) {
                return Some(entry.key().clone());
            }
        }
        None
    }

    /// Number of remote nodes currently in the registry. Diagnostics only.
    pub fn remote_node_count(&self) -> usize {
        self.remote.len()
    }

    // -------------------------------------------------------------------------
    // Aggregated views (local + remote)
    // -------------------------------------------------------------------------

    /// Wszystkie services widoczne w mesh - local snapshot + kazdy remote
    /// snapshot - zdedupowane po `(node_id, service_id)`. Kolejnosc:
    /// najpierw local, potem remote w kolejnosci iteratora DashMap.
    pub fn visible_services(&self) -> Vec<ServiceInfo> {
        let mut out: Vec<ServiceInfo> = Vec::new();
        let mut seen: std::collections::HashSet<(String, i64)> = std::collections::HashSet::new();
        for svc in &self.local.load().services {
            if seen.insert((svc.node_id.clone(), svc.id)) {
                out.push(svc.clone());
            }
        }
        for entry in self.remote.iter() {
            for svc in &entry.value().services {
                if seen.insert((svc.node_id.clone(), svc.id)) {
                    out.push(svc.clone());
                }
            }
        }
        out
    }

    /// Lista unikalnych modeli dostepnych w mesh, zgrupowana po `model_name`.
    /// Pierwszy znaleziony serwis (local-first) wygrywa kiedy dwa nody
    /// publikuja ten sam `model_name`. Uzywane przez routing (krok N7.3) i
    /// GUI catalog do wystawienia spojnej listy modeli.
    pub fn unique_models(&self) -> Vec<UnifiedModelEntry> {
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut out: Vec<UnifiedModelEntry> = Vec::new();
        for svc in self.visible_services() {
            for model in &svc.models {
                if seen.insert(model.model_name.clone()) {
                    out.push(UnifiedModelEntry {
                        model_name: model.model_name.clone(),
                        display_name: model.display_name.clone(),
                        service_id: svc.id,
                        node_id: svc.node_id.clone(),
                        engine_id: svc.engine_id.clone(),
                        category: svc.category.clone(),
                        status: svc.status.clone(),
                        transport: svc.transport.clone(),
                        endpoint_url: svc.endpoint_url.clone(),
                        capabilities: model.capabilities.clone(),
                        context_length: model.context_length,
                        quantization: model.quantization.clone(),
                        is_default: model.is_default,
                    });
                }
            }
        }
        out
    }

    /// Znajdz wlasciciela serwisu eksponujacego `model_name`. Zwraca pierwszy
    /// dopasowany `node_id` (local-first przez `visible_services` ordering).
    pub fn find_node_for_model(&self, model_name: &str) -> Option<String> {
        self.visible_services()
            .into_iter()
            .find(|s| s.models.iter().any(|m| m.model_name == model_name))
            .map(|s| s.node_id)
    }

    /// Konkretny `ServiceInfo` po `(node_id, service_id)`. Local probowany
    /// jako pierwszy, potem zdalne snapshoty. Zwraca `None` kiedy nic nie
    /// pasuje.
    pub fn find_service(&self, node_id: &str, service_id: i64) -> Option<ServiceInfo> {
        let local = self.local.load();
        if local.node_id == node_id {
            if let Some(s) = local.services.iter().find(|s| s.id == service_id) {
                return Some(s.clone());
            }
        }
        let remote = self.remote.get(node_id)?;
        remote.services.iter().find(|s| s.id == service_id).cloned()
    }
}
