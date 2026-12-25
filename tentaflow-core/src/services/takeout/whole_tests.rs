// ===== File: services/takeout/whole_tests.rs - a small server taken out whole and read back without it =====

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rusqlite::Connection;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tentaflow_protocol::compliance::{DataAction, RegisterEntry, RegisterKind};
use tentaflow_s3::store::engine::PutParams;
use tentaflow_sdk_spec::{Field, FieldSpec, FieldType, FieldValue};
use tokio::runtime::Runtime;

use super::folder::Folder;
use super::run::{Live, Run};
use super::sources::{self, Found};
use super::state::{Job, Phase, State, FILE_NAME};
use super::tables::Why;
use crate::bus::instance::BusInstanceId;
use crate::bus::{
    BusAction, BusAuthorizer, BusCallContext, BusInitConfig, BusServiceError, PublishBatch,
    PublishRecord,
};
use crate::crypto::SettingsCipher;
use crate::db::repository::tables::{TABLES_COPIES, TABLES_OWNER};
use crate::db::{repository, DbPool};
use crate::paths;
use crate::services::org::repo::add_membership;
use crate::services::rbac::resolve_org_context;
use crate::services::vector::{backend::Metric, doc_vectors::ref_id_for, NamespaceManager};

const ORG: &str = "org-default";

fn stored(root: &Path, content: &[u8], sharded: bool) -> String {
    let sum = hex::encode(Sha256::digest(content));
    let path = if sharded {
        root.join(&sum[..2])
            .join(&sum[2..4])
            .join(format!("{sum}.bin"))
    } else {
        root.join(&sum)
    };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    sum
}

/// A process, one of whose steps nobody published yet.
fn a_process(db: &DbPool) {
    let model = serde_json::to_string(&crate::processes::model::starter_model()).unwrap();
    db.write()
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO user_accounts (id, username, password_hash) VALUES ('u-1', 'jan', 'tajne-hash');
             INSERT INTO bpmn_definitions (definition_id, org_id, owner_user_id, name, description,
                 draft_revision, model_json, created_at_ms, updated_at_ms)
             VALUES ('d-1', '{ORG}', 'u-1', 'Obieg/umowy', '', 1, '{model}', 0, 0);"
        ))
        .unwrap();
}

/// An entry in the register of processing activities.
fn a_register(db: &DbPool) {
    add_membership(db, ORG, "u-1", "role-dpo", "test").unwrap();
    let scope = resolve_org_context(db, "u-1", Some(ORG)).unwrap();
    let entry = RegisterEntry {
        entry_id: String::new(),
        kind: RegisterKind::Activity,
        revision: 0,
        title: "Badania krwi".into(),
        description: String::new(),
        status: "draft".into(),
        owner_id: None,
        asset_ids: Vec::new(),
        details: Default::default(),
    };
    let reason = String::new();
    let action = DataAction::SaveRecord { entry, reason };
    crate::compliance::governance::execute(db, &scope, "w", action).unwrap();
}

/// Lists of data protection, and a catalog with a file of the organization and
/// one that a person attached to a conversation.
fn a_catalog(db: &DbPool) {
    let of = |asset: &str, kind: &str, name: &str| {
        format!(
            "INSERT INTO data_assets (org_id, asset_id, kind, namespace_id, native_id, name, current_version,
                 created_at, updated_at)
             VALUES ('{ORG}', '{asset}', '{kind}', 'n', '{asset}', '{name}', 'v-{asset}', '', '');
             INSERT INTO data_versions (org_id, asset_id, version_id, source_version, digest, manifest, created_at)
             VALUES ('{ORG}', '{asset}', 'v-{asset}', '1', 'd', '{{\"name\":\"{name}\"}}', '');
             INSERT INTO data_assessments (org_id, asset_id, version_id, assessment_id, status, categories, reason,
                 actor_id, created_at)
             VALUES ('{ORG}', '{asset}', 'v-{asset}', 'e-{asset}', 'confirmed', '[]', '{name}', 'u-1', '');"
        )
    };
    let catalog = of("shared", "s3_object", "wyniki.csv") + &of("own", "chat_file", "prywatny.txt");
    db.write()
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO compliance_processors (processor_id, org_id, name, role)
             VALUES ('p-1', '{ORG}', 'Laboratorium Alfa', 'processor');
             {catalog}"
        ))
        .unwrap();
}

/// A project with one file in its knowledge.
fn a_project(indexes: &NamespaceManager) {
    let home = paths::data_dir().join("projects/p-1");
    std::fs::create_dir_all(&home).unwrap();
    let (project, _) = crate::project_studio::project_db::open_pool_at(&home).unwrap();
    let sum = stored(&home.join("files"), b"tekst umowy", false);
    project
        .write()
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO sources (source_id, kind, name, secret_enc, created_by)
             VALUES ('s', 'document', 'Umowy', 'tajne-zrodlo', 'u-1');
             INSERT INTO source_files (file_id, source_id, path, sha256, mime, status, chunk_count, updated_at)
             VALUES ('f', 's', 'umowy/Najem.txt', '{sum}', 'text/plain', 'ready', 2, '2026-01-01 10:00:00');"
        ))
        .unwrap();
    let specs = [
        ("doc_id", FieldType::Str),
        ("chunk_index", FieldType::Int),
        ("text", FieldType::Str),
    ]
    .map(|(name, field_type)| FieldSpec {
        name: name.into(),
        field_type,
        indexed: name != "text",
    });
    let index = indexes
        .get_or_create(ORG, "ps-p-1", "passages", 2, Metric::Cosine, &specs, false)
        .unwrap();
    for (number, text) in ["Umowa", "najmu"].iter().enumerate() {
        let fields = [
            ("doc_id", FieldValue::Str("f".into())),
            ("chunk_index", FieldValue::Int(number as i64)),
            ("text", FieldValue::Str((*text).into())),
        ]
        .map(|(name, value)| Field {
            name: name.into(),
            value,
        });
        let vector = [1.0 - number as f32, number as f32];
        index
            .upsert(ref_id_for("f", number as u64), &vector, &fields, None)
            .unwrap();
    }
}

const PLAIN: &[u8] = b"api_key = wpisz tutaj\xff\x00";

/// Code with a sign-in in the settings of git, and a file of its own that is
/// only called the same.
fn a_repository() {
    let repo = paths::data_dir().join("code-studio/w-1/repo");
    std::fs::create_dir_all(repo.join(".git/objects")).unwrap();
    std::fs::create_dir_all(repo.join("app")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let settings = "[remote \"origin\"]\n\turl = https://jan:tajne@kod.example/a.git\n";
    std::fs::write(repo.join(".git/config"), settings).unwrap();
    std::fs::write(repo.join("app/config"), PLAIN).unwrap();
}

/// Three notes, one of them shared; two have a file.
fn notes() {
    let home = paths::orgs_dir().join(ORG).join("addons/notes");
    let blobs = home.join("files/blobs");
    let shared = stored(&blobs, b"wspolny plik", true);
    let own = stored(&blobs, b"prywatny plik", true);
    let conn = Connection::open(home.join("data.db")).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    super::tables::modules::migrate(&conn, "notes");
    conn.execute_batch(&format!(
        "INSERT INTO notes (id, org_id, owner_user_id, title, created_at, updated_at)
         VALUES ('n-1', '{ORG}', 'u-1', 'Wspolna', 0, 0), ('n-2', '{ORG}', 'u-1', 'Prywatna', 0, 0),
                ('n-3', '{ORG}', 'u-2', 'Prywatna', 0, 0);
         INSERT INTO note_shares (note_id, subject_type, subject_id, created_by, created_at)
         VALUES ('n-1', 'org', '', 'u-1', 0);
         INSERT INTO attachments (id, note_id, sha256, size, mime, name, mode, origin_node_id, author_user_id, created_at)
         VALUES ('a-1', 'n-1', '{shared}', 12, 'text/plain', '../../plan.txt', 0, 'w', 'u-1', 0),
                ('a-2', 'n-2', '{own}', 13, 'text/plain', 'prywatny.txt', 0, 'w', 'u-1', 0);"
    ))
    .unwrap();
}

struct AllowAll;

impl BusAuthorizer for AllowAll {
    fn authorize(&self, _: &BusCallContext, _: BusAction, _: &str) -> Result<(), BusServiceError> {
        Ok(())
    }
    fn authorize_group(
        &self,
        _: &BusCallContext,
        _: BusAction,
        _: &str,
        _: &str,
    ) -> Result<(), BusServiceError> {
        Ok(())
    }
    fn generation(&self) -> u64 {
        0
    }
}

struct Broker(BusInstanceId);

impl Drop for Broker {
    fn drop(&mut self) {
        crate::bus::stop_instance(&self.0);
    }
}

/// A broker with a topic of three messages.
fn a_topic(db: &DbPool) -> Broker {
    let id = BusInstanceId::parse("tentabus-0a4e0c7d").unwrap();
    let home = paths::orgs_dir().join(ORG).join("addons").join(id.as_str());
    std::fs::create_dir_all(&home).unwrap();
    let local = Connection::open(home.join("tentabus.db")).unwrap();
    local.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    crate::bus::db::migrate(&local).unwrap();
    let bus = crate::bus::init_instance(BusInitConfig {
        instance_id: id.clone(),
        bus_dir: home.join("log"),
        db: db.clone(),
        local_db: Arc::new(crate::db::Db::from_connection(local)),
        authorizer: Arc::new(AllowAll),
        retention_interval: None,
        dedup_expected_rate_per_sec: 1_000,
        partition_handle_lru: None,
        publish_ack_timeout: Duration::from_secs(5),
        settings_cipher: None,
    })
    .unwrap();
    let ctx = BusCallContext {
        instance_id: id.clone(),
        org_id: ORG.to_string(),
        actor: Some("u-1".to_string()),
        actor_kind: crate::auth::actor::ActorKind::User,
        correlation_id: None,
        origin: "test".to_string(),
    };
    bus.create_topic(&ctx, "wyniki", Default::default())
        .unwrap();
    for payload in ["{\"wynik\": 7}", "tekst", "{\"wynik\": 8}"] {
        let batch = PublishBatch {
            partition: Some(0),
            producer: None,
            records: vec![PublishRecord {
                key: Some(Bytes::from_static(b"p")),
                headers: vec![],
                payload: Bytes::from(payload),
                timestamp_ms: 0,
                schema_id: 0,
                seq: None,
            }],
        };
        crate::dispatch::run_sync_handler(|| bus.publish(&ctx, "wyniki", batch)).unwrap();
    }
    Broker(id)
}

const STORE: &str = "s3-0000a0a0";
const TABLES: &str = "tabele-i-zapytania";

/// Keeps the key of the store, which the program only borrows.
struct Store {
    _cipher: Arc<SettingsCipher>,
}

impl Drop for Store {
    fn drop(&mut self) {
        crate::s3::stop(STORE);
    }
}

/// What the programs of the tables keep beside their bucket.
fn a_list_of_tables() {
    let home = paths::orgs_dir().join(ORG).join("addons/tables");
    std::fs::create_dir_all(home.join("database")).unwrap();
    std::fs::write(home.join("database/PG_VERSION"), "tajne").unwrap();
    std::fs::write(home.join("installed.json"), "{}").unwrap();
}

/// A store of files with a bucket that holds two versions of one file, and the
/// bucket of the tables.
fn a_store(db: &DbPool, runtime: &Runtime, volume: &Path) -> Store {
    let home = paths::orgs_dir().join(ORG).join("addons").join(STORE);
    std::fs::create_dir_all(&home).unwrap();
    let settings = tentaflow_protocol::s3::S3NodeSettings {
        bind: "127.0.0.1:0".into(),
        durability: "relaxed".into(),
        ..crate::s3::default_settings(volume.display().to_string())
    };
    let node = crate::s3::local_node_id();
    let key = format!("{}{node}", repository::s3::S3_NODE_SETTINGS_PREFIX);
    let settings = serde_json::to_string(&settings).unwrap();
    repository::upsert_addon_config_value(db, STORE, &key, &settings, false, None).unwrap();
    let cipher = Arc::new(SettingsCipher::new(&[0u8; 32]));
    crate::addon::native_apps::set_global_settings_cipher(&cipher);
    let on = db.clone();
    let started = runtime.spawn_blocking(move || crate::s3::start(&on, STORE, &home));
    assert!(runtime.block_on(started).unwrap().unwrap());
    let engine = crate::s3::running(STORE).unwrap().engine.clone();
    runtime.block_on(async {
        let owner = tentaflow_s3::Principal {
            owner_id: "user:u-1".into(),
            tenant: Some(ORG.into()),
            ..Default::default()
        };
        // Such a bucket keeps every version.
        let locked = true;
        engine
            .create_bucket("wyniki", &owner, locked)
            .await
            .unwrap();
        let programs = tentaflow_s3::Principal {
            owner_id: TABLES_OWNER.into(),
            tenant: Some(ORG.into()),
            ..Default::default()
        };
        engine
            .create_bucket(TABLES, &programs, false)
            .await
            .unwrap();
        let copy = format!("{TABLES_COPIES}/2026-12-24.dump");
        for (bucket, name, content) in [
            ("wyniki", "RTG/Kolano.txt", "pierwszy opis"),
            ("wyniki", "RTG/Kolano.txt", "drugi opis"),
            (TABLES, &copy, "tajne-hasla-spisu"),
            (TABLES, "spis-tabel.json", "lista tabel"),
        ] {
            let body = futures::stream::iter([Ok(Bytes::from(content))]);
            let params = PutParams {
                content_length: Some(content.len() as u64),
                content_md5: None,
                checksum: Default::default(),
                meta: Default::default(),
                cond: tentaflow_s3::store::meta::WriteCond::None,
                lock: Default::default(),
                tags: Vec::new(),
                actor: None,
                sse: Default::default(),
            };
            engine
                .put_object(bucket, name, Box::pin(body), params)
                .await
                .unwrap();
        }
    });
    Store { _cipher: cipher }
}

fn taken(
    found: &Found,
    db: &DbPool,
    indexes: Arc<NamespaceManager>,
    runtime: &Runtime,
    root: &Path,
) -> State {
    let path = root.with_extension(FILE_NAME);
    let mut state = State::open(&path).unwrap();
    let job = Job {
        id: "t-1".into(),
        folder: root.to_path_buf(),
        language: "pl".into(),
        started_by: "u-1".into(),
        started_at: super::now(),
        ended_at: None,
        phase: Phase::Working,
        problem: None,
        server: "Serwer próbny".into(),
        left: None,
    };
    state.begin(&job).unwrap();
    state.plan(&found.work, &[], &found.left()).unwrap();
    Run {
        state,
        folder: Folder::make(root, "t-1").unwrap(),
        live: Arc::new(Live::new()),
        room: |_| Some(1 << 40),
        db: db.clone(),
        indexes,
        runtime: runtime.handle().clone(),
    }
    .all()
    .unwrap();
    State::open(&path).unwrap()
}

#[test]
fn everything_of_a_server_comes_out() {
    crate::addon::fs_sandbox::with_tmp_home(|| {
        let _alone = paths::lock_category_overrides();
        std::fs::create_dir_all(paths::data_dir()).unwrap();
        let main = paths::database_path();
        let db = crate::db::init(&main).unwrap();
        let indexes = Arc::new(NamespaceManager::new(db.clone()));
        a_process(&db);
        a_register(&db);
        a_catalog(&db);
        a_project(&indexes);
        a_repository();
        notes();
        a_list_of_tables();
        let _broker = a_topic(&db);
        let runtime = Runtime::new().unwrap();
        let disk = tempfile::tempdir().unwrap();
        let _store = a_store(&db, &runtime, &disk.path().join("volume"));
        std::fs::write(paths::data_dir().join("nowe.db"), "x").unwrap();

        let found = sources::find(&main, &crate::s3::local_node_id(), "u-1").unwrap();
        assert_eq!(found.unknown, [paths::data_dir().join("nowe.db")]);
        let secret = &found.left().paths[&Why::Secret];
        let copies = format!("files/{TABLES}/{TABLES_COPIES}");
        assert!(secret.contains(&copies), "{secret:?}");

        let mut people = BTreeSet::new();
        for work in &found.work {
            people.extend(work.measure(runtime.handle()).unwrap().people);
        }
        assert!(people.contains("u-2"), "{people:?}");

        let root = disk.path().join("export");
        let state = taken(&found, &db, indexes, &runtime, &root);
        let mut files = BTreeMap::new();
        state
            .each_file(None, 0, |_, file| {
                let held = std::fs::read(root.join(&file.path)).unwrap();
                assert_eq!(file.sha256, hex::encode(Sha256::digest(&held)));
                files.insert(file.path, held);
                Ok(())
            })
            .unwrap();
        let mut missed = Vec::new();
        state
            .each_missed(|source, why| {
                missed.push(format!("{source}: {why}"));
                Ok(())
            })
            .unwrap();
        assert!(missed.is_empty(), "{missed:?}");
        for (_, _, note) in state.steps::<super::run::Work>().unwrap() {
            let note: Value = serde_json::from_str(&note.unwrap()).unwrap();
            assert_eq!(note["left"][unknown()], Value::Null, "{note}");
        }

        let text = |path: &str| {
            let held = files.get(path);
            let held = held.unwrap_or_else(|| panic!("no {path} in {:#?}", files.keys()));
            String::from_utf8(held.clone()).unwrap()
        };
        let lines = |path: &str| -> Vec<Value> {
            let text = text(path);
            text.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        };
        assert_eq!(text("projects/p-1/sources/umowy/Najem.txt"), "tekst umowy");
        let vectors = lines("projects/p-1/vectors/passages-0001.jsonl");
        assert_eq!(vectors.len(), 2);
        assert!(vectors.iter().any(|one| one["text"] == "najmu"
            && one["doc_id"] == "f"
            && one["vector"] == serde_json::json!([0.0, 1.0])));

        let settings = text("projects/code/w-1/.git/config");
        assert!(settings.contains("https://jan:[redacted]@kod.example/a.git"));
        assert_eq!(files["projects/code/w-1/app/config"], PLAIN);

        let addon = format!("addons/{ORG}/notes");
        let notes = lines(&format!("{addon}/notes.jsonl"));
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["title"], "Wspolna");
        let list = lines(&format!("{addon}/files/list.jsonl"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], "../../plan.txt");
        assert_eq!(text(list[0]["file"].as_str().unwrap()), "wspolny plik");

        assert_eq!(text("files/wyniki/RTG/Kolano.txt"), "drugi opis");
        let versions = lines("files/wyniki/list.jsonl");
        assert_eq!(versions.len(), 2);
        let older = versions.iter().find(|one| one["current"] == false);
        let older = older.unwrap()["file"].as_str().unwrap();
        assert_eq!(text(older), "pierwszy opis");

        // Another program reads the tables with this list, without ours.
        assert_eq!(
            text(&format!("files/{TABLES}/spis-tabel.json")),
            "lista tabel"
        );
        assert_eq!(lines(&format!("files/{TABLES}/list.jsonl")).len(), 1);

        let messages: Vec<Value> = files
            .keys()
            .filter(|path| path.starts_with("messages/") && path.contains("wyniki"))
            .flat_map(|path| lines(path))
            .collect();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["content"]["wynik"], 7);
        assert_eq!(messages[1]["text"], "tekst");

        let processes = lines("flows/processes/list.jsonl");
        assert_eq!(processes[0]["name"], "Obieg/umowy");
        let process = text(processes[0]["file"].as_str().unwrap());
        let (read, _) = crate::processes::bpmn::import_xml(&process);
        assert_eq!(read.unwrap().nodes.len(), 2);

        let register = text(&format!("people/data-protection/{ORG}/activities.csv"));
        assert!(register.contains("Badania krwi"), "{register}");
        assert_eq!(
            lines("people/compliance_processors.jsonl")[0]["name"],
            "Laboratorium Alfa"
        );
        for list in ["data_assets", "data_versions", "data_assessments"] {
            let rows = lines(&format!("people/{list}.jsonl"));
            assert_eq!(rows.len(), 1, "{list}");
            assert_eq!(rows[0]["asset_id"], "shared", "{list}");
        }

        for (path, held) in &files {
            let held = String::from_utf8_lossy(held);
            assert!(!held.contains("tajne"), "a secret in {path}");
            let private = held.contains("prywatny") || held.contains("Prywatna");
            assert!(!private, "a private note in {path}");
        }
    });
}

fn unknown() -> String {
    let name = serde_json::to_value(Why::Unknown).unwrap();
    name.as_str().unwrap().to_string()
}
