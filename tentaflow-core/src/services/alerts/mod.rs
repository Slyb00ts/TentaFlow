// =============================================================================
// File: services/alerts/mod.rs - what goes wrong on this node, and who is told
//
// Once a minute the node looks at itself: services, other nodes, disks, storage,
// flows, processes and attempts to break in (`watch`). What is wrong is kept in a
// table with the time it began and ended (`store`), so the console can show it.
// Everybody on the administrator's list who asked about that part of the program
// gets a letter, or a program gets it at its web address, when it begins and when
// it is over (`post`).
//
// Every node watches and tells of itself only. A node that is gone cannot, so of
// it the node with the lowest id among those that are left tells.
// =============================================================================

pub mod post;
pub mod recipients;
pub mod store;
pub mod watch;
pub mod words;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::mesh::peer_store::MeshPeerStore;

const TICK: Duration = Duration::from_secs(60);
const MINUTE_MS: i64 = 60_000;

/// The part of the program an alert is about; what people choose from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum About {
    Services,
    Nodes,
    Storage,
    Flows,
    Security,
}

impl About {
    pub const ALL: [Self; 5] = [
        Self::Services,
        Self::Nodes,
        Self::Storage,
        Self::Flows,
        Self::Security,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Services => "services",
            Self::Nodes => "nodes",
            Self::Storage => "storage",
            Self::Flows => "flows",
            Self::Security => "security",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|about| about.as_str() == name)
    }
}

/// What went wrong. The name is the key of its sentence in `words` and stays in
/// the table, so it does not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    ServiceDown,
    ServiceWeak,
    SlaSlow,
    SlaErrors,
    SlaTimeouts,
    SlaCallsWarn,
    SlaCallsLimit,
    SlaFull,
    NodeLost,
    CertificateEnds,
    DiskFull,
    StorageDown,
    StorageQuota,
    DiskTrouble,
    FlowFailed,
    DataOdd,
    ScheduleFailed,
    ScheduleSkipped,
    ScheduleLate,
    ProcessStuck,
    MailStuck,
    GuessingAccount,
    GuessingAddress,
    NewAdministrator,
    CodeTakenOff,
    DataTakenOut,
}

impl Kind {
    pub const ALL: [Self; 26] = [
        Self::ServiceDown,
        Self::ServiceWeak,
        Self::SlaSlow,
        Self::SlaErrors,
        Self::SlaTimeouts,
        Self::SlaCallsWarn,
        Self::SlaCallsLimit,
        Self::SlaFull,
        Self::NodeLost,
        Self::CertificateEnds,
        Self::DiskFull,
        Self::StorageDown,
        Self::StorageQuota,
        Self::DiskTrouble,
        Self::FlowFailed,
        Self::DataOdd,
        Self::ScheduleFailed,
        Self::ScheduleSkipped,
        Self::ScheduleLate,
        Self::ProcessStuck,
        Self::MailStuck,
        Self::GuessingAccount,
        Self::GuessingAddress,
        Self::NewAdministrator,
        Self::CodeTakenOff,
        Self::DataTakenOut,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServiceDown => "service_down",
            Self::ServiceWeak => "service_weak",
            Self::SlaSlow => "sla_slow",
            Self::SlaErrors => "sla_errors",
            Self::SlaTimeouts => "sla_timeouts",
            Self::SlaCallsWarn => "sla_calls_warn",
            Self::SlaCallsLimit => "sla_calls_limit",
            Self::SlaFull => "sla_full",
            Self::NodeLost => "node_lost",
            Self::CertificateEnds => "certificate_ends",
            Self::DiskFull => "disk_full",
            Self::StorageDown => "storage_down",
            Self::StorageQuota => "storage_quota",
            Self::DiskTrouble => "disk_trouble",
            Self::FlowFailed => "flow_failed",
            Self::DataOdd => "data_odd",
            Self::ScheduleFailed => "schedule_failed",
            Self::ScheduleSkipped => "schedule_skipped",
            Self::ScheduleLate => "schedule_late",
            Self::ProcessStuck => "process_stuck",
            Self::MailStuck => "mail_stuck",
            Self::GuessingAccount => "guessing_account",
            Self::GuessingAddress => "guessing_address",
            Self::NewAdministrator => "new_administrator",
            Self::CodeTakenOff => "code_taken_off",
            Self::DataTakenOut => "data_taken_out",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    pub fn about(self) -> About {
        match self {
            Self::ServiceDown
            | Self::ServiceWeak
            | Self::SlaSlow
            | Self::SlaErrors
            | Self::SlaTimeouts
            | Self::SlaCallsWarn
            | Self::SlaCallsLimit
            | Self::SlaFull => About::Services,
            Self::NodeLost | Self::CertificateEnds => About::Nodes,
            Self::DiskFull | Self::StorageDown | Self::StorageQuota | Self::DiskTrouble => {
                About::Storage
            }
            Self::FlowFailed
            | Self::DataOdd
            | Self::ScheduleFailed
            | Self::ScheduleSkipped
            | Self::ScheduleLate
            | Self::ProcessStuck
            | Self::MailStuck => About::Flows,
            Self::GuessingAccount
            | Self::GuessingAddress
            | Self::NewAdministrator
            | Self::CodeTakenOff
            | Self::DataTakenOut => About::Security,
        }
    }

    /// Something that happened, not something that lasts: it has no end to tell of.
    pub fn is_event(self) -> bool {
        matches!(
            self,
            Self::StorageQuota | Self::NewAdministrator | Self::CodeTakenOff | Self::DataTakenOut
        )
    }

    /// For how long it lasts before anybody is told: a service that is being
    /// started again and a node that restarts are no trouble.
    fn patience_ms(self) -> i64 {
        match self {
            Self::ServiceDown | Self::ServiceWeak | Self::StorageDown => MINUTE_MS,
            Self::NodeLost => 5 * MINUTE_MS,
            _ => 0,
        }
    }
}

/// Something wrong right now, or something that has just happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    /// What it is about, by id: with `kind` it says whether two are the same.
    pub subject: String,
    /// The names and numbers of the sentence, and `detail`: what the program
    /// itself said, for whoever repairs it.
    pub params: BTreeMap<String, String>,
}

impl Found {
    pub fn new(kind: Kind, subject: impl Into<String>, params: &[(&str, String)]) -> Self {
        let params = params
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect();
        Self {
            kind,
            subject: subject.into(),
            params,
        }
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.subject)
    }
}

/// The node that watches.
pub struct Watcher {
    pub db: DbPool,
    pub cipher: Arc<SettingsCipher>,
    pub node_id: String,
    pub peers: MeshPeerStore,
    /// Since when something is wrong that has not lasted long enough yet.
    since: HashMap<String, i64>,
}

impl Watcher {
    pub fn new(
        db: DbPool,
        cipher: Arc<SettingsCipher>,
        node_id: String,
        peers: MeshPeerStore,
    ) -> Self {
        Self {
            db,
            cipher,
            node_id,
            peers,
            since: HashMap::new(),
        }
    }

    /// Looks once, and leaves the letters that follow from it in the queue.
    pub fn look(&mut self, now_ms: i64) -> Result<()> {
        let open: HashSet<String> = store::open_keys(&self.db)?.into_iter().collect();
        let seen = watch::all(self, &open, now_ms);
        let changes = self.settle(seen, open, now_ms);
        let recipients = recipients::list(&self.db)?;
        store::write(&self.db, &changes, &recipients, now_ms)?;
        store::forget_old(&self.db, now_ms)
    }

    /// What begins and what is over. A part of the program that could not be
    /// looked at keeps what is known of it.
    fn settle(&mut self, seen: watch::Seen, open: HashSet<String>, now_ms: i64) -> store::Changes {
        let mut there = HashSet::new();
        let mut begins = Vec::new();
        let mut waiting = HashMap::new();
        for found in seen.found {
            let key = found.key();
            if !there.insert(key.clone()) || open.contains(&key) {
                continue;
            }
            let since = self.since.get(&key).copied().unwrap_or(now_ms);
            if now_ms - since >= found.kind.patience_ms() {
                begins.push(store::Begins {
                    found,
                    at_ms: since,
                });
            } else {
                waiting.insert(key, since);
            }
        }
        self.since = waiting;
        let ends = open
            .into_iter()
            .filter(|key| !there.contains(key))
            .filter(|key| {
                let kind = key.split(':').next().and_then(Kind::parse);
                !kind.is_some_and(|kind| seen.unknown.contains(&kind))
            })
            .collect();
        store::Changes {
            begins,
            ends,
            audit_seen: seen.audit_seen,
        }
    }
}

/// Watches until the node stops.
pub fn spawn(watcher: Watcher, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    let (db, cipher, node) = (
        watcher.db.clone(),
        watcher.cipher.clone(),
        words::node_name(),
    );
    let watcher = Arc::new(parking_lot::Mutex::new(watcher));
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = shutdown.changed() => return,
            }
            let looking = watcher.clone();
            let looked = tokio::task::spawn_blocking(move || {
                looking.lock().look(chrono::Utc::now().timestamp_millis())
            });
            match looked.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!("alerts: this node could not be looked at: {e:#}"),
                Err(e) => tracing::error!("alerts: {e}"),
            }
            tokio::select! {
                sent = post::deliver(&db, &cipher, &node, chrono::Utc::now().timestamp_millis()) => {
                    if let Err(e) = sent {
                        tracing::warn!("alerts: the letters were not sent: {e:#}");
                    }
                }
                _ = shutdown.changed() => return,
            }
        }
    });
}

#[cfg(test)]
mod tests;
