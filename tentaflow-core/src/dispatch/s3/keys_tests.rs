//! Access keys in the console, against an instance that runs.

use tentaflow_protocol::s3::{S3KeyInfo, S3KeyScope, S3KeySpec};
use tentaflow_s3::sign::Unsigned;

use super::live::{why, Live};
use super::*;

const DAY: i64 = 24 * 3600 * 1000;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn spec(kind: &str, name: &str) -> S3KeySpec {
    S3KeySpec {
        kind: kind.into(),
        name: name.into(),
        project_id: None,
        scope: S3KeyScope::default(),
        expires_at_ms: None,
    }
}

type Made = (S3KeyInfo, (String, String));

impl Live {
    fn make(
        &self,
        user: &str,
        spec: S3KeySpec,
        grants: &[(&str, &[&str])],
    ) -> Result<Made, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::KeyCreateRequest {
                instance_id: self.inst.clone(),
                spec,
                grants: grants
                    .iter()
                    .map(|(bucket, actions)| S3KeyGrant {
                        bucket: bucket.to_string(),
                        actions: actions.iter().map(|a| a.to_string()).collect(),
                    })
                    .collect(),
            },
        )?;
        match asked {
            S3Payload::KeyCreateResponse { key, secret, .. } => {
                let signs = (key.access_key_id.clone(), secret.expose().to_string());
                Ok((key, signs))
            }
            other => panic!("{other:?}"),
        }
    }

    fn rotate(
        &self,
        user: &str,
        key: &str,
        new_expires_at_ms: Option<i64>,
    ) -> Result<S3KeyInfo, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::KeyRotateRequest {
                instance_id: self.inst.clone(),
                access_key_id: key.into(),
                overlap_secs: 60,
                revoke_sessions: false,
                new_expires_at_ms,
            },
        )?;
        match asked {
            S3Payload::KeyRotateResponse { key, .. } => Ok(key),
            other => panic!("{other:?}"),
        }
    }

    async fn status(&self, key: &(String, String), method: &str, bucket: &str) -> u16 {
        let call = Unsigned {
            method,
            bucket,
            key: Some("f"),
            ..Default::default()
        };
        // A GET has no body (audit N1).
        let body: &[u8] = if method == "PUT" { b"x" } else { b"" };
        self.s3(key, call, body).await.status
    }

    fn rows(&self, sql: &str) -> i64 {
        let conn = self.state.db.read().unwrap();
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

/// A program gets its key together with its rights, and they work at once. A
/// failure in the middle leaves neither: no key, no secret, no identity, no
/// entry of any access list.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_key_and_its_rights_are_one_thing() {
    let l = Live::start("keymake");
    let admin = l.admin.clone();
    l.grant(&admin, "s3.keys");
    let owner = l.user("owner", &["s3.read"]);
    for name in ["bronze", "gold", "silver"] {
        l.bucket(name, &owner, false).await;
    }
    let held = || {
        (
            l.rows("SELECT COUNT(*) FROM s3_access_keys"),
            l.rows("SELECT COUNT(*) FROM s3_access_key_secrets"),
            l.rows("SELECT COUNT(*) FROM api_keys"),
            l.rows("SELECT COUNT(*) FROM resource_permissions WHERE resource_type = 's3_bucket'"),
            l.rows(
                "SELECT COUNT(*) FROM audit_log WHERE action LIKE 's3.%' OR action LIKE 'apikey.%'",
            ),
        )
    };
    let before = held();
    let grants: &[(&str, &[&str])] = &[("bronze", &["read", "write"]), ("gold", &["read"])];
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON resource_permissions \
             WHEN (SELECT COUNT(*) FROM resource_permissions WHERE resource_type = 's3_bucket') = 2 \
             BEGIN SELECT RAISE(ABORT, 'no'); END",
        )
        .unwrap();
    assert_eq!(
        why(l.make(&admin, spec("service", "spark"), grants)),
        "internal"
    );
    assert_eq!(held(), before);
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch("DROP TRIGGER refuse")
        .unwrap();

    let (info, key) = l.make(&admin, spec("service", "spark"), grants).unwrap();
    assert_eq!(info.kind, "service");
    assert_eq!(l.status(&key, "PUT", "bronze").await, 200);
    assert_eq!(l.status(&key, "GET", "gold").await, 404);
    assert_eq!(l.status(&key, "PUT", "gold").await, 403);
    assert_eq!(l.status(&key, "GET", "silver").await, 403);

    // A right in a bucket that is not there, of another organization, or that
    // the key's kind does not have: nothing is made.
    let before = held();
    let gone: &[(&str, &[&str])] = &[("bronze", &["read"]), ("brak", &["read"])];
    let e = l
        .make(&admin, spec("service", "x"), gone)
        .unwrap_err()
        .reason
        .unwrap();
    assert_eq!(
        (e.code.as_str(), e.params["bucket"].as_str()),
        ("no_such_bucket", "brak")
    );
    assert_eq!(why(l.make(&admin, spec("user", "x"), grants)), "invalid");
    let odd: &[(&str, &[&str])] = &[("bronze", &["everything"])];
    assert_eq!(why(l.make(&admin, spec("service", "x"), odd)), "invalid");
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES ('org-2', 'org-2', 'org-2', datetime('now')); \
             UPDATE s3_buckets SET org_id = 'org-2' WHERE bucket = 'silver';",
        )
        .unwrap();
    let foreign: &[(&str, &[&str])] = &[("silver", &["read"])];
    assert_eq!(
        why(l.make(&admin, spec("service", "x"), foreign)),
        "not_administrator"
    );
    assert_eq!(held(), before);
}

/// Whoever may read the data manages their own keys, and no others: not a
/// program's, not somebody else's, nor one an administrator switched off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_manages_their_own_keys_only() {
    let l = Live::start("ownkeys");
    let reader = l.user("reader", &["s3.read"]);
    let other = l.user("other", &["s3.read"]);
    let (mine, _) = l.make(&reader, spec("user", "laptop"), &[]).unwrap();
    let (theirs, _) = l.make(&other, spec("user", "laptop"), &[]).unwrap();
    let list = |user: &str| {
        let asked = l.ask(
            user,
            S3Payload::KeyListRequest {
                instance_id: l.inst.clone(),
            },
        );
        match asked.unwrap() {
            S3Payload::KeyListResponse { keys, .. } => keys
                .into_iter()
                .map(|k| k.access_key_id)
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(list(&reader), [mine.access_key_id.clone()]);
    let new = l.rotate(&reader, &mine.access_key_id, None).unwrap();
    let switch = |active: bool| {
        l.ask(
            &reader,
            S3Payload::KeySetStatusRequest {
                instance_id: l.inst.clone(),
                access_key_id: new.access_key_id.clone(),
                active,
            },
        )
    };
    switch(false).unwrap();
    assert_eq!(why(switch(true)), "role");
    let delete = |key: &str| {
        l.ask(
            &reader,
            S3Payload::KeyDeleteRequest {
                instance_id: l.inst.clone(),
                access_key_id: key.into(),
            },
        )
    };
    delete(&new.access_key_id).unwrap();

    assert_eq!(why(l.make(&reader, spec("service", "spark"), &[])), "role");
    assert_eq!(why(l.rotate(&reader, &theirs.access_key_id, None)), "role");
    assert_eq!(why(delete(&theirs.access_key_id)), "role");
    assert_eq!(list(&other), [theirs.access_key_id]);
    let stranger = l.user("stranger", &[]);
    assert_eq!(why(l.make(&stranger, spec("user", "x"), &[])), "role");
}

/// A key bound to addresses works from them and from nowhere else; a list
/// that does not read is refused, not saved as a key that never works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_works_only_from_its_addresses() {
    let l = Live::start("addresses");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    l.bucket("bronze", &owner, false).await;
    let from = |ips: &[&str]| {
        let mut s = spec("user", "aparat");
        s.scope.source_ips = ips.iter().map(|i| i.to_string()).collect();
        l.make(&owner, s, &[])
    };
    let (_, here) = from(&["10.20.0.0/16", "::1/128"]).unwrap();
    let (_, elsewhere) = from(&["10.20.0.0/16"]).unwrap();
    assert_eq!(l.status(&here, "PUT", "bronze").await, 200);
    assert_eq!(l.status(&elsewhere, "GET", "bronze").await, 403);
    for wrong in ["10.20.0.0/33", "szpital", ""] {
        let e = from(&["10.0.0.1", wrong]).unwrap_err().reason.unwrap();
        assert_eq!(e.params["field"], "source_ips", "{wrong}");
    }
}

/// A new key takes the end asked for. A project key never ends after its
/// person's part in the project: not when made, not when rotated, not when
/// that part was shortened in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rotated_key_gets_a_new_end_within_the_project() {
    use crate::project_studio::repository as projects;
    let l = Live::start("ends");
    let reader = l.user("reader", &["s3.read"]);
    let (old, _) = l
        .make(
            &reader,
            S3KeySpec {
                expires_at_ms: Some(now() + 5 * DAY),
                ..spec("user", "laptop")
            },
            &[],
        )
        .unwrap();
    let later = now() + 400 * DAY;
    let new = l.rotate(&reader, &old.access_key_id, Some(later)).unwrap();
    assert_eq!(new.expires_at_ms, Some(later));
    let same = l.rotate(&reader, &new.access_key_id, None).unwrap();
    assert_eq!(same.expires_at_ms, Some(later));
    // Two rotate one key at once: the second does not leave a key nobody
    // was given.
    let read = repo::s3_key_get(&l.state.db, &same.access_key_id);
    let read = read.unwrap().unwrap();
    let never = l.rotate(&reader, &same.access_key_id, Some(0)).unwrap();
    assert_eq!(never.expires_at_ms, None);
    let keys_held = || l.rows("SELECT COUNT(*) FROM s3_access_keys");
    let before = keys_held();
    let cipher = &l.state.settings_cipher;
    let second = app::keys::rotate(&l.state.db, cipher, &read, 60, None, &reader, None);
    assert_eq!(
        second.map(|_| ()).unwrap_err().downcast_ref(),
        Some(&app::keys::KeyError::Changed)
    );
    assert_eq!(keys_held(), before);
    let past = l.rotate(&reader, &never.access_key_id, Some(now() - 1));
    assert_eq!(
        past.unwrap_err().reason.unwrap().params["field"],
        "new_expires_at_ms"
    );

    let dir = tempfile::tempdir().unwrap();
    let _ = crate::project_studio::db::init(&dir.path().join("projects.db"));
    // The registry of projects outlives the test, like its pool.
    std::mem::forget(dir);
    let project = format!("onkologia-{}", uuid::Uuid::new_v4());
    projects::create_project(
        &project,
        "org-1",
        &project,
        "",
        "custom",
        "[\"tasks\"]",
        &l.admin,
        "unused",
        "",
        None,
        false,
        false,
        false,
        &[],
    )
    .unwrap();
    let until = |days: i64| {
        let at = chrono::DateTime::from_timestamp_millis((now() / 1000 + days * DAY / 1000) * 1000);
        at.unwrap()
    };
    let end = until(30);
    projects::add_members(
        &project,
        &[crate::project_studio::models::MemberInput {
            user_id: reader.clone(),
            functions: vec![],
            project_admin: false,
            expires_at: Some(end.to_rfc3339()),
        }],
        &l.admin,
    )
    .unwrap();
    let in_project = |expires_at_ms: Option<i64>| {
        let mut s = spec("project", "notatniki");
        s.project_id = Some(project.clone());
        s.scope.buckets = vec!["onkologia".into()];
        s.expires_at_ms = expires_at_ms;
        l.make(&reader, s, &[])
    };
    let refused = |r: Result<S3KeyInfo, ProtocolError>| {
        let e = r.unwrap_err().reason.unwrap();
        assert_eq!(e.code, "past_project_end");
        e.params["until_ms"].parse::<i64>().unwrap()
    };
    assert_eq!(
        refused(in_project(Some(end.timestamp_millis() + 1)).map(|k| k.0)),
        end.timestamp_millis()
    );
    let (key, _) = in_project(None).unwrap();
    assert_eq!(key.expires_at_ms, Some(end.timestamp_millis()));
    assert_eq!(
        refused(l.rotate(&reader, &key.access_key_id, Some(later))),
        end.timestamp_millis()
    );
    let sooner = until(10);
    projects::set_member_access(&project, &reader, &[], false, Some(&sooner.to_rfc3339())).unwrap();
    for asked in [None, Some(0)] {
        let key = l.rotate(&reader, &key.access_key_id, asked);
        assert_eq!(
            key.unwrap().expires_at_ms,
            Some(sooner.timestamp_millis()),
            "{asked:?}"
        );
    }
    projects::remove_member(&project, &reader).unwrap();
    assert_eq!(
        why(l.rotate(&reader, &key.access_key_id, None)),
        "not_in_project"
    );
    assert_eq!(keys_held() - before, 3, "a refusal makes no key");
}
