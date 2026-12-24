//! Who may do what, and why, against an instance that runs.

use std::collections::BTreeMap;

use tentaflow_protocol::s3::{S3Right, S3SharedBucket};
use tentaflow_s3::sign::Unsigned;

use super::live::{why, Live};
use super::tests::{host, their_bucket};
use super::*;

const B: &str = "wyniki";
const DATA: [&str; 2] = ["s3.read", "s3.write"];

impl Live {
    fn rights(
        &self,
        asks: &str,
        subject: (&str, &str),
    ) -> Result<BTreeMap<String, S3Right>, ProtocolError> {
        let asked = self.ask(
            asks,
            S3Payload::BucketRightsRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                subject_type: subject.0.into(),
                subject_id: subject.1.into(),
            },
        )?;
        match asked {
            S3Payload::BucketRightsResponse { rights, .. } => {
                Ok(rights.into_iter().map(|r| (r.action.clone(), r)).collect())
            }
            other => panic!("{other:?}"),
        }
    }

    fn shared(&self, user: &str) -> Vec<S3SharedBucket> {
        let asked = self.ask(
            user,
            S3Payload::SharedBucketListRequest {
                instance_id: self.inst.clone(),
                person: None,
            },
        );
        match asked.unwrap() {
            S3Payload::SharedBucketListResponse { buckets, .. } => buckets,
            other => panic!("{other:?}"),
        }
    }
}

fn statement(effect: &str, who: &str, action: &str, resource: &str, condition: &str) -> String {
    format!(
        r#"{{"Effect":"{effect}","Principal":{who},"Action":{action},
            "Resource":"arn:aws:s3:::{resource}"{condition}}}"#
    )
}

/// The answer to "what may they do" is what the S3 API then lets them do, in
/// the bucket and in each folder the answer names; and it says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_rights_told_are_the_rights_the_s3_api_gives() {
    let l = Live::start("told");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    l.bucket(B, &owner, true).await;
    let group = repository::create_group(&l.state.db, "lekarze", "").unwrap();
    let reader = l.user("reader", &DATA);
    let in_group = l.user("in-group", &DATA);
    let denied = l.user("denied", &DATA);
    let by_policy = l.user("by-policy", &DATA);
    let no_role = l.user("no-role", &["s3.read"]);
    let nobody = l.user("nobody", &DATA);
    l.acl(B, ("user", &reader), "read", "allow");
    for u in [&in_group, &denied] {
        repository::add_user_to_group(&l.state.db, &group, u).unwrap();
    }
    for action in ["read", "write"] {
        l.acl(B, ("group", &group), action, "allow");
        l.acl(B, ("user", &denied), action, "deny");
        l.acl(B, ("user", &no_role), action, "allow");
    }
    let policy_user = r#"{"AWS":"arn:aws:iam::org-1:user/by-policy"}"#;
    let policy = [
        statement(
            "Allow",
            policy_user,
            r#""s3:ListBucket""#,
            B,
            r#","Condition":{"StringLike":{"s3:prefix":"eksport/*"}}"#,
        ),
        statement(
            "Allow",
            policy_user,
            r#""s3:GetObject""#,
            &format!("{B}/eksport/*"),
            "",
        ),
        statement(
            "Deny",
            r#""*""#,
            r#""s3:PutObject""#,
            &format!("{B}/zamkniete/*"),
            "",
        ),
    ]
    .join(",");
    let policy = format!(r#"{{"Version":"2012-10-17","Statement":[{policy}]}}"#);
    l.run()
        .engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();
    let owner_key = l.key(&owner);
    for folder in ["a", "eksport", "zamkniete"] {
        let key = format!("{folder}/f");
        let call = Unsigned {
            method: "PUT",
            bucket: B,
            key: Some(&key),
            ..Default::default()
        };
        assert_eq!(
            l.s3(&owner_key, call, b"x").await.ok(),
            folder != "zamkniete",
            "{folder}"
        );
    }

    type Told<'a> = (bool, &'a str, &'a [&'a str], &'a [&'a str]);
    let people: [(&str, &String, Told, Told); 7] = [
        (
            "owner",
            &owner,
            (true, "owner", &[], &[]),
            (true, "owner", &[], &["zamkniete/"]),
        ),
        (
            "reader",
            &reader,
            (true, "acl", &[], &[]),
            (false, "no_grant", &[], &[]),
        ),
        (
            "in group",
            &in_group,
            (true, "acl", &[], &[]),
            (true, "acl", &[], &["zamkniete/"]),
        ),
        (
            "denied",
            &denied,
            (false, "acl_deny", &[], &[]),
            (false, "acl_deny", &[], &[]),
        ),
        (
            "by policy",
            &by_policy,
            (false, "no_grant", &["eksport/"], &[]),
            (false, "no_grant", &[], &[]),
        ),
        (
            "no role",
            &no_role,
            (true, "acl", &[], &[]),
            (false, "role", &[], &[]),
        ),
        (
            "nobody",
            &nobody,
            (false, "no_grant", &[], &[]),
            (false, "no_grant", &[], &[]),
        ),
    ];
    for (name, user, read, write) in people {
        let told = l.rights(user, ("me", "")).unwrap();
        // Whoever administers the bucket is told the same about them.
        assert_eq!(l.rights(&owner, ("user", user)).unwrap(), told, "{name}");
        for (action, want) in [("read", read), ("write", write)] {
            let r = &told[action];
            assert_eq!(
                (r.allowed, r.reason.code.as_str()),
                (want.0, want.1),
                "{name} {action}: {r:?}"
            );
            assert_eq!(r.folders, want.2, "{name} {action}");
            assert_eq!(r.except, want.3, "{name} {action}");
        }
        // And it is what happens.
        let key = l.key(user);
        for folder in ["a/", "eksport/", "zamkniete/"] {
            let here = |r: &S3Right| {
                r.folders.iter().any(|f| f == folder)
                    || (r.allowed && !r.except.iter().any(|f| f == folder))
            };
            let file = format!("{folder}f");
            let prefix = [
                ("list-type".to_string(), "2".to_string()),
                ("prefix".into(), folder.into()),
            ];
            let list = Unsigned {
                method: "GET",
                bucket: B,
                query: prefix.to_vec(),
                ..Default::default()
            };
            let listed = l.s3(&key, list, b"").await.status;
            assert_eq!(
                listed == 200,
                here(&told["read"]),
                "{name} {folder}: {listed}"
            );
            for (method, action) in [("GET", "read"), ("PUT", "write")] {
                let call = Unsigned {
                    method,
                    bucket: B,
                    key: Some(&file),
                    ..Default::default()
                };
                let body: &[u8] = if method == "PUT" { b"x" } else { b"" };
                let got = l.s3(&key, call, body).await.status;
                // A folder nobody could write to holds nothing to read.
                let passed = got == 200 || (method == "GET" && got == 404);
                assert_eq!(passed, here(&told[action]), "{name} {method} {file}: {got}");
            }
        }
    }

    // The data catalogue names the bucket only to who may read one of the files it asks about,
    // and tells which of them those are.
    let bucket_id = l.row(B).bucket_id;
    let known = |user: &str, keys: &[&str]| known_files(&l.ctx(user), &bucket_id, keys).unwrap();
    let files = ["a/f", "eksport/f"];
    let named = |readable: [bool; 2]| Some((B.to_string(), readable.to_vec()));
    assert_eq!(known(&reader, &files), named([true, true]));
    assert_eq!(known(&by_policy, &files), named([false, true]));
    assert_eq!(known(&by_policy, &files[..1]), None);
    assert_eq!(known(&nobody, &files), None);
    assert_eq!(known_files(&l.ctx(&reader), "gone", &files).unwrap(), None);

    // The reasons carry what the sentence needs.
    let in_group = l.rights(&in_group, ("me", "")).unwrap();
    assert_eq!(in_group["read"].reason.params["via"], "group");
    assert_eq!(in_group["read"].reason.params["group"], "lekarze");
    assert_eq!(in_group["settings"].reason.params["permission"], "s3.keys");
    let own = l.rights(&owner, ("me", "")).unwrap();
    assert!(own["settings"].allowed && own["remove_legal_hold"].allowed);
    assert!(own["purge"].allowed && own["protect"].allowed);
    let bypass = &own["bypass_governance"];
    assert!(!bypass.allowed && !own["delete_compliance"].allowed);
    assert_eq!(
        (
            bypass.reason.code.as_str(),
            bypass.reason.params["permission"].as_str()
        ),
        ("role", "s3.admin")
    );
    // Somebody else's rights are the administrators' business, and whoever is
    // not one is not told whether the bucket is there.
    assert_eq!(why(l.rights(&nobody, ("user", &owner))), "role");
    let keyed = l.user("keyed", &["s3.read", "s3.keys"]);
    assert_eq!(why(l.rights(&keyed, ("user", &owner))), "not_administrator");

    // A disabled key keeps its rights and is told not to work.
    let (akid, _) = l.key(&reader);
    let usable = || {
        let asked = l.ask(
            &reader,
            S3Payload::BucketRightsRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                subject_type: "key".into(),
                subject_id: akid.clone(),
            },
        );
        match asked.unwrap() {
            S3Payload::BucketRightsResponse { usable, rights, .. } => {
                assert!(rights[0].allowed);
                usable
            }
            other => panic!("{other:?}"),
        }
    };
    assert!(usable());
    repo::s3_key_set_status(&l.state.db, &akid, false, true, None, None).unwrap();
    assert!(!usable());
}

/// A person sees their own buckets and those shared with them in any way,
/// with what they may do there; no others, nor of another organization.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_sees_the_buckets_shared_with_them() {
    let l = Live::start("shared");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    let group = repository::create_group(&l.state.db, "analitycy", "").unwrap();
    repository::add_user_to_group(&l.state.db, &group, &reader).unwrap();
    for name in ["by-acl", "by-group", "by-policy", "closed", "foreign"] {
        l.bucket(name, &owner, false).await;
    }
    l.bucket("own", &reader, false).await;
    l.acl("by-acl", ("user", &reader), "read", "allow");
    l.acl("by-group", ("group", &group), "read", "allow");
    l.acl("foreign", ("user", &reader), "read", "allow");
    let policy = statement(
        "Allow",
        r#"{"AWS":"arn:aws:iam::org-1:user/reader"}"#,
        r#"["s3:ListBucket","s3:GetObject"]"#,
        "by-policy",
        "",
    )
    .replace(
        r#""arn:aws:s3:::by-policy""#,
        r#"["arn:aws:s3:::by-policy","arn:aws:s3:::by-policy/gold/*"]"#,
    );
    let policy = format!(r#"{{"Version":"2012-10-17","Statement":[{policy}]}}"#);
    l.run()
        .engine
        .put_bucket_policy("by-policy", Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES ('org-2', 'org-2', 'org-2', datetime('now')); \
             UPDATE s3_buckets SET org_id = 'org-2' WHERE bucket = 'foreign';",
        )
        .unwrap();
    let seen = l.shared(&reader);
    let names: Vec<&str> = seen.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["by-acl", "by-group", "by-policy", "own"]);
    let by = |name: &str| seen.iter().find(|b| b.name == name).unwrap();
    assert!(by("own").mine && by("own").read.allowed);
    assert_eq!(by("by-acl").owner_name.as_deref(), Some("owner"));
    assert!(by("by-acl").read.allowed && !by("by-acl").write.allowed);
    let gold = &by("by-policy").read;
    assert_eq!(
        (gold.allowed, gold.folders.as_slice()),
        (false, ["gold/".to_string()].as_slice())
    );
    assert_eq!(
        l.shared(&l.admin.clone()).len(),
        0,
        "administering is not using"
    );
}

/// Who writes in one folder deletes files there, and is told that versions
/// and locks are not theirs, in that folder either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_right_to_one_folder_is_told_action_by_action() {
    let l = Live::start("folder");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let writer = l.user("writer", &DATA);
    l.bucket(B, &owner, true).await;
    let key = l.key(&owner);
    for name in ["a/f", "b/f"] {
        l.file(&key, name, &[]).await;
    }
    let rule = super::objects_tests::folder_rule("writer", "a/", "write");
    l.run()
        .engine
        .put_bucket_policy(B, Some(&l.policy_text(&rule)), Some(&l.principal(&owner)))
        .await
        .unwrap();
    let told = l.rights(&writer, ("me", "")).unwrap();
    for (action, folders) in [
        ("read", &["a/"][..]),
        ("write", &["a/"]),
        ("delete", &["a/"]),
        ("purge", &[]),
        ("protect", &[]),
        ("settings", &[]),
    ] {
        let r = &told[action];
        assert!(!r.allowed, "{action}: {r:?}");
        assert_eq!(r.folders, folders, "{action}");
    }
    // One request with files of both folders: each has its own answer.
    let done = l.delete(&writer, &["a/f", "b/f"], false, vec![]).unwrap();
    let codes: Vec<_> = done
        .iter()
        .map(|r| (r.key.as_str(), r.error.as_ref().map(|e| e.code.as_str())))
        .collect();
    assert_eq!(codes, [("a/f", None), ("b/f", Some("access_denied"))]);
    assert_eq!(
        why(l.delete(&writer, &["b/f"], false, vec![])),
        "access_denied"
    );
    assert!(l.restore(&writer, "a/f", None).unwrap().is_some());
    assert_eq!(why(l.restore(&writer, "b/f", None)), "access_denied");
    let purge = l.purge(&writer, "a/f", &[], false, Some("f"), None);
    assert_eq!(why(purge), "access_denied");
}

/// The list tells of each bucket what the node that keeps it knows, names the
/// nodes that are away, and shows the limits to administrators only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_list_of_buckets_tells_size_kind_and_limits() {
    let l = Live::start("list");
    let admin = l.admin.clone();
    l.grant(&admin, "s3.read");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    let keeper = l.user("keeper", &["s3.read", "s3.keys"]);
    let make = S3Payload::SpaceCreateRequest {
        instance_id: l.inst.clone(),
        spec: S3SpaceSpec {
            template: "dicom".into(),
            name: B.into(),
            project_id: None,
            quota_bytes: Some(1 << 30),
            group_id: None,
            owner_access_key_id: None,
            node_id: None,
            object_lock: false,
            default_retention: None,
        },
    };
    l.ask(&admin, make).unwrap();
    l.bucket("zwykly", &owner, false).await;
    for (who, action) in [(&reader, "read"), (&keeper, "read"), (&keeper, "admin")] {
        l.acl(B, ("user", who), action, "allow");
    }
    l.acl(B, ("user", &owner), "write", "allow");
    let key = l.key(&owner);
    for _ in 0..2 {
        l.file(&key, "f", &[]).await;
    }
    let list = |who: &str| {
        let asked = l.ask(
            who,
            S3Payload::BucketListRequest {
                instance_id: l.inst.clone(),
            },
        );
        match asked.unwrap() {
            S3Payload::BucketListResponse { buckets, away, .. } => (
                buckets
                    .into_iter()
                    .map(|b| (b.name.clone(), b))
                    .collect::<BTreeMap<_, _>>(),
                away.into_iter().map(|n| n.node_id).collect::<Vec<_>>(),
            ),
            other => panic!("{other:?}"),
        }
    };
    let used = |bytes, objects| Some(tentaflow_protocol::s3::S3Usage { bytes, objects });
    let (seen, away) = list(&admin);
    let b = &seen[B];
    // Everybody sees one file; both versions count toward the limit.
    assert_eq!((b.objects, b.bytes), (Some(1), Some(7)));
    assert_eq!(b.used, used(14, 2));
    assert_eq!(b.template.as_deref(), Some("dicom"));
    assert_eq!((seen["zwykly"].template.as_deref(), seen.len()), (None, 2));
    assert!(b.unreadable.is_none() && away.is_empty());
    assert_eq!(list(&owner).0.keys().collect::<Vec<_>>(), ["zwykly"]);

    let shared = |who: &str| {
        let mut all = l.shared(who);
        all.retain(|b| b.name == B);
        all.remove(0)
    };
    let (r, k) = (shared(&reader), shared(&keeper));
    assert_eq!(
        [&r.template, &k.template].map(|t| t.as_deref()),
        [Some("dicom"); 2]
    );
    assert_eq!(r.admin, None, "a reader is told of the kind only");
    let a = k.admin.unwrap();
    assert_eq!((a.quota.bytes, a.quota.objects), (Some(1 << 30), None));
    assert_eq!((a.used, a.project_id), (used(14, 2), None));

    let hosts = || {
        let asked = l.ask(
            &admin,
            S3Payload::HostListRequest {
                instance_id: l.inst.clone(),
            },
        );
        match asked.unwrap() {
            S3Payload::HostListResponse { hosts, .. } => hosts
                .into_iter()
                .map(|h| (h.local, h.free_bytes.is_some_and(|b| b > 0)))
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(hosts(), [(true, true)]);

    // A policy that does not read is named, and the bucket still listed.
    l.in_bucket(B, "UPDATE bucket_config SET policy = '{broken'")
        .await;
    let (seen, _) = list(&admin);
    assert_eq!(seen[B].unreadable.as_deref(), Some("policy"));
    assert_eq!(seen[B].bytes, Some(7));

    // A node that is away, and a bucket of another organization.
    host(&l.state, &l.inst, "node-x");
    their_bucket(&l.state, &l.inst);
    let (seen, away) = list(&admin);
    assert_eq!(away, ["node-x"]);
    let b = &seen["theirs"];
    assert_eq!((b.bytes, b.used, &b.unreadable), (None, None, &None));
    assert_eq!(seen[B].bytes, Some(7), "the others are told of as before");
    let mut both = hosts();
    both.sort();
    assert_eq!(both, [(false, false), (true, true)]);
    l.state
        .db
        .write()
        .unwrap()
        .execute_batch(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES ('org-2', 'org-2', 'org-2', datetime('now')); \
             UPDATE s3_buckets SET org_id = 'org-2' WHERE bucket IN ('theirs', 'zwykly');",
        )
        .unwrap();
    let (seen, away) = list(&admin);
    assert_eq!(seen.keys().collect::<Vec<_>>(), [B]);
    assert!(away.is_empty(), "a node of another organization is named");
}

/// What a key may do in all buckets: its scope, its rights and the person
/// behind it, as the S3 API weighs them. The caller's own keys, or any for an
/// administrator.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_rights_of_a_key_in_every_bucket() {
    let l = Live::start("keyrights");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let other = l.user("other", &DATA);
    for name in ["bronze", "fhir", "gold"] {
        l.bucket(name, &owner, false).await;
    }
    let scope = tentaflow_protocol::s3::S3KeyScope {
        prefixes: vec!["fhir/".into(), "bronze/his/".into()],
        ..Default::default()
    };
    let spec = tentaflow_protocol::s3::S3KeySpec {
        kind: "user".into(),
        name: "etl".into(),
        project_id: None,
        scope,
        expires_at_ms: None,
    };
    let (row, _) = keys::create(
        &l.state.db,
        &l.state.settings_cipher,
        &l.inst,
        "org-1",
        &spec,
        &[],
        Some(&owner),
        &owner,
        None,
    )
    .unwrap();
    let ask = |user: &str| {
        l.ask(
            user,
            S3Payload::KeyRightsRequest {
                instance_id: l.inst.clone(),
                access_key_ids: vec![row.access_key_id.clone()],
            },
        )
    };
    let S3Payload::KeyRightsResponse { keys, .. } = ask(&owner).unwrap() else {
        panic!()
    };
    let told: Vec<_> = keys[0]
        .buckets
        .iter()
        .map(|b| (b.bucket.as_str(), b.write.allowed, b.write.folders.clone()))
        .collect();
    assert_eq!(
        told,
        [
            ("bronze", false, vec!["his/".to_string()]),
            ("fhir", true, vec![])
        ]
    );
    assert_eq!(keys[0].buckets[0].read.reason.code, "key_scope");
    assert_eq!(keys[0].last_used_at_ms, None);
    l.state
        .db
        .write()
        .unwrap()
        .execute("UPDATE s3_access_keys SET last_used_at = 7", [])
        .unwrap();
    let S3Payload::KeyRightsResponse { keys, .. } = ask(&owner).unwrap() else {
        panic!()
    };
    assert_eq!(keys[0].last_used_at_ms, Some(7));
    assert!(ask(&l.admin.clone()).is_ok());
    assert_eq!(why(ask(&other)), "role");
}

/// Nobody may use a bucket whose settings no longer read. The lists of a
/// person and of a key leave it out and still tell of the other buckets of
/// its node.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bucket_whose_settings_do_not_read_leaves_the_others_listed() {
    let l = Live::start("unreadable");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    for name in ["broken", "intact"] {
        l.bucket(name, &owner, false).await;
        l.acl(name, ("user", &reader), "read", "allow");
    }
    let (key, _) = l.key(&owner);
    let key_buckets = || {
        let asked = l.ask(
            &owner,
            S3Payload::KeyRightsRequest {
                instance_id: l.inst.clone(),
                access_key_ids: vec![key.clone()],
            },
        );
        let S3Payload::KeyRightsResponse { keys, .. } = asked.unwrap() else {
            panic!()
        };
        keys[0]
            .buckets
            .iter()
            .map(|b| b.bucket.clone())
            .collect::<Vec<_>>()
    };
    let shared = |user: &str| {
        l.shared(user)
            .into_iter()
            .map(|b| b.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(shared(&reader), ["broken", "intact"]);
    assert_eq!(key_buckets(), ["broken", "intact"]);

    l.in_bucket("broken", "UPDATE bucket_config SET policy = '{broken'")
        .await;
    assert_eq!(shared(&reader), ["intact"]);
    assert_eq!(shared(&owner), ["intact"]);
    assert_eq!(key_buckets(), ["intact"]);
}

/// A reader may know how to connect and which certificate to trust, and
/// nothing else of the node; the file's private key stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_is_told_how_to_connect() {
    let l = Live::start("connect");
    let reader = l.user("reader", &["s3.read"]);
    let stranger = l.user("stranger", &[]);
    let overview = || S3Payload::InstanceOverviewRequest {
        instance_id: l.inst.clone(),
    };
    let cert = |node: Option<String>| S3Payload::CertificateGetRequest {
        instance_id: l.inst.clone(),
        node_id: node,
    };
    let S3Payload::InstanceOverviewResponse {
        addresses,
        administers,
        ..
    } = l.ask(&reader, overview()).unwrap()
    else {
        panic!()
    };
    assert_eq!(addresses.len(), 1);
    assert!(!administers, "a reader is not sent for the list of nodes");
    assert!(addresses[0].running && addresses[0].url.starts_with("https://"));
    let S3Payload::CertificateGetResponse {
        pem,
        sha256,
        not_after_ms,
        ..
    } = l.ask(&reader, cert(None)).unwrap()
    else {
        panic!()
    };
    assert!(pem.starts_with("-----BEGIN CERTIFICATE-----") && !pem.contains("PRIVATE KEY"));
    assert_eq!(sha256.len(), 64);
    assert!(not_after_ms > chrono::Utc::now().timestamp_millis());
    // A client that trusts exactly it connects.
    let trusting = reqwest::Client::builder()
        .tls_certs_only([reqwest::Certificate::from_pem(pem.as_bytes()).unwrap()])
        .no_proxy()
        .build()
        .unwrap();
    let url = format!("{}/", addresses[0].url.replace("[::1]", "localhost"));
    assert_eq!(trusting.get(url).send().await.unwrap().status(), 403);
    assert_eq!(
        why(l.ask(&reader, cert(Some("node-x".into())))),
        "no_such_node"
    );
    for p in [overview(), cert(None)] {
        assert_eq!(why(l.ask(&stranger, p)), "role");
    }
}

/// A node that does not answer is named to whoever knows a bucket on it; to
/// others the list only says it may be incomplete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_absent_node_is_named_in_the_answer() {
    let l = Live::start("away");
    let reader = l.user("reader", &["s3.read"]);
    host(&l.state, &l.inst, "node-x");
    their_bucket(&l.state, &l.inst);
    let ask = || {
        let asked = l.ask(
            &reader,
            S3Payload::SharedBucketListRequest {
                instance_id: l.inst.clone(),
                person: None,
            },
        );
        match asked.unwrap() {
            S3Payload::SharedBucketListResponse {
                buckets,
                away,
                incomplete,
                ..
            } => {
                assert!(buckets.is_empty());
                let away: Vec<String> = away.into_iter().map(|n| n.node_id).collect();
                (away, incomplete)
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(ask(), (vec![], true));
    let known = || known_files(&l.ctx(&reader), "id-1", &["a/f"]).unwrap();
    assert_eq!(known(), None);
    l.acl("theirs", ("user", &reader), "read", "allow");
    assert_eq!(ask(), (vec!["node-x".to_string()], false));
    // Which of its files they may read is known there, not here.
    assert_eq!(known(), Some(("theirs".to_string(), vec![false])));
    let (_, _, open) = l.openable(&l.ctx(&reader), "id-1", "a/f", &["w".to_string()]);
    assert!(open.is_empty(), "no answer from there is no permission");
    let rights = l.ask(
        &reader,
        S3Payload::BucketRightsRequest {
            instance_id: l.inst.clone(),
            bucket: "theirs".into(),
            subject_type: "me".into(),
            subject_id: String::new(),
        },
    );
    let reason = rights.unwrap_err().reason.unwrap();
    assert_eq!(
        (reason.code.as_str(), reason.params["node"].as_str()),
        ("node_unreachable", "node-x")
    );
}

/// Regression: whoever opened a link to a bucket of somebody else was told so
/// on the screen and the log said nothing of it, and a refused deletion did
/// not say of which file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refusal_names_the_bucket_or_the_file() {
    let l = Live::start("refused");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    let stranger = l.user("stranger", &["s3.read"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let refused = || {
        crate::audit::repeats::flush_for(&l.state.db);
        let said = |(_, resource, details): (String, String, String)| {
            let details: serde_json::Value = serde_json::from_str(&details).unwrap();
            let operation = details["operation"].as_str().unwrap_or_default();
            (resource, operation.to_string())
        };
        let all = l.audit("access.denied").into_iter().map(said);
        // What the S3 service refused by itself has no request of the console.
        all.filter(|(_, operation)| !operation.is_empty())
            .collect::<Vec<_>>()
    };
    for allowed in [&owner, &reader, &l.admin] {
        l.rights(allowed, ("me", "")).unwrap();
    }
    l.rights(&l.admin, ("user", &stranger)).unwrap();
    assert_eq!(refused(), []);
    l.rights(&stranger, ("me", "")).unwrap();
    let rights = "S3BucketRightsRequest".to_string();
    assert_eq!(refused(), [(format!("s3_bucket:{B}"), rights)]);

    let delete = MessageBody::S3Body(S3Payload::ObjectDeleteRequest {
        instance_id: l.inst.clone(),
        bucket: B.into(),
        keys: vec!["opisy/rtg.csv".into()],
        permanent: false,
        expected: vec![],
    });
    let (answer, _) = crate::dispatch::dispatch(&delete, &l.signed_in(&reader)).await;
    match answer {
        MessageBody::Error(error) => assert_eq!(error.code, ProtocolErrorCode::PolicyDenied),
        other => panic!("{other:?}"),
    }
    let last = refused().pop().unwrap();
    assert_eq!(
        last,
        (
            format!("s3_object:{B}/opisy/rtg.csv"),
            "S3ObjectDeleteRequest".to_string()
        )
    );
}
