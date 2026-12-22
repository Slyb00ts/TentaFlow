// =============================================================================
// File: bus/native/data_dir.rs - the identity of an instance's data directory
// =============================================================================
//
// A copy that starts on an empty directory remembers neither its records nor
// its votes, and a node that leads a partition of its own replicates that
// emptiness. A volume that is not mounted looks exactly like one. So, as for
// the volume of TentaS3 (owner decision P14), the first start writes an
// identity file beside the logs and keeps its id in `tentaflow.db`, and every
// later start compares the two before it opens or creates anything in the
// directory. There is no way to start on an empty directory on purpose: a disk
// gone for good means a new node (`docs/BUS_TRWALOSC_ZAPISU_ADMIN.md`).

use std::io::Write;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

use crate::addon::native_apps::NativeAppContext;
use crate::db::repository;

const FORMAT: u32 = 1;

/// In `log/`, so that it goes with the logs whichever of the two directories
/// the volume is mounted on.
const IDENTITY_FILE: &str = "_identity.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    format: u32,
    id: String,
    instance_id: String,
    /// Empty where the node had none when the file was written.
    node_id: String,
    created_ms: i64,
}

/// What `tentaflow.db` remembers about the directory. A setting of this node
/// alone (`repository::is_shared_setting_key`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Memory {
    /// The first start is about to write the file; until it has, its absence
    /// says nothing.
    Starting { id: String },
    /// The file is there, or the directory is not the right one.
    InUse { id: String },
    /// An installation from before the file was started without its logs: they
    /// have to come back first.
    Expected,
}

/// The directory of one instance on this node.
pub(super) struct DataDir<'a> {
    ctx: &'a NativeAppContext<'a>,
    /// `None`: no sync runtime in this process (single-node tooling, tests).
    node_id: Option<String>,
    /// The content database the install creates, long before the first start.
    content_db: Option<PathBuf>,
}

impl<'a> DataDir<'a> {
    pub(super) fn new(
        ctx: &'a NativeAppContext<'a>,
        node_id: Option<String>,
        content_db: Option<PathBuf>,
    ) -> Self {
        Self {
            ctx,
            node_id,
            content_db,
        }
    }

    fn log_dir(&self) -> PathBuf {
        self.ctx.data_dir.join("log")
    }

    fn file(&self) -> PathBuf {
        self.log_dir().join(IDENTITY_FILE)
    }

    /// Refuses a directory that is not the one this instance keeps its logs
    /// in. Creates nothing.
    pub(super) fn check(&self) -> Result<()> {
        self.recognise().map(|_| ())
    }

    /// `check`, and from then on this directory is the one. Called before the
    /// engine creates anything in it.
    pub(super) fn claim(&self) -> Result<()> {
        let (held, memory) = self.recognise()?;
        let id = match (held, memory) {
            (Some(held), Some(Memory::InUse { .. })) => {
                tracing::debug!(id = %held.id, "bus data directory recognised");
                return Ok(());
            }
            (Some(held), _) => held.id,
            (None, memory) => {
                let id = match memory {
                    Some(Memory::Starting { id }) => id,
                    _ => uuid::Uuid::new_v4().simple().to_string(),
                };
                self.remember(&Memory::Starting { id: id.clone() })?;
                self.write(&id)?;
                id
            }
        };
        self.remember(&Memory::InUse { id })
    }

    /// The identity file and the memory of it, when they allow a start.
    fn recognise(&self) -> Result<(Option<Identity>, Option<Memory>)> {
        let held = self.read()?;
        let memory = self.memory()?;
        match (&held, &memory) {
            (Some(held), Some(Memory::InUse { id } | Memory::Starting { id })) => {
                if held.id != *id {
                    return Err(self.refusal(&self.belongs_to(held)));
                }
            }
            (Some(held), None | Some(Memory::Expected)) => {
                let same_node = self
                    .node_id
                    .as_ref()
                    .is_none_or(|node| held.node_id.is_empty() || held.node_id == *node);
                if held.instance_id != self.ctx.addon_id || !same_node {
                    return Err(self.refusal(&self.belongs_to(held)));
                }
            }
            (None, Some(Memory::InUse { .. })) => {
                return Err(self.refusal(&format!("{} is missing", self.file().display())));
            }
            (None, Some(Memory::Starting { .. })) => {}
            (None, Some(Memory::Expected)) => {
                if !self.holds_logs()? {
                    return Err(self.no_logs());
                }
            }
            (None, None) => {
                if !self.holds_logs()? && self.ran_before()? {
                    // Remembered: what speaks for it now may change.
                    self.remember(&Memory::Expected)?;
                    return Err(self.no_logs());
                }
            }
        }
        Ok((held, memory))
    }

    fn belongs_to(&self, held: &Identity) -> String {
        format!(
            "{} names another directory (instance '{}', node '{}')",
            self.file().display(),
            held.instance_id,
            held.node_id
        )
    }

    fn no_logs(&self) -> anyhow::Error {
        self.refusal(&format!(
            "{} holds no bus data, although this node keeps partitions of the instance",
            self.log_dir().display()
        ))
    }

    /// What the administrator reads, whatever was found.
    fn refusal(&self, found: &str) -> anyhow::Error {
        anyhow!(
            "TentaBus was not started on this node: its data directory {} is empty or belongs \
             to something else. The volume with its data is probably not mounted. Checked: \
             {found}. Nothing was created in the directory. Make the data available again, then \
             restart the node or turn the instance off and on",
            self.ctx.data_dir.display()
        )
    }

    /// The engine keeps its own store there from its first start on.
    fn holds_logs(&self) -> Result<bool> {
        let meta = self.log_dir().join("_meta");
        meta.try_exists()
            .map_err(|e| self.refusal(&format!("{} cannot be read: {e}", meta.display())))
    }

    /// Whether this node kept partitions here before identity files. The
    /// ledger alone does not say so: it may name a node that has not started
    /// the instance yet. That node either has no status of it, or one that
    /// tells of failed starts only, or still has the install's content database
    /// and no log directory.
    fn ran_before(&self) -> Result<bool> {
        let (db, instance) = (self.ctx.db, self.ctx.addon_id);
        let status = crate::addon::native_apps::read_node_status(db, instance)?;
        if status.is_none_or(|row| row.never_ready || row.status == "unsupported") {
            return Ok(false);
        }
        let only_installed =
            self.content_db.as_ref().is_some_and(|file| file.exists()) && !self.log_dir().exists();
        if only_installed {
            return Ok(false);
        }
        let named = match &self.node_id {
            Some(node) => !repository::bus_assignment_list_for_node(db, instance, node)?.is_empty(),
            None => false,
        };
        // Without a mesh the topics have no placement: they are all here.
        Ok(named
            || (repository::bus_assignment_list_for_instance(db, instance)?.is_empty()
                && super::count_core_rows(db, "bus_topics", instance)? > 0))
    }

    /// `None` when there is no such file. One that cannot be read or decoded
    /// is not a missing one.
    fn read(&self) -> Result<Option<Identity>> {
        let file = self.file();
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(self.refusal(&format!("{} cannot be read: {e}", file.display())));
            }
        };
        let held: Identity = serde_json::from_slice(&bytes).map_err(|e| {
            self.refusal(&format!("{} is not an identity file: {e}", file.display()))
        })?;
        if held.format > FORMAT {
            return Err(self.refusal(&format!(
                "{} was written by a newer version (format {})",
                file.display(),
                held.format
            )));
        }
        Ok(Some(held))
    }

    fn write(&self, id: &str) -> Result<()> {
        let identity = Identity {
            format: FORMAT,
            id: id.to_string(),
            instance_id: self.ctx.addon_id.to_string(),
            node_id: self.node_id.clone().unwrap_or_default(),
            created_ms: super::now_ms(),
        };
        let (dir, file) = (self.log_dir(), self.file());
        let place = || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            let tmp = dir.join(format!("{IDENTITY_FILE}.tmp"));
            let mut out = std::fs::File::create(&tmp)?;
            out.write_all(&serde_json::to_vec_pretty(&identity)?)?;
            out.sync_all()?;
            std::fs::rename(&tmp, &file)?;
            #[cfg(unix)]
            for dir in [&dir, &self.ctx.data_dir] {
                std::fs::File::open(dir)?.sync_all()?;
            }
            Ok(())
        };
        place().with_context(|| format!("writing {}", file.display()))
    }

    fn memory(&self) -> Result<Option<Memory>> {
        let key = memory_key(self.ctx.addon_id);
        repository::get_setting(self.ctx.db, &key)?
            .map(|value| serde_json::from_str(&value).with_context(|| format!("setting {key}")))
            .transpose()
    }

    fn remember(&self, memory: &Memory) -> Result<()> {
        let key = memory_key(self.ctx.addon_id);
        repository::set_setting(self.ctx.db, &key, &serde_json::to_string(memory)?)
    }
}

fn memory_key(instance_id: &str) -> String {
    format!("bus.data_dir:{instance_id}")
}

/// The instance is removed from this node together with its directory.
pub(super) fn forget(db: &crate::db::DbPool, instance_id: &str) -> Result<()> {
    repository::delete_setting(db, &memory_key(instance_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::native_apps::record_node_status;
    use crate::db::DbPool;

    const INSTANCE: &str = "tentabus-00000001";
    const NODE: &str = "node-a";

    /// An instance on a node of its own, with a directory that stands for the
    /// mounted volume.
    struct Install {
        db: DbPool,
        tmp: tempfile::TempDir,
    }

    impl Install {
        fn new() -> Self {
            Self {
                db: super::super::tests::test_db(),
                tmp: tempfile::tempdir().expect("tempdir"),
            }
        }

        fn dir(&self) -> PathBuf {
            self.tmp.path().join("data")
        }

        fn with<T>(&self, run: impl FnOnce(&DataDir<'_>) -> T) -> T {
            std::fs::create_dir_all(self.dir()).expect("the platform creates the directory");
            let ctx = NativeAppContext {
                db: &self.db,
                addon_id: INSTANCE,
                org_id: "default",
                data_dir: self.dir(),
            };
            let content_db = Some(self.dir().join("tentabus.db"));
            run(&DataDir::new(&ctx, Some(NODE.to_string()), content_db))
        }

        fn check(&self) -> Result<()> {
            self.with(|dir| dir.check())
        }

        fn claim(&self) -> Result<()> {
            self.with(|dir| dir.claim())
        }

        fn memory(&self) -> Option<Memory> {
            self.with(|dir| dir.memory()).expect("memory")
        }

        /// What the engine leaves behind.
        fn run(&self) {
            std::fs::create_dir_all(self.dir().join("log/_meta")).expect("the engine's store");
        }

        fn unmount(&self) {
            std::fs::rename(self.dir(), self.tmp.path().join("volume")).expect("unmount");
            std::fs::create_dir(self.dir()).expect("the mount point");
        }

        fn mount(&self) {
            std::fs::remove_dir(self.dir()).expect("an untouched mount point");
            std::fs::rename(self.tmp.path().join("volume"), self.dir()).expect("mount");
        }

        /// The ledger names this node for one partition.
        fn placed(&self) {
            let conn = self.db.write().expect("db");
            conn.execute(
                "INSERT INTO bus_partition_assignments
                     (instance_id, org_id, topic, partition, leader_node_id, replicas, isr,
                      leader_epoch, environment, updated_at_ms)
                 VALUES (?1, 'org', 'orders', 0, ?2, ?3, ?3, 1, 'prod', 0)",
                rusqlite::params![INSTANCE, NODE, format!("[\"{NODE}\"]")],
            )
            .expect("a placement");
        }
    }

    fn assert_refused(outcome: Result<()>, install: &Install, what: &str) {
        let text = outcome.expect_err(what).to_string();
        let dir = install.dir().display().to_string();
        assert!(text.contains(&dir), "{what}: {text}");
        assert!(text.contains("probably not mounted"), "{what}: {text}");
    }

    #[test]
    fn a_later_start_needs_the_directory_of_the_first() {
        let install = Install::new();
        install.check().expect("a fresh installation");
        assert!(install.memory().is_none(), "a check claims nothing");
        install.claim().expect("the first start");
        install.run();
        install.claim().expect("a restart");

        install.unmount();
        for _ in 0..2 {
            assert_refused(install.check(), &install, "an empty directory");
            assert_refused(install.claim(), &install, "an empty directory");
        }
        let left = std::fs::read_dir(install.dir()).expect("the mount point");
        assert_eq!(left.count(), 0, "something was created");
        install.mount();
        install.claim().expect("the volume is back");

        let file = install.dir().join("log").join(IDENTITY_FILE);
        let own = std::fs::read(&file).expect("the identity");
        let mut other: Identity = serde_json::from_slice(&own).expect("json");
        other.id = "another".to_string();
        let other = serde_json::to_vec(&other).expect("json");
        for (what, bytes) in [
            ("garbage", b"garbage".to_vec()),
            ("an empty file", Vec::new()),
            ("another directory of the same instance", other),
        ] {
            std::fs::write(&file, bytes).expect("write");
            assert_refused(install.claim(), &install, what);
        }
        std::fs::remove_file(&file).expect("remove");
        assert_refused(install.claim(), &install, "logs without the file");
        std::fs::create_dir(&file).expect("in its place");
        assert_refused(install.claim(), &install, "a file that cannot be read");
        std::fs::remove_dir(&file).expect("remove");
        std::fs::write(&file, own).expect("write");
        install.claim().expect("the file is back");
    }

    /// The log directory alone may be the volume.
    #[test]
    fn a_log_volume_that_is_not_mounted_is_noticed() {
        let install = Install::new();
        install.claim().expect("the first start");
        install.run();
        std::fs::write(install.dir().join("tentabus.db"), b"db").expect("write");
        let log = install.dir().join("log");
        std::fs::rename(&log, install.tmp.path().join("volume")).expect("unmount");
        std::fs::create_dir(&log).expect("the mount point");
        assert_refused(install.claim(), &install, "an empty log directory");
        assert_eq!(std::fs::read_dir(&log).expect("read").count(), 0);
    }

    #[test]
    fn an_installation_from_before_the_file_gets_one() {
        let install = Install::new();
        record_node_status(&install.db, INSTANCE, "ready", "");
        install.placed();
        install.with(|_| ());
        install.run();
        install.claim().expect("an upgrade");
        assert!(matches!(install.memory(), Some(Memory::InUse { .. })));
        install.unmount();
        assert_refused(install.claim(), &install, "the volume is gone later");
    }

    /// An upgrade on a node whose volume is not mounted does not pass for a
    /// fresh installation, then or after the ledger forgets the node.
    #[test]
    fn an_upgrade_without_the_volume_is_not_a_fresh_installation() {
        let install = Install::new();
        record_node_status(&install.db, INSTANCE, "ready", "");
        install.placed();
        install.with(|_| ());
        install.run();
        install.unmount();
        assert_refused(install.check(), &install, "the volume is not mounted");
        let conn = install.db.write().expect("db");
        conn.execute("DELETE FROM bus_partition_assignments", [])
            .expect("delete");
        drop(conn);
        assert_refused(install.claim(), &install, "remembered");
        assert_eq!(
            std::fs::read_dir(install.dir()).expect("read").count(),
            0,
            "something was created"
        );
        install.mount();
        install.claim().expect("the volume is back");
        install.claim().expect("a restart");
    }

    /// The ledger may place a copy on a node before that node ever started the
    /// instance.
    #[test]
    fn a_node_that_never_ran_the_instance_starts_it() {
        let joined = Install::new();
        joined.placed();
        joined
            .claim()
            .expect("the first start of a node that joined");

        let installed = Install::new();
        record_node_status(&installed.db, INSTANCE, "ready", "");
        installed.placed();
        installed
            .with(|dir| std::fs::write(dir.ctx.data_dir.join("tentabus.db"), b"db"))
            .expect("the install's database");
        installed.claim().expect("installed and never turned on");
    }

    /// What made the first start fail is gone, and no volume is missing.
    #[test]
    fn a_first_start_that_failed_is_still_the_first() {
        for failures in [
            &["init_error"][..],
            &["init_error", "init_error"],
            &["unsupported", "init_error"],
        ] {
            let install = Install::new();
            for status in failures {
                record_node_status(&install.db, INSTANCE, status, "data dir");
            }
            install.placed();
            install.check().expect("nothing ran here");
            install.claim().expect("the first start");
            install.run();
            install.unmount();
            assert_refused(install.claim(), &install, "the volume is gone later");
        }

        let upgraded = Install::new();
        record_node_status(&upgraded.db, INSTANCE, "ready", "");
        for _ in 0..2 {
            record_node_status(&upgraded.db, INSTANCE, "init_error", "data dir");
        }
        upgraded.placed();
        assert_refused(upgraded.check(), &upgraded, "it ran before it failed");
    }

    #[test]
    fn a_first_start_cut_short_is_finished_by_the_next() {
        let install = Install::new();
        record_node_status(&install.db, INSTANCE, "ready", "");
        install.placed();
        let starting = Memory::Starting {
            id: "first".to_string(),
        };
        install.with(|dir| {
            dir.remember(&starting).expect("remember");
            std::fs::create_dir_all(dir.log_dir()).expect("log");
        });
        install.claim().expect("no file yet");
        let id = "first".to_string();
        assert_eq!(install.memory(), Some(Memory::InUse { id }));

        // The file made it to the disk and the memory of it did not.
        forget(&install.db, INSTANCE).expect("forget");
        install.claim().expect("its own file");
        assert!(matches!(install.memory(), Some(Memory::InUse { id }) if id == "first"));
    }

    #[test]
    fn a_directory_of_another_instance_or_node_is_refused() {
        let install = Install::new();
        install.claim().expect("the first start");
        let file = install.dir().join("log").join(IDENTITY_FILE);
        let own: Identity =
            serde_json::from_slice(&std::fs::read(&file).expect("read")).expect("json");
        forget(&install.db, INSTANCE).expect("no memory of it");
        for (instance, node) in [("tentabus-00000002", NODE), (INSTANCE, "node-b")] {
            let other = Identity {
                instance_id: instance.to_string(),
                node_id: node.to_string(),
                ..own.clone()
            };
            std::fs::write(&file, serde_json::to_vec(&other).expect("json")).expect("write");
            assert_refused(install.claim(), &install, instance);
            assert!(install.memory().is_none());
        }
    }

    #[test]
    fn the_memory_stays_on_this_node() {
        assert!(!repository::is_shared_setting_key(&memory_key(INSTANCE)));
    }
}
