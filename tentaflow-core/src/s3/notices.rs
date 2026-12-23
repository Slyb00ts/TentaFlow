// ============ File: s3/notices.rs - tells the people who run a bucket that a file came damaged ============
//
// The sender has the refusal, the bucket its journal and the main audit log an
// entry. This is the message on the screen of whoever is in the console now;
// for the others the list of buckets shows it for a week.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tentaflow_protocol::SystemEventPayload;

use crate::addon::permissions::PermissionChecker;
use crate::db::repository::s3 as repo;
use crate::db::DbPool;

/// `UserNotification.kind`. The console builds the sentence from the link.
pub const DAMAGED_FILE: &str = "s3_damaged_file";

/// A program that sends every file damaged is one message in this time.
const QUIET_FOR: Duration = Duration::from_secs(600);

/// A socket that opened a moment ago may not listen yet.
const SETTLED: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Notices {
    /// When a bucket was told of last, by its id.
    told: parking_lot::Mutex<HashMap<String, Instant>>,
}

impl Notices {
    pub fn damaged(
        &self,
        db: &DbPool,
        checker: &PermissionChecker,
        instance_id: &str,
        bucket: &str,
        key: &str,
    ) {
        let row = match repo::s3_bucket_get(db, instance_id, bucket) {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%bucket, "s3: nobody told of a damaged file: {e:#}");
                return;
            }
        };
        {
            let mut told = self.told.lock();
            told.retain(|_, at| at.elapsed() < QUIET_FOR);
            if told.contains_key(&row.bucket_id) {
                return;
            }
            told.insert(row.bucket_id.clone(), Instant::now());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let link = serde_json::json!({ "instanceId": instance_id, "bucket": bucket, "key": key });
        for user in crate::dispatch::system_event_broadcast::live_users(SETTLED) {
            if !runs(db, checker, instance_id, &row, &user) {
                continue;
            }
            crate::dispatch::system_event_broadcast::publish(
                SystemEventPayload::UserNotification {
                    user_id: user,
                    notification_id: id.clone(),
                    project_id: String::new(),
                    kind: DAMAGED_FILE.into(),
                    title: bucket.into(),
                    body: key.into(),
                    link_json: link.to_string(),
                },
            );
        }
    }
}

/// Whether `user` owns the bucket or administers the store in its
/// organization.
fn runs(
    db: &DbPool,
    checker: &PermissionChecker,
    instance_id: &str,
    row: &repo::DbS3Bucket,
    user: &str,
) -> bool {
    let theirs = crate::services::rbac::resolve_org_context(db, user, None)
        .is_ok_and(|org| org.org_id == row.org_id);
    let admin = || {
        checker
            .check(instance_id, user, "s3.admin", None)
            .is_granted()
    };
    theirs && (row.owner_subject() == format!("user:{user}") || admin())
}
