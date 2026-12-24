// ===== File: services/takeout/service_tests.rs - a takeout from its start to its end, across a restart and a lost disk =====

use std::path::Path;
use std::time::{Duration, Instant};

use super::folder::Folder;
use super::place::Problem;
use super::service::{self, Refusal, Server, Status};
use super::state::{Job, Phase, State, FILE_NAME};
use crate::db::DbPool;
use crate::paths;

fn ended() -> Status {
    let start = Instant::now();
    while service::busy() {
        assert!(start.elapsed() < Duration::from_secs(120), "it never ends");
        std::thread::sleep(Duration::from_millis(50));
    }
    service::status().unwrap().unwrap()
}

/// What a server that was switched off in the middle leaves.
fn interrupted(folder: &Path) {
    let job = Job {
        id: "t-1".into(),
        folder: folder.to_path_buf(),
        language: "pl".into(),
        started_by: "u-1".into(),
        started_at: super::now(),
        ended_at: None,
        phase: Phase::Working,
        problem: None,
        server: "w".into(),
        left: None,
    };
    let path = paths::data_dir().join(FILE_NAME);
    State::open(&path).unwrap().begin(&job).unwrap();
}

fn log(db: &DbPool) -> Vec<(String, String)> {
    let conn = db.read().unwrap();
    let mut asked = conn
        .prepare("SELECT action, details FROM audit_log WHERE action LIKE 'takeout.%' ORDER BY id")
        .unwrap();
    let rows = asked
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    rows.map(Result::unwrap).collect()
}

#[test]
fn a_takeout_goes_on_after_a_restart_and_a_lost_disk() {
    crate::addon::fs_sandbox::with_tmp_home(|| {
        let _alone = paths::lock_category_overrides();
        std::fs::create_dir_all(paths::data_dir()).unwrap();
        let db = crate::db::init(&paths::database_path()).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _inside = runtime.enter();
        let server = Server {
            db: db.clone(),
            node: "w".into(),
        };
        let disk = tempfile::tempdir().unwrap();
        let root = disk.path().canonicalize().unwrap().join("export");

        assert!(service::status().unwrap().is_none());
        let refused = service::resume(&server, "u-1").unwrap_err();
        assert!(matches!(refused, Refusal::Nothing), "{refused:?}");

        // The disk is not there when the server comes back.
        interrupted(&root);
        service::wake(&server).unwrap();
        let status = ended();
        assert_eq!(status.job.phase, Phase::Stopped);
        assert_eq!(status.job.problem.as_deref(), Some("gone"));
        let refused = service::resume(&server, "u-1").unwrap_err();
        assert!(matches!(refused, Refusal::Gone), "{refused:?}");

        // Now it is, and a second person goes on with it.
        Folder::make(&root, "t-1").unwrap();
        service::resume(&server, "u-2").unwrap();
        let status = ended();
        assert_eq!(status.job.phase, Phase::Done, "{:?}", status.job.problem);
        assert!(root.join("README.txt").is_file());
        assert!(!root.join(".unfinished").exists());
        let bytes: u64 = status.totals.iter().map(|part| part.bytes).sum();
        assert!(status.checked >= bytes && bytes > 0);

        let folder = root.display().to_string();
        let refused = service::start(&server, "u-1", "pl", &folder).unwrap_err();
        assert!(
            matches!(refused, Refusal::Place(Problem::NotEmpty)),
            "{refused:?}"
        );
        let said = log(&db);
        let actions: Vec<_> = said.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(actions, ["takeout.resume", "takeout.end"]);
        for (_, details) in &said {
            let details: serde_json::Value = serde_json::from_str(details).unwrap();
            assert_eq!(details["folder"], folder.as_str());
            assert_eq!(details["encrypted"], false);
        }

        // Another one, elsewhere.
        let other = disk.path().join("drugi");
        service::start(&server, "u-1", "en", other.to_str().unwrap()).unwrap();
        assert_eq!(ended().job.phase, Phase::Done);
        assert!(!other.join("README.en.txt").exists());
    });
}
