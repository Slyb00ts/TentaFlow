// An update over real files: a database in WAL mode, an addon database, a sync
// ledger and a prefix with two version directories behind a `current` symlink.
// Only the service manager is played by `FakeHost`, and the "new version" is
// what it does to the database when it starts.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use super::*;
use crate::upgrade::journal::{recover_at_boot, BootAction, Journal, Phase, UpdateLock};

const GOOD_FLOW: &str = r#"{"nodes":[{"id":"t","type":"trigger","config":{}},{"id":"o","type":"output","config":{}}],"edges":[{"from":"t","to":"o"}]}"#;
const BROKEN_FLOW: &str =
    r#"{"nodes":[{"id":"t","type":"trigger","config":{}}],"edges":[{"from":"t","to":"gone"}]}"#;

#[derive(Clone, Copy, PartialEq)]
enum NewVersion {
    /// Migrates the database and keeps everything.
    Good,
    /// Migrates the database and breaks the customer's flow, as a wrong
    /// migration would.
    BreaksAFlow,
    /// Starts and never answers `/health`.
    NeverHealthy,
    /// Migrates the database, then the power goes.
    PowerCutAfterMigrating,
}

struct FakeHost {
    prefix: PathBuf,
    main_db: PathBuf,
    running: bool,
    new_version: NewVersion,
    starts: Vec<String>,
}

impl FakeHost {
    fn current(&self) -> String {
        std::fs::read_link(self.prefix.join("current"))
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string()
    }
}

impl Host for FakeHost {
    fn service_running(&mut self) -> bool {
        self.running
    }
    fn stop_service(&mut self) -> Result<()> {
        self.running = false;
        Ok(())
    }
    fn start_service(&mut self) -> Result<()> {
        let version = self.current();
        self.starts.push(version.clone());
        self.running = true;
        if version == "0.7.0" {
            let conn = Connection::open(&self.main_db).unwrap();
            conn.execute("INSERT INTO _migrations VALUES (300, 'new_in_0_7')", [])
                .unwrap();
            if matches!(
                self.new_version,
                NewVersion::BreaksAFlow | NewVersion::PowerCutAfterMigrating
            ) {
                conn.execute("UPDATE flows SET flow_json = ?1", [BROKEN_FLOW])
                    .unwrap();
            }
            if self.new_version == NewVersion::PowerCutAfterMigrating {
                // The process is gone mid-update; its connection never closes.
                std::mem::forget(conn);
                panic!("power cut");
            }
        }
        Ok(())
    }
    fn healthy(&mut self) -> bool {
        self.running && !(self.current() == "0.7.0" && self.new_version == NewVersion::NeverHealthy)
    }
    fn point_current(&mut self, version_dir: &Path) -> Result<()> {
        let staged = self.prefix.join("current.new");
        let _ = std::fs::remove_file(&staged);
        std::os::unix::fs::symlink(version_dir, &staged)?;
        std::fs::rename(&staged, self.prefix.join("current"))?;
        Ok(())
    }
    fn pause(&mut self, _how_long: Duration) {}
}

struct Node {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    prefix: PathBuf,
}

impl Node {
    fn new() -> Node {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let prefix = tmp.path().join("prefix");
        for dir in [
            home.join("data"),
            home.join("orgs/org-default/addons/contacts"),
            home.join("sync/ledger"),
            prefix.join("versions/0.6.0"),
            prefix.join("versions/0.7.0"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::os::unix::fs::symlink(prefix.join("versions/0.6.0"), prefix.join("current")).unwrap();
        std::fs::write(home.join("sync/ledger/0.jnl"), b"ledger").unwrap();

        let conn = Connection::open(home.join("data/tentaflow.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(
            "CREATE TABLE _migrations (version INTEGER, name TEXT);
             INSERT INTO _migrations VALUES (271, 'last_in_0_6');
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings VALUES ('flow_default_timeout_ms', '45000');
             CREATE TABLE flows (id TEXT, name TEXT, status TEXT, flow_json TEXT);
             CREATE TABLE addons (addon_id TEXT, name TEXT, display_name TEXT, package_id TEXT,
                                  package_version TEXT, version TEXT, is_enabled INTEGER);
             INSERT INTO addons VALUES ('rejestr-zgloszen', 'rejestr', 'Rejestr zgloszen',
                                        'rejestr-zgloszen', '1.0.0', '1.0.0', 1);
             CREATE TABLE addon_migrations_applied (addon_id TEXT, org_id TEXT,
                                                    migration_name TEXT, status TEXT);
             CREATE TABLE services (id INTEGER, display_name TEXT, engine_id TEXT, paused INTEGER);
             CREATE TABLE api_keys (uid TEXT, name TEXT, is_active INTEGER);
             INSERT INTO api_keys VALUES ('k-1', 'Klucz dla CRM', 1);
             CREATE TABLE s3_buckets (instance_id TEXT, bucket TEXT);
             INSERT INTO s3_buckets VALUES ('s3-1', 'dokumenty');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO flows VALUES ('f-1', 'Obsluga zgloszen', 'active', ?1)",
            [GOOD_FLOW],
        )
        .unwrap();
        let addon =
            Connection::open(home.join("orgs/org-default/addons/contacts/data.db")).unwrap();
        addon
            .execute_batch(
                "CREATE TABLE contacts (name TEXT); INSERT INTO contacts VALUES ('Jan Testowy');",
            )
            .unwrap();
        Node {
            _tmp: tmp,
            home,
            prefix,
        }
    }

    fn host(&self, new_version: NewVersion) -> FakeHost {
        FakeHost {
            prefix: self.prefix.clone(),
            main_db: self.home.join("data/tentaflow.db"),
            running: true,
            new_version,
            starts: Vec::new(),
        }
    }

    fn plan(&self) -> Plan {
        Plan {
            home: self.home.clone(),
            prefix: self.prefix.clone(),
            from_version: "0.6.0".into(),
            from_dir: self.prefix.join("versions/0.6.0"),
            to_version: "0.7.0".into(),
            to_dir: self.prefix.join("versions/0.7.0"),
            data: DataSet {
                data_dir: self.home.join("data"),
                addon_dir: self.home.join("orgs"),
                dirs: vec![self.home.join("sync")],
            },
            main_db: self.home.join("data/tentaflow.db"),
            health_timeout: Duration::from_millis(30),
            inventory_timeout: Duration::from_millis(10),
            poll: Duration::from_millis(10),
        }
    }

    fn schema_version(&self) -> i64 {
        Connection::open(self.home.join("data/tentaflow.db"))
            .unwrap()
            .query_row("SELECT MAX(version) FROM _migrations", [], |r| r.get(0))
            .unwrap()
    }

    fn flow_json(&self) -> String {
        Connection::open(self.home.join("data/tentaflow.db"))
            .unwrap()
            .query_row("SELECT flow_json FROM flows WHERE id = 'f-1'", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    fn journal(&self) -> Journal {
        Journal::load(&self.home).unwrap().expect("a journal")
    }
}

fn plenty(_: &Path) -> Option<u64> {
    Some(u64::MAX)
}

#[test]
fn a_good_update_keeps_everything_and_runs_the_new_version() {
    let node = Node::new();
    let mut host = node.host(NewVersion::Good);

    let outcome = run(&node.plan(), &mut host, &plenty).unwrap();

    assert_eq!(
        outcome,
        Outcome::Updated {
            checked_by_server: false
        }
    );
    assert_eq!(host.current(), "0.7.0");
    assert!(host.running);
    assert_eq!(node.schema_version(), 300);
    assert_eq!(node.journal().phase, Phase::Done);
}

#[test]
fn a_version_that_breaks_a_customer_flow_is_undone_with_its_migrations() {
    let node = Node::new();
    let mut host = node.host(NewVersion::BreaksAFlow);

    let outcome = run(&node.plan(), &mut host, &plenty).unwrap();

    let Outcome::RolledBack {
        reason,
        differences,
        current_restored,
        old_version_healthy,
    } = outcome
    else {
        panic!("expected a rollback, got {outcome:?}");
    };
    assert!(reason.contains("one thing"), "{reason}");
    assert_eq!(differences.len(), 1, "{differences:?}");
    assert!(
        differences[0].starts_with("flow \"Obsluga zgloszen\" (f-1): passed the check"),
        "{differences:?}"
    );
    assert!(current_restored);
    assert_eq!(old_version_healthy, Some(true));
    assert_eq!(host.current(), "0.6.0");
    assert_eq!(host.starts, ["0.7.0", "0.6.0"]);
    assert_eq!(
        node.schema_version(),
        271,
        "the migration of 0.7.0 is undone"
    );
    assert_eq!(node.flow_json(), GOOD_FLOW);
    let journal = node.journal();
    assert_eq!(journal.phase, Phase::RolledBack);
    assert_eq!(journal.differences, differences);
}

#[test]
fn a_version_that_never_answers_is_undone() {
    let node = Node::new();
    let mut host = node.host(NewVersion::NeverHealthy);

    let outcome = run(&node.plan(), &mut host, &plenty).unwrap();

    let Outcome::RolledBack { reason, .. } = outcome else {
        panic!("expected a rollback, got {outcome:?}");
    };
    assert!(reason.contains("did not answer /health"), "{reason}");
    assert_eq!(host.current(), "0.6.0");
    assert_eq!(node.schema_version(), 271);
}

#[test]
fn without_room_for_the_copy_the_update_does_not_start() {
    let node = Node::new();
    let mut host = node.host(NewVersion::Good);

    let err = run(&node.plan(), &mut host, &|_| Some(1000)).unwrap_err();

    assert!(
        err.to_string().contains("Not enough free disk space"),
        "{err}"
    );
    assert!(host.running, "the service was never stopped");
    assert!(host.starts.is_empty());
    assert_eq!(host.current(), "0.6.0");
    assert!(Journal::load(&node.home).unwrap().is_none());
}

#[test]
fn a_new_version_that_is_not_all_on_disk_does_not_stop_the_service() {
    let node = Node::new();
    let mut host = node.host(NewVersion::Good);
    std::fs::remove_dir_all(node.prefix.join("versions/0.7.0")).unwrap();

    let err = run(&node.plan(), &mut host, &plenty).unwrap_err();

    assert!(err.to_string().contains("nothing was changed"), "{err}");
    assert!(host.running, "the service was never stopped");
    assert_eq!(host.current(), "0.6.0");
    assert!(Journal::load(&node.home).unwrap().is_none());
}

#[test]
fn files_a_power_cut_left_half_written_are_not_in_the_way() {
    use std::os::unix::fs::PermissionsExt;
    let node = Node::new();
    updater_gone_while_checking(&node, NewVersion::BreaksAFlow);
    // The updater runs as root and the service does not: what it was writing
    // when the power went, the service can remove but not write to.
    for half in [
        node.home.join("update/journal.tmp"),
        node.home.join("data/tentaflow.db.restoring"),
    ] {
        std::fs::write(&half, b"half").unwrap();
        std::fs::set_permissions(&half, std::fs::Permissions::from_mode(0o444)).unwrap();
    }

    recover_at_boot(&node.home, &node.prefix.join("versions/0.7.0")).unwrap();

    assert_eq!(node.journal().phase, Phase::RolledBack);
    assert_eq!(node.schema_version(), 271);
    assert_eq!(node.flow_json(), GOOD_FLOW);
    assert!(!node.home.join("data/tentaflow.db.restoring").exists());
}

#[test]
fn a_power_cut_while_the_new_version_starts_is_undone_at_the_next_start() {
    let node = Node::new();
    let mut host = node.host(NewVersion::PowerCutAfterMigrating);

    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(&node.plan(), &mut host, &plenty)
    }));
    assert!(cut.is_err(), "the update must have been cut off");
    // What is on disk after the power cut.
    assert_eq!(node.journal().phase, Phase::Verifying);
    assert_eq!(host.current(), "0.7.0");
    assert_eq!(node.schema_version(), 300);

    // The machine comes back and the service starts `current`: the new version.
    let action = recover_at_boot(&node.home, &node.prefix.join("versions/0.7.0")).unwrap();
    assert_eq!(
        action,
        BootAction::RunOldVersion {
            from_dir: node.prefix.join("versions/0.6.0"),
            prefix: node.prefix.clone(),
            current_restored: false,
        }
    );
    assert_eq!(node.schema_version(), 271);
    assert_eq!(node.flow_json(), GOOD_FLOW);
    let journal = node.journal();
    assert_eq!(journal.phase, Phase::RolledBack);
    assert!(journal.reason.unwrap().contains("cut off"));

    // The old version it runs instead starts as usual.
    assert_eq!(
        recover_at_boot(&node.home, &node.prefix.join("versions/0.6.0")).unwrap(),
        BootAction::Continue
    );

    // `tentaflow update --recover` points `current` back for good.
    let mut admin = node.host(NewVersion::Good);
    let said = recover(&node.home, &node.prefix.join("versions/0.7.0"), &mut admin).unwrap();
    assert!(said.contains("was undone"), "{said}");
    assert_eq!(admin.current(), "0.6.0");
    assert!(node.journal().current_restored);
    // The new binary started by hand still hands over: the databases are the
    // ones from before the update.
    assert_eq!(
        recover_at_boot(&node.home, &node.prefix.join("versions/0.7.0")).unwrap(),
        BootAction::RunOldVersion {
            from_dir: node.prefix.join("versions/0.6.0"),
            prefix: node.prefix.clone(),
            current_restored: true,
        }
    );
}

#[test]
fn a_power_cut_while_copying_changed_nothing_and_leaves_no_copy() {
    let node = Node::new();
    let mut journal = Journal::new(
        "0.6.0",
        &node.prefix.join("versions/0.6.0"),
        "0.7.0",
        &node.prefix.join("versions/0.7.0"),
        &node.prefix,
    );
    std::fs::create_dir_all(backup_dir(&node.home).join("db")).unwrap();
    std::fs::write(backup_dir(&node.home).join("db/0000-tentaflow.db"), b"half").unwrap();
    journal.enter(&node.home, Phase::BackingUp).unwrap();

    assert_eq!(
        recover_at_boot(&node.home, &node.prefix.join("versions/0.6.0")).unwrap(),
        BootAction::Continue
    );

    assert!(!backup_dir(&node.home).exists());
    let journal = node.journal();
    assert_eq!(journal.phase, Phase::Aborted);
    assert!(journal.reason.unwrap().contains("did not change anything"));
    assert_eq!(node.schema_version(), 271);
}

#[test]
fn the_version_the_updater_is_checking_does_not_undo_itself() {
    let node = Node::new();
    let mut journal = Journal::new(
        "0.6.0",
        &node.prefix.join("versions/0.6.0"),
        "0.7.0",
        &node.prefix.join("versions/0.7.0"),
        &node.prefix,
    );
    journal.enter(&node.home, Phase::Verifying).unwrap();
    let _updater = UpdateLock::acquire(&node.home).unwrap();

    assert_eq!(
        recover_at_boot(&node.home, &node.prefix.join("versions/0.7.0")).unwrap(),
        BootAction::Continue
    );
    assert_eq!(node.journal().phase, Phase::Verifying);
}

/// What is on disk when the updater is gone (Ctrl+C, a dropped SSH session)
/// while the new version, which runs on, is being checked: the copy, both
/// inventories, `current` at the new version, the journal at `verifying`.
fn updater_gone_while_checking(node: &Node, new_version: NewVersion) {
    let plan = node.plan();
    let mut journal = Journal::new("0.6.0", &plan.from_dir, "0.7.0", &plan.to_dir, &node.prefix);
    journal.save(&node.home).unwrap();
    let before = inventory::collect_from_file(&plan.main_db, &journal.nonce, "0.6.0").unwrap();
    server::save_inventory(&node.home, Moment::Before, &before).unwrap();
    backup::take(&plan.data, &backup_dir(&node.home), owner_of(&node.home)).unwrap();
    journal.enter(&node.home, Phase::BackedUp).unwrap();
    let mut host = node.host(new_version);
    host.point_current(&plan.to_dir).unwrap();
    journal.enter(&node.home, Phase::Verifying).unwrap();
    host.start_service().unwrap();
    let after = inventory::collect_from_file(&plan.main_db, &journal.nonce, "0.7.0").unwrap();
    server::save_inventory(&node.home, Moment::After, &after).unwrap();
}

#[test]
fn a_check_its_updater_left_is_finished_by_the_new_version() {
    let node = Node::new();
    updater_gone_while_checking(&node, NewVersion::Good);
    let new_dir = node.prefix.join("versions/0.7.0");

    // The old version, started by hand, is not the one being checked.
    assert_eq!(
        server::finish_unattended(&node.home, &node.prefix.join("versions/0.6.0")).unwrap(),
        None
    );
    // While an updater runs, the check is its own.
    {
        let _updater = UpdateLock::acquire(&node.home).unwrap();
        assert_eq!(
            server::finish_unattended(&node.home, &new_dir).unwrap(),
            None
        );
    }

    assert_eq!(
        server::finish_unattended(&node.home, &new_dir).unwrap(),
        Some(server::Unattended::Kept)
    );
    let journal = node.journal();
    assert_eq!(journal.phase, Phase::Done);
    assert!(journal.reason.unwrap().contains("the updater was gone"));
    // A later start keeps the new version and what it wrote.
    assert_eq!(
        recover_at_boot(&node.home, &new_dir).unwrap(),
        BootAction::Continue
    );
    assert_eq!(node.schema_version(), 300);
}

#[test]
fn a_loss_the_new_version_finds_without_its_updater_is_undone_at_its_next_start() {
    let node = Node::new();
    updater_gone_while_checking(&node, NewVersion::BreaksAFlow);
    let new_dir = node.prefix.join("versions/0.7.0");

    let Some(server::Unattended::Undo(reason)) =
        server::finish_unattended(&node.home, &new_dir).unwrap()
    else {
        panic!("expected the update to be undone");
    };
    assert!(reason.contains("one thing"), "{reason}");
    let journal = node.journal();
    assert_eq!(journal.phase, Phase::Verifying);
    assert_eq!(journal.differences.len(), 1, "{:?}", journal.differences);

    // The server stops; the service manager starts the new version again,
    // which puts the databases back and hands over to the old one.
    assert_eq!(
        recover_at_boot(&node.home, &new_dir).unwrap(),
        BootAction::RunOldVersion {
            from_dir: node.prefix.join("versions/0.6.0"),
            prefix: node.prefix.clone(),
            current_restored: false,
        }
    );
    assert_eq!(node.schema_version(), 271);
    assert_eq!(node.flow_json(), GOOD_FLOW);
    let journal = node.journal();
    assert_eq!(journal.phase, Phase::RolledBack);
    assert_eq!(journal.reason.as_deref(), Some(reason.as_str()));
    assert_eq!(journal.differences.len(), 1);
}

#[test]
fn an_unfinished_update_must_be_completed_before_the_next_one() {
    let node = Node::new();
    let mut journal = Journal::new(
        "0.6.0",
        &node.prefix.join("versions/0.6.0"),
        "0.7.0",
        &node.prefix.join("versions/0.7.0"),
        &node.prefix,
    );
    journal.enter(&node.home, Phase::Swapped).unwrap();
    let mut host = node.host(NewVersion::Good);

    let err = run(&node.plan(), &mut host, &plenty).unwrap_err();

    assert!(
        err.to_string().contains("tentaflow update --recover"),
        "{err}"
    );
    assert!(host.starts.is_empty());
}

/// The journal and the copy an updater leaves when it is cut off in `phase`,
/// and what the old version, which knows no journal, wrote after the restart.
fn cut_off_and_used_since(node: &Node, phase: Phase) {
    let plan = node.plan();
    let mut journal = Journal::new("0.6.0", &plan.from_dir, "0.7.0", &plan.to_dir, &node.prefix);
    journal.was_running = true;
    if phase != Phase::Stopping {
        backup::take(&plan.data, &backup_dir(&node.home), owner_of(&node.home)).unwrap();
    }
    journal.databases_restored = phase == Phase::RollingBack;
    journal.enter(&node.home, phase).unwrap();
    Connection::open(&plan.main_db)
        .unwrap()
        .execute("INSERT INTO settings VALUES ('written_later', '1')", [])
        .unwrap();
}

fn written_later(node: &Node) -> bool {
    Connection::open(node.home.join("data/tentaflow.db"))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM settings WHERE key = 'written_later'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
        == 1
}

#[test]
fn an_update_cut_off_before_it_changed_anything_is_started_anew() {
    for phase in [Phase::Stopping, Phase::BackingUp, Phase::BackedUp] {
        let node = Node::new();
        cut_off_and_used_since(&node, phase);
        let mut host = node.host(NewVersion::Good);
        // The updater was killed with the service already stopped.
        host.running = false;

        let outcome = run(&node.plan(), &mut host, &plenty).unwrap();

        assert!(matches!(outcome, Outcome::Updated { .. }), "{phase:?}");
        assert_eq!(node.journal().phase, Phase::Done, "{phase:?}");
        assert!(written_later(&node), "{phase:?}");
        assert!(host.running, "the service ran before the first try");
    }
}

#[test]
fn the_copy_is_not_put_back_over_what_the_old_version_wrote_since() {
    for (phase, end) in [
        (Phase::BackedUp, Phase::Aborted),
        (Phase::RollingBack, Phase::RolledBack),
    ] {
        let node = Node::new();
        cut_off_and_used_since(&node, phase);
        let mut host = node.host(NewVersion::Good);

        recover(&node.home, &node.prefix.join("versions/0.6.0"), &mut host).unwrap();

        assert_eq!(node.journal().phase, end);
        assert!(written_later(&node), "{phase:?}");
        assert_eq!(host.starts, ["0.6.0"], "{phase:?}");
    }
}
