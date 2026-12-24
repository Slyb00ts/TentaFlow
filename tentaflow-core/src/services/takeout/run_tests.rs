// ===== File: services/takeout/run_tests.rs - a takeout that is stopped, blocked and continued =====

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::databases::Source;
use super::describe::Left;
use super::folder::Folder;
use super::run::{Halt, Live, Run, Work};
use super::state::{Job, Phase, State, FILE_NAME};
use crate::db::DbPool;
use crate::services::vector::NamespaceManager;

const PLENTY: fn(&Path) -> Option<u64> = |_| Some(1 << 40);
const NOTHING: fn(&Path) -> Option<u64> = |_| Some(0);

struct Sample {
    dir: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    db: DbPool,
    indexes: Arc<NamespaceManager>,
}

impl Sample {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let db = crate::db::init(&dir.path().join("tentaflow.db")).unwrap();
        let indexes = Arc::new(NamespaceManager::new(db.clone()));
        let sample = Self {
            dir,
            runtime,
            db,
            indexes,
        };
        sample
            .db
            .write()
            .unwrap()
            .execute_batch(
                "INSERT INTO settings (key, value) VALUES
                    ('nazwa', 'Biobank'), ('smtp_password', 'tajne-9');
                 INSERT INTO user_groups (id, name) VALUES ('g-1', '=Pracownia');",
            )
            .unwrap();
        let job = Job {
            id: "t-1".into(),
            folder: sample.root(),
            language: "pl".into(),
            started_by: "a-1".into(),
            started_at: super::now(),
            ended_at: None,
            phase: Phase::Working,
            problem: None,
            server: "s".into(),
            left: None,
        };
        let main = Work::Database(Source {
            file: "tentaflow.db".into(),
            path: sample.main(),
            under: String::new(),
        });
        let mut state = sample.state();
        state.begin(&job).unwrap();
        state.plan(&[main], &[], &Left::default()).unwrap();
        std::fs::create_dir(sample.dir.path().join("dysk")).unwrap();
        Folder::make(&sample.root(), "t-1").unwrap();
        sample
    }

    fn main(&self) -> PathBuf {
        self.dir.path().join("tentaflow.db")
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("dysk/export")
    }

    fn state(&self) -> State {
        State::open(&self.dir.path().join(FILE_NAME)).unwrap()
    }

    fn go(&self, live: Live, room: fn(&Path) -> Option<u64>) -> Result<(), Option<Halt>> {
        let folder = Folder::open(&self.root(), "t-1").unwrap().ok_or(None)?;
        let run = Run {
            state: self.state(),
            folder,
            live: Arc::new(live),
            room,
            db: self.db.clone(),
            indexes: self.indexes.clone(),
            runtime: self.runtime.handle().clone(),
        };
        run.all().map_err(|e| e.downcast_ref::<Halt>().copied())
    }

    /// Every file with its content.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        walkdir::WalkDir::new(self.root())
            .into_iter()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                let path = entry.path().strip_prefix(self.root()).unwrap();
                let name = path.to_str().unwrap().to_string();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }
}

#[test]
fn a_stopped_takeout_goes_on_and_comes_out_whole() {
    let sample = Sample::new();
    let live = Live::new();
    live.stop();
    assert_eq!(sample.go(live, PLENTY), Err(Some(Halt::Paused)));
    assert_eq!(sample.go(Live::new(), NOTHING), Err(Some(Halt::NoSpace)));

    sample.go(Live::new(), PLENTY).unwrap();
    let files = sample.files();
    let text = |name: &str| String::from_utf8(files[name].clone()).unwrap();
    assert!(text("setup/settings.jsonl").contains("\"Biobank\""));
    assert!(text("people/user_groups.jsonl").contains("\"=Pracownia\""));
    assert!(text("people/user_groups.csv").contains("'=Pracownia"));
    for (name, held) in &files {
        assert!(!name.contains("unfinished"), "{name}");
        assert!(!held.is_empty(), "{name} is empty");
        assert!(
            !String::from_utf8_lossy(held).contains("tajne"),
            "a secret in {name}"
        );
    }
    // What `sha256sum -c` does.
    let sums = text("SHA256SUMS");
    let listed: BTreeMap<&str, &str> = sums
        .lines()
        .map(|line| line.split_once("  ").unwrap())
        .map(|(sum, name)| (name, sum))
        .collect();
    for (name, held) in files.iter().filter(|(name, _)| *name != "SHA256SUMS") {
        let sum = hex::encode(Sha256::digest(held));
        assert_eq!(listed.get(name.as_str()), Some(&sum.as_str()), "{name}");
    }
    assert_eq!(listed.len() + 1, files.len());

    let readme = text("README.txt");
    assert!(readme.contains("Serwer: s\n") && !readme.contains("{missing}"));
    assert!(text("README.en.txt").contains("NOT ENCRYPTED"));
    let manifest: Value = serde_json::from_str(&text("manifest.json")).unwrap();
    let tables = manifest["tables"].as_array().unwrap();
    let settings = tables
        .iter()
        .find(|one| one["table"] == "settings")
        .unwrap();
    assert_eq!(settings["file"], "setup/settings.jsonl");
    assert!(settings["secrets_removed"]["value"].as_u64().unwrap() >= 1);
    assert_eq!(manifest["reasons"]["secret"], "Passwords, keys and tokens");
}

/// An unplugged disk leaves an empty folder where it was mounted. Nothing may
/// be written there: it lies on the disk of the server.
#[test]
fn an_unplugged_disk_is_not_replaced() {
    let sample = Sample::new();
    let away = sample.dir.path().join("away");
    std::fs::rename(sample.root(), &away).unwrap();
    std::fs::create_dir(sample.root()).unwrap();
    assert_eq!(sample.go(Live::new(), PLENTY), Err(None));
    assert!(sample.files().is_empty());

    std::fs::remove_dir(sample.root()).unwrap();
    std::fs::rename(&away, sample.root()).unwrap();
    sample.go(Live::new(), PLENTY).unwrap();
    assert!(sample.files().contains_key("setup/settings.jsonl"));
}
