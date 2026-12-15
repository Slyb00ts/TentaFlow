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
use super::meta::{ObjectMeta, WriteCond};
use crate::error::Error;
use crate::platform::{Principal, StaticPlatform};

fn open(dir: &Path, min_part_size: u64) -> Arc<Engine> {
    let platform = StaticPlatform::new(
        [("ak".to_string(), "sk".to_string())],
        Some(dir.join("registry.json")),
    )
    .unwrap();
    let mut cfg = EngineConfig::new(dir.join("vol"));
    cfg.min_part_size = min_part_size;
    Engine::open(cfg, Arc::new(platform)).unwrap()
}

fn owner() -> Principal {
    Principal {
        access_key: "ak".into(),
        owner_id: "owner".into(),
        display_name: "owner".into(),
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
    e.create_bucket("b", &owner()).await.unwrap();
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
    e.create_bucket("b", &owner()).await.unwrap();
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
        .create_multipart("b", "full", ObjectMeta::default(), None, None)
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
        .create_multipart("b", "full", ObjectMeta::default(), None, None)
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
        .create_multipart("b", "full", ObjectMeta::default(), None, None)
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
                object_size: None,
            },
            "checksum type",
        ),
        (
            CompleteChecks {
                checksum_type: None,
                object_size: Some(whole.len() as u64 + 1),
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
    e.create_bucket("b", &owner()).await.unwrap();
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
    e.create_bucket("b", &owner()).await.unwrap();
    let data = pattern(50_000, 9);
    let id = e
        .create_multipart("b", "k", ObjectMeta::default(), None, None)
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
