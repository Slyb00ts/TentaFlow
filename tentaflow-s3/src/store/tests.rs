//! Engine tests required by plan §11.1: crash between rename and commit,
//! multipart part-list validation with ETag and checksum composition, and
//! checksum mismatches that must leave no file behind.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use super::checksum::{self, ChecksumAlgorithm, Hasher};
use super::engine::{
    failpoints, ChecksumRequest, CompleteChecks, CompletePart, Engine, EngineConfig, GetParams,
    PutParams,
};
use super::io::BodyStream;
use super::list::{VersionEntry, VersionParams};
use super::lock::{DefaultRetention, LockMode, LockRequest, Retention, Versioning, DAY_MS};
use super::meta::{ObjectMeta, WriteCond};
use super::volume::now_ms;
use crate::error::Error;
use crate::platform::{Principal, StaticPlatform};

fn open(dir: &Path, min_part_size: u64) -> Arc<Engine> {
    open_with(dir, min_part_size, true)
}

fn open_with(dir: &Path, min_part_size: u64, compliance_archives: bool) -> Arc<Engine> {
    let platform = StaticPlatform::new(
        [("ak".to_string(), "sk".to_string())],
        Some(dir.join("registry.json")),
    )
    .unwrap()
    .with_compliance_archives(compliance_archives);
    let mut cfg = EngineConfig::new(dir.join("vol"));
    cfg.min_part_size = min_part_size;
    Engine::open(cfg, Arc::new(platform)).unwrap()
}

fn owner() -> Principal {
    Principal {
        access_key: "ak".into(),
        owner_id: "owner".into(),
        display_name: "owner".into(),
        ..Default::default()
    }
}

fn body(data: &[u8]) -> BodyStream {
    // Several chunks, so the batching path is exercised as well.
    let chunks: Vec<Result<Bytes, Box<dyn std::error::Error + Send + Sync>>> = data
        .chunks(4096)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect();
    Box::pin(futures::stream::iter(chunks))
}

fn put(data: &[u8]) -> PutParams {
    PutParams {
        content_length: Some(data.len() as u64),
        content_md5: None,
        checksum: ChecksumRequest::default(),
        meta: ObjectMeta::default(),
        cond: WriteCond::None,
        lock: Default::default(),
        tags: Vec::new(),
        actor: None,
        sse: Default::default(),
    }
}

async fn read_all(e: &Engine, bucket: &str, key: &str) -> Vec<u8> {
    use futures::StreamExt;
    let mut o = e
        .get_object(bucket, key, GetParams::default())
        .await
        .unwrap();
    let mut out = Vec::new();
    if let Some(mut s) = o.body.take() {
        while let Some(c) = s.next().await {
            out.extend_from_slice(&c.unwrap());
        }
    }
    out
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_under(&p));
        } else {
            out.push(p);
        }
    }
    out
}

fn sum(alg: ChecksumAlgorithm, data: &[u8]) -> Vec<u8> {
    let mut h = Hasher::new(alg);
    h.update(data);
    h.finalize()
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

#[tokio::test]
async fn crash_between_rename_and_commit_leaves_only_sweepable_orphans() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let old = pattern(10_000, 1);
    e.put_object("b", "k", body(&old), put(&old)).await.unwrap();

    // The overwrite dies after its data file was renamed into place.
    let new = pattern(20_000, 2);
    failpoints::arm_crash_before_commit();
    assert!(e.put_object("b", "k", body(&new), put(&new)).await.is_err());
    // A torn upload of another writer: a temporary file that never got renamed.
    std::fs::write(e.volume().tmp_dir().join("torn"), b"partial").unwrap();
    let data_files = files_under(&e.volume().data_root()).len();
    assert_eq!(data_files, 2, "old object plus the uncommitted one");
    e.close();
    drop(e);

    // Restart: the committed object is intact and the orphans are swept.
    let e = open(dir.path(), 5 << 20);
    assert_eq!(read_all(&e, "b", "k").await, old);
    let report = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(report.data_files, 1);
    assert_eq!(report.tmp_files, 1);
    assert_eq!(files_under(&e.volume().data_root()).len(), 1);
    assert!(files_under(&e.volume().tmp_dir()).is_empty());
    assert!(e.scan_consistency().await.unwrap().is_empty());
    assert_eq!(read_all(&e, "b", "k").await, old);
    e.close();
}

#[tokio::test]
async fn multipart_validates_part_list_and_composes_etag_and_checksums() {
    let dir = tempfile::tempdir().unwrap();
    let min = 64 << 10;
    let e = open(dir.path(), min);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let p1 = pattern(min as usize, 3);
    let p2 = pattern(1000, 4);
    let whole: Vec<u8> = [p1.as_slice(), p2.as_slice()].concat();
    let md5 = |d: &[u8]| -> [u8; 16] {
        use md5::Digest;
        md5::Md5::digest(d).into()
    };

    // Upload without an algorithm (the boto3 default): parts arrive with a
    // CRC32 that is verified, the object gets a full-object CRC64NVME.
    let id = e
        .create_multipart(
            "b",
            "full",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let crc32 = |d: &[u8]| ChecksumRequest {
        algorithm: Some(ChecksumAlgorithm::Crc32),
        expected: Some(checksum::b64(&sum(ChecksumAlgorithm::Crc32, d))),
        trailer: None,
    };
    let r1 = e
        .upload_part(
            "b",
            "full",
            &id,
            1,
            body(&p1),
            Some(p1.len() as u64),
            None,
            crc32(&p1),
        )
        .await
        .unwrap();
    let r2 = e
        .upload_part(
            "b",
            "full",
            &id,
            2,
            body(&p2),
            Some(p2.len() as u64),
            None,
            crc32(&p2),
        )
        .await
        .unwrap();
    let part = |n: u32, etag: &str| CompletePart {
        part_number: n,
        etag: format!("\"{etag}\""),
        checksum: None,
    };

    let refused = [
        (vec![part(2, &r2.etag), part(1, &r1.etag)], "order"),
        (vec![part(1, &r1.etag), part(3, &r2.etag)], "missing part"),
        (vec![part(1, &r2.etag), part(2, &r2.etag)], "wrong etag"),
        (vec![part(1, &r1.etag), part(1, &r1.etag)], "duplicate"),
    ];
    for (parts, what) in refused {
        let r = e
            .complete_multipart(
                "b",
                "full",
                &id,
                parts,
                None,
                WriteCond::None,
                CompleteChecks::default(),
            )
            .await;
        assert!(
            matches!(r, Err(Error::InvalidPart(_) | Error::InvalidPartOrder)),
            "{what}: {r:?}"
        );
    }
    // Only the last part may be smaller than the minimum.
    let r = e
        .complete_multipart(
            "b",
            "full",
            &id,
            vec![part(2, &r2.etag)],
            None,
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await;
    assert!(r.is_ok(), "a single small last part is allowed: {r:?}");
    let id = e
        .create_multipart(
            "b",
            "full",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let r2 = e
        .upload_part(
            "b",
            "full",
            &id,
            1,
            body(&p2),
            Some(p2.len() as u64),
            None,
            crc32(&p2),
        )
        .await
        .unwrap();
    let r1 = e
        .upload_part(
            "b",
            "full",
            &id,
            2,
            body(&p1),
            Some(p1.len() as u64),
            None,
            crc32(&p1),
        )
        .await
        .unwrap();
    let r = e
        .complete_multipart(
            "b",
            "full",
            &id,
            vec![part(1, &r2.etag), part(2, &r1.etag)],
            None,
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await;
    assert!(matches!(r, Err(Error::EntityTooSmall(1))), "{r:?}");
    // A wrong full-object checksum of the whole is refused, the right one accepted.
    let bad = (
        ChecksumAlgorithm::Crc64Nvme,
        checksum::b64(&sum(ChecksumAlgorithm::Crc64Nvme, b"x")),
    );
    let id = e
        .create_multipart(
            "b",
            "full",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let r1 = e
        .upload_part(
            "b",
            "full",
            &id,
            1,
            body(&p1),
            Some(p1.len() as u64),
            None,
            crc32(&p1),
        )
        .await
        .unwrap();
    let r2 = e
        .upload_part(
            "b",
            "full",
            &id,
            2,
            body(&p2),
            Some(p2.len() as u64),
            None,
            crc32(&p2),
        )
        .await
        .unwrap();
    let parts = vec![part(1, &r1.etag), part(2, &r2.etag)];
    let r = e
        .complete_multipart(
            "b",
            "full",
            &id,
            parts.clone(),
            Some(bad),
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await;
    assert!(matches!(r, Err(Error::ChecksumMismatch(_))), "{r:?}");
    // The client's statements in Complete must match the upload.
    for (checks, what) in [
        (
            CompleteChecks {
                checksum_type: Some(checksum::ChecksumType::Composite),
                ..Default::default()
            },
            "checksum type",
        ),
        (
            CompleteChecks {
                object_size: Some(whole.len() as u64 + 1),
                ..Default::default()
            },
            "object size",
        ),
    ] {
        let r = e
            .complete_multipart(
                "b",
                "full",
                &id,
                parts.clone(),
                None,
                WriteCond::None,
                checks,
            )
            .await;
        assert!(matches!(r, Err(Error::InvalidRequest(_))), "{what}: {r:?}");
    }
    let good = (
        ChecksumAlgorithm::Crc64Nvme,
        checksum::b64(&sum(ChecksumAlgorithm::Crc64Nvme, &whole)),
    );
    // A Complete retried while the first still runs waits for its result
    // instead of failing with 409 (SDKs do not retry 409).
    let complete = || {
        e.complete_multipart(
            "b",
            "full",
            &id,
            parts.clone(),
            Some(good.clone()),
            WriteCond::None,
            CompleteChecks::default(),
        )
    };
    let (out, concurrent) = tokio::join!(complete(), complete());
    let out = out.unwrap();
    assert_eq!(concurrent.unwrap().etag, out.etag);
    assert_eq!(out.etag, checksum::multipart_etag(&[md5(&p1), md5(&p2)]));
    assert!(out.etag.ends_with("-2"));
    let ck = out.checksum.unwrap();
    assert_eq!(
        (ck.algorithm.as_str(), ck.checksum_type.as_str()),
        ("CRC64NVME", "FULL_OBJECT")
    );
    assert_eq!(ck.value, good.1);
    assert_eq!(read_all(&e, "b", "full").await, whole);
    // A retried Complete (lost response) returns the same result.
    let again = e
        .complete_multipart(
            "b",
            "full",
            &id,
            parts,
            None,
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await
        .unwrap();
    assert_eq!((again.etag, again.size), (out.etag.clone(), out.size));

    // Explicit SHA256: composite checksum of the part checksums, with -N.
    let id = e
        .create_multipart(
            "b",
            "comp",
            ObjectMeta::default(),
            Some(ChecksumAlgorithm::Sha256),
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let sha = ChecksumRequest {
        algorithm: Some(ChecksumAlgorithm::Sha256),
        ..Default::default()
    };
    let s1 = e
        .upload_part(
            "b",
            "comp",
            &id,
            1,
            body(&p1),
            Some(p1.len() as u64),
            None,
            sha,
        )
        .await
        .unwrap();
    let crc_part = e
        .upload_part(
            "b",
            "comp",
            &id,
            2,
            body(&p2),
            Some(p2.len() as u64),
            None,
            crc32(&p2),
        )
        .await;
    assert!(
        matches!(crc_part, Err(Error::InvalidRequest(_))),
        "an explicit upload algorithm is binding"
    );
    let s2 = e
        .upload_part(
            "b",
            "comp",
            &id,
            2,
            body(&p2),
            Some(p2.len() as u64),
            None,
            ChecksumRequest::default(),
        )
        .await
        .unwrap();
    let mut wrong = part(1, &s1.etag);
    wrong.checksum = Some((
        ChecksumAlgorithm::Sha256,
        checksum::b64(&sum(ChecksumAlgorithm::Sha256, b"x")),
    ));
    let r = e
        .complete_multipart(
            "b",
            "comp",
            &id,
            vec![wrong, part(2, &s2.etag)],
            None,
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await;
    assert!(matches!(r, Err(Error::InvalidPart(_))), "{r:?}");
    let out = e
        .complete_multipart(
            "b",
            "comp",
            &id,
            vec![part(1, &s1.etag), part(2, &s2.etag)],
            None,
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await
        .unwrap();
    let raw: Vec<u8> = [
        sum(ChecksumAlgorithm::Sha256, &p1),
        sum(ChecksumAlgorithm::Sha256, &p2),
    ]
    .concat();
    let ck = out.checksum.unwrap();
    assert_eq!(ck.checksum_type, "COMPOSITE");
    assert_eq!(
        ck.value,
        format!("{}-2", checksum::b64(&sum(ChecksumAlgorithm::Sha256, &raw)))
    );
    // Part checksums are kept for GET partNumber and GetObjectAttributes.
    let head = e
        .head_object(
            "b",
            "comp",
            GetParams {
                part_number: Some(2),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(head.part_number, Some(2));
    assert_eq!(
        head.record.part_checksums,
        Some(vec![
            checksum::b64(&sum(ChecksumAlgorithm::Sha256, &p1)),
            checksum::b64(&sum(ChecksumAlgorithm::Sha256, &p2)),
        ])
    );
    e.close();
}

#[tokio::test]
async fn checksum_mismatch_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    // Larger than one write batch, so the pipelined path runs too.
    for len in [3000usize, 3 << 20] {
        let data = pattern(len, 7);
        let wrong_md5 = {
            let mut p = put(&data);
            p.content_md5 = Some(checksum::b64(&[0u8; 16]));
            p
        };
        let wrong_header = {
            let mut p = put(&data);
            p.checksum = ChecksumRequest {
                algorithm: Some(ChecksumAlgorithm::Crc32c),
                expected: Some(checksum::b64(&sum(ChecksumAlgorithm::Crc32c, b"other"))),
                trailer: None,
            };
            p
        };
        let wrong_trailer = {
            let mut p = put(&data);
            let v = checksum::b64(&sum(ChecksumAlgorithm::Sha256, b"other"));
            p.checksum = ChecksumRequest {
                algorithm: Some(ChecksumAlgorithm::Sha256),
                expected: None,
                trailer: Some(Box::new(move || Some(v))),
            };
            p
        };
        let r = e.put_object("b", "k", body(&data), wrong_md5).await;
        assert!(matches!(r, Err(Error::BadDigest)), "{r:?}");
        let r = e.put_object("b", "k", body(&data), wrong_header).await;
        assert!(matches!(r, Err(Error::ChecksumMismatch("CRC32C"))), "{r:?}");
        let r = e.put_object("b", "k", body(&data), wrong_trailer).await;
        assert!(matches!(r, Err(Error::ChecksumMismatch("SHA256"))), "{r:?}");
        assert!(matches!(
            e.head_object("b", "k", GetParams::default()).await,
            Err(Error::NoSuchKey)
        ));
        assert!(files_under(&e.volume().tmp_dir()).is_empty());
        assert!(files_under(&e.volume().data_root()).is_empty());
    }
    e.close();
}

#[tokio::test]
async fn complete_interrupted_by_a_crash_can_be_retried_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 1);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let data = pattern(50_000, 9);
    let id = e
        .create_multipart(
            "b",
            "k",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let p = e
        .upload_part(
            "b",
            "k",
            &id,
            1,
            body(&data),
            Some(data.len() as u64),
            None,
            ChecksumRequest::default(),
        )
        .await
        .unwrap();
    // The process dies after the segments were placed but before the commit.
    let h = e.bucket("b").await.unwrap();
    let (_, parts) = h.db.begin_complete(id.clone(), "k".into()).await.unwrap();
    let up_dir = e.volume().upload_dir(&h.record.bucket_id, &id);
    let paths: Vec<_> = parts.iter().map(|p| up_dir.join(&p.file_name)).collect();
    let dest = e
        .volume()
        .data_path(&h.record.bucket_id, "abcdef0123456789", true);
    e.volume().place_segments(&paths, &dest).await.unwrap();
    drop(h);
    e.close();
    drop(e);

    let e = open(dir.path(), 1);
    let part = CompletePart {
        part_number: 1,
        etag: p.etag,
        checksum: None,
    };
    e.complete_multipart(
        "b",
        "k",
        &id,
        vec![part],
        None,
        WriteCond::None,
        CompleteChecks::default(),
    )
    .await
    .unwrap();
    assert_eq!(read_all(&e, "b", "k").await, data);
    let report = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(report.data_files, 1, "the orphaned segment directory");
    assert!(e.scan_consistency().await.unwrap().is_empty());
    assert_eq!(read_all(&e, "b", "k").await, data);
    e.close();
}

fn locked(data: &[u8], mode: Option<LockMode>, legal_hold: bool) -> PutParams {
    PutParams {
        lock: LockRequest {
            retention: mode.map(|mode| Retention {
                mode,
                until_ms: now_ms() + DAY_MS,
            }),
            legal_hold: legal_hold.then_some(true),
        },
        ..put(data)
    }
}

fn denied<T>(r: &crate::error::Result<T>) -> bool {
    matches!(r, Err(Error::AccessDenied(_)))
}

async fn read_version(e: &Engine, key: &str, version_id: &str) -> crate::error::Result<Vec<u8>> {
    use futures::StreamExt;
    let p = GetParams {
        version_id: Some(version_id.to_string()),
        ..Default::default()
    };
    let mut o = e.get_object("b", key, p).await?;
    let mut out = Vec::new();
    if let Some(mut s) = o.body.take() {
        while let Some(c) = s.next().await {
            out.extend_from_slice(&c.unwrap());
        }
    }
    Ok(out)
}

async fn list_all_versions(e: &Engine) -> Vec<(String, String, bool)> {
    let p = VersionParams {
        max_keys: 1000,
        ..Default::default()
    };
    let (_, page) = e.list_object_versions("b", p, None).await.unwrap();
    page.entries
        .into_iter()
        .filter_map(|v| match v {
            VersionEntry::Version(v) => Some((v.key, v.version_id, v.is_delete_marker)),
            VersionEntry::CommonPrefix(_) => None,
        })
        .collect()
}

/// Versioning states: versions and delete markers pile up while enabled,
/// a delete marker hides the key and removing it brings the object back,
/// a suspended bucket writes the `null` version in place.
#[tokio::test]
async fn versioning_keeps_versions_and_delete_markers() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let out = e
        .put_object("b", "k", body(b"v0"), put(b"v0"))
        .await
        .unwrap();
    assert_eq!(out.version_id, None, "no version header before versioning");

    e.put_bucket_versioning("b", Versioning::Enabled, None)
        .await
        .unwrap();
    let v1 = e
        .put_object("b", "k", body(b"v1"), put(b"v1"))
        .await
        .unwrap();
    let v2 = e
        .put_object("b", "k", body(b"v2"), put(b"v2"))
        .await
        .unwrap();
    let (v1, v2) = (v1.version_id.unwrap(), v2.version_id.unwrap());
    let del = e.delete_object("b", "k", None, false, None).await.unwrap();
    assert!(del.delete_marker);
    let marker = del.version_id.unwrap();
    assert!(matches!(
        e.get_object("b", "k", GetParams::default()).await,
        Err(Error::DeleteMarker {
            by_version: false,
            ..
        })
    ));
    assert_eq!(read_version(&e, "k", &v1).await.unwrap(), b"v1");
    assert_eq!(read_version(&e, "k", "null").await.unwrap(), b"v0");
    let listed = list_all_versions(&e).await;
    let ids: Vec<&str> = listed.iter().map(|v| v.1.as_str()).collect();
    assert_eq!(ids, [marker.as_str(), &v2, &v1, "null"], "newest first");
    assert!(listed[0].2 && !listed[1].2);

    // Removing the marker by its id brings the newest version back.
    e.delete_object("b", "k", Some(marker), false, None)
        .await
        .unwrap();
    assert_eq!(read_all(&e, "b", "k").await, b"v2");

    // Suspended: the write replaces the null version, older ids stay.
    e.put_bucket_versioning("b", Versioning::Suspended, None)
        .await
        .unwrap();
    let v3 = e
        .put_object("b", "k", body(b"v3"), put(b"v3"))
        .await
        .unwrap();
    assert_eq!(v3.version_id.as_deref(), Some("null"));
    let ids: Vec<String> = list_all_versions(&e)
        .await
        .into_iter()
        .map(|v| v.1)
        .collect();
    assert_eq!(ids, ["null".to_string(), v2, v1]);
    assert_eq!(read_all(&e, "b", "k").await, b"v3");
    let st = e.bucket_stats("b").await.unwrap();
    assert_eq!((st.objects, st.versions), (1, 3));
    e.close();
}

/// Every way a version can go away passes the one lock check: DELETE of a
/// version, DeleteObjects, lifecycle, overwrite and a plain delete (which
/// only stack a new version or marker on top), bucket deletion. Legal hold
/// and COMPLIANCE hold against the bypass, GOVERNANCE yields to it.
#[tokio::test]
async fn object_lock_guards_every_removal_path() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), true).await.unwrap();
    let vid = |o: super::engine::PutOutcome| o.version_id.unwrap();
    let g = vid(e
        .put_object(
            "b",
            "g",
            body(b"g"),
            locked(b"g", Some(LockMode::Governance), false),
        )
        .await
        .unwrap());
    let c = vid(e
        .put_object(
            "b",
            "c",
            body(b"c"),
            locked(b"c", Some(LockMode::Compliance), false),
        )
        .await
        .unwrap());
    let h = vid(e
        .put_object("b", "h", body(b"h"), locked(b"h", None, true))
        .await
        .unwrap());

    assert!(denied(
        &e.delete_object("b", "g", Some(g.clone()), false, None)
            .await
    ));
    assert!(denied(
        &e.delete_object("b", "c", Some(c.clone()), true, None).await
    ));
    assert!(denied(
        &e.delete_object("b", "h", Some(h.clone()), true, None).await
    ));
    let batch = vec![
        ("g".to_string(), Some(g.clone())),
        ("c".to_string(), Some(c.clone())),
        ("h".to_string(), Some(h.clone())),
    ];
    let res = e.delete_objects("b", batch, false, None).await.unwrap();
    assert!(res.iter().all(|(_, _, r)| denied(r)), "DeleteObjects");
    assert!(denied(&e.lifecycle_delete("b", "g", Some(g.clone())).await));
    // A COMPLIANCE retention is never shortened or removed.
    assert!(denied(
        &e.put_object_retention("b", "c", Some(c.clone()), None, true, None)
            .await
    ));

    // Overwrite and plain delete leave the locked version in place.
    e.put_object("b", "g", body(b"g2"), put(b"g2"))
        .await
        .unwrap();
    assert!(
        e.delete_object("b", "g", None, false, None)
            .await
            .unwrap()
            .delete_marker
    );
    assert_eq!(read_version(&e, "g", &g).await.unwrap(), b"g");
    assert!(matches!(
        e.delete_bucket("b").await,
        Err(Error::BucketNotEmpty)
    ));

    // GOVERNANCE yields to the bypass; the legal hold to its removal.
    e.delete_object("b", "g", Some(g.clone()), true, None)
        .await
        .unwrap();
    assert!(matches!(
        read_version(&e, "g", &g).await,
        Err(Error::NoSuchVersion)
    ));
    e.put_object_legal_hold("b", "h", Some(h.clone()), false, None)
        .await
        .unwrap();
    e.delete_object("b", "h", Some(h), false, None)
        .await
        .unwrap();
    e.close();
}

/// Lock columns that do not form a valid lock refuse removal on every
/// path, bypass or not: an unknown mode with a past date must not read as
/// "unlocked" (plan section 6.5, RustFS CVE-2026-73288).
#[tokio::test]
async fn unreadable_lock_metadata_refuses_removal() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), true).await.unwrap();
    let v = e
        .put_object("b", "k", body(b"k"), put(b"k"))
        .await
        .unwrap()
        .version_id
        .unwrap();
    let db = e.volume().meta_dir().join(format!("{}.db", b.bucket_id));
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute(
        "UPDATE versions SET lock_mode = 'governance', lock_until_ms = 1 WHERE key = 'k'",
        [],
    )
    .unwrap();

    for bypass in [false, true] {
        assert!(denied(
            &e.delete_object("b", "k", Some(v.clone()), bypass, None)
                .await
        ));
        let batch = vec![("k".to_string(), Some(v.clone()))];
        let res = e.delete_objects("b", batch, bypass, None).await.unwrap();
        assert!(denied(&res[0].2));
    }
    assert!(denied(&e.lifecycle_delete("b", "k", Some(v)).await));
    assert!(matches!(
        e.delete_bucket("b").await,
        Err(Error::BucketNotEmpty)
    ));
    let left: i64 = conn
        .query_row("SELECT count(*) FROM versions WHERE key = 'k'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(left, 1);
    e.close();
}

/// Plan decision P4: outside a bucket marked as an archive without personal
/// data, COMPLIANCE is refused for objects and as a default retention.
#[tokio::test]
async fn compliance_retention_needs_an_archive_bucket() {
    let dir = tempfile::tempdir().unwrap();
    let e = open_with(dir.path(), 5 << 20, false);
    e.create_bucket("b", &owner(), true).await.unwrap();
    let r = e
        .put_object(
            "b",
            "k",
            body(b"k"),
            locked(b"k", Some(LockMode::Compliance), false),
        )
        .await;
    assert!(matches!(r, Err(Error::InvalidRequest(m)) if m.contains("archive")));
    let d = DefaultRetention::new(LockMode::Compliance, Some(1), None).unwrap();
    assert!(matches!(
        e.put_object_lock_config("b", Some(d), None).await,
        Err(Error::InvalidRequest(_))
    ));
    e.put_object(
        "b",
        "k",
        body(b"k"),
        locked(b"k", Some(LockMode::Governance), false),
    )
    .await
    .unwrap();
    e.close();
}

// ------------------------------------------------------------------ S3-5

fn open_quota(dir: &Path, bytes: u64) -> Arc<Engine> {
    let platform = StaticPlatform::new(
        [("ak".to_string(), "sk".to_string())],
        Some(dir.join("registry.json")),
    )
    .unwrap()
    .with_bucket_quota(
        "b",
        super::quota::QuotaLimits {
            bytes: Some(bytes),
            objects: None,
        },
    );
    let mut cfg = EngineConfig::new(dir.join("vol"));
    cfg.min_part_size = 1;
    Engine::open(cfg, Arc::new(platform)).unwrap()
}

/// Plan §11: concurrent writes never overshoot a quota (reservations), and
/// the quota counts noncurrent versions and the parts of incomplete uploads.
#[tokio::test]
async fn quota_holds_under_concurrent_writes_with_versions_and_uploads() {
    let dir = tempfile::tempdir().unwrap();
    let e = open_quota(dir.path(), 8 * 1024);
    e.create_bucket("b", &owner(), false).await.unwrap();
    e.put_bucket_versioning("b", Versioning::Enabled, None)
        .await
        .unwrap();
    let data = pattern(1024, 7);
    let puts = (0..16).map(|_| e.put_object("b", "k", body(&data), put(&data)));
    let res = futures::future::join_all(puts).await;
    let ok: Vec<_> = res.iter().filter_map(|r| r.as_ref().ok()).collect();
    let refused = res
        .iter()
        .filter(|r| matches!(r, Err(Error::QuotaExceeded(_))))
        .count();
    assert_eq!((ok.len(), refused), (8, 8), "{res:?}");
    assert_eq!(e.bucket_usage("b").await.unwrap(), (8 * 1024, 8));

    // Removing a version frees its bytes; a part of an open upload takes them.
    let v = ok[0].version_id.clone().unwrap();
    e.delete_object("b", "k", Some(v), false, None)
        .await
        .unwrap();
    let up = e
        .create_multipart(
            "b",
            "m",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let part = |n: u32| {
        e.upload_part(
            "b",
            "m",
            &up,
            n,
            body(&data),
            Some(1024),
            None,
            ChecksumRequest::default(),
        )
    };
    part(1).await.unwrap();
    assert!(matches!(part(2).await, Err(Error::QuotaExceeded(_))));
    e.abort_multipart("b", "m", &up).await.unwrap();
    assert_eq!(e.bucket_usage("b").await.unwrap(), (7 * 1024, 7));
    e.close();
}

/// Plan §11: the lifecycle goes through the lock check like every delete.
/// Due versions under GOVERNANCE retention or legal hold stay; the rest of
/// the rule's scope goes (current versions get a delete marker, noncurrent
/// ones and lone markers are removed); keys outside the prefix stay.
#[tokio::test]
async fn lifecycle_expires_due_versions_but_keeps_locked_ones() {
    use super::lifecycle::{Expiration, LifecycleConfig, LifecycleRule, NoncurrentExpiration};
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), true).await.unwrap();
    let gov = locked(b"g", Some(LockMode::Governance), false);
    e.put_object("b", "a/gov", body(b"g"), gov).await.unwrap();
    e.put_object("b", "a/hold", body(b"h"), locked(b"h", None, true))
        .await
        .unwrap();
    e.put_object("b", "a/free", body(b"f"), put(b"f"))
        .await
        .unwrap();
    e.put_object("b", "z/other", body(b"o"), put(b"o"))
        .await
        .unwrap();
    let rule = |id: &str| LifecycleRule {
        id: id.into(),
        enabled: true,
        prefix: Some("a/".into()),
        filter: None,
        expiration: None,
        noncurrent: None,
        abort_mpu_days: None,
    };
    let lc = LifecycleConfig {
        rules: vec![
            LifecycleRule {
                expiration: Some(Expiration {
                    days: Some(1),
                    date_ms: None,
                    expired_object_delete_marker: None,
                }),
                noncurrent: Some(NoncurrentExpiration {
                    days: 1,
                    newer_versions: None,
                }),
                ..rule("expire")
            },
            LifecycleRule {
                expiration: Some(Expiration {
                    days: None,
                    date_ms: None,
                    expired_object_delete_marker: Some(true),
                }),
                ..rule("markers")
            },
        ],
    };
    e.put_bucket_lifecycle("b", Some(lc), None).await.unwrap();
    // Before the due date nothing happens.
    assert!(e.apply_lifecycle("b", now_ms()).await.unwrap().is_empty());

    let r = e.apply_lifecycle("b", now_ms() + 3 * DAY_MS).await.unwrap();
    assert_eq!(
        (r.expired, r.noncurrent, r.markers, r.kept_locked),
        (3, 1, 1, 2),
        "{r:?}"
    );
    let mut left: Vec<(String, bool)> = list_all_versions(&e)
        .await
        .into_iter()
        .map(|(k, _, marker)| (k, marker))
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            ("a/gov".to_string(), false),
            ("a/gov".to_string(), true),
            ("a/hold".to_string(), false),
            ("a/hold".to_string(), true),
            ("z/other".to_string(), false),
        ]
    );
    e.close();
}

/// Object events land in the bucket's outbox in the transaction of the
/// change, filtered by kind and prefix, and stay until acknowledged.
#[tokio::test]
async fn object_events_wait_in_the_outbox_until_acknowledged() {
    use super::events::{EventsConfig, CREATED_PUT, REMOVED_DELETE};
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let cfg = EventsConfig {
        created: true,
        removed: true,
        prefix: Some("logs/".into()),
        suffix: None,
        target: serde_json::Value::Null,
    };
    e.put_bucket_events("b", Some(cfg), None).await.unwrap();
    let p = PutParams {
        actor: Some("user:u1".into()),
        ..put(b"x")
    };
    e.put_object("b", "logs/a", body(b"x"), p).await.unwrap();
    e.put_object("b", "other/b", body(b"y"), put(b"y"))
        .await
        .unwrap();
    e.delete_object("b", "logs/a", None, false, Some(&owner()))
        .await
        .unwrap();
    let ev = e.pending_events("b", 10).await.unwrap();
    let kinds: Vec<(&str, &str, Option<&str>)> = ev
        .iter()
        .map(|x| (x.kind.as_str(), x.key.as_str(), x.actor.as_deref()))
        .collect();
    assert_eq!(
        kinds,
        [
            (CREATED_PUT, "logs/a", Some("user:u1")),
            (REMOVED_DELETE, "logs/a", Some("owner")),
        ]
    );
    e.ack_events("b", ev[0].seq).await.unwrap();
    assert_eq!(e.pending_event_count("b").await.unwrap(), 1);
    // Turning the events off drops what was not delivered.
    e.put_bucket_events("b", None, None).await.unwrap();
    assert_eq!(e.pending_event_count("b").await.unwrap(), 0);
    e.close();
}

/// Plan §6.8: a quiesce waits for writes in flight, holds new ones until it
/// ends and leaves every bucket database checkpointed (empty WAL).
#[tokio::test]
async fn quiesce_pauses_writes_and_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let rec = e.create_bucket("b", &owner(), false).await.unwrap();
    e.create_bucket("cold", &owner(), false).await.unwrap();
    e.put_object("cold", "k", body(b"c"), put(b"c")).await.unwrap();
    e.close();
    // After a restart `cold` is not open yet.
    let e = open(dir.path(), 5 << 20);
    e.put_object("b", "k", body(b"1"), put(b"1")).await.unwrap();
    let guard = e.quiesce(Duration::from_secs(5)).await.unwrap();
    // Reads go on, also of a bucket whose database opens during the pause.
    let cold = tokio::time::timeout(Duration::from_secs(2), read_all(&e, "cold", "k"));
    assert_eq!(cold.await.expect("a read waited for the quiesce"), b"c");
    let wal = e
        .volume()
        .meta_dir()
        .join(format!("{}.db-wal", rec.bucket_id));
    assert_eq!(std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0), 0);
    let e2 = e.clone();
    let write = tokio::spawn(async move { e2.put_object("b", "k", body(b"2"), put(b"2")).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!write.is_finished(), "a write went through a quiesce");
    drop(guard);
    write.await.unwrap().unwrap();
    assert_eq!(read_all(&e, "b", "k").await, b"2");
    e.close();
}

// ------------------------------------------------- server-side encryption

fn open_platform(dir: &Path, min_part_size: u64) -> (Arc<Engine>, Arc<StaticPlatform>) {
    let platform = Arc::new(
        StaticPlatform::new(
            [("ak".to_string(), "sk".to_string())],
            Some(dir.join("registry.json")),
        )
        .unwrap(),
    );
    let mut cfg = EngineConfig::new(dir.join("vol"));
    cfg.min_part_size = min_part_size;
    (Engine::open(cfg, platform.clone()).unwrap(), platform)
}

async fn try_read(e: &Engine, key: &str, p: GetParams) -> crate::error::Result<Vec<u8>> {
    use futures::StreamExt;
    let mut o = e.get_object("b", key, p).await?;
    let mut out = Vec::new();
    if let Some(mut s) = o.body.take() {
        while let Some(c) = s.next().await {
            out.extend_from_slice(&c?);
        }
    }
    Ok(out)
}

fn md5_hex(d: &[u8]) -> String {
    use md5::Digest;
    hex::encode(md5::Md5::digest(d))
}

/// P5: a new bucket encrypts with SSE-S3; the data at rest is sealed, the
/// ETag is the MD5 of the plaintext, ranges across package boundaries read
/// back exactly; an administrator's opt-out stores in plain again.
#[tokio::test]
async fn sse_s3_by_default_encrypts_at_rest_and_reads_ranges() {
    use super::engine::{ByteRange, SseRequest};
    use super::security::BucketEncryption;
    use super::sse::{sealed_len, SseMode};
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let data = pattern(200_000, 9);
    let out = e
        .put_object("b", "k", body(&data), put(&data))
        .await
        .unwrap();
    assert_eq!(out.sse, Some(SseMode::S3));
    assert_eq!(out.etag, md5_hex(&data));
    let files = files_under(&e.volume().data_root());
    assert_eq!(files.len(), 1);
    let at_rest = std::fs::read(&files[0]).unwrap();
    assert_eq!(at_rest.len() as u64, sealed_len(data.len() as u64));
    assert!(
        !at_rest.windows(64).any(|w| w == &data[1000..1064]),
        "plaintext found at rest"
    );
    assert_eq!(read_all(&e, "b", "k").await, data);
    for (first, last) in [
        (0u64, 0u64),
        (65_530, 131_080),
        (131_072, 199_999),
        (65_536, 65_536),
    ] {
        let p = GetParams {
            range: Some(ByteRange::FromTo(first, Some(last))),
            ..Default::default()
        };
        let got = try_read(&e, "k", p).await.unwrap();
        assert_eq!(got, &data[first as usize..=last as usize], "{first}-{last}");
    }
    let head = e.head_object("b", "k", GetParams::default()).await.unwrap();
    assert_eq!(head.record.sse.as_ref().map(|s| s.mode), Some(SseMode::S3));
    assert!(e.scan_consistency().await.unwrap().is_empty());

    // The opt-out stores in plain; a request for SSE-S3 still encrypts.
    e.put_bucket_encryption("b", Some(BucketEncryption::Off), None)
        .await
        .unwrap();
    let out = e
        .put_object("b", "plain", body(&data), put(&data))
        .await
        .unwrap();
    assert_eq!(out.sse, None);
    let asked = PutParams {
        sse: SseRequest::S3,
        ..put(&data)
    };
    let out = e
        .put_object("b", "asked", body(&data), asked)
        .await
        .unwrap();
    assert_eq!(out.sse, Some(SseMode::S3));
    assert_eq!(read_all(&e, "b", "plain").await, data);
    assert_eq!(read_all(&e, "b", "asked").await, data);
    assert!(e.scan_consistency().await.unwrap().is_empty());
    e.close();
}

/// SSE-C: the key is needed for GET and HEAD, a wrong one is refused before
/// any data is read, the ETag is not the MD5 of the plaintext, and SSE-C
/// headers are refused for an object that is not SSE-C.
#[tokio::test]
async fn sse_c_needs_the_customer_key() {
    use super::engine::SseRequest;
    use super::sse::{CustomerKey, SseMode};
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let data = pattern(70_000, 5);
    let key = CustomerKey::from_bytes([7; 32]);
    let p = PutParams {
        sse: SseRequest::Customer(key.clone()),
        ..put(&data)
    };
    let out = e.put_object("b", "c", body(&data), p).await.unwrap();
    assert_eq!(out.sse, Some(SseMode::Customer));
    assert_ne!(out.etag, md5_hex(&data));
    let with = |k: Option<CustomerKey>| GetParams {
        sse_c: k,
        ..Default::default()
    };
    let invalid = |r: crate::error::Result<()>| matches!(r, Err(Error::InvalidRequest(_)));
    assert!(invalid(try_read(&e, "c", with(None)).await.map(|_| ())));
    assert!(invalid(
        e.head_object("b", "c", with(None)).await.map(|_| ())
    ));
    assert!(invalid(
        try_read(&e, "c", with(Some(CustomerKey::from_bytes([8; 32]))))
            .await
            .map(|_| ())
    ));
    assert_eq!(
        try_read(&e, "c", with(Some(key.clone()))).await.unwrap(),
        data
    );
    let head = e
        .head_object("b", "c", with(Some(key.clone())))
        .await
        .unwrap();
    assert_eq!(head.record.etag, out.etag);
    // SSE-S3 object with SSE-C headers.
    e.put_object("b", "s", body(&data), put(&data))
        .await
        .unwrap();
    assert!(invalid(
        try_read(&e, "s", with(Some(key.clone()))).await.map(|_| ())
    ));

    // An SSE-C upload is completed only with its key (as in AWS); a
    // refused Complete leaves the upload as it was.
    let (id, mode) = e
        .create_multipart_sse(
            "b",
            "m",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
            SseRequest::Customer(key.clone()),
        )
        .await
        .unwrap();
    assert_eq!(mode, Some(SseMode::Customer));
    let part = e
        .upload_part_sse(
            "b",
            "m",
            &id,
            1,
            body(&data),
            Some(data.len() as u64),
            None,
            Default::default(),
            Some(key.clone()),
        )
        .await
        .unwrap();
    // ListParts: the parts' checksums are values of the plaintext, listed
    // only with the upload's key (W6).
    let listed = e
        .list_parts("b", "m", &id, 0, 100, Some(&key))
        .await
        .unwrap();
    assert!(listed.parts[0].checksum_value.is_some());
    let hidden = e.list_parts("b", "m", &id, 0, 100, None).await.unwrap();
    assert_eq!(hidden.parts.len(), 1);
    assert!(hidden.parts.iter().all(|p| p.checksum_value.is_none()));
    assert!(invalid(
        e.list_parts(
            "b",
            "m",
            &id,
            0,
            100,
            Some(&CustomerKey::from_bytes([8; 32]))
        )
        .await
        .map(|_| ())
    ));
    for (k, ok) in [
        (None, false),
        (Some(CustomerKey::from_bytes([8; 32])), false),
        (Some(key.clone()), true),
    ] {
        let r = e
            .complete_multipart(
                "b",
                "m",
                &id,
                vec![CompletePart {
                    part_number: 1,
                    etag: part.etag.clone(),
                    checksum: None,
                }],
                None,
                WriteCond::None,
                CompleteChecks {
                    sse_c: k,
                    ..Default::default()
                },
            )
            .await;
        if ok {
            assert_eq!(r.unwrap().sse, Some(SseMode::Customer));
        } else {
            assert!(invalid(r.map(|_| ())));
        }
    }
    assert_eq!(
        try_read(&e, "m", with(Some(key.clone()))).await.unwrap(),
        data
    );
    // A Complete retried after it succeeded needs the key as well (W6).
    for (k, ok) in [
        (None, false),
        (Some(CustomerKey::from_bytes([8; 32])), false),
        (Some(key.clone()), true),
    ] {
        let r = e
            .complete_multipart(
                "b",
                "m",
                &id,
                vec![CompletePart {
                    part_number: 1,
                    etag: part.etag.clone(),
                    checksum: None,
                }],
                None,
                WriteCond::None,
                CompleteChecks {
                    sse_c: k,
                    ..Default::default()
                },
            )
            .await;
        if ok {
            assert_eq!(r.unwrap().sse, Some(SseMode::Customer));
        } else {
            assert!(invalid(r.map(|_| ())), "retried Complete without the key");
        }
    }
    e.close();
}

/// A multipart object's segments carry their upload part number: segments
/// swapped on disk fail to read instead of returning reordered data.
#[tokio::test]
async fn encrypted_multipart_binds_segments_to_their_parts() {
    use super::engine::SseRequest;
    use super::sse::SseMode;
    let dir = tempfile::tempdir().unwrap();
    let min = 64 << 10;
    let e = open(dir.path(), min);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let p1 = pattern(min as usize + 100, 1);
    let p2 = pattern(min as usize + 100, 2);
    let (id, mode) = e
        .create_multipart_sse(
            "b",
            "m",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
            SseRequest::S3,
        )
        .await
        .unwrap();
    assert_eq!(mode, Some(SseMode::S3));
    let mut parts = Vec::new();
    for (n, d) in [(1u32, &p1), (2, &p2)] {
        let r = e
            .upload_part(
                "b",
                "m",
                &id,
                n,
                body(d),
                Some(d.len() as u64),
                None,
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(r.sse, Some(SseMode::S3));
        assert_eq!(r.etag, md5_hex(d));
        parts.push(CompletePart {
            part_number: n,
            etag: r.etag,
            checksum: None,
        });
    }
    let out = e
        .complete_multipart(
            "b",
            "m",
            &id,
            parts,
            None,
            WriteCond::None,
            CompleteChecks::default(),
        )
        .await
        .unwrap();
    assert_eq!(out.sse, Some(SseMode::S3));
    let whole: Vec<u8> = [p1.as_slice(), p2.as_slice()].concat();
    assert_eq!(read_all(&e, "b", "m").await, whole);
    assert!(e.scan_consistency().await.unwrap().is_empty());

    let head = e.head_object("b", "m", GetParams::default()).await.unwrap();
    let dir_of = e.volume().data_path(
        &e.head_bucket("b").await.unwrap().bucket_id,
        head.record.data_id.as_deref().unwrap(),
        true,
    );
    let (a, b) = (
        dir_of.join(super::volume::segment_name(0)),
        dir_of.join(super::volume::segment_name(1)),
    );
    let tmp = dir_of.join("swap");
    std::fs::rename(&a, &tmp).unwrap();
    std::fs::rename(&b, &a).unwrap();
    std::fs::rename(&tmp, &b).unwrap();
    assert!(try_read(&e, "m", GetParams::default()).await.is_err());
    e.close();
}

/// KEK rotation (plan §7.6): new data uses the new KEK; the re-wrap moves
/// existing versions and uploads in progress to it without reading or
/// rewriting their data; the retired KEK is no longer used afterwards.
#[tokio::test]
async fn kek_rotation_rewraps_data_keys_without_touching_data() {
    use super::engine::SseRequest;
    let dir = tempfile::tempdir().unwrap();
    let min = 64 << 10;
    let (e, platform) = open_platform(dir.path(), min);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let a = pattern(100_000, 3);
    e.put_object("b", "a", body(&a), put(&a)).await.unwrap();
    let kek_of = |r: &super::meta::ObjectRecord| r.sse.as_ref().and_then(|s| s.kek_id.clone());
    let old = kek_of(
        &e.head_object("b", "a", GetParams::default())
            .await
            .unwrap()
            .record,
    )
    .unwrap();
    let (id, _) = e
        .create_multipart_sse(
            "b",
            "m",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
            SseRequest::Default,
        )
        .await
        .unwrap();
    let p1 = pattern(min as usize, 4);
    let r1 = e
        .upload_part(
            "b",
            "m",
            &id,
            1,
            body(&p1),
            Some(p1.len() as u64),
            None,
            Default::default(),
        )
        .await
        .unwrap();
    let files_before: Vec<(std::path::PathBuf, Vec<u8>)> = files_under(&e.volume().data_root())
        .into_iter()
        .map(|p| {
            let b = std::fs::read(&p).unwrap();
            (p, b)
        })
        .collect();

    let new = platform.rotate_kek().unwrap();
    assert_ne!(new, old);
    let b = pattern(1000, 5);
    e.put_object("b", "b", body(&b), put(&b)).await.unwrap();
    assert_eq!(
        kek_of(
            &e.head_object("b", "b", GetParams::default())
                .await
                .unwrap()
                .record
        ),
        Some(new.clone())
    );
    assert!(e.uses_kek("b", &old).await.unwrap());
    assert_eq!(e.kek_usage("b").await.unwrap().get(&old), Some(&2));
    assert_eq!(e.rewrap_bucket("b", &old).await.unwrap().rewrapped, 2);
    assert!(!e.uses_kek("b", &old).await.unwrap());
    assert_eq!(e.kek_usage("b").await.unwrap().get(&old), None);
    assert_eq!(
        kek_of(
            &e.head_object("b", "a", GetParams::default())
                .await
                .unwrap()
                .record
        ),
        Some(new)
    );
    for (p, bytes) in files_before {
        assert_eq!(
            std::fs::read(&p).unwrap(),
            bytes,
            "{} was rewritten",
            p.display()
        );
    }
    assert_eq!(read_all(&e, "b", "a").await, a);
    let done = vec![CompletePart {
        part_number: 1,
        etag: r1.etag,
        checksum: None,
    }];
    e.complete_multipart(
        "b",
        "m",
        &id,
        done,
        None,
        WriteCond::None,
        CompleteChecks::default(),
    )
    .await
    .unwrap();
    assert_eq!(read_all(&e, "b", "m").await, p1);
    // A second run finds nothing more to do.
    assert_eq!(
        e.rewrap_bucket("b", &old).await.unwrap(),
        super::engine::RewrapReport::default()
    );
    e.close();
}

/// One data key that does not open (a damaged row) is skipped and counted;
/// every other one is still moved to the current KEK, every version stays
/// readable, and a later run (after another rotation) finishes the rest
/// (D2).
#[tokio::test]
async fn rewrap_skips_a_damaged_row_and_moves_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 64 << 10);
    let rec = e.create_bucket("b", &owner(), false).await.unwrap();
    let mut data = Vec::new();
    for (i, k) in ["a", "bad", "c", "d"].iter().enumerate() {
        let d = pattern(10_000 + i, i as u8);
        e.put_object("b", k, body(&d), put(&d)).await.unwrap();
        data.push((*k, d));
    }
    let old = e
        .head_object("b", "a", GetParams::default())
        .await
        .unwrap()
        .record
        .sse
        .unwrap()
        .kek_id
        .unwrap();
    let db = e.volume().meta_dir().join(format!("{}.db", rec.bucket_id));
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute(
        "UPDATE versions SET sse_wrapped_dek = zeroblob(60) WHERE key = 'bad'",
        [],
    )
    .unwrap();
    drop(conn);

    let k1 = platform.rotate_kek().unwrap();
    let r = e.rewrap_bucket("b", &old).await.unwrap();
    assert_eq!((r.rewrapped, r.skipped), (3, 1));
    for (k, d) in &data {
        if *k != "bad" {
            assert_eq!(&read_all(&e, "b", k).await, d, "{k}");
        }
    }
    assert!(try_read(&e, "bad", GetParams::default()).await.is_err());
    // A second rotation: the moved keys go on to the newest KEK, the
    // damaged row is reported again and nothing else is left behind.
    platform.rotate_kek().unwrap();
    assert_eq!(e.rewrap_bucket("b", &k1).await.unwrap().rewrapped, 3);
    let again = e.rewrap_bucket("b", &old).await.unwrap();
    assert_eq!((again.rewrapped, again.skipped), (0, 1));
    assert_eq!(e.kek_usage("b").await.unwrap().get(&old), Some(&1));
    for (k, d) in &data {
        if *k != "bad" {
            assert_eq!(&read_all(&e, "b", k).await, d, "{k}");
        }
    }
    e.close();
}

/// The bucket database of `bucket`, opened beside the engine's writer (to
/// break or inspect what the engine wrote).
fn raw_db(e: &Engine, bucket_id: &str) -> rusqlite::Connection {
    let c =
        rusqlite::Connection::open(e.volume().meta_dir().join(format!("{bucket_id}.db"))).unwrap();
    c.busy_timeout(Duration::from_secs(5)).unwrap();
    c
}

fn outbox_len(e: &Engine, bucket_id: &str) -> i64 {
    raw_db(e, bucket_id)
        .query_row("SELECT count(*) FROM audit_outbox", [], |r| r.get(0))
        .unwrap()
}

/// Audit S3-6 D12: a change of a bucket's security settings and its audit
/// entry commit in one transaction of the bucket database. When the entry
/// cannot be written the change is rolled back with it; when only the
/// host's audit log is down the entry waits in the outbox and is delivered
/// later, never lost.
#[tokio::test]
async fn security_changes_commit_with_their_audit_entry() {
    use super::security::{BucketEncryption, PublicAccessBlock};
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let id = e
        .create_bucket("b", &owner(), false)
        .await
        .unwrap()
        .bucket_id;
    platform.set_security(crate::platform::SecuritySettings {
        block_public_access: false,
        ..Default::default()
    });
    let policy = r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:DeleteObject","Resource":"arn:aws:s3:::b/*"}]}"#;
    let pab = PublicAccessBlock {
        block_public_acls: true,
        ..Default::default()
    };

    // The entry cannot be written: nothing changes.
    raw_db(&e, &id)
        .execute_batch("DROP TABLE audit_outbox")
        .unwrap();
    assert!(e.put_bucket_policy("b", Some(policy), None).await.is_err());
    assert!(e
        .put_public_access_block("b", Some(pab), None)
        .await
        .is_err());
    assert!(e
        .put_bucket_encryption("b", Some(BucketEncryption::Off), None)
        .await
        .is_err());
    let cfg = e.bucket_settings("b").await.unwrap().unwrap();
    assert!(cfg.policy.is_none(), "unaudited policy stayed");
    assert!(cfg.public_access_block.is_none(), "unaudited PAB stayed");
    assert!(cfg.encryption.is_none(), "unaudited opt-out stayed");
    raw_db(&e, &id)
        .execute_batch(
            "CREATE TABLE audit_outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, \
             time_ms INTEGER NOT NULL, event TEXT NOT NULL)",
        )
        .unwrap();

    // The host's audit log is down: the changes apply, their entries wait.
    platform.fail_audit(true);
    e.put_bucket_policy("b", Some(policy), None).await.unwrap();
    e.put_public_access_block("b", Some(pab), None)
        .await
        .unwrap();
    assert_eq!(outbox_len(&e, &id), 2);
    assert!(platform.audited().is_empty());
    // Back: the next pass delivers them in order, then drops them.
    platform.fail_audit(false);
    e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(outbox_len(&e, &id), 0);
    let actions: Vec<String> = platform.audited().into_iter().map(|a| a.action).collect();
    assert_eq!(
        actions,
        ["s3.bucket.policy", "s3.bucket.public_access_block"]
    );
    let first = &platform.audited()[0];
    assert_eq!(first.details["policy"], policy);
    assert!(first.details["outbox"].as_str().unwrap().starts_with(&id));
    e.close();
}

/// Owner decision P11: a legal hold change commits with its audit entry
/// (who, the key and session, the version, the state before); when the
/// entry cannot be written the hold stays as it was.
#[tokio::test]
async fn legal_hold_changes_commit_with_their_audit_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let id = e
        .create_bucket("b", &owner(), true)
        .await
        .unwrap()
        .bucket_id;
    let data = pattern(100, 7);
    e.put_object("b", "k", body(&data), put(&data))
        .await
        .unwrap();
    let session = Principal {
        session_key: Some("TSKEY".into()),
        session_name: Some("etl-nightly".into()),
        ..owner()
    };
    let vid = e
        .put_object_legal_hold("b", "k", None, true, Some(&session))
        .await
        .unwrap();
    let ev = platform.audited().pop().unwrap();
    assert_eq!(ev.action, "s3.legal_hold.set");
    assert_eq!(ev.version_id.as_deref(), Some(vid.as_str()));
    assert_eq!(ev.details["access_key"], "ak");
    assert_eq!(ev.details["session_key"], "TSKEY");
    assert_eq!(ev.details["session_name"], "etl-nightly");
    assert_eq!(ev.details["previous"], false);
    assert_eq!(ev.details["legal_hold"], true);

    raw_db(&e, &id)
        .execute_batch("DROP TABLE audit_outbox")
        .unwrap();
    assert!(e
        .put_object_legal_hold("b", "k", None, false, Some(&owner()))
        .await
        .is_err());
    assert!(e.get_object_legal_hold("b", "k", None).await.unwrap());
    assert!(e
        .put_object_retention(
            "b",
            "k",
            None,
            Some(Retention {
                mode: LockMode::Governance,
                until_ms: now_ms() + DAY_MS,
            }),
            false,
            Some(&owner()),
        )
        .await
        .is_err());
    assert!(e.get_object_retention("b", "k", None).await.is_err());
    e.close();
}

/// Audit S3-6-2 W5: a stored policy the parser no longer accepts (a typo,
/// a key given twice) keeps failing requests closed, but the administrator
/// can still replace or remove it; the audit entry keeps the document as
/// it was stored.
#[tokio::test]
async fn a_stored_policy_that_no_longer_parses_can_be_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let (e, _) = open_platform(dir.path(), 5 << 20);
        let id = e
            .create_bucket("b", &owner(), false)
            .await
            .unwrap()
            .bucket_id;
        e.close();
        id
    };
    let good = r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/x/*"}]}"#;
    for broken in [
        r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:GetObjekt","Resource":"arn:aws:s3:::b/*"}]}"#,
        r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*","Effect":"Allow"}]}"#,
    ] {
        for replacement in [Some(good), None] {
            let (e, platform) = open_platform(dir.path(), 5 << 20);
            raw_db(&e, &id)
                .execute(
                    "UPDATE bucket_config SET policy = ?1 WHERE id = 1",
                    [broken],
                )
                .unwrap();
            // Requests fail closed: the broken Deny is not ignored, and the
            // bucket is reported (N16).
            assert!(e.bucket_settings("b").await.is_err());
            assert_eq!(e.unreadable_settings().await.unwrap().len(), 1);
            e.put_bucket_policy("b", replacement, None).await.unwrap();
            let cfg = e.bucket_settings("b").await.unwrap().unwrap();
            assert_eq!(cfg.policy.as_ref().map(|p| p.text.as_str()), replacement);
            let ev = platform.audited().pop().unwrap();
            assert_eq!(ev.details["previous_policy"], broken);
            e.close();
        }
    }
}

/// A Deny naming a caller the instance does not know would deny nobody:
/// the policy is refused (W1). StaticPlatform's callers are its keys.
#[tokio::test]
async fn deny_naming_an_unknown_principal_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let deny = |who: &str| {
        format!(
            r#"{{"Statement":[{{"Effect":"Deny","Principal":{{"AWS":"{who}"}},"Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}}]}}"#
        )
    };
    e.put_bucket_policy("b", Some(&deny("arn:aws:iam::ak:root")), None)
        .await
        .unwrap();
    for unknown in [
        "arn:aws:iam::AK:root",
        "arn:aws:iam::other:root",
        "arn:aws:iam::ak:user/ann",
    ] {
        assert!(
            matches!(
                e.put_bucket_policy("b", Some(&deny(unknown)), None).await,
                Err(Error::MalformedPolicy(_))
            ),
            "{unknown}"
        );
    }
    // Audit S3-6-2 N9: an Allow of a login or group nobody has yet would
    // wait for whoever takes the name; an Allow of an unknown key grants
    // nothing and stays accepted.
    let allow = |who: &str| {
        format!(
            r#"{{"Statement":[{{"Effect":"Allow","Principal":{{"AWS":"{who}"}},"Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}}]}}"#
        )
    };
    for unknown in ["arn:aws:iam::ak:user/ann", "arn:aws:iam::ak:group/later"] {
        assert!(
            matches!(
                e.put_bucket_policy("b", Some(&allow(unknown)), None).await,
                Err(Error::MalformedPolicy(_))
            ),
            "{unknown}"
        );
    }
    e.put_bucket_policy("b", Some(&allow("arn:aws:iam::ak:key/AKGONE")), None)
        .await
        .unwrap();
    e.close();
}

/// Audit S3-6 (missing negative tests): without a readable KEK, a write that
/// would be SSE-S3 fails and stores nothing - no plain-text fallback - and
/// an SSE-S3 object is not served; both work again once the KEK opens.
#[tokio::test]
async fn an_unreadable_kek_stores_and_serves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 64 << 10);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let data = pattern(100_000, 5);
    e.put_object("b", "old", body(&data), put(&data))
        .await
        .unwrap();
    let files = files_under(&e.volume().data_root()).len();
    let stats = e.bucket_stats("b").await.unwrap();

    platform.fail_keks(true);
    assert!(e
        .put_object("b", "new", body(&data), put(&data))
        .await
        .is_err());
    assert!(e
        .create_multipart(
            "b",
            "mpu",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        )
        .await
        .is_err());
    assert!(try_read(&e, "old", GetParams::default()).await.is_err());
    assert_eq!(files_under(&e.volume().data_root()).len(), files);
    assert_eq!(e.bucket_stats("b").await.unwrap(), stats);
    assert!(e
        .head_object("b", "new", GetParams::default())
        .await
        .is_err());

    platform.fail_keks(false);
    assert_eq!(read_all(&e, "b", "old").await, data);
    e.put_object("b", "new", body(&data), put(&data))
        .await
        .unwrap();
    assert_eq!(read_all(&e, "b", "new").await, data);
    assert!(e.scan_consistency().await.unwrap().is_empty());
    e.close();
}

async fn begin_upload(e: &Engine, key: &str) -> String {
    e.create_multipart(
        "b",
        key,
        ObjectMeta::default(),
        None,
        None,
        Default::default(),
        Vec::new(),
    )
    .await
    .unwrap()
}

async fn send_part(e: &Engine, key: &str, id: &str, n: u32, data: &[u8]) -> String {
    e.upload_part(
        "b",
        key,
        id,
        n,
        body(data),
        Some(data.len() as u64),
        None,
        ChecksumRequest::default(),
    )
    .await
    .unwrap()
    .etag
}

async fn finish_upload(e: &Engine, key: &str, id: &str, etags: &[String]) {
    let parts = etags
        .iter()
        .enumerate()
        .map(|(i, etag)| CompletePart {
            part_number: i as u32 + 1,
            etag: format!("\"{etag}\""),
            checksum: None,
        })
        .collect();
    e.complete_multipart(
        "b",
        key,
        id,
        parts,
        None,
        WriteCond::None,
        CompleteChecks::default(),
    )
    .await
    .unwrap();
}

async fn etag_of(e: &Engine, key: &str) -> String {
    e.head_object("b", key, GetParams::default())
        .await
        .unwrap()
        .record
        .etag
}

/// The tables, indexes and columns of a database, for comparing schemas.
fn schema_shape(c: &rusqlite::Connection) -> Vec<String> {
    let mut out = Vec::new();
    let rows: Vec<(String, String, String)> = c
        .prepare(
            "SELECT type, name, tbl_name FROM sqlite_master \
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    for (kind, name, table) in rows {
        out.push(format!("{kind} {name} on {table}"));
        if kind == "table" {
            let cols: Vec<String> = c
                .prepare(&format!("PRAGMA table_info({name})"))
                .unwrap()
                .query_map([], |r| {
                    Ok(format!(
                        "  {} {} notnull={} default={:?} pk={}",
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?
                    ))
                })
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            out.extend(cols);
        }
    }
    out
}

/// Review W2 of S3-6: a bucket written before S3-6 (schema v4) reads the
/// same after the migrations to the current schema - a plain object, a multipart object (also a
/// range across its part boundary), two versions of a key, the statistics -
/// and an upload begun under v4 completes under v5 and still reads after a
/// reopen. The data comes from this engine with SSE off (the only data v4
/// could hold); the database is then brought back to exactly the v4 schema,
/// which the test checks column by column against a fresh v4 ladder.
#[tokio::test]
async fn a_v4_bucket_reads_the_same_after_the_v5_migration() {
    use super::engine::ByteRange;
    use super::meta::schema;
    use super::security::BucketEncryption;
    let dir = tempfile::tempdir().unwrap();
    let min: u64 = 64 << 10;
    let p1 = pattern(min as usize, 2);
    let p2 = pattern(30_000, 3);
    let multi: Vec<u8> = [p1.as_slice(), p2.as_slice()].concat();
    let plain = pattern(150_000, 1);

    let (e, _) = open_platform(dir.path(), min);
    let rec = e.create_bucket("b", &owner(), false).await.unwrap();
    e.put_bucket_encryption("b", Some(BucketEncryption::Off), None)
        .await
        .unwrap();
    e.put_object("b", "plain", body(&plain), put(&plain))
        .await
        .unwrap();
    let id = begin_upload(&e, "multi").await;
    let etags = vec![
        send_part(&e, "multi", &id, 1, &p1).await,
        send_part(&e, "multi", &id, 2, &p2).await,
    ];
    finish_upload(&e, "multi", &id, &etags).await;
    e.put_bucket_versioning("b", Versioning::Enabled, None)
        .await
        .unwrap();
    for v in [&b"first"[..], b"second"] {
        e.put_object("b", "v", body(v), put(v)).await.unwrap();
    }
    let open_id = begin_upload(&e, "open").await;
    let open_etag = send_part(&e, "open", &open_id, 1, &p1).await;
    let before = (
        etag_of(&e, "plain").await,
        etag_of(&e, "multi").await,
        list_all_versions(&e).await,
        e.bucket_stats("b").await.unwrap(),
    );
    let db = e.volume().meta_dir().join(format!("{}.db", rec.bucket_id));
    e.close();
    drop(e);

    // Back to the v4 schema, as a node of S3-5 left it.
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        assert_eq!(schema::user_version(&c).unwrap(), schema::head());
        c.execute_batch(
            "DROP TABLE identity;
             DROP TABLE audit_outbox;
             ALTER TABLE bucket_config DROP COLUMN policy_principals;
             DROP INDEX versions_kek;
             ALTER TABLE versions DROP COLUMN sse_parts;
             ALTER TABLE bucket_config DROP COLUMN encryption;
             ALTER TABLE bucket_config DROP COLUMN policy;
             ALTER TABLE bucket_config DROP COLUMN public_access_block;
             PRAGMA user_version = 4;",
        )
        .unwrap();
        let fresh = rusqlite::Connection::open_in_memory().unwrap();
        for step in &schema::MIGRATIONS[..4] {
            fresh.execute_batch(step).unwrap();
        }
        assert_eq!(
            schema_shape(&c),
            schema_shape(&fresh),
            "the database is not shaped as v4"
        );
    }

    for round in ["after the migration", "after a reopen"] {
        let (e, _) = open_platform(dir.path(), min);
        assert_eq!(read_all(&e, "b", "plain").await, plain, "{round}");
        assert_eq!(read_all(&e, "b", "multi").await, multi, "{round}");
        let p = GetParams {
            range: Some(ByteRange::FromTo(min - 100, Some(min + 99))),
            ..Default::default()
        };
        assert_eq!(
            try_read(&e, "multi", p).await.unwrap(),
            &multi[(min - 100) as usize..(min + 100) as usize],
            "{round}: range across the part boundary"
        );
        assert_eq!(etag_of(&e, "plain").await, before.0, "{round}");
        assert_eq!(etag_of(&e, "multi").await, before.1, "{round}");
        assert_eq!(read_all(&e, "b", "v").await, b"second", "{round}");
        let versions: Vec<String> = list_all_versions(&e)
            .await
            .into_iter()
            .filter(|(k, _, _)| k == "v")
            .map(|(_, v, _)| v)
            .collect();
        assert_eq!(versions.len(), 2, "{round}");
        assert_eq!(
            read_version(&e, "v", &versions[1]).await.unwrap(),
            b"first",
            "{round}"
        );
        if round == "after the migration" {
            assert_eq!(list_all_versions(&e).await, before.2, "{round}");
            assert_eq!(e.bucket_stats("b").await.unwrap(), before.3, "{round}");
            // The upload begun under v4 completes under the current schema.
            send_part(&e, "open", &open_id, 2, &p2).await;
            let parts = e
                .list_parts("b", "open", &open_id, 0, 1000, None)
                .await
                .unwrap()
                .parts;
            assert_eq!(parts.len(), 2, "{round}: parts of the open upload");
            assert_eq!(parts[0].etag, open_etag);
            let etags: Vec<String> = parts.iter().map(|p| p.etag.clone()).collect();
            finish_upload(&e, "open", &open_id, &etags).await;
            let c = rusqlite::Connection::open(&db).unwrap();
            assert_eq!(schema::user_version(&c).unwrap(), schema::head());
        }
        assert_eq!(read_all(&e, "b", "open").await, multi, "{round}");
        assert!(e.scan_consistency().await.unwrap().is_empty(), "{round}");
        e.close();
    }
}

/// Sets the modification time of everything under `root` to `age` ago, as
/// a copy that keeps file times (rsync -a, a snapshot) does.
fn age_tree(root: &Path, age: Duration) {
    let t = std::time::SystemTime::now() - age;
    let times = std::fs::FileTimes::new().set_modified(t).set_accessed(t);
    for entry in files_and_dirs(root) {
        std::fs::File::open(&entry)
            .and_then(|f| f.set_times(times))
            .unwrap();
    }
}

fn files_and_dirs(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![root.to_path_buf()];
    if root.is_dir() {
        for e in std::fs::read_dir(root).unwrap().flatten() {
            out.extend(files_and_dirs(&e.path()));
        }
    }
    out
}

/// Owner decision P12 (audit S3-6-2 N2, review B1): a volume restored
/// from a copy, whose buckets the platform does not know, keeps every tree
/// through the sweeper, also day-old files under legal hold and COMPLIANCE;
/// the trees are reported, registered again under their own ids and read
/// back with their locks. A tree this engine deleted (tombstone) is still
/// removed when a crash interrupted its delete.
#[tokio::test]
async fn sweeper_keeps_unknown_buckets_and_they_can_be_registered_again() {
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(70_000, 9);
    let (record, held_vid) = {
        let e = open(dir.path(), 5 << 20);
        let record = e.create_bucket("b", &owner(), true).await.unwrap();
        e.put_object("b", "plain", body(&data), put(&data))
            .await
            .unwrap();
        let held = e
            .put_object("b", "held", body(&data), locked(&data, None, true))
            .await
            .unwrap();
        e.put_object(
            "b",
            "compliance",
            body(&data),
            locked(&data, Some(LockMode::Compliance), false),
        )
        .await
        .unwrap();
        e.close();
        (record, held.version_id.unwrap())
    };
    // The restored node: same volume, a registry without the bucket.
    std::fs::remove_file(dir.path().join("registry.json")).unwrap();
    age_tree(&dir.path().join("vol"), Duration::from_secs(48 * 3600));
    let e = open(dir.path(), 5 << 20);
    let before = files_under(&dir.path().join("vol/data")).len();
    let rep = e.sweep(Duration::from_secs(24 * 3600)).await.unwrap();
    assert_eq!(rep.bucket_trees, 0, "{rep:?}");
    assert_eq!(rep.unknown_trees, 1, "{rep:?}");
    let rep = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!((rep.bucket_trees, rep.unknown_trees), (0, 1), "{rep:?}");
    assert_eq!(files_under(&dir.path().join("vol/data")).len(), before);

    let orphans = e.orphans().await.unwrap();
    assert_eq!(orphans.len(), 1);
    let o = &orphans[0];
    assert_eq!(o.bucket_id, record.bucket_id);
    assert!(o.database && o.data);
    let sum = o.summary.as_ref().unwrap();
    assert_eq!(
        sum.record.as_ref(),
        Some(&record),
        "the database names its bucket"
    );
    assert_eq!((sum.versions, sum.locked), (3, 2));
    // Locked versions: never removed by hand either.
    assert!(matches!(
        e.check_orphan_purge(&record.bucket_id).await,
        Err(Error::AccessDenied(_))
    ));

    e.adopt_orphan(record.clone(), None).await.unwrap();
    assert!(e.orphans().await.unwrap().is_empty());
    for k in ["plain", "held", "compliance"] {
        assert_eq!(read_all(&e, "b", k).await, data, "{k}");
    }
    assert!(e
        .get_object_legal_hold("b", "held", Some(held_vid))
        .await
        .unwrap());
    assert_eq!(
        e.get_object_retention("b", "compliance", None)
            .await
            .unwrap()
            .mode,
        LockMode::Compliance
    );
    // A bucket this engine deleted, whose removal a crash interrupted:
    // the tombstone lets the sweeper finish it.
    let gone = e.create_bucket("gone", &owner(), false).await.unwrap();
    e.volume().write_tombstone(&gone.bucket_id).unwrap();
    e.platform().delete_bucket("gone").await.unwrap();
    std::fs::create_dir_all(e.volume().bucket_data_dir(&gone.bucket_id).join("aa")).unwrap();
    e.close();
    let e = open(dir.path(), 5 << 20);
    let rep = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(rep.unknown_trees, 0, "{rep:?}");
    assert!(rep.bucket_trees >= 2, "{rep:?}");
    assert!(!e.volume().bucket_data_dir(&gone.bucket_id).exists());
    assert!(!e.volume().has_tombstone(&gone.bucket_id));
    assert_eq!(read_all(&e, "b", "held").await, data);
    e.close();
}

/// Owner decision P12: an orphan is removed only by an explicit request,
/// and only when nothing in it is locked and its locks can be read.
#[tokio::test]
async fn an_orphan_is_purged_by_hand_only_when_nothing_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(1000, 3);
    let (record, locked) = {
        let e = open(dir.path(), 5 << 20);
        let r = e.create_bucket("b", &owner(), false).await.unwrap();
        e.put_object("b", "k", body(&data), put(&data))
            .await
            .unwrap();
        let l = e.create_bucket("held", &owner(), true).await.unwrap();
        e.put_object("held", "k", body(&data), put(&data))
            .await
            .unwrap();
        e.put_object_legal_hold("held", "k", None, true, None)
            .await
            .unwrap();
        e.close();
        (r, l)
    };
    std::fs::remove_file(dir.path().join("registry.json")).unwrap();
    let e = open(dir.path(), 5 << 20);
    // A version under legal hold: refused, as its delete would be, and
    // nothing is removed.
    assert!(matches!(
        e.purge_orphan(&locked.bucket_id).await,
        Err(Error::AccessDenied(_))
    ));
    assert!(e
        .volume()
        .meta_dir()
        .join(format!("{}.db", locked.bucket_id))
        .exists());
    assert!(e.volume().bucket_data_dir(&locked.bucket_id).exists());
    // Data files without a database: their locks are unknown.
    let stray = e.volume().bucket_data_dir("0123456789abcdef");
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("x"), b"x").unwrap();
    assert!(matches!(
        e.check_orphan_purge("0123456789abcdef").await,
        Err(Error::AccessDenied(_))
    ));
    assert!(matches!(
        e.check_orphan_purge("no-such").await,
        Err(Error::NoSuchBucket)
    ));
    let o = e.purge_orphan(&record.bucket_id).await.unwrap();
    assert_eq!(o.summary.unwrap().versions, 1);
    assert!(!e
        .volume()
        .meta_dir()
        .join(format!("{}.db", record.bucket_id))
        .exists());
    assert!(!e.volume().bucket_data_dir(&record.bucket_id).exists());
    let mut left: Vec<String> = e
        .orphans()
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.bucket_id)
        .collect();
    left.sort();
    let mut want = vec!["0123456789abcdef".to_string(), locked.bucket_id.clone()];
    want.sort();
    assert_eq!(left, want);
    e.close();
}

/// A platform whose bucket registrations wait until the test lets them go,
/// so a test sees the volume while a create is between its database and its
/// registration. Everything else is the static platform's.
struct PausedRegistry {
    inner: StaticPlatform,
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
}

#[async_trait::async_trait]
impl crate::platform::Platform for PausedRegistry {
    async fn lookup_key(
        &self,
        access_key: &str,
    ) -> crate::error::Result<Option<crate::platform::KeyEntry>> {
        self.inner.lookup_key(access_key).await
    }
    async fn authorize(&self, req: &crate::platform::AuthzRequest<'_>) -> crate::error::Result<()> {
        self.inner.authorize(req).await
    }
    async fn list_buckets(&self) -> crate::error::Result<Vec<crate::platform::BucketRecord>> {
        self.inner.list_buckets().await
    }
    async fn get_bucket(
        &self,
        name: &str,
    ) -> crate::error::Result<Option<crate::platform::BucketRecord>> {
        self.inner.get_bucket(name).await
    }
    async fn create_bucket(
        &self,
        record: crate::platform::BucketRecord,
    ) -> crate::error::Result<()> {
        self.entered.notify_one();
        let _go = self.release.acquire().await.unwrap();
        self.inner.create_bucket(record).await
    }
    async fn delete_bucket(&self, name: &str) -> crate::error::Result<()> {
        self.inner.delete_bucket(name).await
    }
    fn token_key(&self) -> [u8; 32] {
        self.inner.token_key()
    }
    fn access_admit(&self) -> bool {
        self.inner.access_admit()
    }
    fn record_access(&self, rec: crate::platform::AccessRecord) {
        self.inner.record_access(rec)
    }
    fn max_requests_per_key(&self) -> usize {
        self.inner.max_requests_per_key()
    }
    async fn audit(&self, ev: crate::platform::AuditEvent) -> crate::error::Result<()> {
        self.inner.audit(ev).await
    }
    async fn kek(&self, id: Option<&str>) -> crate::error::Result<crate::platform::InstanceKey> {
        self.inner.kek(id).await
    }
    async fn sts_key(
        &self,
        id: Option<&str>,
    ) -> crate::error::Result<crate::platform::InstanceKey> {
        self.inner.sts_key(id).await
    }
    fn security(&self) -> crate::platform::SecuritySettings {
        self.inner.security()
    }
    async fn quota_scopes(
        &self,
        bucket: &str,
    ) -> crate::error::Result<Vec<super::quota::QuotaScope>> {
        self.inner.quota_scopes(bucket).await
    }
}

/// Review S3-6-2 (restore gate): a bucket being created has its database on
/// the volume before its registration. The orphans search, a removal by
/// hand and the sweeper's count wait for the registration instead of taking
/// the new bucket for an orphan (a removal would have taken its database).
#[tokio::test]
async fn a_bucket_being_created_is_never_an_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let platform = Arc::new(PausedRegistry {
        inner: StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap(),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Semaphore::new(0),
    });
    let e = Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
    let create = tokio::spawn({
        let e = e.clone();
        async move { e.create_bucket("b", &owner(), false).await }
    });
    platform.entered.notified().await;
    let ids: Vec<String> = std::fs::read_dir(e.volume().meta_dir())
        .unwrap()
        .map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
        .filter_map(|n| n.strip_suffix(".db").map(str::to_string))
        .collect();
    assert_eq!(ids.len(), 1, "the database comes before the registration");
    let id = ids[0].clone();
    let orphans = tokio::spawn({
        let e = e.clone();
        async move { e.orphans().await }
    });
    let purge = tokio::spawn({
        let (e, id) = (e.clone(), id.clone());
        async move { e.purge_orphan(&id).await }
    });
    let sweep = tokio::spawn({
        let e = e.clone();
        async move { e.sweep(Duration::ZERO).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    platform.release.add_permits(1);
    let record = create.await.unwrap().unwrap();
    assert_eq!(record.bucket_id, id);
    assert_eq!(orphans.await.unwrap().unwrap(), vec![]);
    assert!(matches!(purge.await.unwrap(), Err(Error::NoSuchBucket)));
    assert_eq!(sweep.await.unwrap().unwrap().unknown_trees, 0);
    let data = pattern(100, 1);
    e.put_object("b", "k", body(&data), put(&data))
        .await
        .unwrap();
    e.close();
}

/// A bucket delete marks the bucket before it gives up the registration.
/// The sweeper drops the mark of a registered bucket (a delete that failed
/// after marking) only once it is older than `min_age`, so a delete running
/// now keeps its mark until its trees are gone.
#[tokio::test]
async fn a_fresh_mark_of_a_registered_bucket_outlives_a_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let r = e.create_bucket("b", &owner(), false).await.unwrap();
    e.volume().write_tombstone(&r.bucket_id).unwrap();
    e.sweep(Duration::from_secs(3600)).await.unwrap();
    assert!(e.volume().has_tombstone(&r.bucket_id));
    e.sweep(Duration::ZERO).await.unwrap();
    assert!(!e.volume().has_tombstone(&r.bucket_id));
    assert!(e
        .volume()
        .meta_dir()
        .join(format!("{}.db", r.bucket_id))
        .exists());
    e.close();
}

/// Owner decision P14 (audit S3-6-2 N5): the volume's identity file is
/// written on the first start and compared on every later one. A path
/// without it while the instance keeps buckets there (not mounted, not
/// unlocked, a changed path), or one naming another instance, is refused
/// and nothing is written to it; a claim moves a copied volume to another
/// instance.
#[tokio::test]
async fn the_volume_identity_refuses_absent_and_foreign_volumes() {
    let dir = tempfile::tempdir().unwrap();
    let platform = || -> Arc<StaticPlatform> {
        Arc::new(StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap())
    };
    let cfg = |path: &Path, instance: &str, expect: bool| {
        let mut c = EngineConfig::new(path);
        c.ids = Some((instance.to_string(), "node-1".to_string()));
        c.expect_initialized = expect;
        c
    };
    let vol = dir.path().join("vol");
    let e = Engine::open(cfg(&vol, "s3-a", false), platform()).unwrap();
    assert_eq!(e.volume().format().instance_id, "s3-a");
    e.close();
    drop(e);
    // The same instance again, with or without buckets on it.
    Engine::open(cfg(&vol, "s3-a", true), platform())
        .unwrap()
        .close();
    // Another instance's volume.
    assert!(matches!(
        Engine::open(cfg(&vol, "s3-b", false), platform()),
        Err(Error::VolumeIdentity(_))
    ));
    // A mount point whose volume is absent: an empty directory, or none.
    let empty = dir.path().join("mnt");
    std::fs::create_dir(&empty).unwrap();
    assert!(matches!(
        Engine::open(cfg(&empty, "s3-a", true), platform()),
        Err(Error::VolumeIdentity(_))
    ));
    assert_eq!(
        std::fs::read_dir(&empty).unwrap().count(),
        0,
        "nothing written"
    );
    let missing = dir.path().join("not-mounted");
    assert!(matches!(
        Engine::open(cfg(&missing, "s3-a", true), platform()),
        Err(Error::VolumeIdentity(_))
    ));
    assert!(!missing.exists(), "nothing created");
    // An identity that cannot be read is not a missing one.
    let garbled = dir.path().join("garbled");
    std::fs::create_dir_all(garbled.join(".tfs3")).unwrap();
    std::fs::write(garbled.join(".tfs3/format.json"), b"{").unwrap();
    assert!(matches!(
        Engine::open(cfg(&garbled, "s3-a", false), platform()),
        Err(Error::VolumeIdentity(_))
    ));
    // Restore into another instance: claimed, then it opens there.
    assert!(super::volume::claim(&vol, "s3-x", ("s3-b".into(), "node-2".into())).is_err());
    super::volume::claim(&vol, "s3-a", ("s3-b".into(), "node-2".into())).unwrap();
    let e = Engine::open(cfg(&vol, "s3-b", true), platform()).unwrap();
    assert_eq!(e.volume().format().instance_id, "s3-b");
    e.close();
    assert!(matches!(
        Engine::open(cfg(&vol, "s3-a", true), platform()),
        Err(Error::VolumeIdentity(_))
    ));
}
