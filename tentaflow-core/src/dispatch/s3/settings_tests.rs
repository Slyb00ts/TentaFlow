//! The settings of a bucket and who may use it, against an instance that runs.

use std::collections::BTreeSet;

use tentaflow_protocol::s3::{
    S3BucketAccess, S3BucketConfig, S3CleanupRule, S3CorsRule, S3FieldValue, S3FileKeeping,
    S3Keeping, S3KindTerm, S3NamePart, S3NameRules, S3Pair,
};
use tentaflow_s3::sign::Unsigned;

use super::live::{why, Live};
use super::*;

const B: &str = "wyniki";

fn years(mode: &str, years: u32) -> Option<S3DefaultRetention> {
    Some(S3DefaultRetention {
        mode: mode.into(),
        days: None,
        years: Some(years),
    })
}

fn pair(name: &str, value: &str) -> S3Pair {
    S3Pair {
        name: name.into(),
        value: value.into(),
    }
}

impl Live {
    /// Saves one part of `bucket`; the settings after it.
    fn save(
        &self,
        user: &str,
        bucket: &str,
        part: impl FnOnce(String, String) -> S3Payload,
    ) -> Result<S3BucketConfig, ProtocolError> {
        match self.ask(user, part(self.inst.clone(), bucket.into()))? {
            S3Payload::BucketConfigGetResponse { config, .. }
            | S3Payload::BucketVersioningSetResponse { config, .. }
            | S3Payload::BucketLockSetResponse { config, .. }
            | S3Payload::BucketCleanupSetResponse { config, .. }
            | S3Payload::BucketCorsSetResponse { config, .. }
            | S3Payload::BucketTagsSetResponse { config, .. }
            | S3Payload::BucketNamingSetResponse { config, .. }
            | S3Payload::BucketKeepingSetResponse { config, .. } => Ok(config),
            other => panic!("{other:?}"),
        }
    }

    fn config(&self, user: &str, bucket: &str) -> Result<S3BucketConfig, ProtocolError> {
        self.save(user, bucket, |instance_id, bucket| {
            S3Payload::BucketConfigGetRequest {
                instance_id,
                bucket,
            }
        })
    }

    fn access(&self, user: &str) -> S3BucketAccess {
        let asked = self.ask(
            user,
            S3Payload::BucketAccessGetRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
            },
        );
        match asked.unwrap() {
            S3Payload::BucketAccessGetResponse { access, .. } => access,
            other => panic!("{other:?}"),
        }
    }

    fn save_access(
        &self,
        user: &str,
        access: &S3BucketAccess,
    ) -> Result<S3BucketAccess, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::BucketAccessSetRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                revision: access.revision.clone(),
                grants: access.grants.clone(),
                policy: access.policy.clone(),
            },
        )?;
        match asked {
            S3Payload::BucketAccessSetResponse { access, .. } => Ok(access),
            other => panic!("{other:?}"),
        }
    }
}

fn versions(enabled: bool) -> impl Fn(String, String) -> S3Payload {
    move |instance_id, bucket| S3Payload::BucketVersioningSetRequest {
        instance_id,
        bucket,
        enabled,
    }
}

fn lock(
    object_lock: bool,
    default_retention: Option<S3DefaultRetention>,
    confirm: Option<&str>,
) -> impl FnOnce(String, String) -> S3Payload {
    let confirm = confirm.map(str::to_string);
    move |instance_id, bucket| S3Payload::BucketLockSetRequest {
        instance_id,
        bucket,
        object_lock,
        default_retention,
        confirm,
    }
}

fn cleanup(rules: Vec<S3CleanupRule>) -> impl FnOnce(String, String) -> S3Payload {
    move |instance_id, bucket| S3Payload::BucketCleanupSetRequest {
        instance_id,
        bucket,
        rules,
        revision: None,
    }
}

fn tags(tags: Vec<S3Pair>) -> impl FnOnce(String, String) -> S3Payload {
    move |instance_id, bucket| S3Payload::BucketTagsSetRequest {
        instance_id,
        bucket,
        tags,
        revision: None,
    }
}

/// Every part is saved by itself, leaves the others alone, and is what the
/// S3 API then shows; what a rule of S3 forbids is refused with its reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_part_of_the_settings_is_saved_by_itself() {
    let l = Live::start("config");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read", "s3.keys"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let system = vec![("tentaflow:zone".to_string(), "bronze".to_string())];
    l.run()
        .engine
        .put_bucket_tags(B, Some(system), None)
        .await
        .unwrap();

    // The lock needs versions; versions stay while there is a lock; the lock
    // is never off again.
    let governance = years("GOVERNANCE", 1);
    assert_eq!(
        why(l.save(&owner, B, lock(true, None, None))),
        "versions_off"
    );
    assert_eq!(
        why(l.save(&owner, B, lock(false, governance.clone(), None))),
        "lock_off"
    );
    assert_eq!(
        l.save(&owner, B, versions(false)).unwrap().versioning,
        "off"
    );
    assert_eq!(
        l.save(&owner, B, versions(true)).unwrap().versioning,
        "enabled"
    );
    let on = l
        .save(&owner, B, lock(true, governance.clone(), None))
        .unwrap();
    assert!(on.object_lock);
    assert_eq!(on.default_retention, governance);
    assert_eq!(
        why(l.save(&owner, B, versions(false))),
        "lock_needs_versions"
    );
    assert_eq!(
        why(l.save(&owner, B, lock(false, None, None))),
        "lock_stays"
    );

    // COMPLIANCE: only in an archive, and only with the name typed in.
    let compliance = || years("COMPLIANCE", 10);
    assert_eq!(
        why(l.save(&owner, B, lock(true, compliance(), Some(B)))),
        "archive_only"
    );
    let id = l.row(B).bucket_id;
    let node = app::local_node_id();
    repo::s3_bucket_set_archive(&l.state.db, &l.inst, &id, true, Some(&owner), &node).unwrap();
    for typed in [None, Some("wynik")] {
        assert_eq!(
            why(l.save(&owner, B, lock(true, compliance(), typed))),
            "confirm_required"
        );
    }
    assert_eq!(l.config(&owner, B).unwrap().default_retention, governance);
    l.save(&owner, B, lock(true, compliance(), Some(B)))
        .unwrap();
    let back = l
        .save(&owner, B, lock(true, governance.clone(), None))
        .unwrap();
    assert_eq!(back.default_retention, governance);

    // Rules come back as they were saved, with every condition S3 has.
    let rules = vec![
        S3CleanupRule {
            id: "robocze".into(),
            enabled: true,
            prefix: "tmp/".into(),
            tags: vec![pair("rodzaj", "kopia"), pair("stan", "stary")],
            larger_than: Some(10),
            smaller_than: Some(1000),
            expire_days: Some(14),
            ..Default::default()
        },
        S3CleanupRule {
            id: "wersje".into(),
            enabled: false,
            noncurrent_days: Some(30),
            noncurrent_keep: Some(2),
            abort_uploads_days: Some(7),
            ..Default::default()
        },
        S3CleanupRule {
            id: "znaczniki".into(),
            enabled: true,
            prefix: "tmp/".into(),
            expire_delete_markers: true,
            ..Default::default()
        },
    ];
    let saved = l.save(&owner, B, cleanup(rules.clone())).unwrap();
    assert_eq!(saved.cleanup, rules);
    assert_eq!(
        (saved.object_lock, &saved.default_retention),
        (true, &governance)
    );
    let pages = vec![S3CorsRule {
        id: None,
        origins: vec!["https://ohif.szpital.local".into()],
        methods: vec!["GET".into(), "HEAD".into()],
        allowed_headers: vec!["range".into()],
        expose_headers: vec!["etag".into()],
        max_age_secs: Some(600),
    }];
    let cors = |rules: Vec<S3CorsRule>| {
        move |instance_id, bucket| S3Payload::BucketCorsSetRequest {
            instance_id,
            bucket,
            rules,
            revision: None,
        }
    };
    assert_eq!(l.save(&owner, B, cors(pages.clone())).unwrap().cors, pages);
    let mine = vec![pair("oddział", "radiologia")];
    let saved = l.save(&owner, B, tags(mine.clone())).unwrap();
    assert_eq!(saved.tags, mine);
    assert_eq!(saved.system_tags, [pair("tentaflow:zone", "bronze")]);
    assert_eq!(saved.cleanup, rules);

    // The S3 API of the same person shows the same.
    let key = l.key(&owner);
    for (what, part) in [
        ("lifecycle", "<ID>robocze</ID>"),
        ("cors", "https://ohif.szpital.local"),
        ("tagging", "radiologia"),
        ("versioning", "Enabled"),
        ("object-lock", "GOVERNANCE"),
    ] {
        let call = Unsigned {
            method: "GET",
            bucket: B,
            query: vec![(what.into(), String::new())],
            ..Default::default()
        };
        let got = l.s3(&key, call, b"").await;
        let body = String::from_utf8_lossy(&got.body).into_owned();
        assert!(got.ok() && body.contains(part), "{what}: {body}");
    }

    // A wrong rule names its place; nothing of the list is saved.
    let wrong = |change: fn(&mut S3CleanupRule)| {
        let mut rules = rules.clone();
        change(&mut rules[1]);
        let e = l
            .save(&owner, B, cleanup(rules))
            .unwrap_err()
            .reason
            .unwrap();
        (
            e.code,
            e.params.get("field").cloned(),
            e.params.get("index").cloned(),
        )
    };
    let at = |field: &str| {
        (
            "invalid".to_string(),
            Some(field.to_string()),
            Some("1".to_string()),
        )
    };
    assert_eq!(wrong(|r| r.id = "robocze".into()), at("id"));
    assert_eq!(
        wrong(|r| r.noncurrent_days = Some(0)),
        at("noncurrent_days")
    );
    assert_eq!(
        wrong(|r| {
            r.noncurrent_days = None;
            r.noncurrent_keep = None;
            r.abort_uploads_days = None;
        }),
        at("rule")
    );
    assert_eq!(
        why(l.save(&owner, B, tags(vec![pair("tentaflow:zone", "gold")]))),
        "invalid"
    );
    assert_eq!(l.config(&owner, B).unwrap().cleanup, rules);

    // Reading the files is not reading or changing the settings.
    assert_eq!(why(l.config(&reader, B)), "not_administrator");
    assert_eq!(
        why(l.save(&reader, B, cleanup(vec![]))),
        "not_administrator"
    );
    assert!(l
        .save(&owner, B, cleanup(vec![]))
        .unwrap()
        .cleanup
        .is_empty());
}

/// Two people change who may use the bucket: the second is told, whether the
/// first changed the list or the policy, and nothing of the first is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_second_of_two_saves_is_told() {
    let l = Live::start("access");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let (ewa, jan) = (l.user("ewa", &["s3.read"]), l.user("jan", &["s3.read"]));
    let group = repository::create_group(&l.state.db, "radiologia", "").unwrap();
    repository::add_user_to_group(&l.state.db, &group, &ewa).unwrap();
    l.bucket(B, &owner, false).await;
    let admin = l.admin.clone();
    let grant = |kind: &str, id: &str, action: &str, effect: &str| S3AclGrant {
        subject_type: kind.into(),
        subject_id: id.into(),
        action: action.into(),
        effect: effect.into(),
    };
    let policy = format!(
        r#"{{"Version":"2012-10-17","Statement":[{{"Effect":"Allow",
            "Principal":{{"AWS":"arn:aws:iam::org-1:user/jan"}},"Action":"s3:GetObject",
            "Resource":"arn:aws:s3:::{B}/eksport/*"}}]}}"#
    );

    let (first, second) = (l.access(&admin), l.access(&owner));
    assert_eq!(first, second);
    let mut one = first.clone();
    one.grants.push(grant("group", &group, "read", "allow"));
    one.policy = Some(policy.clone());
    let saved = l.save_access(&admin, &one).unwrap();
    assert_eq!((&saved.grants, &saved.policy), (&one.grants, &one.policy));
    assert_ne!(saved.revision, first.revision);
    let name = &saved.names[0];
    assert_eq!((name.name.as_str(), name.members), ("radiologia", Some(1)));
    assert_eq!(saved.owner_name.as_deref(), Some("owner"));

    let mut two = second;
    two.grants.push(grant("user", &jan, "write", "allow"));
    assert_eq!(why(l.save_access(&owner, &two)), "access_changed");
    assert_eq!(l.access(&owner), saved);

    // A change made any other way counts too.
    l.acl(B, ("user", &jan), "read", "deny");
    assert_eq!(why(l.save_access(&owner, &saved)), "access_changed");
    let mut now = l.access(&owner);
    assert_eq!(now.grants.len(), 2);

    // The owner without `s3.admin` saves the list, not the policy; taking
    // an entry away, changing one and adding one is one save.
    now.grants = vec![
        grant("user", &jan, "read", "allow"),
        grant("user", &ewa, "read", "allow"),
    ];
    let mut no_policy = now.clone();
    no_policy.policy = None;
    assert_eq!(why(l.save_access(&owner, &no_policy)), "role");
    assert_eq!(l.access(&owner).grants.len(), 2);
    let before = l.audit("s3.acl").len();
    now = l.save_access(&owner, &now).unwrap();
    assert_eq!(now.policy.as_deref(), Some(policy.as_str()));
    assert!(now
        .grants
        .iter()
        .all(|g| g.subject_type == "user" && g.effect == "allow"));
    assert_eq!(l.audit("s3.acl").len() - before, 3);

    // Somebody who is not there, two entries for one thing, a policy that
    // does not read: refused, and the state stays.
    let wrong = |change: &dyn Fn(&mut S3BucketAccess)| {
        let mut a = l.access(&admin);
        change(&mut a);
        why(l.save_access(&admin, &a))
    };
    assert_eq!(
        wrong(&|a| a.grants.push(grant("user", "u-404", "read", "allow"))),
        "invalid"
    );
    assert_eq!(
        wrong(&|a| a.grants.push(grant("user", &jan, "read", "deny"))),
        "invalid"
    );
    assert_eq!(
        wrong(&|a| {
            a.policy = Some("{".into());
            a.grants.clear();
        }),
        "policy_invalid"
    );
    assert_eq!(l.access(&admin), now);

    // Both writes compare what is there once more: somebody may have saved
    // after this one read.
    let row = l.row(B);
    let rows = repo::s3_acl_rows(&l.state.db, &l.inst, &row.bucket_id).unwrap();
    let none = BTreeSet::new();
    let replace = |read, to| {
        repo::s3_acl_replace(&l.state.db, &l.inst, &row, read, to, &admin, "node").unwrap()
    };
    assert!(!replace(&none, &none));
    let engine = l.run().engine.clone();
    let late = engine.replace_bucket_policy(B, None, None, None).await;
    assert!(late.unwrap().is_none());
    assert_eq!(l.access(&admin), now);
    assert!(replace(&rows, &rows));

    // The list cannot be written: the policy saved just before is taken back.
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE DELETE ON resource_permissions \
             BEGIN SELECT RAISE(ABORT, 'no'); END",
        )
        .unwrap();
    let mut both = now.clone();
    both.grants.clear();
    both.policy = None;
    assert_eq!(why(l.save_access(&admin, &both)), "internal");
    assert_eq!(l.access(&admin), now);
}

/// The pages that show the files are told at once that somebody's right to them
/// changed: by the list, by a rule of a folder, or by a group.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_of_access_is_told_at_once() {
    let l = Live::start("told-access");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let (ewa, jan) = (l.user("ewa", &["s3.read"]), l.user("jan", &["s3.read"]));
    let group = repository::create_group(&l.state.db, "radiologia", "").unwrap();
    // A right may name only a group with a member of the organization in it.
    repository::add_user_to_group(&l.state.db, &group, &jan).unwrap();
    l.bucket(B, &owner, false).await;
    let admin = l.admin.clone();
    let mut files = repo::s3_access_changes();
    let mut told = |what: &str| {
        assert!(files.has_changed().unwrap(), "{what}");
        files.mark_unchanged();
    };

    let mut access = l.access(&admin);
    access.grants.push(S3AclGrant {
        subject_type: "group".into(),
        subject_id: group.clone(),
        action: "read".into(),
        effect: "allow".into(),
    });
    let mut access = l.save_access(&admin, &access).unwrap();
    told("the list");
    access.policy = Some(format!(
        r#"{{"Version":"2012-10-17","Statement":[{{"Effect":"Deny","Principal":"*",
            "Action":"s3:GetObject","Resource":"arn:aws:s3:::{B}/zamkniete/*"}}]}}"#
    ));
    l.save_access(&admin, &access).unwrap();
    told("a rule of a folder");
    l.run()
        .engine
        .put_bucket_policy(B, None, Some(&l.principal(&owner)))
        .await
        .unwrap();
    told("a policy changed by a program");
    let joins = tentaflow_protocol::IamPayload::ReqSetUserGroups {
        user_id: ewa,
        group_ids: vec![group],
    };
    let joins = tentaflow_protocol::MessageBody::IamBody(joins);
    crate::dispatch::handlers::iam_dispatch(&joins, &l.ctx(&admin)).unwrap();
    told("a group");
}

/// Everybody whom the bucket's access names is named once, by the list, the
/// policy or both, and goes on being the same person after a change of login;
/// people of another organization are not found out this way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_the_policy_names_is_named_too() {
    let l = Live::start("named");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let (ewa, jan) = (l.user("ewa", &["s3.read"]), l.user("jan", &["s3.read"]));
    let group = repository::create_group(&l.state.db, "radiologia", "").unwrap();
    repository::add_user_to_group(&l.state.db, &group, &ewa).unwrap();
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &jan), "read", "allow");
    let arn = |who: &str| format!("arn:aws:iam::org-1:{who}");
    let (akid, _) = l.key(&owner);
    let policy = format!(
        r#"{{"Version":"2012-10-17","Statement":[{{"Effect":"Allow",
            "Principal":{{"AWS":["{}","{}","{}","{}"]}},"Action":"s3:GetObject",
            "Resource":"arn:aws:s3:::{B}/eksport/*"}},{{"Effect":"Deny","Principal":"*",
            "Action":"s3:PutObject","Resource":"arn:aws:s3:::{B}/zamkniete/*"}}]}}"#,
        arn("user/jan"),
        arn("user/ewa"),
        arn("group/radiologia"),
        arn(&format!("key/{akid}")),
    );
    l.run()
        .engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();
    let named = || {
        let names = l.access(&owner).names.into_iter();
        names
            .map(|n| ((n.subject_type.clone(), n.subject_id.clone()), n))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let id = |kind: &str, id: &str| (kind.to_string(), id.to_string());
    let all = named();
    assert_eq!(all.len(), 4, "{all:?}");
    let n = &all[&id("user", &jan)];
    assert_eq!((n.name.as_str(), n.login.as_str()), ("jan", "jan"));
    assert_eq!(
        (&n.arn, &n.in_policy),
        (&arn("user/jan"), &vec![arn("user/jan")])
    );
    let n = &all[&id("group", &group)];
    assert_eq!((n.name.as_str(), n.members), ("radiologia", Some(1)));
    assert_eq!(n.in_policy, [arn("group/radiologia")]);
    assert_eq!(all[&id("key", &akid)].name, "program");

    let core = |sql: &str, id: &str| {
        l.state.db.write().unwrap().execute(sql, [id]).unwrap();
    };
    // The login changes: the policy text does not, and means the same person.
    core(
        "UPDATE user_accounts SET username = 'ewa2' WHERE id = ?1",
        &ewa,
    );
    let n = named().remove(&id("user", &ewa)).unwrap();
    assert_eq!((n.login.as_str(), n.arn), ("ewa2", arn("user/ewa2")));
    assert_eq!(n.in_policy, [arn("user/ewa")]);
    // Switched off, they are one of ours still.
    core("UPDATE user_accounts SET is_active = 0 WHERE id = ?1", &ewa);
    assert_eq!(named()[&id("user", &ewa)].login, "ewa2");
    // Of somebody who left the organization only the id is told; whoever is
    // in the list is called by name, as before.
    for who in [&ewa, &jan] {
        core("DELETE FROM org_memberships WHERE user_id = ?1", who);
    }
    let all = named();
    let n = &all[&id("user", &ewa)];
    assert_eq!(
        (n.name.as_str(), n.login.as_str(), n.arn.as_str()),
        ("", "", "")
    );
    let n = &all[&id("user", &jan)];
    assert_eq!((n.name.as_str(), n.login.as_str()), ("jan", ""));
}

/// People and groups are found by a part of their name or login, in the
/// caller's own organization, by those who may give access to some bucket.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn people_are_found_by_whoever_may_give_access() {
    let l = Live::start("find");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let keyed = l.user("keyed", &["s3.read", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    l.bucket(B, &owner, false).await;
    let find = |who: &str, text: &str| {
        let asked = l.ask(
            who,
            S3Payload::SubjectFindRequest {
                instance_id: l.inst.clone(),
                text: text.into(),
            },
        );
        asked.map(|p| match p {
            S3Payload::SubjectFindResponse { subjects, more, .. } => (subjects, more),
            other => panic!("{other:?}"),
        })
    };
    let named = |login: &str, name: &str| {
        let id = l.user(login, &[]);
        let db = l.state.db.write().unwrap();
        let sql = "UPDATE user_accounts SET display_name = ?1 WHERE id = ?2";
        db.execute(sql, [name, &id]).unwrap();
        id
    };
    let nowak = named("enowak", "Ewa Nowak");
    named("jk", "Jan Nowakowski");
    let gone = named("pnowak", "Piotr Nowak");
    let group = repository::create_group(&l.state.db, "Oddział Nowa", "").unwrap();
    repository::add_user_to_group(&l.state.db, &group, &nowak).unwrap();
    repository::create_group(&l.state.db, "Nowa pusta", "").unwrap();
    l.state
        .db
        .write()
        .unwrap()
        .execute("DELETE FROM org_memberships WHERE user_id = ?1", [&gone])
        .unwrap();

    let (found, more) = find(&owner, " NOWA ").unwrap();
    let names: Vec<_> = found.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Ewa Nowak", "Jan Nowakowski", "Oddział Nowa"]);
    assert!(!more);
    let ewa = &found[0];
    assert_eq!(
        (
            ewa.subject_type.as_str(),
            &ewa.subject_id,
            ewa.login.as_str()
        ),
        ("user", &nowak, "enowak")
    );
    assert_eq!(ewa.arn, "arn:aws:iam::org-1:user/enowak");
    assert_eq!(
        (found[2].subject_type.as_str(), found[2].members),
        ("group", Some(1))
    );
    assert_eq!(find(&owner, "jk").unwrap().0.len(), 1, "by login");
    // A ready role is given its rights before anybody has it.
    let role = &find(&owner, "badacz").unwrap().0[0];
    let researcher = crate::auth::ready_roles::RESEARCHER_GROUP;
    assert_eq!(
        (role.subject_id.as_str(), role.members),
        (researcher, Some(0))
    );
    assert!(find(&l.admin.clone(), "now").is_ok());

    for short in ["", "n", " n "] {
        assert_eq!(why(find(&owner, short)), "invalid");
    }
    assert_eq!(why(find(&reader, "now")), "role");
    assert_eq!(why(find(&keyed, "now")), "not_administrator");
    l.acl(B, ("user", &keyed), "admin", "allow");
    assert!(find(&keyed, "now").is_ok());

    for i in 0..25 {
        named(&format!("stażysta{i:02}"), "");
    }
    let (found, more) = find(&owner, "staż").unwrap();
    assert_eq!((found.len(), more), (20, true));
    assert_eq!(found[0].name, "stażysta00", "a login stands for a name");
}

/// A bucket is made with the protection asked for, or not at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_bucket_keeps_its_files_as_asked() {
    let l = Live::start("create");
    let admin = l.admin.clone();
    let space = |name: &str, change: &dyn Fn(&mut S3SpaceSpec)| {
        let mut spec = S3SpaceSpec {
            template: "dicom".into(),
            name: name.into(),
            project_id: None,
            quota_bytes: Some(1 << 30),
            group_id: None,
            owner_access_key_id: None,
            node_id: Some(app::local_node_id()),
            object_lock: true,
            default_retention: years("GOVERNANCE", 5),
        };
        change(&mut spec);
        l.ask(
            &admin,
            S3Payload::SpaceCreateRequest {
                instance_id: l.inst.clone(),
                spec,
            },
        )
    };
    space("cmc-dicom", &|_| ()).unwrap();
    let made = l.config(&admin, "cmc-dicom").unwrap();
    assert!(made.object_lock && made.versioning == "enabled");
    assert_eq!(made.default_retention, years("GOVERNANCE", 5));
    assert!(!made.cleanup.is_empty());

    let gone = |name: &str| {
        repo::s3_bucket_get(&l.state.db, &l.inst, name)
            .unwrap()
            .is_none()
    };
    let refused: [(&dyn Fn(&mut S3SpaceSpec), &str); 4] = [
        (
            &|s| s.default_retention = years("COMPLIANCE", 5),
            "archive_only",
        ),
        (&|s| s.object_lock = false, "lock_off"),
        (&|s| s.default_retention = years("GOVERNANCE", 0), "invalid"),
        (&|s| s.node_id = Some("node-x".into()), "no_such_node"),
    ];
    for (change, code) in refused {
        assert_eq!(why(space("cmc-inny", change)), code);
        assert!(gone("cmc-inny"), "{code}");
    }

    // A setup that breaks in the middle leaves no bucket that keeps less
    // than was asked for.
    let core = |sql: &str| l.state.db.write().unwrap().execute_batch(sql).unwrap();
    core(
        "CREATE TRIGGER refuse BEFORE UPDATE ON s3_buckets WHEN NEW.quota_bytes IS NOT NULL \
         BEGIN SELECT RAISE(ABORT, 'no'); END",
    );
    assert_eq!(why(space("cmc-inny", &|_| ())), "internal");
    core("DROP TRIGGER refuse");
    assert!(gone("cmc-inny"));
    space("cmc-inny", &|_| ()).unwrap();

    let plain = |versioning: bool| S3Payload::BucketCreateRequest {
        instance_id: l.inst.clone(),
        name: format!("pusty-{versioning}"),
        owner_access_key_id: None,
        node_id: None,
        versioning,
        object_lock: false,
        default_retention: None,
    };
    for versioning in [true, false] {
        l.ask(&admin, plain(versioning)).unwrap();
        let made = l.config(&admin, &format!("pusty-{versioning}")).unwrap();
        assert_eq!(made.versioning == "enabled", versioning);
        assert!(!made.object_lock);
    }
}

/// `s3.admin` administers the buckets of its own organization: every message
/// about one bucket of another is refused, and the bucket stays as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bucket_of_another_organization_is_nobodys_to_change() {
    let l = Live::start("foreign");
    let owner = l.user("owner", &["s3.read"]);
    l.bucket(B, &owner, false).await;
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES ('org-2', 'org-2', 'org-2', datetime('now')); \
             UPDATE s3_buckets SET org_id = 'org-2', quota_bytes = 7",
        )
        .unwrap();
    let i = || l.inst.clone();
    let b = || B.to_string();
    let requests = vec![
        S3Payload::BucketDeleteRequest {
            instance_id: i(),
            name: b(),
        },
        S3Payload::BucketSetArchiveRequest {
            instance_id: i(),
            bucket: b(),
            archive: true,
        },
        S3Payload::BucketQuotaSetRequest {
            instance_id: i(),
            bucket: b(),
            limits: Some(Default::default()),
            project_id: None,
        },
        S3Payload::BucketEventsGetRequest {
            instance_id: i(),
            bucket: b(),
        },
        S3Payload::BucketEventsSetRequest {
            instance_id: i(),
            bucket: b(),
            events: None,
        },
        S3Payload::LifecycleRunRequest {
            instance_id: i(),
            bucket: b(),
        },
        S3Payload::BucketPolicySetRequest {
            instance_id: i(),
            bucket: b(),
            policy: None,
            only_if_unreadable: false,
        },
        S3Payload::BucketConfigGetRequest {
            instance_id: i(),
            bucket: b(),
        },
        versions(true)(i(), b()),
        S3Payload::BucketAccessGetRequest {
            instance_id: i(),
            bucket: b(),
        },
        S3Payload::BucketSecurityGetRequest {
            instance_id: i(),
            bucket: b(),
        },
        S3Payload::AclListRequest {
            instance_id: i(),
            bucket: b(),
        },
    ];
    let admin = l.admin.clone();
    for p in requests {
        let asked = format!("{p:?}");
        // Without `s3.keys` the role is named, as everywhere.
        assert_eq!(why(l.ask(&admin, p)), "role", "{asked}");
    }
    l.grant(&admin, "s3.read");
    let limits = S3Payload::QuotaListRequest { instance_id: i() };
    match l.ask(&admin, limits).unwrap() {
        S3Payload::QuotaListResponse { quotas, .. } => {
            assert!(
                quotas.iter().all(|q| q.scope != format!("bucket:{B}")),
                "{quotas:?}"
            )
        }
        other => panic!("{other:?}"),
    }
    l.grant(&admin, "s3.keys");
    let delete = S3Payload::BucketDeleteRequest {
        instance_id: i(),
        name: b(),
    };
    assert_eq!(why(l.ask(&admin, delete)), "not_administrator");
    assert!(repo::s3_bucket_get(&l.state.db, &l.inst, B)
        .unwrap()
        .is_some());
}

/// Audit N7: rights name people and groups of the bucket's organization
/// only. Of an account of another organization nothing is told, not even
/// that it exists: the answers are those for an id nobody has. Neither an
/// entry nor a whole access list takes one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_another_organization_nothing_is_told_or_granted() {
    let l = Live::start("others");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    l.bucket(B, &owner, false).await;
    let admin = l.admin.clone();
    let member = l.user("member", &["s3.read"]);
    let db = &l.state.db;
    let outsider =
        repository::create_user_account(db, "outsider", "$test$hash", "Outsider", "").unwrap();
    let theirs = repository::create_group(db, "obcy", "").unwrap();
    repository::add_user_to_group(db, &theirs, &outsider).unwrap();
    let ours = repository::create_group(db, "nasi", "").unwrap();
    repository::add_user_to_group(db, &ours, &member).unwrap();

    let rights = |id: &str| {
        let asked = S3Payload::BucketRightsRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            subject_type: "user".into(),
            subject_id: id.into(),
        };
        l.ask(&admin, asked)
            .map_err(|e| (e.code, e.message, e.reason.map(|r| r.code)))
    };
    assert!(rights(&member).is_ok());
    let nobody = rights("u-404").unwrap_err();
    assert_eq!(nobody.2.as_deref(), Some("no_such_user"));
    assert_eq!(rights(&outsider).unwrap_err(), nobody);

    let grant = |kind: &str, id: &str| S3AclGrant {
        subject_type: kind.into(),
        subject_id: id.into(),
        action: "read".into(),
        effect: "allow".into(),
    };
    let acl = |kind: &str, id: &str| {
        let asked = S3Payload::AclSetRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            grant: grant(kind, id),
        };
        l.ask(&admin, asked)
            .map_err(|e| (e.code, e.message, e.reason.map(|r| r.code)))
    };
    let unknown = acl("user", "u-404").unwrap_err();
    assert_eq!(unknown.2.as_deref(), Some("invalid"));
    for (kind, id) in [("user", outsider.as_str()), ("group", theirs.as_str())] {
        assert_eq!(acl(kind, id).unwrap_err(), unknown, "{kind}");
    }
    acl("user", &member).unwrap();
    acl("group", &ours).unwrap();
    // One nobody is in yet belongs to nobody. Whoever runs the platform gives
    // it rights first and fills it later; the administrator of an organization
    // hears of it no more than of one that is not there.
    let new = repository::create_group(db, "nowi", "").unwrap();
    let new_by = |c: &HandlerContext| {
        let asked = S3Payload::AclSetRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            grant: grant("group", &new),
        };
        super::tests::send(c, asked).map_err(|e| (e.code, e.message, e.reason.map(|r| r.code)))
    };
    let mut listed = l.access(&admin);
    listed.grants.push(grant("group", &new));
    assert_eq!(why(l.save_access(&admin, &listed)), "invalid");
    let of_organization = super::tests::ctx(&l.state, &admin, true);
    assert_eq!(new_by(&of_organization).unwrap_err(), unknown);
    let of_platform = super::tests::ctx_in(&l.state, &admin, false, "org-1", Some("admin"));
    new_by(&of_platform).unwrap();

    for (kind, id) in [("user", outsider.as_str()), ("group", theirs.as_str())] {
        let mut access = l.access(&admin);
        access.grants.push(grant(kind, id));
        assert_eq!(why(l.save_access(&admin, &access)), "invalid", "{kind}");
    }
    let rows = repo::s3_acl_rows(&l.state.db, &l.inst, &l.row(B).bucket_id).unwrap();
    assert!(rows
        .iter()
        .all(|r| r.subject_id != outsider && r.subject_id != theirs));
}

/// Audit N8: SSE-S3 is switched off by an administrator of the bucket's own
/// organization; an ACL on a bucket of another one is not enough.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn encryption_is_switched_off_only_in_the_callers_organization() {
    let l = Live::start("sse-off");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    l.bucket(B, &owner, false).await;
    l.grant(&l.admin, "s3.keys");
    l.acl(B, ("user", &l.admin), "admin", "allow");
    let move_to = |org: &str| {
        let conn = l.state.db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES (?1, ?1, ?1, datetime('now'))",
            [org],
        )
        .unwrap();
        conn.execute(
            "UPDATE s3_buckets SET org_id = ?1 WHERE instance_id = ?2 AND bucket = ?3",
            rusqlite::params![org, l.inst, B],
        )
        .unwrap();
    };
    let admin = super::tests::ctx(&l.state, &l.admin, true);
    let off = || {
        let asked = S3Payload::BucketEncryptionSetRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            mode: "none".into(),
        };
        super::tests::send(&admin, asked)
    };
    move_to("org-2");
    assert_eq!(why(off()), "not_administrator");
    assert!(l.audit("s3.bucket.encryption").is_empty());
    move_to("org-1");
    off().unwrap();
}

/// The list of hosts says whether the volume of each is encrypted, so that
/// patient data can be placed on one that is: this node's as it is found,
/// nothing for a host that does not answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hosts_say_whether_their_disks_are_encrypted() {
    let l = Live::start("disks");
    let admin = l.admin.clone();
    super::tests::host(&l.state, &l.inst, "node-x");
    let asked = l.ask(
        &admin,
        S3Payload::HostListRequest {
            instance_id: l.inst.clone(),
        },
    );
    let S3Payload::HostListResponse { hosts, .. } = asked.unwrap() else {
        panic!()
    };
    let disk = |local: bool| {
        let host = hosts.iter().find(|h| h.local == local).unwrap();
        host.volume_encryption.clone()
    };
    let here = crate::s3::volume_crypt::detect(l.run().engine.volume().root());
    assert_eq!(disk(true).as_deref(), Some(here.state.as_str()));
    assert_eq!(
        disk(false),
        None,
        "a host that does not answer says nothing"
    );
}

/// ST-O 8, PCS 3: whoever runs the bucket says how its files are named. Who
/// sends one learns the rules with their rights, and a wrong name before
/// anything is sent; nobody else learns them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_are_named_as_the_bucket_wants() {
    let l = Live::start("names");
    let rights = ["s3.read", "s3.write", "s3.keys"];
    let (owner, sender) = (l.user("owner", &rights), l.user("sender", &rights));
    let reader = l.user("reader", &["s3.read"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &sender), "write", "allow");
    l.acl(B, ("user", &reader), "read", "allow");

    let part = |label: &str, values: &[&str]| S3NamePart {
        label: label.into(),
        values: values.iter().map(|v| v.to_string()).collect(),
    };
    let rules = S3NameRules {
        enabled: true,
        parts: vec![part("Projekt", &[]), part("Badanie", &["TK", "MR"])],
    };
    let set = |user: &str, naming: &S3NameRules, revision: Option<&str>| {
        let (naming, revision) = (naming.clone(), revision.map(str::to_string));
        l.save(user, B, |instance_id, bucket| {
            S3Payload::BucketNamingSetRequest {
                instance_id,
                bucket,
                naming,
                revision,
            }
        })
    };
    let before = l.config(&owner, B).unwrap();
    assert_eq!(before.naming, S3NameRules::default());
    assert_eq!(why(set(&sender, &rules, None)), "not_administrator");
    let empty = S3NameRules {
        enabled: true,
        parts: vec![],
    };
    assert_eq!(why(set(&owner, &empty, None)), "invalid");
    let after = set(&owner, &rules, Some(&before.naming_revision)).unwrap();
    assert_eq!(after.naming, rules);
    let late = set(
        &owner,
        &S3NameRules::default(),
        Some(&before.naming_revision),
    );
    assert_eq!(why(late), "naming_changed");

    let told = |user: &str| {
        let asked = S3Payload::BucketRightsRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            subject_type: "me".into(),
            subject_id: String::new(),
        };
        match l.ask(user, asked).unwrap() {
            S3Payload::BucketRightsResponse { naming, .. } => naming,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(told(&sender), Some(rules.clone()));
    assert_eq!(told(&reader), None);

    for operation in ["upload", "upload_start"] {
        let e = l.link(&sender, "onko/mr/a.dcm", operation, |_| {});
        let reason = e.unwrap_err().reason.unwrap();
        assert_eq!(reason.code, "name_refused");
        assert_eq!(reason.params["example"], "onko/MR/a.dcm");
        assert_eq!(reason.params["values"], "TK, MR");
    }
    let link = l.link(&sender, "onko/MR/a.dcm", "upload", |_| {}).unwrap();
    assert!(l.follow(&link[0], b"skan").await.ok());

    set(&owner, &S3NameRules::default(), None).unwrap();
    assert_eq!(told(&sender), None);
    l.link(&sender, "a.dcm", "upload", |_| {}).unwrap();
}

/// ST-O 10, GEN 20: whoever runs the bucket says how long its files stay and
/// which bucket of theirs is the archive; the files go there with the rights
/// of that person, and nobody deletes files by a setting they were not told
/// about.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_stay_as_long_as_the_bucket_says_and_go_to_the_archive() {
    const DAY_MS: i64 = 86_400_000;
    let l = Live::start("keeping");
    let rights = ["s3.read", "s3.write", "s3.keys"];
    let (owner, other) = (l.user("owner", &rights), l.user("other", &rights));
    l.bucket(B, &owner, false).await;
    for (bucket, whose) in [("archiwum", &owner), ("cudze", &other)] {
        l.bucket(bucket, whose, false).await;
        l.save(whose, bucket, versions(true)).unwrap();
    }
    l.bucket("bez-wersji", &owner, false).await;
    l.acl(B, ("user", &other), "write", "allow");
    let link = l.link(&owner, "a.txt", "upload", |_| {}).unwrap();
    assert!(l.follow(&link[0], b"skan").await.ok());

    let to = |archive: Option<&str>| S3Keeping {
        days: 30,
        kinds: vec![S3KindTerm {
            kind: "dicom".into(),
            days: 0,
        }],
        archive: archive.map(str::to_string),
        starts_ms: 0,
    };
    let set = |user: &str, keeping: S3Keeping, understood: bool, revision: Option<&str>| {
        let revision = revision.map(str::to_string);
        l.save(user, B, |instance_id, bucket| {
            S3Payload::BucketKeepingSetRequest {
                instance_id,
                bucket,
                keeping: Some(keeping),
                understood,
                revision,
            }
        })
    };
    let get = |user: &str| {
        let asked = S3Payload::BucketKeepingGetRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            count: true,
        };
        l.ask(user, asked).map(|answer| match answer {
            S3Payload::BucketKeepingGetResponse {
                files, progress, ..
            } => (files, progress),
            other => panic!("{other:?}"),
        })
    };
    let before = l.config(&owner, B).unwrap();
    assert_eq!(before.keeping, None);
    assert_eq!(why(get(&other)), "not_administrator");
    let (files, progress) = get(&owner).unwrap();
    assert_eq!((files[0].files, files[0].bytes, progress), (1, 4, None));

    let archive = to(Some("archiwum"));
    for (user, keeping, refused) in [
        (&other, archive.clone(), "not_administrator"),
        (&owner, to(Some("cudze")), "archive_denied"),
        (&owner, to(Some("nie-ma")), "archive_gone"),
        (&owner, to(Some("bez-wersji")), "archive_unversioned"),
        (&owner, to(Some(B)), "invalid"),
        (&owner, to(None), "keeping_removes"),
        (
            &owner,
            S3Keeping {
                days: 45,
                ..archive.clone()
            },
            "invalid",
        ),
    ] {
        assert_eq!(why(set(user, keeping, false, None)), refused);
    }
    let seen = before.keeping_revision.as_str();
    let after = set(&owner, archive.clone(), false, Some(seen)).unwrap();
    let saved = after.keeping.unwrap();
    assert!(saved.starts_ms > chrono::Utc::now().timestamp_millis() + DAY_MS);
    let same = S3Keeping {
        starts_ms: 0,
        ..saved
    };
    assert_eq!(same, archive);
    assert_eq!(
        why(set(&owner, to(None), true, Some(seen))),
        "keeping_changed"
    );

    let head = || {
        let asked = S3Payload::ObjectHeadRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            key: "a.txt".into(),
            version_id: None,
            source_version: None,
        };
        l.ask(&owner, asked)
    };
    let about = || -> S3FileKeeping {
        match head().unwrap() {
            S3Payload::ObjectHeadResponse { object, .. } => object.keeping.unwrap(),
            other => panic!("{other:?}"),
        }
    };
    assert!(about().due_ms.is_some());
    let own = |value: Option<&str>| {
        l.ask(
            &owner,
            S3Payload::ObjectDescribeRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                key: "a.txt".into(),
                version_id: None,
                set: vec![S3FieldValue {
                    name: "keep-days".into(),
                    value: value.map(str::to_string),
                }],
                expected_etag: None,
            },
        )
    };
    own(Some("forever")).unwrap();
    let kept = about();
    assert_eq!(
        (kept.own_days, kept.usual_days, kept.days),
        (Some(0), 30, 0)
    );
    assert_eq!(kept.due_ms, None);
    assert_eq!(why(own(Some("45"))), "field_value");
    own(None).unwrap();

    let run = app::running(&l.inst).unwrap();
    let pass_at = |then: i64| tentaflow_s3::carry::pass(&run.engine, &run.service, B, then);
    let month = || chrono::Utc::now().timestamp_millis() + 31 * DAY_MS;
    // The clock has moved by a month: it is not believed for a day.
    for hours in [30, 12] {
        let report = pass_at(month() - hours * DAY_MS / 24).await;
        assert_eq!(report.unwrap().unwrap().gone, 0);
        let (_, progress) = get(&owner).unwrap();
        assert!(progress.unwrap().rests_until_ms.is_some());
    }
    let report = pass_at(month()).await.unwrap().unwrap();
    assert_eq!((report.gone, report.problem), (1, None));
    assert_eq!(why(head()), "no_such_key");
    let (_, progress) = get(&owner).unwrap();
    assert_eq!(progress.unwrap().gone, 1);

    // Whoever set it is gone: the files wait until somebody else does.
    let link = l.link(&owner, "b.txt", "upload", |_| {}).unwrap();
    assert!(l.follow(&link[0], b"skan 2").await.ok());
    let off = "UPDATE user_accounts SET is_active = 0 WHERE id = ?1";
    l.state.db.write().unwrap().execute(off, [&owner]).unwrap();
    let report = pass_at(month()).await.unwrap().unwrap();
    assert_eq!((report.gone, report.waiting), (1, 1));
    let admin = l.user("root", &["s3.admin", "s3.read", "s3.write"]);
    let (_, progress) = get(&admin).unwrap();
    assert_eq!(progress.unwrap().problem.unwrap().code, "archive_nobody");
    for action in ["read", "write", "admin"] {
        l.acl("archiwum", ("user", &admin), action, "allow");
    }
    set(&admin, archive, false, None).unwrap();
    let report = pass_at(month()).await.unwrap().unwrap();
    // Counted from the new setting on.
    assert_eq!((report.gone, report.problem), (1, None));
}

/// How full a bucket, the organization and the disk were is told to who runs
/// them, with the day the room ends and with what could go before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_held_is_told_to_who_runs_it() {
    use tentaflow_protocol::s3::{S3Outlook, S3Spare};
    use tentaflow_s3::store::lock::DAY_MS;
    let l = Live::start("occupancy");
    let rights = ["s3.read", "s3.write", "s3.keys"];
    let (owner, other) = (l.user("owner", &rights), l.user("other", &rights));
    l.bucket(B, &owner, false).await;
    l.bucket("obrazy", &other, false).await;
    let held = |user: &str, disk: bool, bucket: Option<&str>| {
        let asked = S3Payload::OccupancyRequest {
            instance_id: l.inst.clone(),
            disk,
            bucket: bucket.map(str::to_string),
        };
        l.ask(user, asked).map(|answer| match answer {
            S3Payload::OccupancyResponse {
                days,
                room,
                outlook,
                ..
            } => (days, room, outlook),
            other => panic!("{other:?}"),
        })
    };
    let spare = |user: &str, disk: bool, bucket: Option<&str>| {
        let asked = S3Payload::SpareListRequest {
            instance_id: l.inst.clone(),
            disk,
            bucket: bucket.map(str::to_string),
        };
        l.ask(user, asked).map(|answer| match answer {
            S3Payload::SpareListResponse { spare, .. } => spare,
            other => panic!("{other:?}"),
        })
    };
    assert_eq!(why(held(&other, false, Some(B))), "not_administrator");
    assert_eq!(why(spare(&other, false, Some(B))), "not_administrator");
    for disk in [true, false] {
        assert!(held(&owner, disk, None).is_err());
        assert!(spare(&owner, disk, None).is_err());
    }
    let (_, room, outlook) = held(&l.admin, true, None).unwrap();
    assert!(room.unwrap() > 0);
    assert_eq!(outlook.state, "early");

    // A month in which every day brought ten bytes here and five there.
    let store = l.run().engine.volume().root().join(".tfs3/occupancy.db");
    let store = rusqlite::Connection::open(store).unwrap();
    let today = chrono::Utc::now().timestamp_millis() / DAY_MS;
    for (bucket, a_day) in [(B, 10), ("obrazy", 5)] {
        let id = l.row(bucket).bucket_id;
        for day in 0..=30 {
            let row = rusqlite::params![id, today - 30 + day, a_day * day];
            let write = "INSERT OR REPLACE INTO held (what, day, bytes) VALUES (?1, ?2, ?3)";
            store.execute(write, row).unwrap();
        }
    }
    let most = |bytes| S3QuotaLimits {
        bytes: Some(bytes),
        objects: None,
    };
    let limits = [
        S3Payload::BucketQuotaSetRequest {
            instance_id: l.inst.clone(),
            bucket: B.into(),
            limits: Some(most(1000)),
            project_id: None,
        },
        S3Payload::QuotaSetRequest {
            instance_id: l.inst.clone(),
            scope: app::quota::INSTANCE_SCOPE.into(),
            limits: most(600),
        },
    ];
    for limit in limits {
        l.ask(&l.admin, limit).unwrap();
    }
    let ends = |days: i64, weekly: u64| {
        let on = Some((today + days) * DAY_MS + DAY_MS / 2);
        S3Outlook {
            state: "ends".into(),
            first_ms: on,
            likely_ms: on,
            last_ms: on,
            weekly: Some(weekly),
            from_ms: None,
        }
    };
    let (days, room, outlook) = held(&owner, false, Some(B)).unwrap();
    assert_eq!((days.len(), days[30].bytes, room), (31, 300, Some(1000)));
    assert_eq!(outlook, ends(70, 70));
    let (days, room, outlook) = held(&l.admin, false, None).unwrap();
    assert_eq!((days.len(), days[30].bytes, room), (31, 450, Some(600)));
    assert_eq!(outlook, ends(10, 105));
    let (_, room, outlook) = held(&other, false, Some("obrazy")).unwrap();
    assert_eq!((room, outlook.state.as_str()), (None, "open"));

    l.save(&owner, B, versions(true)).unwrap();
    let key = l.key(&owner);
    for name in ["a", "a", "a", "b"] {
        l.file(&key, name, &[]).await;
    }
    let old = "UPDATE current SET last_modified_ms = 0 WHERE key = 'b'";
    l.in_bucket(B, old).await;
    let size = b"content".len() as u64;
    let could_go = [("versions", 2 * size), ("old", size)].map(|(what, bytes)| S3Spare {
        bucket: B.into(),
        what: what.into(),
        bytes,
    });
    assert_eq!(spare(&owner, false, Some(B)).unwrap(), could_go);
    for disk in [true, false] {
        assert_eq!(spare(&l.admin, disk, None).unwrap(), could_go);
    }
}
