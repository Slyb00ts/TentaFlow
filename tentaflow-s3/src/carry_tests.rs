use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;

use super::*;
use crate::authz::ConnInfo;
use crate::forward::tests::Entry;
use crate::platform::{Platform, StaticPlatform};
use crate::server::GuardedService;
use crate::store::engine::SseRequest;
use crate::store::engine::{EngineConfig, GetParams, PutParams};
use crate::store::keeping::{Term, KEEP_DAYS};
use crate::store::kind::Kind;
use crate::store::list::{VersionEntry, VersionParams};
use crate::store::lock::{BucketConfig, LockRequest, Versioning, DAY_MS};
use crate::store::meta::{ConfigChange, ObjectMeta};
use crate::store::quota::QuotaLimits;
use crate::store::security::BucketEncryption;
use crate::store::sse::CustomerKey;
use crate::store::tests::{body, files_under, put, raw_db};
use crate::store::volume::Durability;

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn keys(dir: &Path) -> StaticPlatform {
    let key = [("k".to_string(), "s".to_string())];
    StaticPlatform::new(key, Some(dir.join("registry.json"))).unwrap()
}

fn anna() -> Principal {
    Principal {
        access_key: "k".into(),
        owner_id: "k".into(),
        ..Default::default()
    }
}

/// A node with its service.
struct Node {
    e: Arc<Engine>,
    service: S3Service,
    dir: tempfile::TempDir,
}

/// The same with a platform whose audit log is read.
fn told() -> (Node, Arc<StaticPlatform>) {
    let mut platform = None;
    let node = Node::new(|dir| {
        let p = Arc::new(keys(dir));
        platform = Some(p.clone());
        p
    });
    (node, platform.unwrap())
}

/// What the audit log says of files that went.
fn went(p: &StaticPlatform) -> Vec<(String, serde_json::Value)> {
    let of = |e: AuditEvent| (e.action == keeping::APPLIED).then_some((e.bucket, e.details));
    p.audited().into_iter().filter_map(of).collect()
}

impl Node {
    fn new(platform: impl FnOnce(&Path) -> Arc<dyn Platform>) -> Self {
        Self::with(Durability::Strict, platform)
    }

    fn with(durability: Durability, platform: impl FnOnce(&Path) -> Arc<dyn Platform>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = EngineConfig::new(dir.path().join("vol"));
        cfg.min_part_size = PART;
        cfg.durability = durability;
        let e = Engine::open(cfg, platform(dir.path())).unwrap();
        let service = crate::service::s3_service(e.clone());
        Self { e, service, dir }
    }

    async fn bucket(&self, name: &str) {
        self.e.create_bucket(name, &anna(), false).await.unwrap();
    }

    async fn archive(&self, name: &str) {
        self.bucket(name).await;
        self.versions(name).await;
    }

    async fn versions(&self, name: &str) {
        let on = Versioning::Enabled;
        self.e.put_bucket_versioning(name, on, None).await.unwrap();
    }

    async fn plain(&self, name: &str) {
        let off = Some(BucketEncryption::Off);
        let e = &self.e;
        e.put_bucket_encryption(name, off, None).await.unwrap();
    }

    async fn write(&self, bucket: &str, key: &str, data: &[u8], p: PutParams) {
        let put = self.e.put_object(bucket, key, body(data), p).await;
        put.unwrap();
    }

    /// Everything is kept for 30 days and then goes to the archive.
    async fn keep(&self, bucket: &str, archive: &str) {
        self.keep_for(bucket, archive, &anna()).await;
    }

    async fn keep_for(&self, bucket: &str, archive: &str, who: &Principal) {
        let then = Then::Archive(archive.into());
        let keep = Keeping::new(Term::parse("30").unwrap(), Vec::new(), then, who);
        self.set(bucket, Some(keep)).await.unwrap();
    }

    /// Everything goes after 30 days, as somebody set ten days ago.
    async fn set_long_ago(&self, bucket: &str, then: Then) -> Keeping {
        let mut keep = Keeping::new(Term::parse("30").unwrap(), Vec::new(), then, &anna());
        keep.since_ms -= 10 * DAY_MS;
        self.set(bucket, Some(keep.clone())).await.unwrap();
        keep
    }

    /// The files that may go now, as a pass sees them.
    async fn due(&self, bucket: &str, keep: &Keeping) -> Vec<Due> {
        let h = self.e.bucket(bucket).await.unwrap();
        let k = keep.clone();
        let page = h.db.read(move |c| keeping::due(c, &k, now_ms(), "")).await;
        page.unwrap().files
    }

    /// A pass that broke off after it had proven the copies in "old".
    async fn carried(&self, bucket: &str, keep: &Keeping) -> (Way, Vec<Leaving>) {
        let way = Way::open(&self.e, &self.service, "k", "old").await;
        let way = way.ok().unwrap();
        let h = self.e.bucket(bucket).await.unwrap();
        let mut ready = Vec::new();
        for f in self.due(bucket, keep).await {
            let copy = way.carry(&h, &f).await.ok();
            let moving = Moving {
                copy: copy.clone(),
                problem: None,
            };
            h.db.moved(f.key.clone(), f.seq, moving).await.unwrap();
            ready.push(leaving(f, copy));
        }
        (way, ready)
    }

    async fn db(&self, bucket: &str) -> rusqlite::Connection {
        let id = self.e.head_bucket(bucket).await.unwrap().bucket_id;
        raw_db(&self.e, &id)
    }

    /// Every version there is was written `days` ago.
    async fn age(&self, bucket: &str, days: i64) {
        let by = days * DAY_MS;
        let sql = format!(
            "UPDATE versions SET last_modified_ms = last_modified_ms - {by}; \
             UPDATE current SET last_modified_ms = last_modified_ms - {by}"
        );
        self.db(bucket).await.execute_batch(&sql).unwrap();
    }

    async fn leave(&self, bucket: &str, keep: &Keeping, files: Vec<Leaving>) -> Option<Vec<Left>> {
        let h = self.e.bucket(bucket).await.unwrap();
        self.e.leave(&h, keep, files, now_ms()).await.unwrap()
    }

    async fn describe(&self, bucket: &str, key: &str, name: &str, value: &str) {
        let set = vec![(name.to_string(), Some(value.to_string()))];
        let done = self.e.describe_object(bucket, key, None, set, None, None);
        done.await.unwrap();
    }

    async fn is_there(&self, bucket: &str, key: &str) -> bool {
        let head = self.e.head_object(bucket, key, GetParams::default());
        head.await.is_ok()
    }

    async fn set(&self, bucket: &str, keep: Option<Keeping>) -> Result<BucketConfig> {
        let change = ConfigChange::Keeping(keep);
        self.e.change_config(bucket, change, None, None).await
    }

    /// A pass `days` from now on a server that has worked all along.
    async fn pass(&self, bucket: &str, days: i64) -> Option<Progress> {
        let then = now_ms() + days * DAY_MS;
        self.e.trust_clock(then);
        self.pass_at(bucket, then).await.unwrap()
    }

    async fn pass_at(&self, bucket: &str, then: i64) -> Result<Option<Progress>> {
        super::pass(&self.e, &self.service, bucket, then).await
    }

    /// What keeps the files waiting. A trial of the archive says the same,
    /// but for a quota: it stores nothing.
    async fn problem(&self, bucket: &str) -> Option<Why> {
        let report = self.pass(bucket, 31).await.unwrap();
        assert_eq!(report.waiting > 0, report.problem.is_some(), "{report:?}");
        let why = report.problem.map(|p| p.why);
        let by = self.e.bucket_config(bucket).await.unwrap().keeping;
        let by = by.unwrap();
        let Then::Archive(archive) = by.then else {
            panic!("the bucket has no archive");
        };
        let tried = try_archive(&self.e, &self.service, &by.by, bucket, &archive).await;
        let tried = tried.unwrap().map(|p| p.why);
        assert_eq!(tried, why.filter(|w| *w != Why::ArchiveFull));
        why
    }

    async fn read(&self, bucket: &str, key: &str) -> (ObjectRecord, Vec<u8>) {
        let mut got = self
            .e
            .get_object(bucket, key, GetParams::default())
            .await
            .unwrap();
        let mut out = Vec::new();
        if let Some(mut s) = got.body.take() {
            while let Some(c) = s.next().await {
                out.extend_from_slice(&c.unwrap());
            }
        }
        (got.record, out)
    }

    /// Names of the files of a bucket, one for every version of them.
    async fn versions_of(&self, bucket: &str) -> Vec<String> {
        let all = VersionParams {
            max_keys: 1000,
            ..Default::default()
        };
        let listed = self.e.list_object_versions(bucket, all, None).await;
        let entries = listed.unwrap().1.entries.into_iter();
        let key = |entry| match entry {
            VersionEntry::Version(v) => v.key,
            VersionEntry::CommonPrefix(p) => p,
        };
        entries.map(key).collect()
    }
}

fn leaving(f: Due, copy: Option<Copy>) -> Leaving {
    Leaving {
        key: f.key,
        seq: f.seq,
        copy,
    }
}

fn described_as(data: &[u8], meta: &[(&str, &str)]) -> PutParams {
    let mut p = put(data);
    p.meta = ObjectMeta {
        content_type: Some("text/plain".into()),
        user_meta: meta
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    };
    p
}

/// The files whose time is over get a copy that was compared with them and go,
/// the others stay for the reason that is theirs.
#[tokio::test]
async fn a_file_whose_time_is_over_goes_to_the_archive() {
    let (n, log) = told();
    n.e.create_bucket("scans", &anna(), true).await.unwrap();
    n.archive("old").await;
    let large: Vec<u8> = (0..700_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut p = described_as(
        b"one",
        &[
            ("operator", "Żaneta  Ó."),
            ("odd", "=?x"),
            (KEEP_DAYS, "60"),
        ],
    );
    p.tags = vec![("część ciała".into(), "dłoń & palec".into())];
    n.write("scans", "a/ręka 1+2.txt", b"one", p).await;
    n.write("scans", "large", &large, put(&large)).await;
    n.write("scans", "empty", b"", put(b"")).await;
    let forever = described_as(b"x", &[(KEEP_DAYS, "forever")]);
    n.write("scans", "forever", b"x", forever).await;
    let mut held = put(b"held");
    held.lock = LockRequest {
        legal_hold: Some(true),
        ..Default::default()
    };
    n.write("scans", "held", b"held", held).await;
    let mut sealed = put(b"sealed");
    sealed.sse = SseRequest::Customer(CustomerKey::from_bytes([7; 32]));
    n.write("scans", "sealed", b"sealed", sealed).await;

    n.keep("scans", "old").await;
    assert_eq!(n.pass("scans", 0).await, None, "sooner than a day after");
    let early = n.pass("scans", 29).await.unwrap();
    assert_eq!((early.gone, early.waiting, early.staying), (0, 0, 0));
    assert!(n.versions_of("old").await.is_empty());

    let (original, _) = n.read("scans", "a/ręka 1+2.txt").await;
    let report = n.pass("scans", 31).await.unwrap();
    assert_eq!((report.gone, report.waiting), (2, 0), "{report:?}");
    let staying = [("held", Why::Locked), ("sealed", Why::CustomerKey)];
    let staying = staying.map(|(k, why)| (k.to_string(), Problem::from(why)));
    assert_eq!(report.stay, staying);
    assert_eq!(report.problem, None);
    assert_eq!(
        n.versions_of("old").await,
        ["scans/empty", "scans/large"],
        "the file with 60 days of its own has another month"
    );
    assert_eq!(
        n.versions_of("scans").await,
        ["a/ręka 1+2.txt", "forever", "held", "sealed"]
    );
    let (copy, data) = n.read("old", "scans/large").await;
    assert!(data == large && copy.segments.is_some());

    let report = n.pass("scans", 61).await.unwrap();
    assert_eq!((report.gone, report.staying), (3, 2), "{report:?}");
    let (copy, data) = n.read("old", "scans/a/ręka 1+2.txt").await;
    assert_eq!(data, b"one");
    assert_eq!(copy.tags, original.tags);
    assert_eq!(copy.meta.content_type, original.meta.content_type);
    let told = |name: &str| {
        let meta = &copy.meta.user_meta;
        meta.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    };
    assert_eq!(told("operator").as_deref(), Some("Żaneta  Ó."));
    assert_eq!(told("odd").as_deref(), Some("=?x"));
    assert_eq!(told(SOURCE_SHA256), Some(sha(b"one")));
    assert_eq!(told(KEEP_DAYS), None, "the archive has times of its own");

    let again = n.pass("scans", 62).await.unwrap();
    assert_eq!((again.gone, again.waiting), (3, 0));
    assert_eq!(n.versions_of("old").await.len(), 3);
    let said = n.e.keeping_progress("scans").await.unwrap().unwrap();
    assert_eq!((said.gone, said.staying), (3, 2));
    let said: Vec<_> = went(&log)
        .into_iter()
        .map(|(bucket, d)| (bucket, d["files"].clone(), d["bytes"].clone()))
        .collect();
    let of = |files: u64, bytes: u64| ("scans".to_string(), files.into(), bytes.into());
    assert_eq!(said, [of(2, 700_000), of(1, 3)]);
    let (_, last) = went(&log).pop().unwrap();
    assert_eq!(
        (&last["then"], &last["archive"]),
        (&"archived".into(), &"old".into())
    );
    // Set anew, it counts anew.
    n.keep("scans", "old").await;
    assert_eq!(n.e.keeping_progress("scans").await.unwrap(), None);
}

/// A file a table names stays past its time and says which table; once none
/// does, it goes. While the host cannot say, nothing goes.
#[tokio::test]
async fn a_file_named_elsewhere_stays_and_says_what_names_it() {
    let (n, names) = told();
    n.bucket("scans").await;
    for key in ["a", "b", "c"] {
        n.write("scans", key, key.as_bytes(), put(key.as_bytes()))
            .await;
    }
    n.age("scans", 40).await;
    n.set_long_ago("scans", Then::Remove).await;
    names.name_elsewhere("scans", "b", Some("onkologia.badania"));
    let report = n.pass("scans", 0).await.unwrap();
    assert_eq!((report.gone, report.waiting, report.staying), (2, 0, 1));
    let named = Problem {
        why: Why::NamedElsewhere,
        code: "onkologia.badania".into(),
    };
    assert_eq!(report.stay, [("b".to_string(), named)]);
    assert_eq!(n.versions_of("scans").await, ["b"]);

    n.write("scans", "d", b"d", put(b"d")).await;
    n.age("scans", 40).await;
    names.fail_named(true);
    let then = now_ms() + DAY_MS;
    n.e.trust_clock(then);
    assert!(n.pass_at("scans", then).await.is_err());
    assert_eq!(n.versions_of("scans").await, ["b", "d"]);

    names.fail_named(false);
    names.name_elsewhere("scans", "b", None);
    let report = n.pass("scans", 2).await.unwrap();
    assert_eq!((report.gone, report.staying), (4, 0), "{report:?}");
    assert!(n.versions_of("scans").await.is_empty());
}

/// A copy from a pass that broke off is no reason to delete anything: it is
/// read once more, and described or written anew when it is not what it was.
#[tokio::test]
async fn a_copy_made_earlier_is_proven_again() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.archive("old").await;
    for key in ["same", "described", "lost", "changed there"] {
        n.write("scans", key, key.as_bytes(), put(key.as_bytes()))
            .await;
    }
    n.age("scans", 40).await;
    let to_old = Then::Archive("old".into());
    let keep = n.set_long_ago("scans", to_old).await;
    let forever = Keeping::new(Term::FOREVER, Vec::new(), Then::Remove, &anna());
    n.set("old", Some(forever)).await.unwrap();
    let (way, ready) = n.carried("scans", &keep).await;
    assert_eq!(n.versions_of("scans").await.len(), 4);
    let copies: Vec<Copy> = ready.into_iter().filter_map(|f| f.copy).collect();

    n.describe("scans", "described", "operator", "Ewa").await;
    n.describe("old", "scans/changed there", "operator", "Jan")
        .await;
    // How long the copy stays in the archive is the archive's own.
    n.describe("old", "scans/same", KEEP_DAYS, "90").await;
    let lost = Some(copies[2].version_id.clone());
    n.e.delete_object("old", "scans/lost", lost, false, None)
        .await
        .unwrap();
    let mut still = Vec::new();
    for copy in &copies {
        still.push(way.still_has(copy).await.ok().unwrap());
    }
    // In the order of the names: "changed there", "described", "lost", "same".
    assert_eq!(still, [false, true, false, true]);

    let report = n.pass("scans", 0).await.unwrap();
    assert_eq!((report.gone, report.waiting, report.staying), (4, 0, 0));
    assert!(n.versions_of("scans").await.is_empty());
    let copy = n.read("old", "scans/described").await.0;
    let ewa = ("operator".to_string(), "Ewa".to_string());
    assert!(copy.meta.user_meta.contains(&ewa));
    let copy = n.read("old", "scans/changed there").await.0;
    assert!(copy.meta.user_meta.iter().all(|(n, _)| n != "operator"));
    assert_eq!(n.read("old", "scans/lost").await.1, b"lost");
    let same = n.versions_of("old").await;
    assert_eq!(same.iter().filter(|k| *k == "scans/same").count(), 1);
}

/// The transaction that deletes sees what happened since the file was chosen.
#[tokio::test]
async fn what_changes_at_the_last_moment_keeps_the_file() {
    let (n, log) = told();
    n.e.create_bucket("scans", &anna(), true).await.unwrap();
    let keys = ["described", "gone", "held", "kept", "new", "retimed"];
    for key in keys {
        n.write("scans", key, b"old", put(b"old")).await;
    }
    n.age("scans", 40).await;
    let keep = n.set_long_ago("scans", Then::Remove).await;
    let due = n.due("scans", &keep).await;
    let due: Vec<_> = due.into_iter().map(|f| leaving(f, None)).collect();
    assert_eq!(due.len(), keys.len());

    // Another setting by now: nothing at all.
    let mut other = keep.clone();
    other.since_ms -= 1;
    assert!(n.leave("scans", &other, due.clone()).await.is_none());
    let e = &n.e;
    e.put_object_legal_hold("scans", "held", None, true, None)
        .await
        .unwrap();
    let until = Some(crate::store::lock::Retention {
        mode: crate::store::lock::LockMode::Governance,
        until_ms: now_ms() + DAY_MS,
    });
    e.put_object_retention("scans", "kept", None, until, false, None)
        .await
        .unwrap();
    n.write("scans", "new", b"new", put(b"new")).await;
    n.describe("scans", "retimed", KEEP_DAYS, "90").await;
    n.describe("scans", "described", "operator", "Ewa").await;
    let left = n.leave("scans", &keep, due).await.unwrap();
    let left: Vec<_> = left
        .iter()
        .map(|l| match l {
            Left::Gone { .. } => "gone",
            Left::Locked => "locked",
            Left::Changed => "changed",
        })
        .collect();
    // What is only described anew is as old as before.
    assert_eq!(
        left,
        ["gone", "gone", "locked", "locked", "changed", "changed"]
    );
    assert_eq!(n.read("scans", "new").await.1, b"new");
    let said = went(&log);
    assert_eq!(said.len(), 1);
    assert_eq!(
        (&said[0].1["files"], &said[0].1["then"]),
        (&2.into(), &"deleted".into())
    );
}

/// An original goes only with the very copy that was proven, described as it
/// is now.
#[tokio::test]
async fn an_original_described_anew_waits_for_its_copy() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.archive("old").await;
    n.write("scans", "a", b"scan", put(b"scan")).await;
    n.age("scans", 40).await;
    let to_old = Then::Archive("old".into());
    let keep = n.set_long_ago("scans", to_old).await;
    let changed = |left: Option<Vec<Left>>| matches!(left.unwrap()[..], [Left::Changed]);
    let f = n.due("scans", &keep).await.remove(0);
    let left = n.leave("scans", &keep, vec![leaving(f, None)]).await;
    assert!(changed(left), "there is no copy");

    let (_, mut ready) = n.carried("scans", &keep).await;
    let ready = ready.remove(0);
    let mut other = ready.clone();
    other.copy.as_mut().unwrap().version_id = "another".into();
    assert!(changed(n.leave("scans", &keep, vec![other]).await));
    n.describe("scans", "a", "operator", "Ewa").await;
    assert!(changed(n.leave("scans", &keep, vec![ready]).await));
    assert!(n.is_there("scans", "a").await);
}

/// Where earlier versions are kept, the one that goes leaves a delete marker
/// in the same transaction: whoever reads meanwhile finds the file or
/// nothing, never what was there before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_earlier_version_never_comes_back() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.write("scans", "null", b"before", put(b"before")).await;
    n.archive("versioned").await;
    n.versions("scans").await;
    let files: Vec<String> = (0..150).map(|i| format!("f{i:03}")).collect();
    for key in &files {
        n.write("versioned", key, b"before", put(b"before")).await;
        n.write("versioned", key, b"now", put(b"now")).await;
    }
    n.write("versioned", "one", b"now", put(b"now")).await;
    n.write("scans", "null", b"now", put(b"now")).await;
    // The current version is not the `null` one, which a marker of a bucket
    // with suspended versioning would replace.
    n.e.put_bucket_versioning("scans", Versioning::Suspended, None)
        .await
        .unwrap();
    for bucket in ["scans", "versioned"] {
        n.age(bucket, 40).await;
        n.set_long_ago(bucket, Then::Remove).await;
    }
    let since = "SELECT MIN(noncurrent_since_ms), MAX(noncurrent_since_ms) FROM versions \
                 WHERE is_delete_marker = 0 AND key <> 'one'";
    let times = |c: rusqlite::Connection| {
        let row = |r: &rusqlite::Row<'_>| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?));
        c.query_row(since, [], row).unwrap()
    };
    let before = times(n.db("versioned").await);

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = (0..3)
        .map(|at| {
            let (e, files, done) = (n.e.clone(), files.clone(), done.clone());
            tokio::spawn(async move {
                let mut seen = (0, 0);
                while !done.load(SeqCst) {
                    for key in files.iter().skip(at * 50) {
                        match e.head_object("versioned", key, GetParams::default()).await {
                            Ok(head) => {
                                assert_eq!(head.record.size, 3, "an earlier version");
                                seen.0 += 1;
                            }
                            Err(Error::DeleteMarker { .. }) => seen.1 += 1,
                            Err(e) => panic!("{e}"),
                        }
                    }
                }
                seen
            })
        })
        .collect();
    let report = n.pass("versioned", 0).await.unwrap();
    assert_eq!((report.gone, report.waiting), (151, 0));
    tokio::time::sleep(Duration::from_millis(50)).await;
    done.store(true, SeqCst);
    for r in readers {
        assert!(r.await.unwrap().1 > 0);
    }
    assert_eq!(
        times(n.db("versioned").await),
        before,
        "nor stays any longer"
    );
    assert!(!n.is_there("versioned", "one").await);
    let left = n.versions_of("versioned").await;
    assert_eq!(left.len(), 300, "a marker and the earlier version of each");
    assert!(!left.contains(&"one".to_string()), "nothing to hide");

    n.pass("scans", 0).await.unwrap();
    assert!(!n.is_there("scans", "null").await);
    let old = GetParams {
        version_id: Some("null".into()),
        ..Default::default()
    };
    let old = n.e.head_object("scans", "null", old).await.unwrap();
    assert_eq!(old.record.size, 6);
}

/// Files go in portions. Each is one transaction with one entry, which waits
/// in the bucket while the audit log does not take it, over a restart too.
#[tokio::test]
async fn no_file_goes_without_an_entry_and_no_entry_is_without_its_files() {
    let (n, log) = told();
    n.bucket("scans").await;
    for i in 0..205 {
        n.write("scans", &format!("f{i:03}"), b"scan", put(b"scan"))
            .await;
    }
    n.age("scans", 40).await;
    let keep = n.set_long_ago("scans", Then::Remove).await;

    // The store breaks in the middle of a portion.
    let db = n.db("scans").await;
    db.execute_batch(
        "CREATE TRIGGER broken BEFORE DELETE ON versions WHEN OLD.key = 'f150' \
         BEGIN SELECT RAISE(ABORT, 'broken'); END",
    )
    .unwrap();
    log.fail_audit(true);
    let then = now_ms();
    n.e.trust_clock(then);
    let r = n.pass_at("scans", then).await;
    assert!(r.is_err(), "{r:?}");
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    let files = "SELECT count(*) FROM versions";
    let entries = "SELECT count(*) FROM audit_outbox";
    assert_eq!(
        (count(files), count(entries)),
        (105, 1),
        "the first portion"
    );
    let said = n.e.keeping_progress("scans").await.unwrap().unwrap();
    assert_eq!((said.gone, said.waiting), (100, 105));
    assert_eq!(said.problem, Some(Why::OwnFault.into()), "for the console");

    db.execute_batch("DROP TRIGGER broken").unwrap();
    let report = n.pass("scans", 0).await.unwrap();
    assert_eq!((report.gone, report.waiting), (205, 0));
    assert_eq!(report.problem, None);
    assert_eq!((count(files), count(entries)), (0, 3));
    assert!(went(&log).is_empty());
    drop(db);
    n.e.close();

    // The node starts again, and the log takes entries.
    let mut cfg = EngineConfig::new(n.dir.path().join("vol"));
    cfg.min_part_size = PART;
    let log = Arc::new(keys(n.dir.path()));
    let e = Engine::open(cfg, log.clone()).unwrap();
    let h = e.bucket("scans").await.unwrap();
    e.deliver_audit(&h).await.unwrap();
    let said = went(&log);
    let files: Vec<_> = said.iter().map(|(_, d)| d["files"].clone()).collect();
    assert_eq!(files, [100, 100, 5].map(serde_json::Value::from));
    assert!(said
        .iter()
        .all(|(b, d)| b == "scans" && d["then"] == "deleted"));
    assert_eq!(e.bucket_config("scans").await.unwrap().keeping, Some(keep));
    e.close();
}

/// Nothing happens sooner than a day after a time was saved, of a single file
/// too.
#[tokio::test]
async fn a_new_time_of_one_file_waits_for_a_day_too() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    let mut p = put(b"scan");
    p.meta.user_meta = vec![(KEEP_DAYS.into(), "forever".into())];
    n.write("scans", "a", b"scan", p).await;
    n.age("scans", 40).await;
    n.set_long_ago("scans", Then::Remove).await;
    n.describe("scans", "a", KEEP_DAYS, "30").await;
    let (rec, _) = n.read("scans", "a").await;
    let kept = n.e.kept("scans", "a", &rec.version_id).await;
    let kept = kept.unwrap().unwrap();
    let due = kept.due_ms.unwrap();
    assert!(due > now_ms() + DAY_MS && due <= kept.starts_ms);
    assert_eq!(n.pass("scans", 0).await.unwrap().gone, 0);
    assert_eq!(n.pass("scans", 2).await.unwrap().gone, 1);
}

/// A server that was off for days, or whose clock was set, takes nothing away
/// for a day: until then somebody can see that the date is wrong.
#[tokio::test]
async fn nothing_goes_by_a_clock_that_jumped() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.set_long_ago("scans", Then::Remove).await;
    let old = |key: &'static str| {
        let n = &n;
        async move {
            n.write("scans", key, b"scan", put(b"scan")).await;
            n.age("scans", 40).await;
        }
    };
    const HOUR: i64 = keeping::HOUR_MS;
    let start = now_ms().div_euclid(HOUR) * HOUR;
    // At the full hours from `start` on: how many went so far, and until
    // when the others wait.
    let pass = |hours: i64| {
        let n = &n;
        async move {
            let report = n.pass_at("scans", start + hours * HOUR).await;
            let report = report.unwrap().unwrap();
            let until = report.rests_until_ms.map(|ms| (ms - start) / HOUR);
            (report.gone, report.waiting, until)
        }
    };
    old("a").await;
    n.e.trust_clock(start);
    assert_eq!(pass(23).await, (1, 0, None), "off for less than a day");

    old("b").await;
    let back = 23 + 72;
    assert_eq!(pass(back).await, (1, 1, Some(back + 25)));
    let (rec, _) = n.read("scans", "b").await;
    let kept = n.e.kept("scans", "b", &rec.version_id).await;
    let due = kept.unwrap().unwrap().due_ms;
    assert_eq!(
        due,
        Some(start + (back + 25) * HOUR),
        "the file says so too"
    );
    assert_eq!(pass(back + 1).await, (1, 1, Some(back + 25)));
    assert_eq!(pass(back + 24).await, (1, 1, Some(back + 25)));
    assert_eq!(pass(back + 25).await, (2, 0, None));

    // A year ahead, where a file of today is old, and back again.
    n.write("scans", "new", b"scan", put(b"scan")).await;
    let now = back + 26;
    let ahead = now + 365 * 24;
    assert_eq!(pass(ahead).await, (2, 1, Some(ahead + 25)));
    assert_eq!(pass(ahead + 1).await, (2, 1, Some(ahead + 25)));
    old("c").await;
    assert_eq!(pass(now + 2).await, (2, 2, Some(now + 27)));
    assert_eq!(pass(now + 26).await, (2, 2, Some(now + 27)));
    assert_eq!(pass(now + 27).await, (4, 0, None));
}

/// The day after a time was set is the only one its files wait for.
#[tokio::test]
async fn a_new_time_waits_for_one_day_only() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.write("scans", "a", b"scan", put(b"scan")).await;
    n.age("scans", 40).await;
    // The first look at the clock of all is as the server starts.
    let first = n.e.look_at_clock(now_ms()).await.unwrap().unwrap();
    let keep = Keeping::new(
        Term::parse("30").unwrap(),
        Vec::new(),
        Then::Remove,
        &anna(),
    );
    let starts = keep.starts_ms();
    n.set("scans", Some(keep)).await.unwrap();
    assert!(first <= starts);
    for hour in [12, 1] {
        let look = n.e.look_at_clock(starts - hour * keeping::HOUR_MS).await;
        look.unwrap();
    }
    let report = n.pass_at("scans", starts).await.unwrap().unwrap();
    assert_eq!((report.gone, report.rests_until_ms), (1, None));
}

/// Somebody deleted an old file and thought better of it: it does not go
/// again within the hour.
#[tokio::test]
async fn a_file_brought_back_stays_a_day_at_least() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.archive("scans").await;
    n.write("scans", "a", b"scan", put(b"scan")).await;
    n.age("scans", 40).await;
    n.set_long_ago("scans", Then::Remove).await;
    let gone = n.e.delete_object("scans", "a", None, false, None).await;
    let marker = gone.unwrap().version_id;
    assert_eq!(n.pass("scans", 0).await.unwrap().gone, 0);
    n.e.delete_object("scans", "a", marker, false, None)
        .await
        .unwrap();
    assert_eq!(n.pass("scans", 0).await.unwrap().gone, 0);
    assert!(n.is_there("scans", "a").await);
    assert_eq!(n.pass("scans", 2).await.unwrap().gone, 1);
}

/// Trouble with the archive keeps every file waiting and is named; the next
/// pass goes on by itself once it is over.
#[tokio::test]
async fn an_archive_in_trouble_keeps_the_files_waiting() {
    let full = QuotaLimits {
        bytes: Some(1),
        objects: None,
    };
    let n = Node::new(|dir| Arc::new(keys(dir).with_bucket_quota("full", full)));
    n.bucket("scans").await;
    n.write("scans", "a", b"scan", put(b"scan")).await;
    n.keep("scans", "old").await;
    assert_eq!(n.problem("scans").await, Some(Why::ArchiveGone));
    n.bucket("old").await;
    assert_eq!(n.problem("scans").await, Some(Why::ArchiveUnversioned));
    assert!(n.versions_of("old").await.is_empty());
    n.versions("old").await;
    let policy = r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:PutObject","Resource":"arn:aws:s3:::old/*"}]}"#;
    let e = &n.e;
    e.put_bucket_policy("old", Some(policy), None)
        .await
        .unwrap();
    assert_eq!(n.problem("scans").await, Some(Why::ArchiveDenied));
    e.put_bucket_policy("old", None, None).await.unwrap();

    n.archive("full").await;
    n.keep("scans", "full").await;
    assert_eq!(n.problem("scans").await, Some(Why::ArchiveFull));
    let gone = Principal {
        owner_id: "somebody".into(),
        ..Default::default()
    };
    n.keep_for("scans", "old", &gone).await;
    assert_eq!(n.problem("scans").await, Some(Why::Nobody));

    n.keep("scans", "old").await;
    assert_eq!(n.problem("scans").await, None);
    assert_eq!(n.versions_of("old").await, ["scans/a"]);
    assert!(n.versions_of("scans").await.is_empty());
}

/// The archive is on another node: the files go there through the nodes'
/// own connection, wait while the node does not answer or cannot say that the
/// copies it confirmed are on its disk, and go on after it.
#[tokio::test]
async fn an_archive_on_another_node_is_waited_for() {
    let far = Node::with(Durability::Relaxed, |dir| Arc::new(keys(dir)));
    far.archive("old").await;
    let service = GuardedService::new(far.service.clone(), far.e.clone(), ConnInfo::default());
    let mut entry = None;
    let near = Node::new(|dir| {
        let platform = Arc::new(Entry::beside(dir, "old", service));
        entry = Some(platform.clone());
        platform
    });
    let entry = entry.unwrap();
    near.bucket("scans").await;
    let large: Vec<u8> = (0..300_000u32).map(|i| (i % 249) as u8).collect();
    near.write("scans", "large", &large, put(&large)).await;
    near.write("scans", "small", b"scan", put(b"scan")).await;
    near.keep("scans", "old").await;

    entry.silent.store(true, SeqCst);
    assert_eq!(near.problem("scans").await, Some(Why::ArchiveSilent));
    entry.silent.store(false, SeqCst);
    // As after a write its disk did not take.
    let disk = far.e.volume().settling.lock().take();
    let report = near.pass("scans", 31).await.unwrap();
    assert_eq!((report.gone, report.waiting), (0, 2));
    assert_eq!(report.problem.map(|p| p.why), Some(Why::ArchiveSilent));
    assert_eq!(near.versions_of("scans").await, ["large", "small"]);
    assert_eq!(far.versions_of("old").await.len(), 2, "both read back well");
    *far.e.volume().settling.lock() = disk;
    assert_eq!(near.problem("scans").await, None);
    assert_eq!(far.versions_of("old").await, ["scans/large", "scans/small"]);
    assert!(far.read("old", "scans/large").await.1 == large);
    assert!(near.versions_of("scans").await.is_empty());
}

fn spoil(node: &Node, bucket_id: &str, data: &[u8]) {
    let root = node.dir.path().join("vol");
    let files = files_under(&root).into_iter().filter(|f| {
        f.to_string_lossy().contains(bucket_id) && std::fs::read(f).is_ok_and(|d| d == data)
    });
    let file = files.last().expect("the data of the file");
    let mut spoiled = data.to_vec();
    spoiled[0] ^= 1;
    std::fs::write(file, spoiled).unwrap();
}

/// An original that is not what it was, and a copy that is not the original,
/// are found out. Neither makes the archive grow with every pass.
#[tokio::test]
async fn a_damaged_file_and_a_copy_that_differs_are_found_out() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.archive("old").await;
    for bucket in ["scans", "old"] {
        n.plain(bucket).await;
    }
    let id = |bucket: &'static str| {
        let e = n.e.clone();
        async move { e.head_bucket(bucket).await.unwrap().bucket_id }
    };
    n.write("scans", "good", b"a good one", put(b"a good one"))
        .await;
    n.age("scans", 40).await;
    let to_old = Then::Archive("old".into());
    let keep = n.set_long_ago("scans", to_old).await;
    n.carried("scans", &keep).await;
    spoil(&n, &id("old").await, b"a good one");
    n.write("scans", "spoiled", b"a bad one", put(b"a bad one"))
        .await;
    n.age("scans", 40).await;
    spoil(&n, &id("scans").await, b"a bad one");
    for _ in 0..2 {
        let report = n.pass("scans", 0).await.unwrap();
        assert_eq!((report.gone, report.waiting), (0, 0), "{report:?}");
        let stay = [("good", Why::CopyDiffers), ("spoiled", Why::Damaged)];
        let stay = stay.map(|(k, why)| (k.to_string(), Problem::from(why)));
        assert_eq!(report.stay, stay);
    }
    assert_eq!(n.versions_of("old").await, ["scans/good"]);
    assert_eq!(n.versions_of("scans").await, ["good", "spoiled"]);
}

/// Two buckets that are each other's archive do not send a file round.
#[tokio::test]
async fn a_file_from_the_archive_does_not_come_back() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.archive("scans").await;
    n.archive("older").await;
    n.write("scans", "x", b"x", put(b"x")).await;
    n.keep("scans", "older").await;
    n.keep("older", "scans").await;
    for _ in 0..3 {
        n.pass("scans", 31).await;
        n.pass("older", 31).await;
    }
    assert_eq!(n.versions_of("scans").await, ["older/scans/x"]);
    assert!(n.versions_of("older").await.is_empty());
    let report = n.pass("scans", 31).await.unwrap();
    assert_eq!(
        report.stay,
        [("older/scans/x".into(), Why::CameBack.into())]
    );
}

/// The window counts what is there before anything is set.
#[tokio::test]
async fn a_bucket_says_what_it_holds() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.e.create_bucket("scans", &anna(), true).await.unwrap();
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\0IEND\xaeB`\x82";
    n.write("scans", "1.png", png, put(png)).await;
    n.write("scans", "2.png", png, put(png)).await;
    let own = described_as(b"x", &[(KEEP_DAYS, "90")]);
    n.write("scans", "x", b"x", own).await;
    let mut held = put(b"held");
    held.lock.legal_hold = Some(true);
    n.write("scans", "held", b"held", held).await;
    let alike = n.e.files_alike("scans").await.unwrap();
    let count = |f: &dyn Fn(&&crate::store::keeping::Alike) -> bool| -> u64 {
        alike.iter().filter(f).map(|a| a.files).sum()
    };
    assert_eq!(count(&|_| true), 4);
    assert_eq!(count(&|a| a.kind.as_deref() == Some("png")), 2);
    assert_eq!(count(&|a| a.own == Term::parse("90")), 1);
    assert_eq!(count(&|a| a.locked), 1);

    // By kind, and only one of the times there are.
    let forever = vec![(Kind::Png, Term::FOREVER)];
    let days = Term::parse("30").unwrap();
    let then = || Then::Archive("old".into());
    let e = &n.e;
    let set = |kinds, then| n.set("scans", Some(Keeping::new(days, kinds, then, &anna())));
    set(forever.clone(), then()).await.unwrap();
    let node = &n;
    let kept = |key: &'static str| async move {
        let (rec, _) = node.read("scans", key).await;
        e.kept("scans", key, &rec.version_id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(kept("1.png").await.due_ms, None);
    let x = kept("x").await;
    assert_eq!(
        (x.own, x.usual, x.term),
        (Term::parse("90"), days, Term::parse("90").unwrap())
    );
    assert!(kept("held").await.locked);

    let twice = [forever.clone(), forever].concat();
    for (kinds, then) in [(twice, then()), (Vec::new(), Then::Archive("scans".into()))] {
        let refused = set(kinds, then).await;
        assert!(matches!(refused, Err(Error::InvalidArgument(_))));
    }
    let odd = described_as(b"y", &[(KEEP_DAYS, "45")]);
    let sent = e.put_object("scans", "y", body(b"y"), odd).await;
    assert!(matches!(sent, Err(Error::InvalidArgument(_))));
}

/// The lifecycle rules leave the current files of a bucket that says how
/// long they stay alone, also when a pass had chosen them before.
#[tokio::test]
async fn cleanup_rules_take_no_file_that_has_a_time() {
    use crate::store::lifecycle::LifecycleConfig;
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.write("scans", "a", b"a", put(b"a")).await;
    let rules: LifecycleConfig = serde_json::from_value(serde_json::json!({
        "rules": [{"id": "r", "enabled": true, "expiration": {"days": 1}}]
    }))
    .unwrap();
    let change = ConfigChange::Lifecycle(Some(rules));
    n.e.change_config("scans", change, None, None)
        .await
        .unwrap();
    let expires = || async {
        let head = n.e.head_object("scans", "a", GetParams::default());
        head.await.unwrap().expiration.is_some()
    };
    assert!(expires().await);
    n.keep("scans", "old").await;
    assert!(!expires().await);
    let far = now_ms() + 100 * DAY_MS;
    let report = n.e.apply_lifecycle("scans", far).await.unwrap();
    assert!(report.is_empty(), "{report:?}");
    n.set("scans", None).await.unwrap();
    let report = n.e.apply_lifecycle("scans", far).await.unwrap();
    assert_eq!(report.expired, 1);
}
