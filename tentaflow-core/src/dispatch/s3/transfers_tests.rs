//! What a bucket asks of those who send files, and the journal of what they
//! sent, in the console of an instance that runs.

use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest, Sha256};
use tentaflow_protocol::s3::{S3BucketConfig, S3Transfer, S3TransferRules};
use tentaflow_protocol::SystemEventPayload;

use super::live::{why, Live};
use super::objects_tests::{call, B};
use super::*;
use crate::dispatch::system_event_broadcast as events;

struct Sums {
    files: u64,
    bytes: u64,
    running: bool,
}

impl Live {
    fn ask_of_senders(
        &self,
        user: &str,
        transfer: S3TransferRules,
        revision: Option<&str>,
    ) -> Result<S3BucketConfig, ProtocolError> {
        let asked = S3Payload::BucketTransferSetRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            transfer,
            revision: revision.map(str::to_string),
        };
        match self.ask(user, asked)? {
            S3Payload::BucketTransferSetResponse { config, .. } => Ok(config),
            other => panic!("{other:?}"),
        }
    }

    fn sent(
        &self,
        user: &str,
        refused: bool,
        before: Option<i64>,
        limit: u32,
    ) -> Result<(Vec<S3Transfer>, Option<i64>), ProtocolError> {
        let asked = S3Payload::TransferListRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            text: None,
            refused,
            before,
            limit,
        };
        match self.ask(user, asked)? {
            S3Payload::TransferListResponse {
                transfers, next, ..
            } => Ok((transfers, next)),
            other => panic!("{other:?}"),
        }
    }

    fn sums(&self, user: &str, run: Option<bool>) -> Result<Sums, ProtocolError> {
        let asked = S3Payload::BucketSumsRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            run,
        };
        match self.ask(user, asked)? {
            S3Payload::BucketSumsResponse {
                files,
                bytes,
                running,
                ..
            } => Ok(Sums {
                files,
                bytes,
                running,
            }),
            other => panic!("{other:?}"),
        }
    }

    fn damaged(&self, user: &str) -> u64 {
        let asked = S3Payload::BucketListRequest {
            instance_id: self.inst.clone(),
        };
        match self.ask(user, asked).unwrap() {
            S3Payload::BucketListResponse { buckets, .. } => {
                buckets.iter().find(|b| b.bucket == B).unwrap().damaged
            }
            other => panic!("{other:?}"),
        }
    }
}

/// A file that came damaged is refused, stays in the journal and in the list
/// of buckets, and those who run the bucket hear of it, nobody else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_runs_a_bucket_learns_of_a_damaged_file() {
    let l = Live::start("sent");
    let rights = ["s3.read", "s3.write", "s3.keys"];
    let (owner, other) = (l.user("owner", &rights), l.user("other", &rights));
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &other), "write", "allow");

    let strict = S3TransferRules {
        checksum_required: true,
        refuse_same_content: false,
    };
    let first = l.ask_of_senders(&owner, strict, None).unwrap();
    assert_eq!(first.transfer, strict);
    let late = l.ask_of_senders(&owner, S3TransferRules::default(), Some("old"));
    assert_eq!(why(late), "transfer_changed");
    let theirs = l.ask_of_senders(&other, strict, None);
    assert_eq!(why(theirs), "not_administrator");

    let _sockets = [&owner, &other, &l.admin].map(|u| events::register_listener(u));
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let mut heard = events::subscribe();

    let key = l.key(&other);
    let sum = |content: &[u8]| {
        let raw = Sha256::digest(content);
        base64::engine::general_purpose::STANDARD.encode(raw)
    };
    let (right, wrong) = (sum(b"wynik"), sum(b"inny"));
    let with = |sum: &str| {
        let headers = [
            ("x-amz-checksum-sha256", sum),
            ("x-amz-meta-source-id", "LIS-0007"),
        ];
        call("PUT", B, "wynik.csv", &[], &headers)
    };
    let bare = l.s3(&key, call("PUT", B, "bez.csv", &[], &[]), b"wynik");
    assert_eq!(bare.await.status, 400);
    assert_eq!(l.s3(&key, with(&wrong), b"wynik").await.status, 400);
    assert!(l.s3(&key, with(&right), b"wynik").await.ok());
    let again = l.s3(&key, with(&right), b"wynik").await;
    assert_eq!(again.status, 409);
    // Whoever may write and not read is told no more than that it is there.
    assert_eq!(again.headers.get("x-tentaflow-stored-key"), None);

    let (lines, next) = l.sent(&owner, false, None, 100).unwrap();
    let outcomes: Vec<_> = lines.iter().map(|t| t.outcome.as_str()).collect();
    assert_eq!(outcomes, ["repeated", "match", "mismatch", "missing"]);
    assert_eq!(next, None);
    assert!(lines.iter().all(|t| t.by_name.as_deref() == Some("other")));
    let bad = &lines[2];
    assert_eq!(bad.source_id.as_deref(), Some("LIS-0007"));
    assert!(bad.claimed.is_some() && bad.computed.is_some() && bad.claimed != bad.computed);
    assert_eq!(lines[0].stored_as.as_deref(), Some("wynik.csv"));

    // A page at a time; refused ones by themselves.
    let (page, next) = l.sent(&owner, true, None, 1).unwrap();
    let (rest, end) = l.sent(&owner, true, next, 1).unwrap();
    assert_eq!(
        (page[0].outcome.as_str(), rest[0].outcome.as_str()),
        ("mismatch", "missing")
    );
    assert!(end.is_none() || l.sent(&owner, true, end, 1).unwrap().0.is_empty());
    let theirs = l.sent(&other, false, None, 100);
    assert_eq!(why(theirs.map(|(t, _)| t)), "not_administrator");
    assert_eq!(l.damaged(&owner), 1);

    let mut told = Vec::new();
    let all = async {
        while told.len() < 2 {
            let SystemEventPayload::UserNotification {
                user_id,
                kind,
                title,
                body,
                link_json,
                ..
            } = heard.recv().await.unwrap()
            else {
                continue;
            };
            if link_json.contains(&l.inst) {
                assert_eq!(
                    (kind.as_str(), title.as_str(), body.as_str()),
                    ("s3_damaged_file", B, "wynik.csv")
                );
                told.push(user_id);
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .unwrap();
    told.sort();
    let mut expected = vec![owner.clone(), l.admin.clone()];
    expected.sort();
    assert_eq!(told, expected);
}

/// Files stored before their SHA-256 was kept get it when somebody asks, and
/// the person sees how much there is to read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn older_files_get_their_checksum_on_request() {
    let l = Live::start("sums");
    let rights = ["s3.read", "s3.write", "s3.keys"];
    let (owner, other) = (l.user("owner", &rights), l.user("other", &rights));
    l.bucket(B, &owner, false).await;
    let key = l.key(&owner);
    for name in ["a", "b", "c"] {
        let put = l.s3(&key, call("PUT", B, name, &[], &[]), b"wynik").await;
        assert!(put.ok());
    }
    assert_eq!(l.sums(&owner, None).unwrap().files, 0);
    l.in_bucket(B, "UPDATE versions SET sha256 = NULL").await;
    let left = l.sums(&owner, None).unwrap();
    assert_eq!((left.files, left.bytes, left.running), (3, 15, false));
    assert_eq!(
        why(l.sums(&other, Some(true)).map(|s| s.files)),
        "not_administrator"
    );

    assert!(l.sums(&owner, Some(true)).is_ok());
    for _ in 0..200 {
        let left = l.sums(&owner, None).unwrap();
        if left.files == 0 && !left.running {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the checksums never came");
}
