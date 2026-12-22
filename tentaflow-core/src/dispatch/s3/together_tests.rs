//! Two people at work in the same bucket: what one of them decided on does
//! not fall on what the other has made of it since.

use std::time::Duration;

use tentaflow_protocol::s3::{S3CleanupRule, S3CorsRule, S3ExpectedFile, S3Pair, S3QuotaLimits};

use super::live::{why, Live};
use super::objects_tests::{call, iso, now, Gone, B};
use super::*;

/// Ewa owns the bucket, Jan writes in it; both see the same files.
async fn two(name: &str) -> (Live, String, String, (String, String)) {
    let l = Live::start(name);
    let ewa = l.user("ewa", &["s3.read", "s3.write", "s3.admin", "s3.keys"]);
    let jan = l.user("jan", &["s3.read", "s3.write", "s3.keys"]);
    l.bucket(B, &ewa, true).await;
    for action in ["read", "write", "admin"] {
        l.acl(B, ("user", &jan), action, "allow");
    }
    let key = l.key(&ewa);
    (l, ewa, jan, key)
}

impl Live {
    async fn text(&self, key: &(String, String), name: &str) -> String {
        let got = self.s3(key, call("GET", B, name, &[], &[]), b"").await;
        assert!(got.ok(), "{name}: {got:?}");
        String::from_utf8(got.body).unwrap()
    }

    fn etag(&self, user: &str, name: &str) -> String {
        self.head(user, name, None).unwrap().entry.etag
    }
}

fn only_new(p: &mut S3Payload) {
    if let S3Payload::ObjectPresignRequest { only_new, .. } = p {
        *only_new = true;
    }
}

fn in_place_of(etag: &str) -> impl FnOnce(&mut S3Payload) + '_ {
    move |p| {
        if let S3Payload::ObjectPresignRequest { expected_etag, .. } = p {
            *expected_etag = Some(etag.into());
        }
    }
}

/// Both upload under one name, in one piece or in parts: the link of the
/// second writes nothing over the file of the first, whether there was none
/// when it was made or another one, and cannot be used without its condition.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_upload_replaces_only_the_file_that_was_seen() {
    let (l, ewa, jan, key) = two("uploads").await;
    let links = |etag: Option<&str>| {
        [&ewa, &jan].map(|who| {
            let link = match etag {
                None => l.link(who, "d/f", "upload", only_new),
                Some(e) => l.link(who, "d/f", "upload", in_place_of(e)),
            };
            link.unwrap().remove(0)
        })
    };
    let refused = |got: &super::live::Got| {
        let body = String::from_utf8_lossy(&got.body).into_owned();
        assert_eq!(got.status, 412, "{body}");
        assert!(body.contains("PreconditionFailed"), "{body}");
    };

    let [first, second] = links(None);
    let h = &first.headers[0];
    assert_eq!((h.name.as_str(), h.value.as_str()), ("if-none-match", "*"));
    // Without the condition it is not the request that was signed.
    let bare = l.http("PUT", second.url.expose(), &[], b"bare").await;
    assert_eq!(bare.status, 403, "{bare:?}");
    assert!(l.follow(&first, b"ewa 1").await.ok());
    refused(&l.follow(&second, b"jan 1").await);
    assert_eq!(l.text(&key, "d/f").await, "ewa 1");

    let seen = l.etag(&jan, "d/f");
    let [first, second] = links(Some(&seen));
    assert_eq!(first.headers[0].value, format!("\"{seen}\""));
    let bare = l.http("PUT", second.url.expose(), &[], b"bare").await;
    assert_eq!(bare.status, 403, "{bare:?}");
    assert!(l.follow(&second, b"jan 2").await.ok());
    refused(&l.follow(&first, b"ewa 2").await);
    assert_eq!(l.text(&key, "d/f").await, "jan 2");
    // With its quotes it is the same.
    let quoted = format!("\"{}\"", l.etag(&ewa, "d/f"));
    let [first, _] = links(Some(&quoted));
    assert!(l.follow(&first, b"ewa 3").await.ok());
    // Nothing to replace any more.
    let [first, _] = links(Some(&l.etag(&ewa, "d/f")));
    l.delete(&jan, &["d/f"], false, vec![]).unwrap();
    assert_eq!(l.follow(&first, b"ewa 4").await.status, 404);

    // In parts the last request decides, where the file appears.
    let parts = |etag: Option<String>| {
        let (l, jan) = (&l, &jan);
        async move {
            let last = |p: &mut S3Payload| match &etag {
                None => only_new(p),
                Some(e) => in_place_of(e)(p),
            };
            l.links_in_parts(jan, "d/p", b"jan", last).await.unwrap()
        }
    };
    assert!(parts(None).await.ok());
    refused(&parts(None).await);
    let seen = l.etag(&jan, "d/p");
    l.file(&key, "d/p", &[]).await;
    refused(&parts(Some(seen)).await);
    assert_eq!(l.text(&key, "d/p").await, "content");
    assert!(parts(Some(l.etag(&jan, "d/p"))).await.ok());

    // Only the requests that put a file under its name take a condition, and
    // only one of the two.
    let wrong = |op: &str, change: &dyn Fn(&mut S3Payload)| {
        let e = l.link(&ewa, "d/p", op, |p| change(p)).unwrap_err();
        let r = e.reason.unwrap();
        (r.code, r.params["field"].clone())
    };
    let field = |f: &str| ("invalid".to_string(), f.to_string());
    assert_eq!(wrong("download", &|p| only_new(p)), field("only_new"));
    assert_eq!(wrong("upload_start", &|p| only_new(p)), field("only_new"));
    for op in ["download", "upload_start"] {
        assert_eq!(wrong(op, &|p| in_place_of("e")(p)), field("expected_etag"));
    }
    let both = |p: &mut S3Payload| {
        only_new(p);
        in_place_of("e")(p);
    };
    assert_eq!(wrong("upload", &both), field("expected_etag"));
    for etag in ["", "a\"b", "a\r\nx: y"] {
        assert_eq!(
            wrong("upload", &|p| in_place_of(etag)(p)),
            field("expected_etag")
        );
    }
}

/// Jan replaces a file while Ewa decides to delete it: his stays, the others
/// she chose go. The same where a deletion is for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_replaced_meanwhile_is_not_deleted() {
    let (l, ewa, jan, key) = two("deletes").await;
    let saw = |name: &str| {
        let e = l.head(&ewa, name, None).unwrap().entry;
        S3ExpectedFile {
            key: name.into(),
            version_id: Some(e.version_id),
            etag: Some(e.etag),
        }
    };
    let only_etag = |f: &S3ExpectedFile| S3ExpectedFile {
        version_id: None,
        ..f.clone()
    };
    let only_version = |f: &S3ExpectedFile| S3ExpectedFile {
        etag: None,
        ..f.clone()
    };
    for name in ["a", "b", "c", "d"] {
        l.file(&key, name, &[]).await;
    }
    let seen = ["a", "b", "c"].map(saw);
    let his = l.key(&jan);
    let put = |name: &'static str, body: &'static [u8]| {
        let (l, his) = (&l, &his);
        async move {
            let got = l.s3(his, call("PUT", B, name, &[], &[]), body).await;
            assert!(got.ok(), "{got:?}");
        }
    };
    // `a` with other contents, `b` with the same once more.
    put("a", b"jan").await;
    put("b", b"content").await;
    let results = |keys: &[&str], expected: Vec<S3ExpectedFile>| -> Vec<(String, Option<String>)> {
        let done = l.delete(&ewa, keys, false, expected).unwrap();
        done.into_iter()
            .map(|r| (r.key, r.error.map(|e| e.code)))
            .collect()
    };
    let changed = |name: &str| (name.to_string(), Some("object_changed".to_string()));
    let gone = |name: &str| (name.to_string(), None);
    assert_eq!(
        results(&["a", "b", "c", "d"], seen.to_vec()),
        [changed("a"), changed("b"), gone("c"), gone("d")]
    );
    assert_eq!(l.text(&key, "a").await, "jan");
    assert_eq!(results(&["a"], vec![only_etag(&seen[0])]), [changed("a")]);
    assert_eq!(
        results(&["b"], vec![only_version(&seen[1])]),
        [changed("b")]
    );
    // Of `b` only the contents were looked at: they are the same.
    assert_eq!(results(&["b"], vec![only_etag(&seen[1])]), [gone("b")]);
    // Deleted already, by somebody else.
    assert_eq!(results(&["c"], vec![seen[2].clone()]), [changed("c")]);
    assert_eq!(l.versions(&ewa, "c").len(), 2);

    let unknown = |expected: Vec<S3ExpectedFile>| why(l.delete(&ewa, &["a"], false, expected));
    assert_eq!(unknown(vec![seen[2].clone()]), "invalid");
    assert_eq!(unknown(vec![seen[0].clone(), seen[0].clone()]), "invalid");
    let nothing = S3ExpectedFile {
        key: "a".into(),
        ..Default::default()
    };
    assert_eq!(unknown(vec![nothing]), "invalid");

    // Without versions a file of the same name is all there is of it.
    l.bucket("plain", &ewa, false).await;
    let put = |body: &'static [u8]| {
        let (l, key) = (&l, &key);
        async move {
            let got = l.s3(key, call("PUT", "plain", "f", &[], &[]), body).await;
            assert!(got.ok(), "{got:?}");
            got.headers["etag"].clone()
        }
    };
    let delete = |etag: &str| {
        let asked = l.ask(
            &ewa,
            S3Payload::ObjectDeleteRequest {
                instance_id: l.inst.clone(),
                bucket: "plain".into(),
                keys: vec!["f".into()],
                permanent: true,
                expected: vec![S3ExpectedFile {
                    key: "f".into(),
                    version_id: None,
                    etag: Some(etag.into()),
                }],
            },
        );
        match asked.unwrap() {
            S3Payload::ObjectDeleteResponse { results, .. } => {
                results[0].error.clone().map(|e| e.code)
            }
            other => panic!("{other:?}"),
        }
    };
    let there = || async {
        let got = l.s3(&key, call("HEAD", "plain", "f", &[], &[]), b"").await;
        got.ok()
    };
    let first = put(b"one").await;
    let second = put(b"two").await;
    assert_eq!(delete(&first).as_deref(), Some("object_changed"));
    assert!(there().await);
    assert_eq!(delete(&second), None);
    assert!(!there().await);
}

/// Ewa confirms the deletion of the versions she was told of; one that Jan
/// wrote since is not deleted with them, and neither are they.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_takes_only_the_versions_that_were_counted() {
    let (l, ewa, jan, key) = two("plans").await;
    let count = |versions: &[&str]| {
        let told = l.purge(&ewa, "d/f", versions, false, None, None);
        told.unwrap().plan.unwrap()
    };
    let purge = |versions: &[&str], plan: &str| {
        l.purge(&ewa, "d/f", versions, false, Some("f"), Some(plan))
    };
    let first = l.file(&key, "d/f", &[]).await;
    l.file(&key, "d/f", &[]).await;
    let plan = count(&[]);
    assert_eq!(plan, count(&[]));
    let one = count(&[&first]);
    assert_ne!(plan, one);

    let his = l.key(&jan);
    let got = l.s3(&his, call("PUT", B, "d/f", &[], &[]), b"jan").await;
    assert!(got.ok(), "{got:?}");
    assert_eq!(why(purge(&[], &plan)), "plan_changed");
    assert_eq!(l.text(&key, "d/f").await, "jan");
    assert_eq!(l.versions(&ewa, "d/f").len(), 3);
    assert!(l.audit("s3.object.purge").is_empty());
    let refused = l.audit("s3.object.refused");
    assert!(
        refused.last().unwrap().2.contains("plan_changed"),
        "{refused:?}"
    );
    // The plan of one thing is not the plan of another.
    assert_eq!(why(purge(&[&first], &plan)), "plan_changed");
    let other = l.purge(&ewa, "d/g", &[], false, Some("g"), Some(&plan));
    assert_eq!(why(other), "plan_changed");
    // Of a version that was named, what else the file has changes nothing.
    assert_eq!(purge(&[&first], &one).unwrap().counts(), (1, 0, vec![]));
    assert_eq!(why(purge(&[&first], &one)), "plan_changed");
    // Counted again, the file goes with what is there now, the deletion that
    // hides it too.
    l.delete(&jan, &["d/f"], false, vec![]).unwrap();
    let plan = count(&[]);
    assert_eq!(purge(&[], &plan).unwrap().counts(), (2, 1, vec![]));
    assert_eq!(why(l.version_list(&ewa, "d/f")), "no_such_key");
    // Without a plan it works as it did.
    l.file(&key, "d/f", &[]).await;
    let done = l.purge(&ewa, "d/f", &[], false, Some("f"), None).unwrap();
    assert_eq!(done.counts(), (1, 0, vec![]));
    assert_eq!(done.bytes, 7);
}

/// A purge that takes longer than the console waits can be asked about, by
/// whoever may purge the file, under the name the answer gave it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_that_goes_on_is_asked_about() {
    let (l, ewa, jan, key) = two("works").await;
    let until = iso(now() + 86_400_000);
    let governance = [
        ("x-amz-object-lock-mode", "GOVERNANCE"),
        ("x-amz-object-lock-retain-until-date", until.as_str()),
    ];
    let stays = l.file(&key, "d/f", &governance).await;
    l.file(&key, "d/f", &[]).await;
    l.delete(&ewa, &["d/f"], false, vec![]).unwrap();
    l.file(&key, "d/f", &[]).await;
    let told = l.purge(&ewa, "d/f", &[], false, None, None).unwrap();
    let begin = |within: Duration| {
        objects::purge(
            &l.ctx(&ewa),
            &l.inst,
            B,
            "d/f",
            &[],
            false,
            false,
            "f",
            told.plan.as_deref(),
            within,
        )
        .map(Gone::of)
    };
    let begun = begin(Duration::ZERO).unwrap();
    assert!(!begun.done);
    let work = begun.work.unwrap();
    let status = |user: &str, key: &str, work: &str| {
        let asked = l.ask(
            user,
            S3Payload::ObjectPurgeStatusRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                work: work.into(),
            },
        );
        asked.map(Gone::of)
    };
    let mut now = status(&ewa, "d/f", &work).unwrap();
    for _ in 0..200 {
        if now.done {
            break;
        }
        assert_eq!(now.work.as_deref(), Some(work.as_str()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        now = status(&ewa, "d/f", &work).unwrap();
    }
    assert!(now.done && now.work.is_none());
    let kept = vec![(stays, "retention".to_string())];
    // Two with contents and Jan's earlier deletion between them.
    assert_eq!(now.counts(), (2, 1, kept.clone()));
    assert_eq!((now.removed, now.markers), (told.removed, told.markers));
    assert_eq!(now.counts(), status(&ewa, "d/f", &work).unwrap().counts());

    // Of another file, or a name nobody gave.
    assert_eq!(why(status(&ewa, "d/g", &work)), "work_unknown");
    assert_eq!(why(status(&ewa, "d/f", "w")), "work_unknown");
    // Jan writes here, and may delete versions; somebody who only reads may
    // not, and is told nothing.
    assert!(status(&jan, "d/f", &work).is_ok());
    let reader = l.user("reader", &["s3.read", "s3.write"]);
    l.acl(B, ("user", &reader), "read", "allow");
    assert_eq!(why(status(&reader, "d/f", &work)), "access_denied");

    // The same plan again: there is another set of versions now. Nothing is
    // left of a work that was answered at once.
    assert_eq!(why(begin(Duration::ZERO)), "plan_changed");
    let entries = l.audit("s3.object.purge_done");
    assert_eq!(entries.len(), 1);
    assert!(entries[0].2.contains(r#""markers":1"#), "{entries:?}");
}

/// Who may delete versions but not the file itself cannot hide it first: the
/// version everybody sees goes last, and stays when an older one stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_version_never_comes_into_view() {
    let (l, ewa, _, key) = two("order").await;
    let no_delete = l.policy_text(&format!(
        r#"{{"Effect":"Deny","Principal":"*","Action":"s3:DeleteObject",
             "Resource":"arn:aws:s3:::{B}/*"}}"#
    ));
    let by = l.principal(&ewa);
    let engine = l.run().engine.clone();
    engine
        .put_bucket_policy(B, Some(&no_delete), Some(&by))
        .await
        .unwrap();
    let hold = [("x-amz-object-lock-legal-hold", "ON")];
    let held = l.file(&key, "d/f", &hold).await;
    l.file(&key, "d/f", &[]).await;
    let seen = l.file(&key, "d/f", &[]).await;
    let purge = || {
        let told = l.purge(&ewa, "d/f", &[], false, None, None).unwrap();
        let plan = told.plan.as_deref();
        let done = l.purge(&ewa, "d/f", &[], false, Some("f"), plan);
        assert_eq!(done.unwrap().counts(), told.counts());
        told.counts()
    };
    let kept = vec![
        (held.clone(), "legal_hold".to_string()),
        (seen.clone(), "access_denied".to_string()),
    ];
    assert_eq!(purge(), (1, 0, kept));
    assert_eq!(l.head(&ewa, "d/f", None).unwrap().entry.version_id, seen);
    l.hold(&ewa, "d/f", &held, false, Some("f")).unwrap();
    assert_eq!(purge(), (2, 0, vec![]));
    assert_eq!(why(l.version_list(&ewa, "d/f")), "no_such_key");
}

/// Labels go on the file that was seen, and a version says who wrote it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn labels_stay_on_the_file_that_was_seen() {
    let (l, ewa, jan, key) = two("labels").await;
    let first = l.file(&key, "f", &[]).await;
    let seen = l.etag(&ewa, "f");
    l.tag(&ewa, "f", &[("stan", "nowy")], Some(&seen)).unwrap();
    let his = l.key(&jan);
    let got = l.s3(&his, call("PUT", B, "f", &[], &[]), b"jan").await;
    assert!(got.ok(), "{got:?}");
    let labels = || l.head(&ewa, "f", None).unwrap().tags.unwrap();
    for tags in [&[("stan", "stary")][..], &[]] {
        assert_eq!(why(l.tag(&ewa, "f", tags, Some(&seen))), "object_changed");
        assert_eq!(why(l.tag(&ewa, "f", tags, Some("\""))), "invalid");
    }
    assert!(labels().is_empty());
    let now = l.etag(&ewa, "f");
    l.tag(&ewa, "f", &[("stan", "stary")], Some(&now)).unwrap();
    assert_eq!(labels().len(), 1);

    let by = |v: &tentaflow_protocol::s3::S3ObjectEntry| v.by_name.clone().unwrap();
    let versions = l.versions(&ewa, "f");
    assert_eq!(versions.iter().map(by).collect::<Vec<_>>(), ["jan", "ewa"]);
    assert_eq!(versions[1].version_id, first);
    assert_eq!(by(&l.listed(&ewa, "", "current")[0]), "jan");
    // Ewa deletes it: the version it hides is still his.
    l.delete(&ewa, &["f"], false, vec![]).unwrap();
    let shown = l.listed(&ewa, "", "latest").remove(0);
    assert_eq!(by(&shown), "jan");
    assert_eq!(shown.deleted.unwrap().by_name.as_deref(), Some("ewa"));
    // Written in parts, or brought back as a copy, it has its writer too.
    let got = l.links_in_parts(&jan, "p", b"x", |_| {}).await.unwrap();
    assert!(got.ok(), "{got:?}");
    assert_eq!(by(&l.versions(&ewa, "p")[0]), "jan");
    l.restore(&ewa, "f", Some(&first)).unwrap();
    assert_eq!(by(&l.versions(&ewa, "f")[0]), "ewa");
    // From before it was kept.
    l.in_bucket(B, "UPDATE versions SET written_by = NULL")
        .await;
    assert!(l.versions(&ewa, "f").iter().all(|v| v.by_name.is_none()));
}

/// Each part of the settings that is saved as a whole has its own state: the
/// second to save a part is told that it is another one, and whoever changes
/// a different part is not in the way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_part_of_the_settings_has_its_own_state() {
    let (l, ewa, jan, _) = two("states").await;
    let read = || {
        let asked = l.ask(
            &ewa,
            S3Payload::BucketConfigGetRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
            },
        );
        match asked.unwrap() {
            S3Payload::BucketConfigGetResponse { config, .. } => config,
            other => panic!("{other:?}"),
        }
    };
    let cleanup = |who: &str, days: u32, seen: Option<&str>| {
        l.ask(
            who,
            S3Payload::BucketCleanupSetRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                rules: vec![S3CleanupRule {
                    id: "stare".into(),
                    enabled: true,
                    noncurrent_days: Some(days),
                    ..Default::default()
                }],
                revision: seen.map(str::to_string),
            },
        )
    };
    let cors = |who: &str, page: &str, seen: Option<&str>| {
        l.ask(
            who,
            S3Payload::BucketCorsSetRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                rules: vec![S3CorsRule {
                    id: None,
                    origins: vec![page.into()],
                    methods: vec!["GET".into()],
                    allowed_headers: vec![],
                    expose_headers: vec![],
                    max_age_secs: None,
                }],
                revision: seen.map(str::to_string),
            },
        )
    };
    let tags = |who: &str, value: &str, seen: Option<&str>| {
        l.ask(
            who,
            S3Payload::BucketTagsSetRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                tags: vec![S3Pair {
                    name: "oddzial".into(),
                    value: value.into(),
                }],
                revision: seen.map(str::to_string),
            },
        )
    };
    let seen = read();
    let (c, o, t) = (
        Some(seen.cleanup_revision.as_str()),
        Some(seen.cors_revision.as_str()),
        Some(seen.tags_revision.as_str()),
    );
    cleanup(&jan, 30, c).unwrap();
    cors(&ewa, "https://jeden.example", o).unwrap();
    tags(&jan, "radiologia", t).unwrap();
    let after = read();
    assert_eq!(after.cleanup[0].noncurrent_days, Some(30));
    assert_eq!(why(cleanup(&ewa, 1, c)), "cleanup_changed");
    assert_eq!(why(cors(&jan, "https://dwa.example", o)), "cors_changed");
    assert_eq!(why(tags(&ewa, "kardiologia", t)), "tags_changed");
    assert_eq!(read(), after);
    // With what is there now, or without saying anything, it is saved.
    let now = Some(after.cleanup_revision.as_str());
    match cleanup(&ewa, 60, now).unwrap() {
        S3Payload::BucketCleanupSetResponse { config, .. } => {
            assert_eq!(config.cleanup_revision, read().cleanup_revision);
            assert_ne!(config.cleanup_revision, after.cleanup_revision);
            assert_eq!(config.cors_revision, after.cors_revision);
        }
        other => panic!("{other:?}"),
    }
    cleanup(&jan, 90, None).unwrap();
    assert_eq!(read().cleanup[0].noncurrent_days, Some(90));

    // The project alone: the limit another one has set meanwhile stays.
    l.grant(&jan, "s3.admin");
    let quota = |who: &str, limits: Option<S3QuotaLimits>, project: Option<&str>| {
        let asked = l.ask(
            who,
            S3Payload::BucketQuotaSetRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                limits,
                project_id: project.map(str::to_string),
            },
        );
        match asked.unwrap() {
            S3Payload::BucketQuotaSetResponse { bucket, .. } => bucket,
            other => panic!("{other:?}"),
        }
    };
    let limits = S3QuotaLimits {
        bytes: Some(1 << 40),
        objects: Some(7),
    };
    quota(&jan, Some(limits.clone()), None);
    assert_eq!(quota(&ewa, None, Some("")).quota, limits);
    assert_eq!(
        quota(&ewa, Some(Default::default()), None).quota,
        Default::default()
    );
}

/// Both see a policy that no longer reads. Jan repairs it; what Ewa writes
/// for the broken one does not replace his.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repair_replaces_only_a_policy_that_does_not_read() {
    let (l, ewa, jan, _) = two("repair").await;
    l.grant(&jan, "s3.admin");
    let engine = l.run().engine.clone();
    let text = |folder: &str| {
        l.policy_text(&format!(
            r#"{{"Effect":"Deny","Principal":"*","Action":"s3:GetObject",
                 "Resource":"arn:aws:s3:::{B}/{folder}/*"}}"#
        ))
    };
    let repair = |who: &str, policy: Option<String>| {
        l.ask(
            who,
            S3Payload::BucketPolicySetRequest {
                instance_id: l.inst.clone(),
                bucket: B.into(),
                policy,
                only_if_unreadable: true,
            },
        )
    };
    // None at all reads, too.
    assert_eq!(why(repair(&ewa, None)), "policy_readable");
    let spoil = || async {
        let by = l.principal(&ewa);
        engine
            .put_bucket_policy(B, Some(&text("x")), Some(&by))
            .await
            .unwrap();
        l.in_bucket(B, "UPDATE bucket_config SET policy = '{broken'")
            .await;
    };
    let now = || async {
        let (_, cfg) = engine.bucket_settings(B).await.unwrap().unwrap();
        cfg.policy.as_ref().map(|p| p.text.clone())
    };
    spoil().await;
    assert!(engine.bucket_settings(B).await.is_err());
    repair(&jan, Some(text("jan"))).unwrap();
    for policy in [None, Some(text("ewa"))] {
        assert_eq!(why(repair(&ewa, policy)), "policy_readable");
    }
    assert_eq!(now().await, Some(text("jan")));
    spoil().await;
    repair(&ewa, None).unwrap();
    assert_eq!(now().await, None);
}
