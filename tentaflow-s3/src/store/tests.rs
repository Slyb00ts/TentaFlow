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
use super::meta::{Deletion, Expects, ObjectMeta, VersionSet, WriteCond};
use super::volume::now_ms;
use crate::error::Error;
use crate::platform::{Principal, StaticPlatform};

pub(crate) fn open(dir: &Path, min_part_size: u64) -> Arc<Engine> {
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

pub(crate) fn owner() -> Principal {
    Principal {
        access_key: "ak".into(),
        owner_id: "owner".into(),
        display_name: "owner".into(),
        ..Default::default()
    }
}

/// One item of a batch deletion that names a version.
fn version_of(key: &str, version: &str, bypass: bool) -> Deletion {
    Deletion {
        key: key.into(),
        version_id: Some(version.into()),
        bypass,
        expects: None,
    }
}

pub(crate) fn body(data: &[u8]) -> BodyStream {
    // Several chunks, so the batching path is exercised as well.
    let chunks: Vec<Result<Bytes, Box<dyn std::error::Error + Send + Sync>>> = data
        .chunks(4096)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect();
    Box::pin(futures::stream::iter(chunks))
}

pub(crate) fn put(data: &[u8]) -> PutParams {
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

pub(crate) fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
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
    // A torn upload of another writer: a temporary file that never got
    // renamed, under the name `create_tmp` gives.
    let (torn, _) = e.volume().create_tmp().unwrap();
    std::fs::write(torn, b"partial").unwrap();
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
        assert!(
            matches!(&r, Err(Error::ChecksumMismatch(c)) if c.algorithm == "MD5"),
            "{r:?}"
        );
        let r = e.put_object("b", "k", body(&data), wrong_header).await;
        assert!(
            matches!(&r, Err(Error::ChecksumMismatch(c)) if c.algorithm == "CRC32C"),
            "{r:?}"
        );
        let r = e.put_object("b", "k", body(&data), wrong_trailer).await;
        assert!(
            matches!(&r, Err(Error::ChecksumMismatch(c)) if c.algorithm == "SHA256"),
            "{r:?}"
        );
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
    let up_dir = e.volume().upload_dir(&h.record.bucket_id, &id).unwrap();
    let paths: Vec<_> = parts.iter().map(|p| up_dir.join(&p.file_name)).collect();
    let dest = e
        .volume()
        .data_path(&h.record.bucket_id, "abcdef0123456789", true)
        .unwrap();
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
        version_of("g", &g, false),
        version_of("c", &c, false),
        version_of("h", &h, false),
    ];
    let res = e.delete_objects("b", batch, None, None).await.unwrap();
    assert!(res.iter().all(denied), "DeleteObjects");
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
        let batch = vec![version_of("k", &v, bypass)];
        let res = e.delete_objects("b", batch, None, None).await.unwrap();
        assert!(denied(&res[0]));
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

/// A server that comes up in the wrong year must not clean by that year.
#[tokio::test]
async fn cleaning_waits_a_day_after_the_clock_jumped() {
    use super::lifecycle::{Expiration, LifecycleConfig, LifecycleRule};
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
    let rule = LifecycleRule {
        id: "expire".into(),
        enabled: true,
        prefix: None,
        filter: None,
        expiration: Some(Expiration {
            days: Some(1),
            date_ms: None,
            expired_object_delete_marker: None,
        }),
        noncurrent: None,
        abort_mpu_days: None,
    };
    let lc = LifecycleConfig { rules: vec![rule] };
    e.put_bucket_lifecycle("b", Some(lc), None).await.unwrap();
    let mut done = std::collections::HashMap::new();
    let now = now_ms();
    e.trust_clock(now);
    let jumped = now + 365 * DAY_MS;
    for (hours, left) in [(0, 1), (20, 1), (26, 0)] {
        let at = jumped + hours * 3_600_000;
        e.lifecycle_round(at, &mut done).await.unwrap();
        assert_eq!(list_all_versions(&e).await.len(), left, "{hours} h later");
    }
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
    e.put_object("cold", "k", body(b"c"), put(b"c"))
        .await
        .unwrap();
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
            None,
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
            None,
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
            None,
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
    let dir_of = e
        .volume()
        .data_path(
            &e.head_bucket("b").await.unwrap().bucket_id,
            head.record.data_id.as_deref().unwrap(),
            true,
        )
        .unwrap();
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
            None,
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
pub(crate) fn raw_db(e: &Engine, bucket_id: &str) -> rusqlite::Connection {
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
    let cfg = e.bucket_settings("b").await.unwrap().unwrap().1;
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
            let cfg = e.bucket_settings("b").await.unwrap().unwrap().1;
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

/// Takes back what the schema got after v9.
const BACK_TO_V9: &str = "
    DROP TABLE keeping_run;
    DROP TABLE moving;
    ALTER TABLE versions DROP COLUMN keep_set_ms;
    ALTER TABLE versions DROP COLUMN keep_days;
    ALTER TABLE bucket_config DROP COLUMN keeping;
    ALTER TABLE bucket_config DROP COLUMN naming;
    DROP TABLE summing;
    DROP TABLE transfers;
    DROP INDEX versions_unsummed;
    DROP INDEX versions_source;
    ALTER TABLE versions DROP COLUMN source_id;
    ALTER TABLE parts DROP COLUMN claimed;
    ALTER TABLE bucket_config DROP COLUMN transfer;
    DROP INDEX versions_unseen;
    ALTER TABLE versions DROP COLUMN kind;
    ALTER TABLE versions DROP COLUMN packing;
    ALTER TABLE versions DROP COLUMN doubt;
    ALTER TABLE versions DROP COLUMN sha256;
    DROP TABLE changed;
    DROP TABLE follower;
    DROP TABLE described;
    ALTER TABLE bucket_config DROP COLUMN fields;";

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
             ALTER TABLE versions DROP COLUMN written_by;
             ALTER TABLE versions DROP COLUMN object_id;
             PRAGMA user_version = 4;",
        )
        .unwrap();
        c.execute_batch(BACK_TO_V9).unwrap();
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

    e.adopt_orphan(record.clone(), None, None).await.unwrap();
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
    // A bucket this engine deleted, whose removal a crash interrupted
    // after the registration went: the committed mark lets the sweeper
    // finish it.
    let gone = e.create_bucket("gone", &owner(), false).await.unwrap();
    e.volume().write_delete_intent(&gone.bucket_id).unwrap();
    e.platform()
        .delete_bucket("gone", &gone.bucket_id)
        .await
        .unwrap();
    e.volume().commit_delete(&gone.bucket_id).unwrap();
    std::fs::create_dir_all(e.volume().bucket_data_dir(&gone.bucket_id).join("aa")).unwrap();
    e.close();
    let e = open(dir.path(), 5 << 20);
    let rep = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(rep.unknown_trees, 0, "{rep:?}");
    assert!(rep.bucket_trees >= 2, "{rep:?}");
    assert!(!e.volume().bucket_data_dir(&gone.bucket_id).exists());
    assert_eq!(e.volume().delete_mark(&gone.bucket_id).unwrap(), None);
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
    let stray_id = "0123456789abcdef0123456789abcdef";
    let stray = e.volume().bucket_data_dir(stray_id);
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join("x"), b"x").unwrap();
    assert!(matches!(
        e.check_orphan_purge(stray_id).await,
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
    let mut want = vec![stray_id.to_string(), locked.bucket_id.clone()];
    want.sort();
    assert_eq!(left, want);
    e.close();
}

/// Review S3-8-1 B2: while an orphan is being removed its bucket gets its
/// name back. The removal stops, the data stays and the bucket serves it;
/// nothing on the volume marks it for the sweeper.
#[tokio::test]
async fn an_orphan_that_gets_its_name_back_during_the_removal_keeps_its_data() {
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(1000, 3);
    let record = {
        let e = open(dir.path(), 5 << 20);
        let r = e.create_bucket("b", &owner(), false).await.unwrap();
        e.put_object("b", "k", body(&data), put(&data))
            .await
            .unwrap();
        e.close();
        r
    };
    std::fs::remove_file(dir.path().join("registry.json")).unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let back = record.clone();
    super::engine::failpoints::on_orphan_removal(move || {
        futures::executor::block_on(crate::platform::Platform::create_bucket(&*platform, back))
            .unwrap();
    });
    let purged = e.purge_orphan(&record.bucket_id).await;
    assert!(
        matches!(purged, Err(Error::OperationAborted(_))),
        "{purged:?}"
    );
    assert_eq!(read_all(&e, "b", "k").await, data);
    e.put_object("b", "k2", body(&data), put(&data))
        .await
        .unwrap();
    assert_eq!(e.volume().delete_mark(&record.bucket_id).unwrap(), None);
    e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(read_all(&e, "b", "k2").await, data);
    e.close();
}

/// Review S3-8-1 B1: a delete removes the registration of the bucket it
/// emptied, never of another one that took the name meanwhile; the files of
/// the emptied bucket stay until it is asked for again.
#[tokio::test]
async fn a_delete_never_unregisters_another_bucket_of_the_same_name() {
    use crate::platform::Platform;
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let old = e.create_bucket("b", &owner(), false).await.unwrap();
    e.head_bucket("b").await.unwrap();
    let other = crate::platform::BucketRecord {
        bucket_id: "0123456789abcdef0123456789abcdef".into(),
        ..old.clone()
    };
    platform.delete_bucket("b", &old.bucket_id).await.unwrap();
    platform.create_bucket(other.clone()).await.unwrap();
    let refused = e.delete_bucket("b").await;
    assert!(
        matches!(refused, Err(Error::OperationAborted(_))),
        "{refused:?}"
    );
    assert_eq!(
        platform.get_bucket("b").await.unwrap().unwrap().bucket_id,
        other.bucket_id
    );
    assert!(e
        .volume()
        .meta_dir()
        .join(format!("{}.db", old.bucket_id))
        .exists());
    assert_eq!(e.volume().delete_mark(&old.bucket_id).unwrap(), None);
    e.close();
}

/// A platform whose bucket registrations wait until the test lets them go,
/// so a test sees the volume while a create is between its database and its
/// registration. Everything else is the static platform's.
struct PausedRegistry {
    inner: StaticPlatform,
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
    /// Registrations wait (`create_bucket`).
    pause_create: bool,
    /// The next bucket list waits once it was taken.
    pause_list: std::sync::atomic::AtomicBool,
    /// Adoptions are refused as a registry refuses a bucket id another
    /// instance registered.
    refuse_adopt: bool,
    /// A key with no rights of its own: only a bucket policy naming it lets
    /// it in.
    needs_policy: Option<&'static str>,
}

impl PausedRegistry {
    fn new(pause_create: bool) -> Self {
        Self {
            inner: StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap(),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
            pause_create,
            pause_list: Default::default(),
            refuse_adopt: false,
            needs_policy: None,
        }
    }

    /// `reader`: a second key of the instance, with rights only through a
    /// bucket policy (a backup operator's key in audit S3-6-5 N38).
    fn with_reader(reader: &'static str) -> Self {
        let keys = [("ak", "sk"), (reader, "sk2")].map(|(k, s)| (k.to_string(), s.to_string()));
        Self {
            inner: StaticPlatform::new(keys, None).unwrap(),
            needs_policy: Some(reader),
            ..Self::new(false)
        }
    }

    fn refused<T>(&self) -> Option<crate::error::Result<T>> {
        self.refuse_adopt.then(|| {
            Err(crate::error::Error::AccessDenied(
                "the bucket id is registered in another instance".into(),
            ))
        })
    }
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
    async fn authorize_grant(
        &self,
        req: &crate::platform::AuthzRequest<'_>,
    ) -> crate::error::Result<crate::platform::Grant> {
        match req.principal {
            Some(p) if Some(p.access_key.as_str()) == self.needs_policy => {
                Ok(crate::platform::Grant::NeedsPolicy)
            }
            _ => self.inner.authorize_grant(req).await,
        }
    }
    async fn bind_principals(
        &self,
        principals: &[(&str, bool)],
    ) -> crate::error::Result<std::collections::BTreeMap<String, String>> {
        self.inner.bind_principals(principals).await
    }
    async fn list_buckets(&self) -> crate::error::Result<Vec<crate::platform::BucketRecord>> {
        let list = self.inner.list_buckets().await;
        if self
            .pause_list
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.entered.notify_one();
            let _go = self.release.acquire().await.unwrap();
        }
        list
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
        if self.pause_create {
            self.entered.notify_one();
            let _go = self.release.acquire().await.unwrap();
        }
        self.inner.create_bucket(record).await
    }
    async fn delete_bucket(&self, name: &str, bucket_id: &str) -> crate::error::Result<()> {
        self.inner.delete_bucket(name, bucket_id).await
    }
    async fn check_adopt(
        &self,
        record: &crate::platform::BucketRecord,
        moved_from: Option<&str>,
    ) -> crate::error::Result<()> {
        match self.refused() {
            Some(r) => r,
            None => self.inner.check_adopt(record, moved_from).await,
        }
    }
    // The registration itself goes through `create_bucket`, as by default,
    // so it pauses like a create.
    async fn adopt_bucket(
        &self,
        record: crate::platform::BucketRecord,
        principal: Option<&Principal>,
        moved_from: Option<&str>,
    ) -> crate::error::Result<crate::platform::BucketRecord> {
        let _ = (principal, moved_from);
        match self.refused() {
            Some(r) => r,
            None => {
                self.create_bucket(record.clone()).await?;
                Ok(record)
            }
        }
    }
    fn node_secret(&self) -> [u8; 32] {
        self.inner.node_secret()
    }
    async fn listing_keys(&self) -> crate::Result<Vec<[u8; 32]>> {
        self.inner.listing_keys().await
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
    let platform = Arc::new(PausedRegistry::new(true));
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

/// Review S3-6-3 B4: a delete marks the bucket with an intent before it
/// gives up the registration. The sweeper never removes anything on an
/// intent alone, and the next open of the still registered bucket removes
/// the intent before the bucket takes a write.
#[tokio::test]
async fn an_intent_mark_of_a_registered_bucket_is_removed_before_writes() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let r = e.create_bucket("b", &owner(), false).await.unwrap();
    e.close();
    drop(e);
    let e = open(dir.path(), 5 << 20);
    e.volume().write_delete_intent(&r.bucket_id).unwrap();
    for min_age in [Duration::from_secs(3600), Duration::ZERO] {
        let rep = e.sweep(min_age).await.unwrap();
        assert_eq!(rep.bucket_trees, 0, "{rep:?}");
    }
    assert!(e
        .volume()
        .meta_dir()
        .join(format!("{}.db", r.bucket_id))
        .exists());
    e.close();
    drop(e);
    let e = open(dir.path(), 5 << 20);
    e.volume().write_delete_intent(&r.bucket_id).unwrap();
    e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
    assert_eq!(e.volume().delete_mark(&r.bucket_id).unwrap(), None);
    e.close();
}

/// Copies a directory tree with its file times (as `cp -a`, rsync -a).
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type().unwrap().is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// Review S3-6-3 B4: a DeleteBucket that dies after its mark and before
/// the registration goes leaves the bucket registered. After the restart
/// the bucket takes a confirmed write (under legal hold); a copy of the
/// volume made then, with old file times, restored where the registry
/// does not know the bucket, keeps that write through the sweeper, is
/// registered again and reads back.
#[tokio::test]
async fn an_interrupted_delete_never_costs_later_writes_on_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(60_000, 7);
    let r = {
        let e = open(dir.path(), 5 << 20);
        let r = e.create_bucket("b", &owner(), true).await.unwrap();
        failpoints::arm_crash_after_delete_intent();
        assert!(e.delete_bucket("b").await.is_err());
        e.close();
        r
    };
    // Restart: still registered, so it takes writes again.
    {
        let e = open(dir.path(), 5 << 20);
        e.put_object("b", "k", body(&data), locked(&data, None, true))
            .await
            .unwrap();
        e.close();
    }
    // A copy of the volume, file times kept and two days old, restored
    // into a node whose registry does not know the bucket (the instance
    // keys come along, as an export does).
    let restored = tempfile::tempdir().unwrap();
    copy_tree(&dir.path().join("vol"), &restored.path().join("vol"));
    std::fs::copy(
        dir.path().join("keys.json"),
        restored.path().join("keys.json"),
    )
    .unwrap();
    age_tree(&restored.path().join("vol"), Duration::from_secs(48 * 3600));
    let e = open(restored.path(), 5 << 20);
    for min_age in [Duration::from_secs(24 * 3600), Duration::ZERO] {
        let rep = e.sweep(min_age).await.unwrap();
        assert_eq!((rep.bucket_trees, rep.unknown_trees), (0, 1), "{rep:?}");
    }
    let orphans = e.orphans().await.unwrap();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].bucket_id, r.bucket_id);
    assert_eq!(orphans[0].summary.as_ref().unwrap().locked, 1);
    e.adopt_orphan(r.clone(), None, None).await.unwrap();
    assert_eq!(read_all(&e, "b", "k").await, data);
    e.close();
}

/// Review S3-6-3 B4, the uninstall in the same window: the delete dies
/// after its intent, the registration goes with the instance, and the
/// volume is taken over by another one. The intent alone removes nothing:
/// the bucket is reported as an interrupted delete, with its open upload,
/// and is registered again and used.
#[tokio::test]
async fn an_intent_without_a_registration_is_kept_for_an_administrator() {
    let dir = tempfile::tempdir().unwrap();
    let part = pattern(5 << 20, 3);
    let (r, upload_id, etag) = {
        let e = open(dir.path(), 5 << 20);
        let r = e.create_bucket("b", &owner(), false).await.unwrap();
        let upload_id = e
            .create_multipart(
                "b",
                "m",
                ObjectMeta::default(),
                None,
                None,
                LockRequest::default(),
                Vec::new(),
            )
            .await
            .unwrap();
        let etag = e
            .upload_part(
                "b",
                "m",
                &upload_id,
                1,
                body(&part),
                Some(part.len() as u64),
                None,
                ChecksumRequest::default(),
            )
            .await
            .unwrap()
            .etag;
        failpoints::arm_crash_after_delete_intent();
        assert!(e.delete_bucket("b").await.is_err());
        e.close();
        (r, upload_id, etag)
    };
    // The instance is removed: its registry goes, the volume stays.
    std::fs::remove_file(dir.path().join("registry.json")).unwrap();
    age_tree(&dir.path().join("vol"), Duration::from_secs(48 * 3600));
    let e = open(dir.path(), 5 << 20);
    let rep = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!((rep.bucket_trees, rep.unknown_trees), (0, 1), "{rep:?}");
    let o = e.orphans().await.unwrap().pop().unwrap();
    assert_eq!(o.bucket_id, r.bucket_id);
    assert!(o.delete_intent && o.database && o.uploads, "{o:?}");
    e.adopt_orphan(r.clone(), None, None).await.unwrap();
    assert_eq!(e.volume().delete_mark(&r.bucket_id).unwrap(), None);
    let parts = vec![CompletePart {
        part_number: 1,
        etag,
        checksum: None,
    }];
    e.complete_multipart(
        "b",
        "m",
        &upload_id,
        parts,
        None,
        WriteCond::None,
        CompleteChecks::default(),
    )
    .await
    .unwrap();
    assert_eq!(read_all(&e, "b", "m").await, part);
    e.close();
}

/// Review S3-6-3 B4: while the intent mark of an interrupted delete cannot
/// be removed, the bucket takes no write.
#[cfg(unix)]
#[tokio::test]
async fn writes_stop_while_an_intent_mark_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    {
        let e = open(dir.path(), 5 << 20);
        e.create_bucket("b", &owner(), false).await.unwrap();
        failpoints::arm_crash_after_delete_intent();
        assert!(e.delete_bucket("b").await.is_err());
        e.close();
    }
    let e = open(dir.path(), 5 << 20);
    let tomb = e.volume().tombstone_dir();
    std::fs::set_permissions(&tomb, std::fs::Permissions::from_mode(0o500)).unwrap();
    let refused = e.put_object("b", "k", body(b"k"), put(b"k")).await;
    std::fs::set_permissions(&tomb, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(refused.is_err(), "a write was accepted under a delete mark");
    e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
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

/// Makes an orphan of every bucket on the volume: the registry forgets them.
fn forget_registry(dir: &Path) {
    std::fs::remove_file(dir.join("registry.json")).unwrap();
}

fn summary_of(e: &Engine, bucket_id: &str) -> super::meta::DbSummary {
    super::meta::summarize(
        &e.volume().meta_dir().join(format!("{bucket_id}.db")),
        now_ms(),
    )
    .unwrap()
}

/// Audit S3-6-3 N21: a bucket database names data files, uploads and part
/// files only in the shapes this engine writes. A copied-in database whose
/// rows point outside the volume is refused on every path: nothing is read
/// from there, nothing removed.
#[tokio::test]
async fn a_database_cannot_name_a_file_outside_the_volume() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), false).await.unwrap();
    let secret = dir.path().join("secret");
    std::fs::write(&secret, b"node master key").unwrap();
    std::fs::create_dir_all(dir.path().join("keep")).unwrap();
    e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
    let conn = raw_db(&e, &b.bucket_id);
    // `data/<b>/../"//"/..//<secret>` resolves to the secret's absolute
    // path when the id is sliced into a path unchecked.
    let crafted = format!("..//{}", secret.to_string_lossy().trim_start_matches('/'));
    conn.execute(
        "UPDATE versions SET data_id = ?1, size = 15, segments = NULL, sse_mode = NULL, \
         sse_wrapped_dek = NULL, sse_kek_id = NULL, sse_c_key_hmac = NULL, sse_parts = NULL, \
         checksum_alg = NULL, checksum_type = NULL, checksum_value = NULL WHERE key = 'k'",
        [&crafted],
    )
    .unwrap();
    conn.execute("UPDATE current SET size = 15 WHERE key = 'k'", [])
        .unwrap();
    assert!(e.get_object("b", "k", GetParams::default()).await.is_err());
    assert!(e.head_object("b", "k", GetParams::default()).await.is_err());
    // Removing the row never removes the file it names.
    let _ = e.lifecycle_delete("b", "k", None).await;

    let up = e
        .create_multipart(
            "b",
            "m",
            ObjectMeta::default(),
            None,
            None,
            LockRequest::default(),
            Vec::new(),
        )
        .await
        .unwrap();
    let part = pattern(1000, 1);
    e.upload_part(
        "b",
        "m",
        &up,
        1,
        body(&part),
        Some(part.len() as u64),
        None,
        ChecksumRequest::default(),
    )
    .await
    .unwrap();
    conn.execute(
        "UPDATE parts SET tmp_path = ?1",
        [secret.to_string_lossy().as_ref()],
    )
    .unwrap();
    assert!(e.list_parts("b", "m", &up, 0, 1000, None).await.is_err());
    conn.execute("UPDATE parts SET tmp_path = '../../../../keep'", [])
        .unwrap();
    assert!(e.abort_multipart("b", "m", &up).await.is_err());
    // An upload id from a request never becomes a path either.
    assert!(matches!(
        e.abort_multipart("b", "m", "../../../../keep").await,
        Err(Error::NoSuchUpload)
    ));
    assert_eq!(std::fs::read(&secret).unwrap(), b"node master key");
    assert!(dir.path().join("keep").is_dir());
    // The orphan of such a database is neither registered nor removed.
    e.close();
    drop(e);
    forget_registry(dir.path());
    let e = open(dir.path(), 5 << 20);
    let o = e.orphans().await.unwrap().pop().unwrap();
    assert!(o.summary.as_ref().unwrap().invalid_paths >= 1, "{o:?}");
    assert!(matches!(
        e.adopt_orphan(b.clone(), None, None).await,
        Err(Error::AccessDenied(_))
    ));
    assert!(matches!(
        e.purge_orphan(&b.bucket_id).await,
        Err(Error::AccessDenied(_))
    ));
    assert_eq!(std::fs::read(&secret).unwrap(), b"node master key");
    e.close();
}

/// Audit S3-6-3 N21: symbolic links in a bucket's trees (its database, a
/// data level) are never followed: the orphan is reported with them and
/// neither registered nor removed, and the file they point to is untouched.
#[cfg(unix)]
#[tokio::test]
async fn symbolic_links_in_an_orphan_refuse_adoption_and_removal() {
    let dir = tempfile::tempdir().unwrap();
    let (b, c) = {
        let e = open(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        let c = e.create_bucket("c", &owner(), false).await.unwrap();
        e.put_object("c", "k", body(b"k"), put(b"k")).await.unwrap();
        e.close();
        (b, c)
    };
    forget_registry(dir.path());
    let vol = dir.path().join("vol");
    // b's database is a link to a database outside the volume.
    let outside = dir.path().join("other.db");
    let db = vol.join(format!(".tfs3/meta/{}.db", b.bucket_id));
    std::fs::rename(&db, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &db).unwrap();
    // c's data tree holds a level that links elsewhere.
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("xx")).unwrap();
    std::fs::write(elsewhere.join("xx/victim"), b"v").unwrap();
    std::os::unix::fs::symlink(&elsewhere, vol.join("data").join(&c.bucket_id).join("zz")).unwrap();
    let e = open(dir.path(), 5 << 20);
    let all = e.orphans().await.unwrap();
    let ob = all.iter().find(|o| o.bucket_id == b.bucket_id).unwrap();
    assert!(!ob.symlinks.is_empty(), "{ob:?}");
    for r in [b.clone(), c.clone()] {
        assert!(
            matches!(
                e.adopt_orphan(r.clone(), None, None).await,
                Err(Error::AccessDenied(_))
            ),
            "{}",
            r.name
        );
        assert!(matches!(
            e.purge_orphan(&r.bucket_id).await,
            Err(Error::AccessDenied(_))
        ));
    }
    e.sweep(Duration::ZERO).await.unwrap();
    assert!(outside.is_file());
    assert_eq!(std::fs::read(elsewhere.join("xx/victim")).unwrap(), b"v");
    // A registered bucket's sweep never descends into a linked level.
    let d = e.create_bucket("d", &owner(), false).await.unwrap();
    std::fs::create_dir_all(vol.join("data").join(&d.bucket_id)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, vol.join("data").join(&d.bucket_id).join("yy")).unwrap();
    age_tree(&elsewhere, Duration::from_secs(48 * 3600));
    e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(std::fs::read(elsewhere.join("xx/victim")).unwrap(), b"v");
    e.close();
}

/// Audit S3-6-3 N21: a database that cannot be summarized (here one that
/// lost a column) is not registered even though SQLite opens it.
#[tokio::test]
async fn an_orphan_whose_database_reports_an_error_is_not_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let b = {
        let e = open(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let c = rusqlite::Connection::open(
        dir.path()
            .join("vol/.tfs3/meta")
            .join(format!("{}.db", b.bucket_id)),
    )
    .unwrap();
    c.execute_batch("ALTER TABLE versions DROP COLUMN legal_hold")
        .unwrap();
    drop(c);
    let e = open(dir.path(), 5 << 20);
    let o = e.orphans().await.unwrap().pop().unwrap();
    assert!(o.error.is_some(), "{o:?}");
    assert!(matches!(
        e.adopt_orphan(b, None, None).await,
        Err(Error::AccessDenied(_))
    ));
    assert!(e.list_buckets().await.unwrap().is_empty());
    e.close();
}

/// Review S3-6-3 W14: an orphan whose lock columns do not form a valid
/// lock (the data of `unreadable_lock_metadata_refuses_removal`) is not
/// removed by hand, as no delete would remove the version.
#[tokio::test]
async fn an_orphan_with_unreadable_lock_metadata_is_not_purged() {
    let dir = tempfile::tempdir().unwrap();
    let b = {
        let e = open(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), true).await.unwrap();
        e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
        raw_db(&e, &b.bucket_id)
            .execute(
                "UPDATE versions SET lock_mode = 'governance', lock_until_ms = 1 WHERE key = 'k'",
                [],
            )
            .unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let e = open(dir.path(), 5 << 20);
    let sum = summary_of(&e, &b.bucket_id);
    assert_eq!((sum.locked, sum.unreadable_locks), (0, 1));
    assert!(matches!(
        e.purge_orphan(&b.bucket_id).await,
        Err(Error::AccessDenied(_))
    ));
    assert!(e.volume().bucket_data_dir(&b.bucket_id).exists());
    e.close();
}

/// Review S3-6-3 W14: a removal by hand whose database cannot be unlinked
/// reports the failure, keeps its committed mark, and the sweeper
/// finishes it once the directory is writable again.
#[cfg(unix)]
#[tokio::test]
async fn a_purge_that_cannot_unlink_the_database_reports_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let b = {
        let e = open(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let e = open(dir.path(), 5 << 20);
    let meta = e.volume().meta_dir();
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o500)).unwrap();
    let r = e.purge_orphan(&b.bucket_id).await;
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        r.is_err(),
        "a purge that left its database reported success"
    );
    assert_eq!(
        e.volume().delete_mark(&b.bucket_id).unwrap(),
        Some(super::volume::DeleteMark::Committed)
    );
    let rep = e.sweep(Duration::ZERO).await.unwrap();
    assert!(rep.bucket_trees >= 2, "{rep:?}");
    assert!(!meta.join(format!("{}.db", b.bucket_id)).exists());
    assert!(!e.volume().bucket_data_dir(&b.bucket_id).exists());
    assert!(e.orphans().await.unwrap().is_empty());
    e.close();
}

/// Review S3-6-3 W13: a bucket whose audit entries still wait for the
/// audit log is not deleted (its database would take them along); once
/// they are delivered, the delete goes through.
#[tokio::test]
async fn a_bucket_with_undelivered_audit_entries_is_not_deleted() {
    use super::security::PublicAccessBlock;
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), false).await.unwrap();
    platform.fail_audit(true);
    e.put_public_access_block("b", Some(PublicAccessBlock::ALL), None)
        .await
        .unwrap();
    assert!(e.delete_bucket("b").await.is_err());
    assert_eq!(outbox_len(&e, &b.bucket_id), 1);
    assert!(e.head_bucket("b").await.is_ok());
    e.put_object("b", "k", body(b"k"), put(b"k")).await.unwrap();
    e.delete_object("b", "k", None, false, None).await.unwrap();
    platform.fail_audit(false);
    e.delete_bucket("b").await.unwrap();
    assert!(platform
        .audited()
        .iter()
        .any(|a| a.action == "s3.bucket.public_access_block"));
    e.close();
}

/// Audit S3-6-3 N25, N30, review W15: an adopted database's waiting audit
/// entries were written wherever the volume was: they reach the log
/// marked untrusted. The policy and Public Access Block it brings are
/// reported, and public access is blocked in full before the bucket is
/// registered. A registration the platform refuses leaves the database's
/// own record as it was. Audit S3-6-4 N34: the policy it brings never takes
/// effect: it is removed, its text kept in the audit log for review.
#[tokio::test]
async fn an_adopted_bucket_brings_untrusted_audit_and_no_public_access() {
    use super::security::PublicAccessBlock;
    let dir = tempfile::tempdir().unwrap();
    let policy = r#"{"Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}]}"#;
    let b = {
        let (e, platform) = open_platform(dir.path(), 5 << 20);
        platform.set_security(crate::platform::SecuritySettings {
            block_public_access: false,
            ..Default::default()
        });
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        e.put_bucket_policy("b", Some(policy), None).await.unwrap();
        platform.fail_audit(true);
        e.put_public_access_block(
            "b",
            Some(PublicAccessBlock {
                block_public_acls: true,
                ..Default::default()
            }),
            None,
        )
        .await
        .unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let o = e.orphans().await.unwrap().pop().unwrap();
    let sum = o.summary.clone().unwrap();
    assert_eq!(sum.audit_pending, 1);
    assert_eq!(sum.policy.as_ref().unwrap().1, policy.len());
    assert!(sum.public_access_block.is_some());

    // The registry refuses: the database still names its old registration.
    platform.fail_registry(true);
    let renamed = crate::platform::BucketRecord {
        name: "c".into(),
        owner_id: "someone-else".into(),
        ..b.clone()
    };
    assert!(e.adopt_orphan(renamed.clone(), None, None).await.is_err());
    assert_eq!(summary_of(&e, &b.bucket_id).record.as_ref(), Some(&b));
    platform.fail_registry(false);

    let stored = e.adopt_orphan(renamed, None, None).await.unwrap();
    assert_eq!(stored.name, "c");
    assert_eq!(summary_of(&e, &b.bucket_id).record.as_ref(), Some(&stored));
    let audited = platform.audited();
    let untrusted: Vec<_> = audited
        .iter()
        .filter(|a| a.action == "s3.volume.untrusted_audit_entry")
        .collect();
    assert_eq!(untrusted.len(), 1, "{audited:?}");
    assert_eq!(untrusted[0].details["untrusted"], true);
    assert_eq!(
        untrusted[0].details["entry"]["action"],
        "s3.bucket.public_access_block"
    );
    assert!(audited
        .iter()
        .all(|a| a.action != "s3.bucket.public_access_block"));
    assert!(audited
        .iter()
        .any(|a| a.action == "s3.volume.adopt.public_access_block"));
    let cfg = e.bucket_settings("c").await.unwrap().unwrap().1;
    assert_eq!(cfg.public_access_block, Some(PublicAccessBlock::ALL));
    assert!(cfg.policy.is_none());
    let set_aside: Vec<_> = audited
        .iter()
        .filter(|a| a.action == "s3.volume.adopt.policy_set_aside")
        .collect();
    assert_eq!(set_aside.len(), 1, "{audited:?}");
    assert_eq!(set_aside[0].details["previous_policy"], policy);
    assert_eq!(set_aside[0].details["policy_len"], policy.len());
    assert_eq!(outbox_len(&e, &b.bucket_id), 0);
    e.close();
}

/// Audit S3-6-4 N35: the platform is asked before the orphan's database is
/// opened as a writer. A registration it refuses (here a bucket id another
/// instance registered) leaves the database byte for byte as it was, its
/// waiting audit entries and its policy included.
#[tokio::test]
async fn a_refused_adoption_leaves_the_database_untouched() {
    use super::security::PublicAccessBlock;
    let dir = tempfile::tempdir().unwrap();
    let b = {
        let (e, platform) = open_platform(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        platform.fail_audit(true);
        e.put_public_access_block("b", Some(PublicAccessBlock::ALL), None)
            .await
            .unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let platform = Arc::new(PausedRegistry {
        refuse_adopt: true,
        ..PausedRegistry::new(false)
    });
    let e = Engine::open(EngineConfig::new(dir.path().join("vol")), platform).unwrap();
    let db = e.volume().meta_dir().join(format!("{}.db", b.bucket_id));
    let before = std::fs::read(&db).unwrap();
    let err = e.adopt_orphan(b.clone(), None, None).await.unwrap_err();
    assert!(err.to_string().contains("another instance"), "{err}");
    assert_eq!(std::fs::read(&db).unwrap(), before);
    assert_eq!(summary_of(&e, &b.bucket_id).audit_pending, 1);
    e.close();
}

/// Whether `who` may GET `bucket/key`, as the request's own authorization
/// decides (own rights, bucket policy, Public Access Block).
async fn may_get(e: &Engine, who: &Principal, bucket: &str, key: &str) -> crate::error::Result<()> {
    let caller = crate::authz::Caller {
        principal: Some(who.clone()),
        session_policy: None,
        conn: Default::default(),
    };
    let q = crate::authz::Question {
        operation: "GetObject",
        bucket: Some(bucket),
        key: Some(key),
        ..Default::default()
    };
    crate::authz::authorize(e, &caller, q).await
}

/// Audit S3-6-5 N38: an orphan's database comes from outside this node and
/// its schema is not trusted to keep what the adoption changes. A copy
/// whose policy lets one key read (a backup operator's key without rights
/// of its own on the bucket) and which puts the policy back when it is
/// cleared, by a trigger (also one spelled with a comment and mixed case)
/// or by a view in the place of `bucket_config`, is refused before anything
/// is written
/// to it: no registration, no audit entry saying the policy went. The same
/// copy with the schema this engine makes is adopted, the policy's text is
/// in the audit log, and that key no longer reads the SSE-S3 object.
#[tokio::test]
async fn an_orphan_whose_schema_could_keep_its_policy_is_not_adopted() {
    use crate::platform::Platform;
    let dir = tempfile::tempdir().unwrap();
    let vol = dir.path().join("vol");
    let platform = Arc::new(PausedRegistry::with_reader("kx"));
    let reader = platform.lookup_key("kx").await.unwrap().unwrap().principal;
    let policy = r#"{"Statement":[{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::kx:root"},"Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}]}"#;
    let secret = pattern(10_000, 7);
    let b = {
        let e = Engine::open(EngineConfig::new(&vol), platform.clone()).unwrap();
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        e.put_object("b", "k", body(&secret), put(&secret))
            .await
            .unwrap();
        assert!(matches!(
            may_get(&e, &reader, "b", "k").await,
            Err(Error::AccessDenied(_))
        ));
        e.put_bucket_policy("b", Some(policy), None).await.unwrap();
        may_get(&e, &reader, "b", "k").await.unwrap();
        e.close();
        b
    };
    platform.delete_bucket("b", &b.bucket_id).await.unwrap();
    let db = vol
        .join(".tfs3")
        .join("meta")
        .join(format!("{}.db", b.bucket_id));
    let raw = |sql: &str| {
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(sql)
            .unwrap()
    };
    // A write clearing the policy, rolled back: does the policy stay?
    let keeps_policy = || {
        let mut c = rusqlite::Connection::open(&db).unwrap();
        let tx = c.transaction().unwrap();
        tx.execute("UPDATE bucket_config SET policy = NULL WHERE id = 1", [])
            .unwrap();
        tx.query_row("SELECT policy FROM bucket_config WHERE id = 1", [], |r| {
            r.get::<_, Option<String>>(0)
        })
        .unwrap()
        .is_some()
    };
    let keeper = "CREATE TRIGGER keep_policy AFTER UPDATE OF policy ON bucket_config \
                  WHEN NEW.policy IS NULL BEGIN UPDATE bucket_config SET policy = OLD.policy, \
                  policy_principals = OLD.policy_principals WHERE id = 1; END;";
    // The same trigger as a file from elsewhere may spell it: SQLite reads
    // the statement text, so a comment and mixed case still make a trigger.
    let disguised = format!(
        "{keeper} PRAGMA writable_schema = ON; UPDATE sqlite_master \
         SET sql = 'create /* kept */ TrIgGeR' || substr(sql, 15) WHERE name = 'keep_policy'; \
         PRAGMA writable_schema = OFF;"
    );
    let crafted = [
        (keeper.to_string(), "DROP TRIGGER keep_policy;", true),
        (disguised, "DROP TRIGGER keep_policy;", true),
        (
            "ALTER TABLE bucket_config RENAME TO config_rows; \
             CREATE VIEW bucket_config AS SELECT * FROM config_rows;"
                .to_string(),
            "DROP VIEW bucket_config; ALTER TABLE config_rows RENAME TO bucket_config;",
            false,
        ),
    ];
    let e = Engine::open(EngineConfig::new(&vol), platform.clone()).unwrap();
    for (make, undo, trigger) in crafted {
        raw(&make);
        if trigger {
            assert!(keeps_policy(), "{make}");
        }
        if make.contains("writable_schema") {
            let sql: String = rusqlite::Connection::open(&db)
                .unwrap()
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name = 'keep_policy'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                sql.starts_with("create /* kept */ TrIgGeR keep_policy"),
                "{sql}"
            );
        }
        let before = std::fs::read(&db).unwrap();
        let err = e.adopt_orphan(b.clone(), None, None).await.unwrap_err();
        assert!(err.to_string().contains("never creates"), "{make}: {err}");
        assert_eq!(std::fs::read(&db).unwrap(), before, "{make}");
        assert!(platform.get_bucket("b").await.unwrap().is_none(), "{make}");
        raw(undo);
        assert!(!keeps_policy(), "{undo}");
    }
    assert!(platform
        .inner
        .audited()
        .iter()
        .all(|a| a.action != "s3.volume.adopt.policy_set_aside"));

    let stored = e.adopt_orphan(b.clone(), None, None).await.unwrap();
    assert_eq!(stored.name, "b");
    let set_aside: Vec<_> = platform
        .inner
        .audited()
        .into_iter()
        .filter(|a| a.action == "s3.volume.adopt.policy_set_aside")
        .collect();
    assert_eq!(set_aside.len(), 1);
    assert_eq!(set_aside[0].details["previous_policy"], policy);
    assert!(e
        .bucket_settings("b")
        .await
        .unwrap()
        .unwrap()
        .1
        .policy
        .is_none());
    assert!(matches!(
        may_get(&e, &reader, "b", "k").await,
        Err(Error::AccessDenied(_))
    ));
    assert_eq!(read_all(&e, "b", "k").await, secret);
    e.close();
}

/// Audit S3-6-5 N38: a plain table can keep a value as well. A copied-in
/// `bucket_config` whose column skips a write of NULL (`NOT NULL ON
/// CONFLICT IGNORE`, no trigger) keeps the policy the adoption removes, or
/// its old Public Access Block. Each change is read back in its own
/// transaction, and both again before the registration: the adoption is
/// refused, the bucket is not registered, and no audit entry records a
/// change that did not happen. With the schema this engine makes, the
/// same database is adopted.
#[tokio::test]
async fn an_adoption_registers_only_what_the_database_kept() {
    use super::security::PublicAccessBlock;
    use crate::platform::Platform;
    let dir = tempfile::tempdir().unwrap();
    let policy = r#"{"Statement":[{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::ak:root"},"Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}]}"#;
    let b = {
        let (e, _) = open_platform(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        e.put_bucket_policy("b", Some(policy), None).await.unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let db = dir
        .path()
        .join("vol/.tfs3/meta")
        .join(format!("{}.db", b.bucket_id));
    // `bucket_config` made again, `ignored` (if any) skipping writes of
    // NULL; `then` runs on the new table.
    let rebuild = |ignored: Option<&str>, then: &str| {
        let def = [
            "id INTEGER PRIMARY KEY CHECK (id = 1)",
            "versioning TEXT NOT NULL DEFAULT 'off'",
            "object_lock INTEGER NOT NULL DEFAULT 0",
            "default_retention TEXT",
            "tags BLOB",
            "lifecycle TEXT",
            "cors TEXT",
            "events TEXT",
            "encryption TEXT",
            "policy TEXT",
            "public_access_block TEXT",
            "policy_principals TEXT",
            "fields TEXT",
            "transfer TEXT",
            "naming TEXT",
            "keeping TEXT",
        ]
        .map(|d| match ignored {
            Some(c) if d.split(' ').next() == Some(c) => format!("{d} NOT NULL ON CONFLICT IGNORE"),
            _ => d.to_string(),
        })
        .join(", ");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(&format!(
                "BEGIN; CREATE TABLE config_rows ({def}); \
                 INSERT INTO config_rows SELECT * FROM bucket_config; DROP TABLE bucket_config; \
                 ALTER TABLE config_rows RENAME TO bucket_config; {then} COMMIT;"
            ))
            .unwrap();
    };
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let audited = |action: &str| platform.audited().iter().any(|a| a.action == action);

    rebuild(Some("policy"), "");
    let err = e.adopt_orphan(b.clone(), None, None).await.unwrap_err();
    assert!(err.to_string().contains("new policy"), "{err}");
    assert!(platform.get_bucket("b").await.unwrap().is_none());
    assert!(!audited("s3.volume.adopt.policy_set_aside"));
    assert!(summary_of(&e, &b.bucket_id).policy.is_some());

    // No policy, and a column the Public Access Block's write clears.
    rebuild(
        Some("policy_principals"),
        "UPDATE bucket_config SET policy = NULL, policy_principals = '{}', \
         public_access_block = NULL;",
    );
    let err = e.adopt_orphan(b.clone(), None, None).await.unwrap_err();
    assert!(err.to_string().contains("public_access_block"), "{err}");
    assert!(platform.get_bucket("b").await.unwrap().is_none());
    assert!(!audited("s3.volume.adopt.public_access_block"));

    rebuild(None, "");
    e.adopt_orphan(b.clone(), None, None).await.unwrap();
    let cfg = e.bucket_settings("b").await.unwrap().unwrap().1;
    assert_eq!(cfg.public_access_block, Some(PublicAccessBlock::ALL));
    assert!(audited("s3.volume.adopt.public_access_block"));
    e.close();
}

/// Review S3-6-3 W13, audit N25: a removal by hand delivers the waiting
/// audit entries of the orphan (marked untrusted) first, and is refused
/// while the log does not take them.
#[tokio::test]
async fn a_purge_delivers_the_orphans_audit_entries_first() {
    use super::security::PublicAccessBlock;
    let dir = tempfile::tempdir().unwrap();
    let b = {
        let (e, platform) = open_platform(dir.path(), 5 << 20);
        let b = e.create_bucket("b", &owner(), false).await.unwrap();
        platform.fail_audit(true);
        e.put_public_access_block("b", Some(PublicAccessBlock::ALL), None)
            .await
            .unwrap();
        e.close();
        b
    };
    forget_registry(dir.path());
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    platform.fail_audit(true);
    assert!(e.purge_orphan(&b.bucket_id).await.is_err());
    assert!(e
        .volume()
        .meta_dir()
        .join(format!("{}.db", b.bucket_id))
        .exists());
    platform.fail_audit(false);
    e.purge_orphan(&b.bucket_id).await.unwrap();
    let a = platform.audited().pop().unwrap();
    assert_eq!(a.action, "s3.volume.untrusted_audit_entry");
    assert_eq!(
        a.details["entry"]["action"],
        "s3.bucket.public_access_block"
    );
    e.close();
}

/// Review S3-6-3 D5: entries that are not bucket trees (a `.DS_Store`, a
/// stray file) are reported apart, with their paths, and left alone.
#[tokio::test]
async fn foreign_entries_on_the_volume_are_reported_apart() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let vol = e.volume().root().to_path_buf();
    std::fs::write(vol.join("data/.DS_Store"), b"x").unwrap();
    std::fs::write(vol.join(".tfs3/meta/notes.txt"), b"x").unwrap();
    let scan = e.scan_volume().await.unwrap();
    assert!(scan.orphans.is_empty(), "{scan:?}");
    assert_eq!(
        scan.foreign,
        vec![
            ".tfs3/meta/notes.txt".to_string(),
            "data/.DS_Store".to_string()
        ]
    );
    let rep = e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(rep.unknown_trees, 0);
    assert!(vol.join("data/.DS_Store").exists());
    e.close();
}

/// Review S3-6-3 D6: listing the orphans with what their databases hold
/// reads each database without the `trees` lock, so a slow database (here
/// one another process holds locked) does not stop the creation, deletion
/// or removal of buckets, nor a quiesce, while the listing runs; an orphan
/// removed meanwhile is not reported.
#[tokio::test]
async fn a_slow_orphan_listing_holds_no_other_bucket_work() {
    let dir = tempfile::tempdir().unwrap();
    let (slow, other) = {
        let e = open(dir.path(), 5 << 20);
        let s = e.create_bucket("slow", &owner(), false).await.unwrap();
        let o = e.create_bucket("other", &owner(), false).await.unwrap();
        e.close();
        (s, o)
    };
    forget_registry(dir.path());
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("gone", &owner(), false).await.unwrap();
    let hold = raw_db(&e, &slow.bucket_id);
    let mode: String = hold
        .query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    hold.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let listing = tokio::spawn({
        let e = e.clone();
        async move { e.scan_volume().await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    e.create_bucket("new", &owner(), false).await.unwrap();
    e.delete_bucket("gone").await.unwrap();
    e.purge_orphan(&other.bucket_id).await.unwrap();
    drop(e.quiesce(Duration::from_secs(1)).await.unwrap());
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "bucket work waited {took:?}");
    assert!(!listing.is_finished(), "the slow database was not read");
    hold.execute_batch("ROLLBACK").unwrap();
    drop(hold);
    let scan = listing.await.unwrap().unwrap();
    let ids: Vec<&str> = scan.orphans.iter().map(|o| o.bucket_id.as_str()).collect();
    assert_eq!(ids, vec![slow.bucket_id.as_str()], "{scan:?}");
    let o = &scan.orphans[0];
    assert!(o.error.is_none(), "{o:?}");
    assert_eq!(
        o.summary.as_ref().unwrap().record.as_ref().unwrap().name,
        "slow"
    );
    let meta = e.volume().meta_dir();
    for sfx in ["", "-wal", "-shm"] {
        assert!(!meta.join(format!("{}.db{sfx}", other.bucket_id)).exists());
    }
    e.close();
}

/// The devserver keeps its registry inside the volume and builds its
/// platform before the engine makes the volume: the platform's token key
/// (it seals queued audit entries, audit S3-6-3 N25) is written there all
/// the same, and read back unchanged after a restart.
#[tokio::test]
async fn a_registry_inside_a_volume_not_made_yet_keeps_its_token_key() {
    use crate::platform::Platform;
    let dir = tempfile::tempdir().unwrap();
    let vol = dir.path().join("vol");
    let platform = || {
        Arc::new(
            StaticPlatform::new(
                [("ak".to_string(), "sk".to_string())],
                Some(vol.join(".tfs3").join("registry.json")),
            )
            .unwrap(),
        )
    };
    let p = platform();
    let key = p.node_secret();
    let e = Engine::open(EngineConfig::new(&vol), p).unwrap();
    e.create_bucket("b", &owner(), false).await.unwrap();
    e.close();
    let p = platform();
    assert_eq!(p.node_secret(), key);
    let e = Engine::open(EngineConfig::new(&vol), p).unwrap();
    assert_eq!(e.list_buckets().await.unwrap().len(), 1);
    e.close();
}

/// Review S3-6-3 W16, audit N22: a volume is held by one engine at a time,
/// under any path that leads to it, and a claim is refused while an engine
/// holds it.
#[cfg(unix)]
#[tokio::test]
async fn one_engine_at_a_time_holds_a_volume() {
    let dir = tempfile::tempdir().unwrap();
    let platform = || -> Arc<StaticPlatform> {
        Arc::new(StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap())
    };
    let cfg = |path: &Path, instance: &str| {
        let mut c = EngineConfig::new(path);
        c.ids = Some((instance.to_string(), "node-1".to_string()));
        c
    };
    let vol = dir.path().join("vol");
    let alias = dir.path().join("alias");
    let a = Engine::open(cfg(&vol, "s3-a"), platform()).unwrap();
    std::os::unix::fs::symlink(&vol, &alias).unwrap();
    for p in [&vol, &alias] {
        assert!(super::volume::in_use(p));
        assert!(matches!(
            Engine::open(cfg(p, "s3-a"), platform()),
            Err(Error::VolumeInUse(_))
        ));
    }
    assert!(super::volume::claim(&alias, "s3-a", ("s3-b".into(), "node-2".into())).is_err());
    assert_eq!(
        super::volume::identity(&vol).unwrap().unwrap().instance_id,
        "s3-a"
    );
    a.close();
    assert!(!super::volume::in_use(&vol));
    super::volume::claim(&alias, "s3-a", ("s3-b".into(), "node-2".into())).unwrap();
    Engine::open(cfg(&vol, "s3-b"), platform()).unwrap().close();
}

/// A folder this machine shares over NFS: the lock of an engine on another
/// machine is a record lock here, and the two engines still see each other.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_engine_on_a_machine_that_mounts_this_folder_holds_the_volume() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    let vol = dir.path().join("vol");
    let open = || {
        let mut c = EngineConfig::new(&vol);
        c.ids = Some(("s3-a".into(), "node-1".into()));
        let platform = StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap();
        Engine::open(c, Arc::new(platform))
    };
    open().unwrap().close();
    let other = || {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(vol.join(".tfs3").join("lock"))
            .unwrap();
        let mut whole: libc::flock = unsafe { std::mem::zeroed() };
        whole.l_type = libc::F_WRLCK as libc::c_short;
        let taken = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_OFD_SETLK, &whole) } == 0;
        (f, taken)
    };

    let (theirs, taken) = other();
    assert!(taken && super::volume::in_use(&vol));
    assert!(matches!(open(), Err(Error::VolumeInUse(_))));
    drop(theirs);
    assert!(!super::volume::in_use(&vol));

    let ours = open().unwrap();
    assert!(!other().1);
    ours.close();
    assert!(other().1);
}

/// Review S3-6-4: the identity of a new volume is written only under the
/// volume lock. A first start on an empty directory another start holds
/// is refused before it writes anything.
#[cfg(unix)]
#[test]
fn a_new_volume_gets_its_identity_only_under_the_lock() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    let vol = dir.path().join("vol");
    std::fs::create_dir_all(vol.join(".tfs3")).unwrap();
    let held = std::fs::File::create(vol.join(".tfs3").join("lock")).unwrap();
    // SAFETY: plain syscall on a descriptor owned by `held`.
    assert_eq!(
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let platform =
        Arc::new(StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap());
    let mut cfg = EngineConfig::new(&vol);
    cfg.ids = Some(("s3-a".into(), "node-1".into()));
    assert!(matches!(
        Engine::open(cfg, platform),
        Err(Error::VolumeInUse(_))
    ));
    assert!(!vol.join(".tfs3").join("format.json").exists());
}

/// Audit S3-6-4 N33: the volume's own directories are real ones. A
/// `.tfs3/trash` or `.tfs3/meta` that is a symbolic link refuses the open
/// before anything is listed or removed through it; a `.tfs3/tmp` that
/// becomes one while the engine runs stops the sweeper. What the links
/// point at stays as it was.
#[cfg(unix)]
#[tokio::test]
async fn links_among_the_volume_directories_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let vol = dir.path().join("vol");
    let sys = vol.join(".tfs3");
    open(dir.path(), 5 << 20).close();
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("sub")).unwrap();
    std::fs::write(elsewhere.join("precious"), b"x").unwrap();
    std::fs::write(elsewhere.join("sub").join("also"), b"y").unwrap();
    age_tree(&elsewhere, Duration::from_secs(7 * 24 * 3600));
    let swap = |name: &str| {
        let real = sys.join(format!("{name}.real"));
        std::fs::rename(sys.join(name), &real).unwrap();
        std::os::unix::fs::symlink(&elsewhere, sys.join(name)).unwrap();
        move || {
            std::fs::remove_file(real.with_extension("")).unwrap();
            std::fs::rename(&real, real.with_extension("")).unwrap();
        }
    };
    let intact = || {
        assert_eq!(std::fs::read(elsewhere.join("precious")).unwrap(), b"x");
        assert_eq!(
            std::fs::read(elsewhere.join("sub").join("also")).unwrap(),
            b"y"
        );
    };
    for name in ["trash", "meta"] {
        let undo = swap(name);
        let platform =
            Arc::new(StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap());
        match Engine::open(EngineConfig::new(&vol), platform) {
            Err(Error::VolumeIdentity(m)) => assert!(m.contains(name), "{m}"),
            other => panic!("{name}: {:?}", other.map(|_| ())),
        }
        intact();
        undo();
    }
    let e = open(dir.path(), 5 << 20);
    let undo = swap("tmp");
    assert!(matches!(
        e.sweep(Duration::ZERO).await,
        Err(Error::VolumeIdentity(_))
    ));
    intact();
    undo();
    e.sweep(Duration::ZERO).await.unwrap();
    e.close();
}

/// Audit S3-6-5 N41: leftovers in `.tfs3/trash` are removed only under the
/// names this engine gives them, and the delayed removal goes only while
/// `trash` is still the directory the volume opened with. Someone writing
/// to the volume's storage who plants node file names there, or swaps
/// `trash` for a link to the node's directory during the grace period,
/// removes nothing outside the volume.
#[cfg(unix)]
#[test]
fn trash_leftovers_go_only_by_engine_names_and_from_the_same_directory() {
    use super::volume::{random_hex, Durability, Volume};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vol");
    let trash = root.join(".tfs3").join("trash");
    let grace = Duration::from_millis(200);
    let open = || Volume::open_with_grace(&root, Durability::Strict, None, false, grace).unwrap();
    drop(open());

    let ours = random_hex(16);
    std::fs::write(trash.join(&ours), b"a removed tree").unwrap();
    std::fs::write(trash.join("master.key"), b"planted").unwrap();
    std::fs::create_dir_all(trash.join(".tfs3").join("meta")).unwrap();
    let v = open();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while trash.join(&ours).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "{ours} was not removed"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(trash.join("master.key").is_file());
    assert!(trash.join(".tfs3").join("meta").is_dir());
    drop(v);

    // The node's directory holds files under names the engine also gives.
    let home = dir.path().join("home");
    let (file, tree) = (random_hex(16), random_hex(16));
    for d in [&trash, &home] {
        std::fs::create_dir_all(d.join(&tree).join("inner")).unwrap();
        std::fs::write(d.join(&file), b"x").unwrap();
    }
    let v = open();
    let moved = root.join(".tfs3").join("trash.moved");
    std::fs::rename(&trash, &moved).unwrap();
    std::os::unix::fs::symlink(&home, &trash).unwrap();
    std::thread::sleep(grace * 5);
    assert!(home.join(&file).is_file());
    assert!(home.join(&tree).join("inner").is_dir());
    assert!(moved.join(&file).is_file(), "kept for a later open");
    drop(v);
}

/// Audit S3-6-5 N41: the sweeper removes from `tmp/`, upload directories
/// (gone and open uploads) and data directories only names this engine
/// gives; anything else there, however old, stays.
#[tokio::test]
async fn a_sweep_removes_only_names_the_engine_gives() {
    use super::volume::random_hex;
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), false).await.unwrap();
    let vol = e.volume().clone();
    let upload = vol.upload_dir(&b.bucket_id, &random_hex(18)).unwrap();
    let open_upload = vol
        .upload_dir(&b.bucket_id, &begin_upload(&e, "k").await)
        .unwrap();
    let data = vol.bucket_data_dir(&b.bucket_id).join("ab").join("cd");
    let foreign = vol.mpu_root().join(&b.bucket_id).join("notes");
    for d in [&upload, &open_upload, &data, &foreign] {
        std::fs::create_dir_all(d).unwrap();
    }
    let ours = [
        vol.tmp_dir().join(random_hex(16)),
        data.join(random_hex(16)),
        open_upload.join(format!("00001-{}", random_hex(8))),
    ];
    let theirs = [
        vol.tmp_dir().join("master.key"),
        data.join("notes.txt"),
        foreign.join("00001-0123456789abcdef"),
        open_upload.join("notes.txt"),
    ];
    for p in ours.iter().chain(&theirs) {
        std::fs::write(p, b"x").unwrap();
    }
    age_tree(&vol.root().join(".tfs3"), Duration::from_secs(48 * 3600));
    age_tree(&vol.data_root(), Duration::from_secs(48 * 3600));
    let rep = e.sweep(Duration::from_secs(24 * 3600)).await.unwrap();
    assert_eq!(
        (
            rep.tmp_files,
            rep.data_files,
            rep.upload_dirs,
            rep.part_files
        ),
        (1, 1, 1, 1)
    );
    for p in &ours {
        assert!(!p.exists(), "{}", p.display());
    }
    assert!(!upload.exists());
    for p in &theirs {
        assert!(p.is_file(), "{}", p.display());
    }
    e.close();
}

/// Review S3-6-4: the sweeper lets a committed delete mark go only when
/// every tree of the bucket is known to be gone; a tree that cannot be
/// checked keeps the mark.
#[cfg(unix)]
#[tokio::test]
async fn a_delete_mark_stays_while_a_tree_cannot_be_checked() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), false).await.unwrap();
    e.delete_bucket("b").await.unwrap();
    // As a removal left it when it stopped after its trees went.
    e.volume().commit_delete(&b.bucket_id).unwrap();
    let meta = e.volume().meta_dir();
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o400)).unwrap();
    let r = e.sweep(Duration::ZERO).await;
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o700)).unwrap();
    r.unwrap();
    assert_eq!(
        e.volume().delete_mark(&b.bucket_id).unwrap(),
        Some(super::volume::DeleteMark::Committed)
    );
    e.sweep(Duration::ZERO).await.unwrap();
    assert_eq!(e.volume().delete_mark(&b.bucket_id).unwrap(), None);
    e.close();
}

/// Review S3-6-3 D6: a sweep that listed a bucket which is then deleted
/// and created again under the same name (another id) records nothing of
/// the old id in the new bucket's database.
#[tokio::test]
async fn a_sweep_never_writes_an_old_registration_into_a_new_bucket() {
    let dir = tempfile::tempdir().unwrap();
    let platform = Arc::new(PausedRegistry::new(false));
    let e = Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
    e.create_bucket("b", &owner(), false).await.unwrap();
    platform
        .pause_list
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let sweep = tokio::spawn({
        let e = e.clone();
        async move { e.sweep(Duration::ZERO).await }
    });
    platform.entered.notified().await;
    e.delete_bucket("b").await.unwrap();
    let new = e.create_bucket("b", &owner(), false).await.unwrap();
    platform.release.add_permits(1);
    sweep.await.unwrap().unwrap();
    assert_eq!(summary_of(&e, &new.bucket_id).record.as_ref(), Some(&new));
    e.close();
}

/// Audit S3-6-3 N25: an entry this engine queued carries a seal over its
/// content and time; a row written into a bucket's outbox from outside
/// (plain, with a forged seal, or with an action no bucket queues) reaches
/// the log only as an untrusted record of what it said.
#[tokio::test]
async fn a_forged_outbox_row_reaches_the_log_only_as_untrusted() {
    use super::security::PublicAccessBlock;
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), false).await.unwrap();
    e.put_public_access_block("b", Some(PublicAccessBlock::ALL), None)
        .await
        .unwrap();
    let genuine = platform.audited().pop().unwrap();
    assert_eq!(genuine.action, "s3.bucket.public_access_block");
    assert_eq!(genuine.details["source"], "bucket_outbox");
    let forged = r#"{"action":"s3.legal_hold.clear","principal":null,"bucket":"b","key":"k","version_id":null,"details":{}}"#;
    let conn = raw_db(&e, &b.bucket_id);
    conn.execute(
        "INSERT INTO audit_outbox (time_ms, event) VALUES (?1, ?2)",
        rusqlite::params![now_ms(), forged],
    )
    .unwrap();
    let resealed = serde_json::json!({ "sealed": forged, "mac": "00".repeat(32) }).to_string();
    conn.execute(
        "INSERT INTO audit_outbox (time_ms, event) VALUES (?1, ?2)",
        rusqlite::params![now_ms(), resealed],
    )
    .unwrap();
    e.sweep(Duration::ZERO).await.unwrap();
    let audited = platform.audited();
    let last: Vec<_> = audited.iter().rev().take(2).collect();
    for a in last {
        assert_eq!(a.action, "s3.volume.untrusted_audit_entry", "{a:?}");
        assert_eq!(a.details["entry"]["action"], "s3.legal_hold.clear");
        assert_eq!(a.details["sealed"], false);
    }
    assert_eq!(outbox_len(&e, &b.bucket_id), 0);
    e.close();
}

/// Audit S3-6-5 N39: the seal of a queued entry covers its bucket and its
/// number, so a genuine entry put into another bucket's outbox, or queued
/// once more in its own, is delivered as untrusted.
#[tokio::test]
async fn a_moved_or_repeated_outbox_entry_is_untrusted() {
    use super::security::PublicAccessBlock;
    let dir = tempfile::tempdir().unwrap();
    let (e, platform) = open_platform(dir.path(), 5 << 20);
    let b = e.create_bucket("b", &owner(), false).await.unwrap();
    let c = e.create_bucket("c", &owner(), false).await.unwrap();
    platform.fail_audit(true);
    e.put_public_access_block("b", Some(PublicAccessBlock::ALL), None)
        .await
        .unwrap();
    let (time_ms, stored): (i64, String) = raw_db(&e, &b.bucket_id)
        .query_row("SELECT time_ms, event FROM audit_outbox", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    for id in [&b.bucket_id, &c.bucket_id] {
        raw_db(&e, id)
            .execute(
                "INSERT INTO audit_outbox (time_ms, event) VALUES (?1, ?2)",
                rusqlite::params![time_ms, stored],
            )
            .unwrap();
    }
    platform.fail_audit(false);
    e.sweep(Duration::ZERO).await.unwrap();
    let mut seen: Vec<(String, String)> = platform
        .audited()
        .into_iter()
        .map(|a| (a.bucket, a.action))
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("b", "s3.bucket.public_access_block"),
            ("b", "s3.volume.untrusted_audit_entry"),
            ("c", "s3.volume.untrusted_audit_entry"),
        ]
        .map(|(b, a)| (b.to_string(), a.to_string()))
    );
    e.close();
}

/// Between the decision about a bucket and the operation another bucket can
/// take its name (S3-8): the request reaches the bucket it was allowed to
/// use or none.
#[tokio::test]
async fn a_request_never_reaches_a_bucket_made_after_its_decision() {
    use crate::authz::{authorize, Decided, Question};
    let dir = tempfile::tempdir().unwrap();
    let (e, _platform) = open_platform(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let caller = crate::authz::Caller {
        principal: Some(owner()),
        session_policy: None,
        conn: Default::default(),
    };
    let ask = |bucket: &'static str| Question {
        operation: "HeadBucket",
        bucket: Some(bucket),
        ..Default::default()
    };
    Decided::of(None)
        .scope(async {
            authorize(&e, &caller, ask("b")).await.unwrap();
            authorize(&e, &caller, ask("c")).await.unwrap();
            // In between, outside this request.
            let other = {
                let e = e.clone();
                tokio::spawn(async move {
                    e.delete_bucket("b").await.unwrap();
                    e.create_bucket("b", &owner(), false).await.unwrap();
                    e.create_bucket("c", &owner(), false).await.unwrap();
                })
            };
            other.await.unwrap();
            for bucket in ["b", "c"] {
                assert!(matches!(
                    e.head_bucket(bucket).await,
                    Err(Error::NoSuchBucket)
                ));
            }
            assert!(matches!(
                authorize(&e, &caller, ask("b")).await,
                Err(Error::NoSuchBucket)
            ));
        })
        .await;
    e.head_bucket("b").await.unwrap();
    e.close();
}

/// Review S3-6-3 D7: a bucket database of S3-6 before its fixes (schema
/// v5: no record of its registration, no audit outbox, no bound policy
/// principals) found on a volume is registered again under a name given
/// by hand; its legal hold and an open upload come along, its policy is set
/// aside with its text in the audit log (audit S3-6-4 N34), the database
/// moves to the current schema and the upload completes.
#[tokio::test]
async fn a_v5_orphan_is_registered_under_a_name_given_by_hand() {
    use super::meta::schema;
    let dir = tempfile::tempdir().unwrap();
    let min: u64 = 64 << 10;
    let held = pattern(10_000, 4);
    let part = pattern(min as usize, 5);
    let policy = r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:DeleteObject","Resource":"arn:aws:s3:::b/*"}]}"#;
    let (rec, upload, etag) = {
        let e = open(dir.path(), min);
        let rec = e.create_bucket("b", &owner(), true).await.unwrap();
        e.put_object("b", "held", body(&held), locked(&held, None, true))
            .await
            .unwrap();
        e.put_bucket_policy("b", Some(policy), None).await.unwrap();
        let upload = begin_upload(&e, "open").await;
        let etag = send_part(&e, "open", &upload, 1, &part).await;
        e.close();
        (rec, upload, etag)
    };
    forget_registry(dir.path());
    let db = dir
        .path()
        .join("vol/.tfs3/meta")
        .join(format!("{}.db", rec.bucket_id));
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        assert_eq!(schema::user_version(&c).unwrap(), schema::head());
        c.execute_batch(
            "DROP TABLE identity;
             DROP TABLE audit_outbox;
             ALTER TABLE bucket_config DROP COLUMN policy_principals;
             ALTER TABLE versions DROP COLUMN written_by;
             ALTER TABLE versions DROP COLUMN object_id;
             PRAGMA user_version = 5;",
        )
        .unwrap();
        c.execute_batch(BACK_TO_V9).unwrap();
    }
    let (e, platform) = open_platform(dir.path(), min);
    let o = e.orphans().await.unwrap().pop().unwrap();
    assert!(o.error.is_none(), "{o:?}");
    let sum = o.summary.clone().unwrap();
    assert!(sum.record.is_none(), "{sum:?}");
    assert_eq!(sum.locked, 1);
    assert_eq!(sum.policy.as_ref().unwrap().1, policy.len());
    let given = crate::platform::BucketRecord {
        name: "b".into(),
        ..rec.clone()
    };
    let stored = e.adopt_orphan(given, None, None).await.unwrap();
    assert_eq!(stored.bucket_id, rec.bucket_id);
    assert_eq!(read_all(&e, "b", "held").await, held);
    assert!(e.get_object_legal_hold("b", "held", None).await.unwrap());
    let cfg = e.bucket_settings("b").await.unwrap().unwrap().1;
    assert!(cfg.object_lock && cfg.policy.is_none(), "{cfg:?}");
    let audited = platform.audited();
    let set_aside: Vec<_> = audited
        .iter()
        .filter(|a| a.action == "s3.volume.adopt.policy_set_aside")
        .collect();
    assert_eq!(set_aside.len(), 1, "{audited:?}");
    assert_eq!(set_aside[0].details["previous_policy"], policy);
    finish_upload(&e, "open", &upload, &[etag]).await;
    assert_eq!(read_all(&e, "b", "open").await, part);
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        assert_eq!(schema::user_version(&c).unwrap(), schema::head());
    }
    e.close();
}

/// Review S3-6-3 D7: a volume that cannot be written is refused at its
/// first start, a claim that cannot write the identity fails, and in both
/// cases the identity read afterwards is the one the volume had.
#[cfg(unix)]
#[tokio::test]
async fn a_volume_that_cannot_be_written_keeps_its_identity() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let platform = || -> Arc<StaticPlatform> {
        Arc::new(StaticPlatform::new([("ak".to_string(), "sk".to_string())], None).unwrap())
    };
    let cfg = |path: &Path, instance: &str| {
        let mut c = EngineConfig::new(path);
        c.ids = Some((instance.to_string(), "node-1".to_string()));
        c
    };
    let mode =
        |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let ro = dir.path().join("ro");
    std::fs::create_dir_all(&ro).unwrap();
    mode(&ro, 0o500);
    let first = Engine::open(cfg(&ro, "s3-a"), platform());
    mode(&ro, 0o700);
    assert!(first.is_err(), "a volume that cannot be written was opened");
    assert!(super::volume::identity(&ro).unwrap().is_none());

    let vol = dir.path().join("vol");
    Engine::open(cfg(&vol, "s3-a"), platform()).unwrap().close();
    let sys = vol.join(".tfs3");
    mode(&sys, 0o500);
    let claimed = super::volume::claim(&vol, "s3-a", ("s3-b".into(), "node-2".into()));
    mode(&sys, 0o700);
    assert!(
        claimed.is_err(),
        "a claim without a written identity succeeded"
    );
    assert_eq!(
        super::volume::identity(&vol).unwrap().unwrap().instance_id,
        "s3-a"
    );
    super::volume::claim(&vol, "s3-a", ("s3-b".into(), "node-2".into())).unwrap();
    assert_eq!(
        super::volume::identity(&vol).unwrap().unwrap().instance_id,
        "s3-b"
    );
}

/// What the console says about a deleted file: who deleted it, which version
/// a restore brings back and until when; and about a version the lock keeps.
#[tokio::test]
async fn version_states_name_the_deleter_the_hidden_version_and_its_end() {
    use super::lifecycle::{due_after, LifecycleConfig, LifecycleRule, NoncurrentExpiration};

    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 1);
    e.create_bucket("b", &owner(), true).await.unwrap();
    let rule = LifecycleRule {
        id: "old".into(),
        enabled: true,
        prefix: None,
        filter: None,
        expiration: None,
        noncurrent: Some(NoncurrentExpiration {
            days: 30,
            newer_versions: None,
        }),
        abort_mpu_days: None,
    };
    let cfg = LifecycleConfig { rules: vec![rule] };
    e.put_bucket_lifecycle("b", Some(cfg), None).await.unwrap();

    for data in [&b"one"[..], &b"second"[..]] {
        e.put_object("b", "a", body(data), locked(data, None, false))
            .await
            .unwrap();
    }
    e.put_object(
        "b",
        "held",
        body(b"x"),
        locked(b"x", Some(LockMode::Governance), true),
    )
    .await
    .unwrap();
    let marker = e
        .delete_object("b", "a", None, false, Some(&owner()))
        .await
        .unwrap()
        .version_id
        .unwrap();

    let asked = vec![
        ("a".to_string(), None),
        ("held".to_string(), None),
        ("a".to_string(), Some("nothing".to_string())),
    ];
    let mut got = e.version_states("b", asked).await.unwrap().into_iter();
    let a = got.next().flatten().unwrap();
    assert_eq!(
        (a.version_id.as_str(), a.written_by.as_deref()),
        (marker.as_str(), Some("owner"))
    );
    let hidden = a.hidden.unwrap();
    assert_eq!(hidden.size, 6);
    assert_eq!(
        hidden.removed_at_ms,
        Some(due_after(a.last_modified_ms, 30))
    );
    let held = got.next().flatten().unwrap();
    assert!(held.legal_hold && held.retention.is_some());
    assert_eq!((held.removed_at_ms, held.hidden), (None, None));
    assert_eq!(got.next().unwrap(), None);
}

/// Versions of one file go in one step, and only while the file has the
/// versions somebody counted: one written since is not taken with them, nor
/// is any other, however late it comes.
#[tokio::test]
async fn counted_versions_are_deleted_only_while_they_are_all_there_is() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 1);
    e.create_bucket("b", &owner(), true).await.unwrap();
    let write = |data: &'static [u8], hold: bool| {
        let e = e.clone();
        async move {
            let done = e.put_object("b", "a", body(data), locked(data, None, hold));
            done.await.unwrap().version_id.unwrap()
        }
    };
    let set = |ids: Vec<String>, all: bool| {
        let e = e.clone();
        async move {
            let asked = ids.into_iter().map(|v| ("a".to_string(), Some(v)));
            let found = e.version_states("b", asked.collect()).await.unwrap();
            VersionSet {
                key: "a".into(),
                seqs: found.into_iter().map(|s| s.unwrap().seq).collect(),
                all,
            }
        }
    };
    let left = || async {
        let s = e.bucket_stats("b").await.unwrap();
        (s.objects, s.versions)
    };
    let items = |ids: &[&String]| ids.iter().map(|v| version_of("a", v, false)).collect();
    let (one, held) = (write(b"one", false).await, write(b"held", true).await);
    let counted = set(vec![one.clone(), held.clone()], true).await;
    let two = write(b"two", false).await;
    let done = e.delete_objects("b", items(&[&one, &held]), Some(counted.clone()), None);
    assert!(matches!(done.await, Err(Error::PreconditionFailed)));
    assert_eq!(left().await, (1, 3));

    // Those that were named are there still, whatever else is.
    let named = VersionSet {
        all: false,
        ..counted
    };
    let done = e.delete_objects("b", items(&[&one, &held]), Some(named.clone()), None);
    let done = done.await.unwrap();
    assert!(done[0].is_ok() && denied(&done[1]), "{done:?}");
    assert_eq!(left().await, (1, 2), "one refusal undid the others");
    assert!(read_version(&e, "a", &one).await.is_err());
    assert_eq!(read_version(&e, "a", &held).await.unwrap(), b"held");
    let done = e.delete_objects("b", items(&[&held]), Some(named), None);
    assert!(matches!(done.await, Err(Error::PreconditionFailed)));

    // The file itself, deleted as by anybody, under the same condition.
    let counted = set(vec![held, two], true).await;
    let file = || {
        vec![Deletion {
            key: "a".into(),
            ..Default::default()
        }]
    };
    let hidden = e.delete_objects("b", file(), Some(counted.clone()), None);
    assert!(hidden.await.unwrap()[0].as_ref().unwrap().delete_marker);
    let again = e.delete_objects("b", file(), Some(counted), None).await;
    assert!(matches!(again, Err(Error::PreconditionFailed)));
}

/// The check and the write are one step: whoever deletes the file they saw,
/// while somebody writes a new one, never deletes the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_never_falls_on_a_newer_file() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 1);
    e.create_bucket("b", &owner(), false).await.unwrap();
    for versions in [Versioning::Suspended, Versioning::Enabled] {
        e.put_bucket_versioning("b", versions, None).await.unwrap();
        let mut outcomes = [0, 0];
        // Each side that came first waits longer the next time, so that they
        // go on meeting.
        let mut wait = Duration::from_micros(100);
        for round in 0..200 {
            let key = format!("{versions:?}/{round}");
            let old = e.put_object("b", &key, body(b"old"), put(b"old")).await;
            let seen = Deletion {
                key: key.clone(),
                expects: Some(Expects::File {
                    version_id: None,
                    etag: Some(old.unwrap().etag),
                }),
                ..Default::default()
            };
            let writer = {
                let (e, key) = (e.clone(), key.clone());
                tokio::spawn(async move {
                    let new = e.put_object("b", &key, body(b"new"), put(b"new"));
                    new.await.unwrap();
                })
            };
            std::thread::sleep(wait);
            let gone = e.delete_objects("b", vec![seen], None, None).await;
            match &gone.unwrap()[0] {
                Ok(_) => {
                    outcomes[0] += 1;
                    wait = wait * 5 / 4 + Duration::from_micros(10);
                }
                Err(Error::PreconditionFailed) => {
                    outcomes[1] += 1;
                    wait = wait * 4 / 5;
                }
                Err(other) => panic!("{other}"),
            }
            writer.await.unwrap();
            let now = try_read(&e, &key, GetParams::default()).await;
            assert_eq!(now.unwrap(), b"new", "{key}");
        }
        assert!(
            outcomes.iter().all(|n| *n > 0),
            "{versions:?}: {outcomes:?}"
        );
    }
}

/// Of those who save a part of the settings as they read it, one does; each
/// part has a state of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_of_many_who_change_the_same_settings_does() {
    use super::meta::{revision, ConfigChange};
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 1);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let cfg = e.bucket_config("b").await.unwrap();
    let (tags, cors) = (revision(&cfg.tags), revision(&cfg.cors));
    let save = |n: usize| {
        let (e, seen) = (e.clone(), tags.clone());
        let mine = vec![("who".to_string(), n.to_string())];
        tokio::spawn(async move {
            let change = ConfigChange::Tags(Some(mine));
            e.change_config("b", change, Some(seen), None).await
        })
    };
    let all = futures::future::join_all((0..8).map(save)).await;
    let mut saved = Vec::new();
    for (n, r) in all.into_iter().enumerate() {
        match r.unwrap() {
            Ok(cfg) => saved.push((n, cfg)),
            Err(Error::PreconditionFailed) => {}
            Err(other) => panic!("{other}"),
        }
    }
    let (n, after) = saved.remove(0);
    assert!(saved.is_empty(), "somebody's change was lost");
    let now = e.bucket_config("b").await.unwrap();
    assert_eq!(now.tags.as_deref().unwrap()[0].1, n.to_string());
    assert_eq!(revision(&now.tags), revision(&after.tags));
    assert_ne!(revision(&now.tags), tags);
    let other = ConfigChange::Cors(None);
    e.change_config("b", other, Some(cors), None).await.unwrap();
}

/// A repair of a policy that does not read leaves alone one that does.
#[tokio::test]
async fn a_repair_leaves_a_readable_policy_alone() {
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 1);
    let id = e.create_bucket("b", &owner(), false).await.unwrap();
    let id = id.bucket_id;
    let deny = |folder: &str| {
        format!(
            r#"{{"Statement":[{{"Effect":"Deny","Principal":"*","Action":"s3:GetObject",
               "Resource":"arn:aws:s3:::b/{folder}/*"}}]}}"#
        )
    };
    let (theirs, mine) = (deny("theirs"), deny("mine"));
    let text = || async { e.bucket_config("b").await.map(|c| c.policy.map(|p| p.text)) };
    let refused = |r: crate::error::Result<_>| matches!(r, Err(Error::PreconditionFailed));
    assert!(refused(e.repair_bucket_policy("b", None, None).await));
    e.put_bucket_policy("b", Some(&theirs), None).await.unwrap();
    for policy in [Some(mine.as_str()), None] {
        assert!(refused(e.repair_bucket_policy("b", policy, None).await));
        assert_eq!(text().await.unwrap().as_deref(), Some(theirs.as_str()));
    }
    let spoil = "UPDATE bucket_config SET policy = '{' WHERE id = 1";
    raw_db(&e, &id).execute(spoil, []).unwrap();
    assert!(text().await.is_err());
    let repaired = e.repair_bucket_policy("b", Some(&mine), None).await;
    repaired.unwrap();
    assert_eq!(text().await.unwrap().as_deref(), Some(mine.as_str()));
}

/// The host's register of documents tells objects and their contents apart by
/// these ids: an overwrite is another write of the same object, a name used
/// again after a deletion is another object, and a file brought back is the
/// one it was. A database from before the ids were kept follows the same rules.
#[tokio::test]
async fn an_object_keeps_its_identity_until_it_is_deleted() {
    use super::engine::SseRequest;
    use super::inventory::{After, HeldObject};
    use super::sse::CustomerKey;
    async fn held(e: &Engine, id: &str) -> HeldObject {
        let all = After::Key(String::new());
        let mut found = e.held_objects("b", id, all, 10).await.unwrap();
        assert_eq!(found.len(), 1);
        found.pop().unwrap()
    }
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let id = e
        .create_bucket("b", &owner(), false)
        .await
        .unwrap()
        .bucket_id;
    let write = |data: &'static [u8]| {
        let e = e.clone();
        async move { e.put_object("b", "k", body(data), put(data)).await.unwrap() }
    };
    let read = |write_id: String, limit| {
        let (e, id) = (e.clone(), id.clone());
        async move { e.read_held("b", &id, "k", &write_id, limit).await }
    };

    write(b"first").await;
    // As a database upgraded from v8 has it.
    raw_db(&e, &id)
        .execute("UPDATE versions SET object_id = NULL", [])
        .unwrap();
    let first = held(&e, &id).await;
    let before = e.bucket_mark("b", &id).await.unwrap();
    write(b"second").await;
    let second = held(&e, &id).await;
    assert_ne!(e.bucket_mark("b", &id).await.unwrap(), before);
    assert_eq!(second.object_id, first.object_id);
    assert_ne!(second.write_id, first.write_id);
    // The content of a write that is gone is never another one's.
    let gone = read(first.write_id.clone(), 100).await;
    assert!(matches!(gone, Err(Error::NoSuchVersion)));
    let content = read(second.write_id.clone(), 6).await.unwrap();
    assert_eq!(content, b"second");
    let large = read(second.write_id.clone(), 5).await;
    assert!(matches!(large, Err(Error::EntityTooLarge)));

    let before = e.bucket_mark("b", &id).await.unwrap();
    e.delete_object("b", "k", None, false, None).await.unwrap();
    assert_ne!(e.bucket_mark("b", &id).await.unwrap(), before);
    let keys = || vec!["k".to_string()];
    assert_eq!(
        e.held_ids("b", &id, keys()).await.unwrap(),
        vec![None::<String>]
    );
    write(b"second").await;
    let again = held(&e, &id).await;
    assert_ne!(again.object_id, second.object_id);

    e.put_bucket_versioning("b", Versioning::Enabled, None)
        .await
        .unwrap();
    write(b"third").await;
    let third = held(&e, &id).await;
    assert_eq!(third.object_id, again.object_id);
    let marker = e.delete_object("b", "k", None, false, None).await.unwrap();
    assert_eq!(
        e.held_ids("b", &id, keys()).await.unwrap(),
        vec![None::<String>]
    );
    e.delete_object("b", "k", marker.version_id, false, None)
        .await
        .unwrap();
    assert!(held(&e, &id).await == third);

    let sealed = PutParams {
        sse: SseRequest::Customer(CustomerKey::from_bytes([7; 32])),
        ..put(b"sealed")
    };
    e.put_object("b", "k", body(b"sealed"), sealed)
        .await
        .unwrap();
    let sealed = held(&e, &id).await;
    assert!(sealed.customer_key && !third.customer_key);
    assert!(read(sealed.write_id.clone(), 100).await.is_err());
    // Later than the last write seen: only what was written since.
    let since = After::Write(third.modified_ms - 1, String::new());
    assert_eq!(e.held_objects("b", &id, since, 10).await.unwrap().len(), 1);
    let none = After::Write(sealed.modified_ms, sealed.key.clone());
    assert!(e.held_objects("b", &id, none, 10).await.unwrap().is_empty());

    let other = e.held_ids("b", "00ff", keys()).await;
    assert!(matches!(other, Err(Error::NoSuchBucket)));
    e.close();
    let stopped = read(sealed.write_id.clone(), 100).await;
    assert!(matches!(stopped, Err(Error::Stopped)));
}

/// What the current version of `key` was found to be.
async fn class_of(e: &Engine, key: &str) -> Option<super::kind::Class> {
    let head = e.head_object("b", key, GetParams::default()).await.unwrap();
    head.record.class
}

/// GEN 16: a file is recognised whichever way it is written, encrypted or
/// not, and one that pretends or is cut short is stored all the same.
#[tokio::test]
async fn every_way_of_writing_says_what_the_file_is() {
    use super::engine::{CopyParams, SseRequest};
    use super::kind::tests::{bam_file, png_file};
    use super::kind::{Kind, Packing, Why};
    use super::sse::CustomerKey;
    let dir = tempfile::tempdir().unwrap();
    let min = 64u64 << 10;
    let e = open(dir.path(), min);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let bam = bam_file(3_000_000);
    let is_bam = |c: Option<super::kind::Class>, how: &str| {
        let c = c.unwrap_or_else(|| panic!("{how}: nobody looked"));
        assert_eq!(c.kind, Ok(Kind::Bam), "{how}");
        assert_eq!(c.packing, Some(Packing::Bgzip), "{how}");
    };
    let small = bam_file(500);
    for (key, data) in [("a.bam", &bam), ("small.bam", &small)] {
        e.put_object("b", key, body(data), put(data)).await.unwrap();
        is_bam(class_of(&e, key).await, key);
    }
    let customer = || SseRequest::Customer(CustomerKey::from_bytes([7; 32]));
    let sealed = PutParams {
        sse: customer(),
        ..put(&bam)
    };
    e.put_object("b", "c.bam", body(&bam), sealed)
        .await
        .unwrap();
    is_bam(record_of(&e, "c.bam").await.class, "SSE-C");

    // In parts, whatever they are encrypted with.
    let (id, _) = e
        .create_multipart_sse(
            "b",
            "parts.bam",
            ObjectMeta::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
            SseRequest::S3,
            None,
        )
        .await
        .unwrap();
    let mut etags = Vec::new();
    for (n, part) in bam.chunks(1_000_000).enumerate() {
        etags.push(send_part(&e, "parts.bam", &id, n as u32 + 1, part).await);
    }
    finish_upload(&e, "parts.bam", &id, &etags).await;
    is_bam(class_of(&e, "parts.bam").await, "parts");

    let copy = CopyParams {
        cond: Default::default(),
        replace_meta: None,
        checksum_algorithm: None,
        dest_cond: WriteCond::None,
        src_version_id: None,
        replace_tags: None,
        lock: Default::default(),
        actor: None,
        sse: SseRequest::Default,
        src_sse_c: None,
    };
    e.copy_object("b", "parts.bam", "b", "copy.bam", copy)
        .await
        .unwrap();
    is_bam(class_of(&e, "copy.bam").await, "copy");

    let png = png_file(1000);
    e.put_object("b", "fake.bam", body(&png), put(&png))
        .await
        .unwrap();
    let doubt = class_of(&e, "fake.bam").await.unwrap().kind.unwrap_err();
    assert_eq!(
        (doubt.why, doubt.looks),
        (Why::AnotherKind, Some(Kind::Png))
    );
    let cut = &bam[..bam.len() / 2];
    e.put_object("b", "cut.bam", body(cut), put(cut))
        .await
        .unwrap();
    let doubt = class_of(&e, "cut.bam").await.unwrap().kind.unwrap_err();
    assert_eq!(doubt.why, Why::Truncated);
    assert_eq!(read_all(&e, "b", "cut.bam").await, cut);
    e.close();
}

/// The record of the current version as the bucket keeps it, also of one
/// under a client's own key.
async fn record_of(e: &Engine, key: &str) -> super::meta::ObjectRecord {
    let id = e.head_bucket("b").await.unwrap().bucket_id;
    let c = raw_db(e, &id);
    super::meta::get_current(&c, key).unwrap().unwrap()
}

/// The SHA-256 of a whole file is kept, except of one under a client's own
/// key: there it would tell what the file is.
#[tokio::test]
async fn whole_files_keep_their_sha256() {
    use super::engine::SseRequest;
    use super::sse::CustomerKey;
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    for len in [10, 3_000_000] {
        let data = pattern(len, 3);
        let sha = hex::encode(sum(ChecksumAlgorithm::Sha256, &data));
        e.put_object("b", "k", body(&data), put(&data))
            .await
            .unwrap();
        assert_eq!(record_of(&e, "k").await.sha256, Some(sha.clone()));
        let own = PutParams {
            checksum: ChecksumRequest {
                algorithm: Some(ChecksumAlgorithm::Sha256),
                ..Default::default()
            },
            ..put(&data)
        };
        e.put_object("b", "k", body(&data), own).await.unwrap();
        assert_eq!(record_of(&e, "k").await.sha256, Some(sha));
        let sealed = PutParams {
            sse: SseRequest::Customer(CustomerKey::from_bytes([7; 32])),
            ..put(&data)
        };
        e.put_object("b", "k", body(&data), sealed).await.unwrap();
        assert_eq!(record_of(&e, "k").await.sha256, None);
    }
    e.close();
}

/// Files stored before this build looked at them are recognised later, in
/// place: nothing but the answer changes.
#[tokio::test]
async fn files_stored_earlier_are_recognised_in_the_background() {
    use super::engine::SseRequest;
    use super::kind::tests::bam_file;
    use super::kind::{Kind, Why};
    use super::sse::CustomerKey;
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let id = e
        .create_bucket("b", &owner(), false)
        .await
        .unwrap()
        .bucket_id;
    let bam = bam_file(300_000);
    e.put_object("b", "a.bam", body(&bam), put(&bam))
        .await
        .unwrap();
    let sealed = PutParams {
        sse: SseRequest::Customer(CustomerKey::from_bytes([7; 32])),
        ..put(&bam)
    };
    e.put_object("b", "c.bam", body(&bam), sealed)
        .await
        .unwrap();
    raw_db(&e, &id)
        .execute("UPDATE versions SET kind = NULL, packing = NULL", [])
        .unwrap();
    let before = record_of(&e, "a.bam").await;
    assert_eq!(before.class, None);
    assert_eq!(e.recognise_bucket("b").await.unwrap(), 2);
    let after = record_of(&e, "a.bam").await;
    assert_eq!(after.class.unwrap().kind, Ok(Kind::Bam));
    let unchanged = super::meta::ObjectRecord {
        class: None,
        ..after
    };
    assert_eq!(unchanged, before);
    // Only its client has the key.
    let doubt = record_of(&e, "c.bam").await.class.unwrap().kind;
    assert_eq!(doubt.unwrap_err().why, Why::CustomerKey);
    assert_eq!(e.recognise_bucket("b").await.unwrap(), 0);
    e.close();
}

/// What the host's index would hold after taking over all that changed.
async fn follow_up(
    e: &Engine,
    id: &str,
    token: &mut String,
    index: &mut std::collections::BTreeMap<(String, i64), super::feed::Listed>,
) -> usize {
    use super::feed::Change;
    let mut seen = 0;
    loop {
        let c = e.changes("b", id, 3).await.unwrap();
        assert_eq!(c.following.token.as_deref(), Some(token.as_str()));
        if c.changes.is_empty() {
            return seen;
        }
        for change in c.changes {
            seen += 1;
            match change {
                Change::Listed(l) => {
                    index.insert((l.key.clone(), l.seq), *l);
                }
                Change::Gone { key, seq } => {
                    index.remove(&(key, seq));
                }
            }
        }
        let next = super::volume::random_hex(16);
        e.take_changes("b", id, c.upto, token.clone(), next.clone())
            .await
            .unwrap();
        *token = next;
    }
}

async fn all_listed(
    e: &Engine,
    id: &str,
) -> std::collections::BTreeMap<(String, i64), super::feed::Listed> {
    let mut out = std::collections::BTreeMap::new();
    let mut after = Some((String::new(), 0));
    while let Some(from) = after {
        let (page, next) = e.listed_after("b", id, from, 2).await.unwrap();
        out.extend(page.into_iter().map(|l| ((l.key.clone(), l.seq), l)));
        after = next;
    }
    out
}

/// The index that takes over the changes holds what the bucket holds, after
/// every kind of change; a follower that lost its token is told so.
#[tokio::test]
async fn whoever_follows_a_bucket_ends_up_with_what_it_holds() {
    use super::feed::Change;
    use super::kind::tests::bam_file;
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    let id = e
        .create_bucket("b", &owner(), false)
        .await
        .unwrap()
        .bucket_id;
    let bam = bam_file(500);
    e.put_object("b", "before", body(&bam), put(&bam))
        .await
        .unwrap();
    // Nobody follows: nothing is written down.
    let c = e.changes("b", &id, 10).await.unwrap();
    assert!(c.following.token.is_none() && c.changes.is_empty(), "{c:?}");

    let mut token = e.follow("b", &id).await.unwrap().token.unwrap();
    let mut index = all_listed(&e, &id).await;
    assert_eq!(index.len(), 1);

    e.put_object("b", "a", body(b"one"), put(b"one"))
        .await
        .unwrap();
    e.put_bucket_versioning("b", Versioning::Enabled, None)
        .await
        .unwrap();
    e.put_object("b", "a", body(b"two"), put(b"two"))
        .await
        .unwrap();
    e.put_object("b", "gone", body(b"x"), put(b"x"))
        .await
        .unwrap();
    follow_up(&e, &id, &mut token, &mut index).await;
    assert_eq!(index, all_listed(&e, &id).await);
    let latest = |index: &std::collections::BTreeMap<(String, i64), super::feed::Listed>| {
        index
            .values()
            .filter(|l| l.latest)
            .map(|l| l.key.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(latest(&index), ["a", "before", "gone"]);

    // Hidden behind a marker, tagged, described, looked at.
    e.delete_object("b", "gone", None, false, None)
        .await
        .unwrap();
    let tags = vec![("t".to_string(), "1".to_string())];
    e.put_object_tags("b", "a", None, tags, None).await.unwrap();
    let set = vec![("operator".to_string(), Some("OP-7".to_string()))];
    e.describe_object("b", "before", None, set, None, None)
        .await
        .unwrap();
    raw_db(&e, &id)
        .execute("UPDATE versions SET kind = NULL WHERE key = 'before'", [])
        .unwrap();
    e.recognise_bucket("b").await.unwrap();
    follow_up(&e, &id, &mut token, &mut index).await;
    assert_eq!(index, all_listed(&e, &id).await);
    assert_eq!(latest(&index), ["a", "before"]);
    let before = index.values().find(|l| l.key == "before").unwrap();
    assert!(before.class.is_some());
    assert_eq!(before.meta, [("operator".into(), "OP-7".into())]);

    // The marker removed: the file is back.
    let marker = list_all_versions(&e)
        .await
        .into_iter()
        .find(|(k, _, marker)| k == "gone" && *marker)
        .unwrap()
        .1;
    e.delete_object("b", "gone", Some(marker), false, None)
        .await
        .unwrap();
    follow_up(&e, &id, &mut token, &mut index).await;
    assert_eq!(index, all_listed(&e, &id).await);
    assert_eq!(latest(&index), ["a", "before", "gone"]);
    assert_eq!(follow_up(&e, &id, &mut token, &mut index).await, 0);

    // Many at once share a transaction, some of them refused in it. Each file
    // is told of once, although writing it touches its version twice.
    let many = (0..60).map(|n| {
        let e = e.clone();
        let mut p = put(b"m");
        p.cond = WriteCond::IfNoneMatchAny;
        let key = if n % 3 == 0 {
            "a".into()
        } else {
            format!("m{n}")
        };
        tokio::spawn(async move { e.put_object("b", &key, body(b"m"), p).await.is_ok() })
    });
    let done = futures::future::join_all(many).await;
    assert_eq!(
        done.into_iter().filter(|r| *r.as_ref().unwrap()).count(),
        40
    );
    assert_eq!(follow_up(&e, &id, &mut token, &mut index).await, 40);
    assert_eq!(index, all_listed(&e, &id).await);

    // A change made after the reading is not dropped with what was read.
    e.put_object("b", "p", body(b"1"), put(b"1")).await.unwrap();
    let read = e.changes("b", &id, 10).await.unwrap();
    let tags = vec![("t".to_string(), "2".to_string())];
    e.put_object_tags("b", "p", None, tags.clone(), None)
        .await
        .unwrap();
    e.take_changes("b", &id, read.upto, token.clone(), "next".into())
        .await
        .unwrap();
    let left = e.changes("b", &id, 10).await.unwrap();
    assert!(
        matches!(&left.changes[..], [Change::Listed(l)] if l.key == "p" && l.tags == tags),
        "{left:?}"
    );

    // An index of an older copy names a token that is gone.
    let old = e.take_changes("b", &id, left.upto, token, "other".into());
    assert!(matches!(old.await, Err(Error::PreconditionFailed)));
    assert_eq!(e.changes("b", &id, 10).await.unwrap().changes.len(), 1);
    e.close();
}

/// GEN 14: fields added, changed and taken away, with what was there before,
/// whether a person did it or a program that wrote the file again.
#[tokio::test]
async fn the_description_of_a_file_changes_with_a_history() {
    use super::fields::{Field, Holds};
    use super::meta::ConfigChange;
    let dir = tempfile::tempdir().unwrap();
    let e = open(dir.path(), 5 << 20);
    e.create_bucket("b", &owner(), false).await.unwrap();
    let meta = |pairs: &[(&str, &str)]| ObjectMeta {
        user_meta: pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    };
    let write = |pairs: &[(&str, &str)]| PutParams {
        meta: meta(pairs),
        actor: Some("program".into()),
        ..put(b"x")
    };
    let first = write(&[("operator", "OP-1"), ("mtime", "5")]);
    e.put_object("b", "k", body(b"x"), first).await.unwrap();
    assert!(e.object_described("b", "k", 10).await.unwrap().is_empty());

    let set = |name: &str, value: Option<&str>| vec![(name.to_string(), value.map(str::to_string))];
    let person = || Some("person".to_string());
    let describe = |set, expects| e.describe_object("b", "k", None, set, person(), expects);
    describe(set("operator", Some("OP-2")), None).await.unwrap();
    describe(set("platform", Some("NovaSeq")), None)
        .await
        .unwrap();
    describe(set("operator", None), None).await.unwrap();
    // The rest of the metadata is the program's.
    assert_eq!(
        record_of(&e, "k").await.meta.user_meta,
        meta(&[("mtime", "5"), ("platform", "NovaSeq")]).user_meta
    );
    // Not a field of the bucket, and somebody who saw another version.
    assert!(describe(set("mtime", Some("6")), None).await.is_err());
    let stale = Some(Expects::Write(999));
    assert!(matches!(
        describe(set("platform", None), stale).await,
        Err(Error::PreconditionFailed)
    ));

    // Written again without the description, in a bucket without versions.
    e.put_object("b", "k", body(b"x"), write(&[]))
        .await
        .unwrap();
    let history = e.object_described("b", "k", 10).await.unwrap();
    let seen: Vec<_> = history
        .iter()
        .map(|d| {
            (
                d.actor.as_deref().unwrap(),
                d.name.as_str(),
                d.old.as_deref(),
                d.new.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("program", "platform", Some("NovaSeq"), None),
            ("person", "operator", Some("OP-2"), None),
            ("person", "platform", None, Some("NovaSeq")),
            ("person", "operator", Some("OP-1"), Some("OP-2")),
        ]
    );

    // The bucket's own fields replace the standard ones.
    let own = vec![Field {
        name: "assay".into(),
        label: Some("Badanie".into()),
        holds: Holds::List,
        options: vec!["WES".into(), "WGS".into()],
    }];
    e.change_config("b", ConfigChange::Fields(Some(own.clone())), None, None)
        .await
        .unwrap();
    let kept = e.bucket_settings("b").await.unwrap().unwrap().1;
    assert_eq!(kept.fields(), own);
    describe(set("assay", Some("WGS")), None).await.unwrap();
    assert!(describe(set("assay", Some("RNA")), None).await.is_err());
    assert!(describe(set("platform", Some("x")), None).await.is_err());

    // A new file of that name has nothing to do with the old one.
    e.delete_object("b", "k", None, false, None).await.unwrap();
    assert!(e.object_described("b", "k", 10).await.unwrap().is_empty());
    e.close();
}
