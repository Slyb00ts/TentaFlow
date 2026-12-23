use std::path::PathBuf;

use async_trait::async_trait;
use tentaflow_s3::search::Criteria;
use tentaflow_s3::store::engine::{EngineConfig, PutParams};
use tentaflow_s3::store::io::{BodyStream, BoxError};
use tentaflow_s3::store::kind::UNRECOGNISED;
use tentaflow_s3::store::lock::Versioning;
use tentaflow_s3::store::meta::{ObjectMeta, WriteCond};
use tentaflow_s3::store::volume::Durability;

use super::*;
use crate::metrics::traffic::pg::PgTarget;
use crate::metrics::traffic::ship::{ShipError, TargetSource};
use crate::metrics::traffic::TrafficSettings;
use crate::s3::platform::{CorePlatform, MembershipFn};

fn engine_in(dir: &Path) -> Arc<Engine> {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
    let membership: Arc<MembershipFn> = Arc::new(|_: &str, _: &str| Ok(None));
    let platform = Arc::new(CorePlatform::new(
        db.clone(),
        "s3-aaaaaaaa".into(),
        "n1".into(),
        Some(Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))),
        Arc::new(crate::addon::permissions::PermissionChecker::new(db)),
        membership,
        [0u8; 32],
        None,
    ));
    // The engine refuses a database behind a link, and the temporary
    // directory of macOS is one.
    let mut cfg = EngineConfig::new(super::super::resolve(&dir.join("vol")).unwrap());
    cfg.durability = Durability::Relaxed;
    Engine::open(cfg, platform).unwrap()
}

/// `kept`: with an object lock, and so with versions.
async fn make(engine: &Engine, bucket: &str, kept: bool) {
    let owner = tentaflow_s3::Principal {
        owner_id: "user:1".into(),
        ..Default::default()
    };
    engine.create_bucket(bucket, &owner, kept).await.unwrap();
}

async fn put(engine: &Engine, bucket: &str, key: &str, data: &[u8], meta: &[(&str, &str)]) {
    let bytes = bytes::Bytes::copy_from_slice(data);
    let body: BodyStream = Box::pin(futures::stream::once(
        async move { Ok::<_, BoxError>(bytes) },
    ));
    let user_meta = meta.iter().map(|(n, v)| (n.to_string(), v.to_string()));
    let params = PutParams {
        content_length: Some(data.len() as u64),
        content_md5: None,
        checksum: Default::default(),
        meta: ObjectMeta {
            user_meta: user_meta.collect(),
            ..Default::default()
        },
        cond: WriteCond::None,
        lock: Default::default(),
        tags: Vec::new(),
        actor: None,
        sse: Default::default(),
    };
    engine.put_object(bucket, key, body, params).await.unwrap();
}

/// Goes on until the index has everything; how many rounds it took.
async fn settle(index: &Index, engine: &Engine) -> usize {
    for n in 1..1000 {
        if !index.round(engine).await.unwrap() {
            return n;
        }
    }
    panic!("the index does not come to an end");
}

/// What a search has to find, by a look at every version of every bucket.
async fn by_hand(engine: &Engine, c: &Criteria) -> Vec<(Place, String)> {
    let mut out = Vec::new();
    for b in engine.list_buckets().await.unwrap() {
        let from = (String::new(), 0);
        let (all, _) = engine
            .listed_after(&b.name, &b.bucket_id, from, 100_000)
            .await
            .unwrap();
        let says = |have: &[(String, String)], n: &str, v: &str| {
            let v = v.to_lowercase();
            have.iter().any(|(name, value)| {
                let value = value.to_lowercase();
                name.eq_ignore_ascii_case(n)
                    && v.strip_suffix('*')
                        .map_or(value == v, |begin| value.starts_with(begin))
            })
        };
        let name = c.name.as_ref().map(|n| n.to_lowercase());
        for l in all {
            let kind = l.class.as_ref().map(|c| c.kind_str());
            let fits = (l.latest || c.versions)
                && name
                    .as_ref()
                    .is_none_or(|n| l.key.to_lowercase().contains(n))
                && (c.kind.is_none() || c.kind.as_deref() == kind)
                && c.from_ms.is_none_or(|ms| l.modified_ms >= ms)
                && c.to_ms.is_none_or(|ms| l.modified_ms < ms)
                && c.min_size.is_none_or(|n| l.size >= n)
                && c.max_size.is_none_or(|n| l.size <= n)
                && (c.sha256.is_none() || c.sha256 == l.sha256)
                && c.meta.iter().all(|(n, v)| says(&l.meta, n, v))
                && c.tags.iter().all(|(n, v)| says(&l.tags, n, v));
            if fits {
                let place = Place {
                    modified_ms: l.modified_ms,
                    bucket: bucket_number(&b.bucket_id),
                    seq: l.seq,
                };
                out.push((place, l.key));
            }
        }
    }
    out.sort_by(|a, b| b.cmp(a));
    out
}

/// Every page of a search, `limit` files at a time.
async fn found(index: &Index, engine: &Engine, c: &Criteria, limit: usize) -> Vec<(Place, String)> {
    let buckets = engine.list_buckets().await.unwrap();
    let asked = Asked {
        criteria: c,
        buckets: buckets.into_iter().map(|b| b.bucket_id).collect(),
    };
    let mut out = Vec::new();
    let mut after = None;
    loop {
        let page = index.find(&asked, after, limit).await.unwrap();
        assert!(page.files.len() <= limit && !page.behind, "{page:?}");
        out.extend(page.files.into_iter().map(|f| (f.place, f.key)));
        match page.upto {
            None => return out,
            on => {
                assert!(after.is_none_or(|a| on < Some(a)), "no way forward");
                after = on;
            }
        }
    }
}

fn searches(some_sum: String, middle_ms: i64) -> Vec<Criteria> {
    let meta = |pairs: &[(&str, &str)]| {
        let pairs = pairs.iter().map(|(n, v)| (n.to_string(), v.to_string()));
        pairs.collect::<Vec<_>>()
    };
    let none = Criteria::default;
    let mut all = vec![
        none(),
        Criteria {
            name: Some("PACJENT-1".into()),
            ..none()
        },
        // Too short for the index of names, and signs SQL gives a meaning.
        Criteria {
            name: Some("7".into()),
            ..none()
        },
        Criteria {
            name: Some("%_\\".into()),
            ..none()
        },
        Criteria {
            name: Some("żółć \"a".into()),
            ..none()
        },
        Criteria {
            kind: Some("vcf".into()),
            ..none()
        },
        Criteria {
            kind: Some(UNRECOGNISED.into()),
            name: Some(".bam".into()),
            ..none()
        },
        Criteria {
            min_size: Some(40),
            max_size: Some(60),
            ..none()
        },
        Criteria {
            from_ms: Some(middle_ms),
            ..none()
        },
        Criteria {
            to_ms: Some(middle_ms),
            meta: meta(&[("platform", "illumina")]),
            ..none()
        },
        Criteria {
            sha256: Some(some_sum),
            ..none()
        },
        Criteria {
            meta: meta(&[("operator", "op-1*"), ("platform", "ONT")]),
            ..none()
        },
        Criteria {
            tags: meta(&[("Projekt", "Alfa")]),
            ..none()
        },
        Criteria {
            meta: meta(&[("projekt", "alfa")]),
            ..none()
        },
        Criteria {
            name: Some("nothing of the kind".into()),
            ..none()
        },
    ];
    let of_all_versions = all.clone().into_iter().map(|c| Criteria {
        versions: true,
        ..c
    });
    all.extend(of_all_versions.collect::<Vec<_>>());
    all
}

async fn same_as_by_hand(index: &mut Index, engine: &Engine) {
    let every = by_hand(engine, &Criteria::default()).await;
    let middle = every[every.len() / 2].0.modified_ms;
    let buckets = engine.list_buckets().await.unwrap();
    let from = (String::new(), 0);
    let (listed, _) = engine
        .listed_after(&buckets[0].name, &buckets[0].bucket_id, from, 1)
        .await
        .unwrap();
    let sum = listed[0].sha256.clone().unwrap();
    for c in searches(sum, middle) {
        let want = by_hand(engine, &c).await;
        for (few, stretch) in [(plan::FEW, STRETCH), (0, 7), (20, 16)] {
            (index.few, index.stretch) = (few, stretch);
            for limit in [1000, 9] {
                let got = found(index, engine, &c, limit).await;
                assert_eq!(
                    got, want,
                    "few {few}, stretch {stretch}, limit {limit}: {c:?}"
                );
            }
        }
    }
}

/// Whatever happens to the files, a search finds what a look at every one of
/// them would; after a stop at the worst moment too.
async fn an_index_follows_the_files(open: impl Fn() -> Index) {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_in(dir.path());
    make(&engine, "genomes", true).await;
    make(&engine, "images", false).await;
    let vcf = b"##fileformat=VCFv4.3\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";
    for i in 0..60 {
        let bucket = ["genomes", "images"][i % 2];
        let platform = ["Illumina", "ONT", "PacBio"][i % 3];
        let operator = format!("OP-{i}");
        let name = match i % 5 {
            0 => format!("Pacjent-{i}/wynik.vcf"),
            1 => format!("Pacjent-{i}/odczyty.bam"),
            2 => format!("żółć \"a\" {i}.txt"),
            3 => format!("50%_\\{i}"),
            _ => format!("pacjent-{i}/obraz.png"),
        };
        let mut data = vec![b'x'; i * 2];
        if i % 5 == 0 {
            data = [&vcf[..], &data].concat();
        }
        let meta = [("platform", platform), ("operator", operator.as_str())];
        put(&engine, bucket, &name, &data, &meta).await;
    }
    let mut index = open();
    settle(&index, &engine).await;
    same_as_by_hand(&mut index, &engine).await;

    // Everything a file goes through: a new version, a tag, other fields, a
    // delete that keeps the versions, one that does not.
    let tag = |v: &str| vec![("Projekt".to_string(), v.to_string())];
    for i in [0, 10, 20] {
        let name = format!("Pacjent-{i}/wynik.vcf");
        put(&engine, "genomes", &name, b"other", &[("platform", "ONT")]).await;
        engine
            .put_object_tags("genomes", &name, None, tag("Alfa"), None)
            .await
            .unwrap();
    }
    let set = vec![
        ("platform".to_string(), None),
        ("operator".to_string(), Some("OP-1b".to_string())),
    ];
    engine
        .describe_object("images", "Pacjent-1/odczyty.bam", None, set, None, None)
        .await
        .unwrap();
    for (bucket, name) in [
        ("genomes", "Pacjent-30/wynik.vcf"),
        ("genomes", "pacjent-4/obraz.png"),
        ("images", "Pacjent-5/wynik.vcf"),
    ] {
        engine
            .delete_object(bucket, name, None, false, None)
            .await
            .unwrap();
    }
    engine
        .put_bucket_versioning("images", Versioning::Enabled, None)
        .await
        .unwrap();
    put(&engine, "images", "Pacjent-1/odczyty.bam", b"new", &[]).await;

    // The index stored the changes and stopped before the bucket heard: it
    // goes on, and does not begin again.
    let id = engine.head_bucket("genomes").await.unwrap().bucket_id;
    let noted = engine.changes("genomes", &id, BATCH).await.unwrap();
    assert!(!noted.changes.is_empty());
    let mut state = index.states.lock().await.as_ref().unwrap()[&id].clone();
    index.take_in(&id, noted, &mut state).await.unwrap();
    drop(index);
    let mut index = open();
    assert_eq!(settle(&index, &engine).await, 1);
    same_as_by_hand(&mut index, &engine).await;

    // A bucket that is gone leaves nothing behind.
    let gone = engine.head_bucket("images").await.unwrap().bucket_id;
    let (left, _) = engine
        .listed_after("images", &gone, (String::new(), 0), 1000)
        .await
        .unwrap();
    for l in left {
        engine
            .delete_object("images", &l.key, Some(l.version_id), false, None)
            .await
            .unwrap();
    }
    engine.delete_bucket("images").await.unwrap();
    settle(&index, &engine).await;
    let everything = Criteria {
        versions: true,
        ..Default::default()
    };
    let asked = Asked {
        criteria: &everything,
        buckets: vec![gone.clone()],
    };
    assert!(index.find(&asked, None, 10).await.unwrap().files.is_empty());
    assert!(!index.store.states().await.unwrap().contains_key(&gone));
    same_as_by_hand(&mut index, &engine).await;
}

#[tokio::test]
async fn an_index_in_a_file_follows_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file_index.db");
    an_index_follows_the_files(|| in_file(&path)).await;
}

fn in_file(path: &Path) -> Index {
    Index::over(Store::File(Arc::new(file::FileStore::new(path.into()))))
}

/// An index brought back from an older copy notices, and reads the buckets
/// again; a file that is no database is made anew.
#[tokio::test]
async fn an_index_that_lost_its_place_begins_again() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_in(dir.path());
    make(&engine, "genomes", false).await;
    put(&engine, "genomes", "first", b"1", &[]).await;
    let path = dir.path().join("file_index.db");
    let index = in_file(&path);
    settle(&index, &engine).await;
    drop(index);
    let copy: PathBuf = dir.path().join("copy.db");
    std::fs::copy(&path, &copy).unwrap();

    let index = in_file(&path);
    put(&engine, "genomes", "second", b"2", &[]).await;
    engine
        .delete_object("genomes", "first", None, false, None)
        .await
        .unwrap();
    settle(&index, &engine).await;
    drop(index);
    let all = Criteria::default();
    for old in [std::fs::read(&copy).unwrap(), b"no database".repeat(500)] {
        std::fs::write(&path, old).unwrap();
        let index = in_file(&path);
        assert!(index.round(&engine).await.unwrap(), "it only went on");
        settle(&index, &engine).await;
        let names: Vec<String> = found(&index, &engine, &all, 10)
            .await
            .into_iter()
            .map(|(_, key)| key)
            .collect();
        assert_eq!(names, ["second"]);
    }
}

/// Descriptions of files do not stay in a file the index was moved out of.
#[tokio::test]
async fn an_index_moved_to_a_database_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_in(dir.path());
    let path = dir.path().join("file_index.db");
    settle(&in_file(&path), &engine).await;
    assert!(path.exists());
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
    let chosen = S3IndexDb {
        instance_id: "tentabus-1".into(),
        org_id: "org-default".into(),
        bridge_id: "b1".into(),
    };
    Index::open(&db, dir.path(), "n1", Some(&chosen));
    assert!(!path.exists());
}

/// The files are there without their index: one that cannot be opened, or is
/// damaged while it is in use, comes back by itself as soon as it can.
#[tokio::test]
async fn an_index_that_does_not_open_or_breaks_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_in(dir.path());
    make(&engine, "genomes", false).await;
    for i in 0..300 {
        put(&engine, "genomes", &format!("file-{i}"), b"1", &[]).await;
    }
    let place = dir.path().join("later");
    let path = place.join("file_index.db");
    let index = in_file(&path);
    assert!(index.round(&engine).await.is_err());
    std::fs::create_dir(&place).unwrap();
    settle(&index, &engine).await;
    let all = Criteria::default();
    assert_eq!(found(&index, &engine, &all, 1000).await.len(), 300);

    drop(index);
    let index = in_file(&path);
    settle(&index, &engine).await;
    let mut spoiled = std::fs::read(&path).unwrap();
    spoiled[4096..].fill(0xff);
    let file = std::fs::OpenOptions::new().write(true).open(&path);
    std::io::Write::write_all(&mut file.unwrap(), &spoiled).unwrap();
    put(&engine, "genomes", "one more", b"2", &[]).await;
    let buckets = engine.list_buckets().await.unwrap();
    let asked = Asked {
        criteria: &all,
        buckets: buckets.into_iter().map(|b| b.bucket_id).collect(),
    };
    let mut broke = false;
    for _ in 0..100 {
        // As the loop of an instance does it.
        if index.round(&engine).await.is_err() {
            broke = true;
            index.states.lock().await.take();
        }
        match index.find(&asked, None, 1000).await {
            Ok(f) if f.files.len() == 301 && !f.behind => {
                assert!(broke, "the damage was not met");
                return;
            }
            Ok(_) => {}
            Err(_) => broke = true,
        }
    }
    panic!("the index did not come back");
}

/// A search that may miss files says so: more of them changed than one round
/// takes over, or the last round failed.
#[tokio::test]
async fn a_search_says_that_the_index_lags_behind() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_in(dir.path());
    make(&engine, "genomes", false).await;
    let index = in_file(&dir.path().join("file_index.db"));
    settle(&index, &engine).await;
    let all = Criteria::default();
    let buckets = engine.list_buckets().await.unwrap();
    let asked = Asked {
        criteria: &all,
        buckets: buckets.into_iter().map(|b| b.bucket_id).collect(),
    };
    let find = || async { index.find(&asked, None, 1000).await.unwrap() };
    assert!(!find().await.behind);
    for i in 0..BATCH {
        put(&engine, "genomes", &format!("file-{i}"), b"1", &[]).await;
    }
    assert!(index.round(&engine).await.unwrap());
    assert!(find().await.behind);
    settle(&index, &engine).await;
    let now = find().await;
    assert_eq!((now.files.len(), now.behind), (BATCH, false));
    *index.trouble.lock() = Some("the database is away".into());
    assert!(find().await.behind);
}

/// A server without encryption, for a test on one machine.
pub(crate) struct Server {
    pub addr: std::net::SocketAddr,
    pub schema: String,
}

#[async_trait]
impl TargetSource for Server {
    fn signature(&self, _: &TrafficSettings) -> Result<String, ShipError> {
        Ok(self.schema.clone())
    }

    async fn resolve(&self, _: &TrafficSettings) -> Result<Arc<PgTarget>, ShipError> {
        use crate::bus::bridge::{driver::ResolvedHost, model::BridgeSecret};
        Ok(Arc::new(PgTarget {
            hosts: vec![ResolvedHost {
                host: "localhost".into(),
                addrs: vec![self.addr],
            }],
            database: "tf".into(),
            user: "tf".into(),
            password: Some(BridgeSecret::new("tfpass".into())),
            tls: None,
            env: tentaflow_protocol::environment::NodeEnvironment::Dev,
            allow_unencrypted: true,
            schema: self.schema.clone(),
            managed: true,
        }))
    }
}

#[tokio::test]
#[ignore = "needs a PostgreSQL server: TENTAFLOW_S3_INDEX_TEST_PG=127.0.0.1:port, user and database tf, password tfpass"]
async fn an_index_in_postgresql_follows_the_files() {
    let addr = std::env::var("TENTAFLOW_S3_INDEX_TEST_PG").expect("the address of the server");
    let server = || Server {
        addr: addr.parse().unwrap(),
        schema: format!("s3_index_{}", uuid::Uuid::new_v4().simple()),
    };
    let source = Arc::new(server());
    let chosen = S3IndexDb {
        instance_id: "bus".into(),
        org_id: "org".into(),
        bridge_id: "journal".into(),
    };
    an_index_follows_the_files(|| {
        Index::over(Store::Shared(Box::new(pg::SharedStore::new(
            source.clone(),
            chosen.clone(),
            "n1".into(),
        ))))
    })
    .await;
    // The extension for names is in the schema of the first index.
    let beside = pg::SharedStore::new(Arc::new(server()), chosen, "n1".into());
    let dialect = beside.dialect().await.unwrap();
    assert!(matches!(dialect, Dialect::Postgres { trigrams: true }));
}
