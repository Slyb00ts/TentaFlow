//! What a bucket asks of files that come: compared with what their sender
//! says of them, the journal of it, files sent twice, and names.

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;

use super::checksum::{self, ChecksumAlgorithm};
use super::engine::{
    ChecksumRequest, CompleteChecks, CompletePart, CopyParams, Engine, PartOutcome, PutOutcome,
    PutParams, TRANSFER_REFUSED,
};
use super::meta::{ConfigChange, ObjectMeta, WriteCond};
use super::naming::{NamePart, NameRules};
use super::security::BucketEncryption;
use super::tests::{body, files_under, open, owner, put, raw_db};
use super::transfer::{
    Lines, Outcome, Transfer, TransferRules, READ_AT_ONCE, SOURCE_ID, SOURCE_SHA256,
};
use crate::error::{Error, Result};

const PART: usize = 64 * 1024;

fn sha(data: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data))
}

fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    let next = |_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as u8
    };
    (0..len).map(next).collect()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// What a program says about the file where it comes from.
fn from(id: &str, sum: Option<&str>) -> ObjectMeta {
    let said = [(SOURCE_ID, Some(id)), (SOURCE_SHA256, sum)];
    ObjectMeta {
        user_meta: said
            .into_iter()
            .filter_map(|(n, v)| Some((n.to_string(), v?.to_string())))
            .collect(),
        ..Default::default()
    }
}

fn said(data: &[u8], meta: ObjectMeta) -> PutParams {
    PutParams {
        meta,
        actor: Some("user:anna".into()),
        ..put(data)
    }
}

struct Box_ {
    e: Arc<Engine>,
    dir: tempfile::TempDir,
}

impl Box_ {
    async fn new(rules: TransferRules) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let e = open(dir.path(), PART as u64);
        e.create_bucket("b", &owner(), false).await.unwrap();
        let this = Self { e, dir };
        this.rules(rules).await;
        this
    }

    async fn rules(&self, rules: TransferRules) {
        let change = ConfigChange::Transfer(Some(rules));
        self.e.change_config("b", change, None, None).await.unwrap();
    }

    async fn send(&self, key: &str, data: &[u8], meta: ObjectMeta) -> Result<PutOutcome> {
        self.e
            .put_object("b", key, body(data), said(data, meta))
            .await
    }

    async fn part(
        &self,
        key: &str,
        id: &str,
        n: u32,
        data: &[u8],
        sum: bool,
    ) -> Result<PartOutcome> {
        let sum = if sum {
            ChecksumRequest::of(data)
        } else {
            ChecksumRequest::default()
        };
        let len = Some(data.len() as u64);
        self.e
            .upload_part("b", key, id, n, body(data), len, None, sum)
            .await
    }

    async fn create(&self, key: &str, meta: ObjectMeta) -> Result<String> {
        self.e
            .create_multipart("b", key, meta, None, None, Default::default(), Vec::new())
            .await
    }

    /// Sends the file in parts, each with or without a checksum.
    async fn in_parts(
        &self,
        key: &str,
        data: &[u8],
        meta: ObjectMeta,
        sums: bool,
    ) -> Result<PutOutcome> {
        let id = self.create(key, meta).await?;
        let mut parts = Vec::new();
        for (n, piece) in (1..).zip(data.chunks(PART)) {
            parts.push(CompletePart {
                part_number: n,
                etag: self.part(key, &id, n, piece, sums).await?.etag,
                checksum: None,
            });
        }
        let checks = CompleteChecks {
            actor: Some("user:anna".into()),
            ..Default::default()
        };
        self.e
            .complete_multipart("b", key, &id, parts, None, WriteCond::None, checks)
            .await
    }

    async fn copy(&self, from: &str, to: &str, replace: Option<ObjectMeta>) -> Result<PutOutcome> {
        let p = CopyParams {
            cond: Default::default(),
            replace_meta: replace,
            checksum_algorithm: None,
            dest_cond: WriteCond::None,
            src_version_id: None,
            replace_tags: None,
            lock: Default::default(),
            actor: None,
            sse: Default::default(),
            src_sse_c: None,
        };
        self.e.copy_object("b", from, "b", to, p).await.map(|r| r.0)
    }

    async fn journal(&self) -> Vec<Transfer> {
        let all = Lines {
            limit: 100,
            ..Default::default()
        };
        let mut lines = self.e.transfers("b", all).await.unwrap().lines;
        lines.reverse();
        lines
    }

    async fn outcomes(&self) -> Vec<(String, Outcome)> {
        let lines = self.journal().await;
        lines.into_iter().map(|l| (l.key, l.outcome)).collect()
    }

    async fn sha_of(&self, key: &str) -> Option<String> {
        let o = self.e.head_object("b", key, Default::default()).await;
        o.unwrap().record.sha256
    }

    fn data_files(&self) -> usize {
        let data = |p: &Path| p.components().any(|c| c.as_os_str() == "data");
        let all = files_under(&self.dir.path().join("vol"));
        all.iter().filter(|p| data(p)).count()
    }
}

const REQUIRED: TransferRules = TransferRules {
    checksum_required: true,
    refuse_same_content: false,
};
const ONE_OF_EACH: TransferRules = TransferRules {
    checksum_required: false,
    refuse_same_content: true,
};

/// GEN 9, GEN 11: a program cut a gzip off and sent what it had, whole and
/// with a correct transfer. The file differs from the one at the source, so
/// it is refused, nothing of it stays, and the journal, the audit log and the
/// answer say so. The whole file is taken afterwards.
#[tokio::test]
async fn a_file_cut_off_at_its_source_is_refused_and_written_down() {
    let b = Box_::new(REQUIRED).await;
    let whole = gzip(&noise(3 * PART, 7));
    let cut = &whole[..whole.len() - 1000];
    let sum = sha(&whole);
    let meta = || from("sekwenator/2026-12/run-7.fastq.gz", Some(&sum));

    let r = b.send("run-7.fastq.gz", cut, meta()).await;
    assert!(
        matches!(&r, Err(Error::ChecksumMismatch(c)) if c.claimed == sum),
        "{r:?}"
    );
    // Large files come in parts, each of which arrives as it was sent.
    let r = b.in_parts("run-7.fastq.gz", cut, meta(), true).await;
    assert!(matches!(r, Err(Error::ChecksumMismatch(_))), "{r:?}");
    assert_eq!(b.data_files(), 0);
    let there = b.e.head_object("b", "run-7.fastq.gz", Default::default());
    assert!(matches!(there.await, Err(Error::NoSuchKey)));

    b.send("run-7.fastq.gz", &whole, meta()).await.unwrap();
    let lines = b.journal().await;
    let outcomes: Vec<_> = lines.iter().map(|l| l.outcome).collect();
    let (bad, good) = (Outcome::Mismatch, Outcome::Match);
    assert_eq!(outcomes, [bad, bad, good]);
    for l in &lines {
        assert_eq!(
            l.source_id.as_deref(),
            Some("sekwenator/2026-12/run-7.fastq.gz")
        );
        assert_eq!(l.claimed.as_deref(), Some(sum.as_str()));
        assert_eq!(l.actor.as_deref(), Some("user:anna"));
    }
    assert_eq!(lines[0].computed, Some(sha(cut)));
    assert_eq!(lines[1].computed, Some(sha(cut)));
    assert_eq!(
        (lines[2].size, &lines[2].computed),
        (Some(whole.len() as u64), &None)
    );

    let refused = Lines {
        refused: true,
        limit: 10,
        text: Some("RUN-7".into()),
        ..Default::default()
    };
    let page = b.e.transfers("b", refused).await.unwrap();
    assert_eq!((page.lines.len(), page.next), (2, None));
    b.e.close();
}

/// One question reads no more than a part of a long list. What was looked for
/// is found by going on, however far down it is.
#[tokio::test]
async fn a_search_goes_on_where_it_stopped() {
    let b = Box_::new(TransferRules::default()).await;
    let id = b.e.head_bucket("b").await.unwrap().bucket_id;
    raw_db(&b.e, &id)
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
             INSERT INTO transfers (time_ms, key, outcome) \
             SELECT i, iif(i = 2, 'Szukany.vcf', 'plik-' || i), \
             iif(i % 2 = 0, 'mismatch', 'match') FROM n",
            [READ_AT_ONCE as i64 + 5],
        )
        .unwrap();
    let ask = |text: &str, refused, before| {
        let lines = Lines {
            text: Some(text.into()),
            refused,
            before,
            limit: 10,
        };
        b.e.transfers("b", lines)
    };
    let page = ask("szukany", false, None).await.unwrap();
    assert_eq!((page.lines.len(), page.next), (0, Some(6)));
    let page = ask("szukany", false, page.next).await.unwrap();
    assert_eq!((page.lines[0].id, page.next), (2, None));
    // The refused ones are fewer, so one question is enough.
    let page = ask("szukany", true, None).await.unwrap();
    assert_eq!((page.lines[0].id, page.next), (2, None));
    // A full page goes on after its last line.
    let page = ask("plik", false, None).await.unwrap();
    assert_eq!((page.lines.len(), page.next), (10, Some(page.lines[9].id)));
    b.e.close();
}

/// A bucket that asks for a checksum takes any of those S3 programs send, and
/// refuses a file without one before it is sent.
#[tokio::test]
async fn a_bucket_that_asks_for_a_checksum_takes_no_file_without_one() {
    let b = Box_::new(REQUIRED).await;
    let data = noise(3 * PART, 1);
    let none = ObjectMeta::default;

    let r = b.send("plain", &data, none()).await;
    assert!(matches!(r, Err(Error::ChecksumMissing)), "{r:?}");
    let r = b.in_parts("plain", &data, none(), false).await;
    assert!(matches!(r, Err(Error::ChecksumMissing)), "{r:?}");
    let bad = b.send("plain", &data, from("x", Some("12"))).await;
    assert!(matches!(bad, Err(Error::InvalidDigest(_))), "{bad:?}");

    let crc = PutParams {
        checksum: ChecksumRequest {
            algorithm: Some(ChecksumAlgorithm::Crc32c),
            expected: Some({
                let mut h = checksum::Hasher::new(ChecksumAlgorithm::Crc32c);
                h.update(&data);
                checksum::b64(&h.finalize())
            }),
            trailer: None,
        },
        ..put(&data)
    };
    b.e.put_object("b", "crc", body(&data), crc).await.unwrap();
    b.in_parts("parts", &data, none(), true).await.unwrap();
    // Said once for the whole file, so the parts need none.
    let whole = from("whole", Some(&sha(&data)));
    b.in_parts("whole", &data, whole, false).await.unwrap();
    assert_eq!(b.sha_of("whole").await, Some(sha(&data)));

    let taken = b.journal().await;
    let algorithms: Vec<_> = taken
        .iter()
        .map(|l| (l.key.as_str(), l.outcome, l.algorithm.as_deref()))
        .collect();
    assert_eq!(
        algorithms,
        [
            ("plain", Outcome::Missing, None),
            ("plain", Outcome::Missing, None),
            ("crc", Outcome::Match, Some("CRC32C")),
            ("parts", Outcome::Match, Some("CRC64NVME")),
            ("whole", Outcome::Match, Some("SHA256")),
        ]
    );

    // Any other bucket takes them as before, and writes nothing down.
    b.rules(TransferRules::default()).await;
    b.send("plain", &data, from("x", Some("12"))).await.unwrap();
    assert_eq!(b.journal().await.len(), taken.len());
    b.e.close();
}

/// GEN 11: the same source file is kept once. The program that sent it again
/// learns where it is, before it sends the data; a changed file is a new
/// version, and a deleted one may come back.
#[tokio::test]
async fn a_source_file_sent_twice_is_kept_once() {
    let b = Box_::new(REQUIRED).await;
    let data = noise(2 * PART, 3);
    let sum = sha(&data);
    let first = b
        .send("a.bam", &data, from("lims/1", Some(&sum)))
        .await
        .unwrap();

    let never: super::io::BodyStream = Box::pin(futures::stream::once(async {
        panic!("the data was read");
        #[allow(unreachable_code)]
        Ok(Bytes::new())
    }));
    let again = said(&data, from("lims/1", Some(&sum)));
    let r = b.e.put_object("b", "other/a.bam", never, again).await;
    let Err(Error::AlreadyStored(there)) = r else {
        panic!("{r:?}");
    };
    assert_eq!((there.key.as_str(), &there.etag), ("a.bam", &first.etag));
    let r = b.create("a.bam", from("lims/1", Some(&sum))).await;
    assert!(matches!(r, Err(Error::AlreadyStored(_))), "{r:?}");
    // Its sum is known only when the parts are together.
    let r = b.in_parts("b.bam", &data, from("lims/1", None), true).await;
    assert!(matches!(r, Err(Error::AlreadyStored(_))), "{r:?}");
    assert_eq!(b.data_files(), 1);

    // The same content of another source, and another content of the same.
    b.send("c.bam", &data, from("lims/2", Some(&sum)))
        .await
        .unwrap();
    let changed = noise(2 * PART, 4);
    let new = from("lims/1", Some(&sha(&changed)));
    b.send("a.bam", &changed, new).await.unwrap();
    b.send("d.bam", &data, from("lims/1", Some(&sum)))
        .await
        .unwrap();

    let lines = b.journal().await;
    let twice: Vec<_> = lines
        .iter()
        .filter(|l| l.outcome == Outcome::Repeated)
        .map(|l| (l.key.as_str(), l.stored_as.as_deref()))
        .collect();
    let at = Some("a.bam");
    assert_eq!(twice, [("other/a.bam", at), ("a.bam", at), ("b.bam", at)]);

    b.e.delete_object("b", "d.bam", None, false, None)
        .await
        .unwrap();
    b.send("e.bam", &data, from("lims/1", Some(&sum)))
        .await
        .unwrap();
    b.e.close();
}

/// The switch for programs that give no id of the source.
#[tokio::test]
async fn a_bucket_may_refuse_a_second_file_of_the_same_content() {
    let b = Box_::new(TransferRules::default()).await;
    let data = noise(2 * PART, 5);
    b.send("old", &data, Default::default()).await.unwrap();
    // Files from before the switch count too.
    b.rules(ONE_OF_EACH).await;
    for sent in [
        b.send("new", &data, Default::default()).await,
        b.in_parts("new", &data, Default::default(), false).await,
        b.copy("old", "new", None).await,
    ] {
        assert!(matches!(sent, Err(Error::AlreadyStored(_))), "{sent:?}");
    }
    // The same file made anew is no second one, and neither are folders.
    let described = from("lims/9", None);
    b.copy("old", "old", Some(described)).await.unwrap();
    b.send("x/", b"", Default::default()).await.unwrap();
    b.send("y/", b"", Default::default()).await.unwrap();
    assert_eq!(b.outcomes().await.len(), 3);

    b.rules(TransferRules::default()).await;
    b.send("new", &data, Default::default()).await.unwrap();
    b.e.close();
}

/// A copy is compared with what its source says of itself: a file damaged on
/// the disk is not handed on as a good one.
#[tokio::test]
async fn a_copy_of_a_damaged_file_is_refused() {
    let b = Box_::new(TransferRules::default()).await;
    let off = Some(BucketEncryption::Off);
    b.e.put_bucket_encryption("b", off, None).await.unwrap();
    let data = noise(2 * PART, 6);
    b.send("good", &data, Default::default()).await.unwrap();
    b.copy("good", "copy", None).await.unwrap();
    let written = files_under(&b.dir.path().join("vol"));
    let is_it = |p: &&std::path::PathBuf| std::fs::read(p).is_ok_and(|d| d == data);
    for p in written.iter().filter(is_it) {
        let mut spoiled = data.clone();
        spoiled[100] ^= 1;
        std::fs::write(p, spoiled).unwrap();
    }
    let r = b.copy("good", "again", None).await;
    assert!(matches!(r, Err(Error::ChecksumMismatch(_))), "{r:?}");
    let line = ("again".to_string(), Outcome::Mismatch);
    assert_eq!(b.outcomes().await, [line]);
    let audit = raw_db(&b.e, &b.e.head_bucket("b").await.unwrap().bucket_id)
        .query_row("SELECT count(*) FROM audit_outbox", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
    assert_eq!(audit, 0, "{TRANSFER_REFUSED} was not delivered");
    b.e.close();
}

/// The SHA-256 of a file sent in parts is computed after the answer, the one
/// of older files when somebody asks, and stopping keeps what is done.
#[tokio::test]
async fn missing_checksums_are_computed_afterwards() {
    let b = Box_::new(TransferRules::default()).await;
    let data = noise(3 * PART, 8);
    let none = ObjectMeta::default;
    b.in_parts("old", &data, none(), false).await.unwrap();
    let id = b.e.head_bucket("b").await.unwrap().bucket_id;
    // As a database that comes from a build that did not count them.
    raw_db(&b.e, &id)
        .execute("UPDATE summing SET from_seq = 2", [])
        .unwrap();
    b.in_parts("new", &data, none(), false).await.unwrap();
    assert_eq!(b.sha_of("new").await, None);
    b.e.sum_bucket("b").await.unwrap();
    assert_eq!(b.sha_of("new").await, Some(sha(&data)));
    assert_eq!(b.sha_of("old").await, None);

    let left = b.e.unsummed("b").await.unwrap();
    assert_eq!((left.files, left.bytes), (1, data.len() as u64));
    b.e.sum_older("b", true).await.unwrap();
    assert!(b.e.unsummed("b").await.unwrap().running);
    b.e.sum_older("b", false).await.unwrap();
    b.e.sum_bucket("b").await.unwrap();
    assert_eq!(b.sha_of("old").await, None);
    b.e.sum_older("b", true).await.unwrap();
    b.e.sum_bucket("b").await.unwrap();
    assert_eq!(b.sha_of("old").await, Some(sha(&data)));
    assert_eq!(b.e.unsummed("b").await.unwrap(), Default::default());
    b.e.close();
}

/// ST-O 8: once the files of a bucket have agreed names, no way of bringing a
/// file in takes another one; what was there before stays as it is and can
/// still be described and copied out under a good name.
#[tokio::test]
async fn a_bucket_with_agreed_names_takes_no_other() {
    let b = Box_::new(TransferRules::default()).await;
    let data = noise(PART + 100, 3);
    b.send("stary.dcm", &data, ObjectMeta::default())
        .await
        .unwrap();
    let begun = b.create("a.dcm", ObjectMeta::default()).await.unwrap();
    let part = b.part("a.dcm", &begun, 1, &data, false).await.unwrap();
    let naming = |enabled| {
        ConfigChange::Naming(Some(NameRules {
            enabled,
            parts: vec![NamePart {
                label: "Rodzaj badania".into(),
                values: vec!["TK".into(), "MR".into()],
            }],
        }))
    };
    let set = |change| b.e.change_config("b", change, None, None);
    set(naming(true)).await.unwrap();

    let refused = |r: Result<PutOutcome>| {
        let Err(Error::NameRefused(why)) = r else {
            panic!("{r:?}");
        };
        why.example
    };
    let meta = ObjectMeta::default;
    assert_eq!(
        refused(b.send("a.dcm", &data, meta()).await),
        "TK/a.dcm".to_string()
    );
    assert_eq!(
        refused(b.in_parts("mr/a.dcm", &data, meta(), false).await),
        "MR/a.dcm".to_string()
    );
    refused(b.copy("stary.dcm", "nowy.dcm", None).await);
    let complete = || {
        let parts = vec![CompletePart {
            part_number: 1,
            etag: part.etag.clone(),
            checksum: None,
        }];
        let (cond, checks) = (WriteCond::None, CompleteChecks::default());
        b.e.complete_multipart("b", "a.dcm", &begun, parts, None, cond, checks)
    };
    refused(complete().await);

    b.send("TK/a.dcm", &data, meta()).await.unwrap();
    b.copy("stary.dcm", "MR/stary.dcm", None).await.unwrap();
    // A copy onto itself is how programs change what a file says of itself.
    let described = ObjectMeta {
        content_type: Some("application/dicom".into()),
        ..Default::default()
    };
    b.copy("stary.dcm", "stary.dcm", Some(described))
        .await
        .unwrap();
    // The upload begun before waits, and goes in once the names are free.
    set(naming(false)).await.unwrap();
    complete().await.unwrap();
    b.e.close();
}
