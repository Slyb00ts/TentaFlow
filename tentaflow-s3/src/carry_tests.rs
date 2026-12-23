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
use crate::store::tests::{body, files_under, put};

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

impl Node {
    fn new(platform: impl FnOnce(&Path) -> Arc<dyn Platform>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = EngineConfig::new(dir.path().join("vol"));
        cfg.min_part_size = PART;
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

    async fn set(&self, bucket: &str, keep: Option<Keeping>) -> Result<BucketConfig> {
        let change = ConfigChange::Keeping(keep);
        self.e.change_config(bucket, change, None, None).await
    }

    /// A pass `days` from now.
    async fn pass(&self, bucket: &str, days: i64) -> Option<Progress> {
        let then = now_ms() + days * DAY_MS;
        archive_bucket(&self.e, &self.service, bucket, then)
            .await
            .unwrap()
    }

    /// What keeps the files waiting. A trial of the archive says the same,
    /// but for a quota: it stores nothing.
    async fn problem(&self, bucket: &str) -> Option<Why> {
        let report = self.pass(bucket, 31).await.unwrap();
        assert_eq!(report.waiting > 0, report.problem.is_some(), "{report:?}");
        let why = report.problem.map(|p| p.why);
        let by = self.e.bucket_config(bucket).await.unwrap().keeping;
        let by = by.unwrap().by;
        let tried = try_archive(&self.e, &self.service, &by, bucket, &report.archive).await;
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

/// The files whose time is over get a copy that was compared with them, the
/// others stay for the reason that is theirs, and no original goes away.
#[tokio::test]
async fn a_file_whose_time_is_over_gets_a_proven_copy_in_the_archive() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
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
    assert_eq!((early.copied, early.waiting, early.staying), (0, 0, 0));
    assert!(n.versions_of("old").await.is_empty());

    let report = n.pass("scans", 31).await.unwrap();
    assert_eq!((report.copied, report.waiting), (2, 0), "{report:?}");
    let staying = [("held", Why::Locked), ("sealed", Why::CustomerKey)];
    let staying = staying.map(|(k, why)| (k.to_string(), Problem::from(why)));
    assert_eq!(report.stay, staying);
    assert_eq!(report.problem, None);
    assert_eq!(
        n.versions_of("old").await,
        ["scans/empty", "scans/large"],
        "the file with 60 days of its own has another month"
    );
    let (copy, data) = n.read("old", "scans/large").await;
    assert!(data == large && copy.segments.is_some());

    let report = n.pass("scans", 61).await.unwrap();
    assert_eq!((report.copied, report.staying), (3, 2), "{report:?}");
    let (copy, data) = n.read("old", "scans/a/ręka 1+2.txt").await;
    assert_eq!(data, b"one");
    let (original, _) = n.read("scans", "a/ręka 1+2.txt").await;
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

    // Once is enough, and everything is where it was.
    let again = n.pass("scans", 62).await.unwrap();
    assert_eq!((again.copied, again.waiting), (3, 0));
    assert_eq!(n.versions_of("old").await.len(), 3);
    assert_eq!(n.versions_of("scans").await.len(), 6);
    let said = n.e.keeping_progress("scans").await.unwrap().unwrap();
    assert_eq!((said.copied, said.staying), (3, 2));
}

/// A description changed after the copy was made reaches the archive before
/// the copy counts again; a new file of the same name never takes the place
/// of an earlier copy.
#[tokio::test]
async fn what_changes_after_the_copy_reaches_the_archive_too() {
    let n = Node::new(|dir| Arc::new(keys(dir)));
    n.bucket("scans").await;
    n.archive("old").await;
    n.write("scans", "a", b"first", put(b"first")).await;
    n.keep("scans", "old").await;
    n.pass("scans", 31).await;
    let set = vec![("operator".to_string(), Some("Ewa".to_string()))];
    n.e.describe_object("scans", "a", None, set, None, None)
        .await
        .unwrap();
    let kept = || async {
        let (rec, _) = n.read("scans", "a").await;
        n.e.kept("scans", "a", &rec.version_id)
            .await
            .unwrap()
            .unwrap()
    };
    assert!(!kept().await.copied());
    n.pass("scans", 31).await;
    assert!(kept().await.copied());
    let (copy, data) = n.read("old", "scans/a").await;
    assert_eq!(data, b"first");
    assert!(copy
        .meta
        .user_meta
        .contains(&("operator".into(), "Ewa".into())));
    assert_eq!(n.versions_of("old").await.len(), 2);

    // How long the original stays is nothing the copy has to know.
    let set = vec![(KEEP_DAYS.to_string(), Some("60".to_string()))];
    n.e.describe_object("scans", "a", None, set, None, None)
        .await
        .unwrap();
    let now = kept().await;
    assert!(now.copied() && now.term == Term::parse("60").unwrap());

    n.write("scans", "a", b"second", put(b"second")).await;
    assert!(!kept().await.copied());
    n.pass("scans", 31).await;
    assert_eq!(n.versions_of("old").await.len(), 3);
    assert_eq!(n.read("old", "scans/a").await.1, b"second");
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
}

/// The archive is on another node: the files go there through the nodes'
/// own connection, wait while the node does not answer, and go on after it.
#[tokio::test]
async fn an_archive_on_another_node_is_waited_for() {
    let far = Node::new(|dir| Arc::new(keys(dir)));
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
    assert_eq!(near.problem("scans").await, None);
    assert_eq!(far.versions_of("old").await, ["scans/large", "scans/small"]);
    assert!(far.read("old", "scans/large").await.1 == large);
    assert_eq!(near.versions_of("scans").await.len(), 2);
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
    n.write("scans", "spoiled", b"a bad one", put(b"a bad one"))
        .await;
    spoil(&n, &id("scans").await, b"a bad one");
    n.keep("scans", "old").await;
    let report = n.pass("scans", 31).await.unwrap();
    assert_eq!(report.stay, [("spoiled".into(), Why::Damaged.into())]);
    assert_eq!(n.versions_of("old").await, ["scans/good"]);

    // The copy was sent, and this node stopped before it was read back.
    let h = n.e.bucket("scans").await.unwrap();
    let (rec, _) = n.read("scans", "good").await;
    let of_good = || async {
        let kept = n.e.kept("scans", "good", &rec.version_id).await;
        kept.unwrap().unwrap().moving
    };
    let mut moving = of_good().await;
    moving.problem = Some(Why::CopyDiffers.into());
    h.db.moved("good".into(), rec.seq, moving).await.unwrap();
    spoil(&n, &id("old").await, b"a good one");
    for _ in 0..2 {
        let report = n.pass("scans", 31).await.unwrap();
        assert_eq!((report.copied, report.staying), (0, 2));
        assert_eq!(report.stay[0], ("good".into(), Why::CopyDiffers.into()));
        assert!(!of_good().await.is_in("old"));
    }
    assert_eq!(n.versions_of("old").await, ["scans/good"]);
    assert_eq!(n.read("scans", "good").await.1, b"a good one");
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
    assert_eq!(n.versions_of("scans").await, ["older/scans/x", "x"]);
    assert_eq!(n.versions_of("older").await, ["scans/x"]);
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
