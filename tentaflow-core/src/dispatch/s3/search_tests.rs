//! Finding and describing files in the console, against an instance that
//! runs.

use std::time::Duration;

use tentaflow_protocol::s3::{
    S3BucketConfig, S3Field, S3FieldChange, S3FieldValue, S3FileQuery, S3FoundFile, S3IndexDb,
    S3NodeSettings, S3ObjectDetail, S3Pair,
};

use super::live::{why, Live};
use super::objects_tests::{call, B};
use super::tests::{ctx, host, send, their_bucket};
use super::*;

const VCF: &[u8] = b"##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n";

struct Answer {
    files: Vec<S3FoundFile>,
    next: Option<String>,
    fields: Vec<S3Field>,
    indexing: bool,
    /// Node ids.
    away: Vec<String>,
    incomplete: bool,
}

impl Answer {
    fn keys(&self) -> Vec<&str> {
        self.files.iter().map(|f| f.key.as_str()).collect()
    }
}

fn pair(name: &str, value: &str) -> S3Pair {
    S3Pair {
        name: name.into(),
        value: value.into(),
    }
}

fn value(name: &str, value: Option<&str>) -> S3FieldValue {
    S3FieldValue {
        name: name.into(),
        value: value.map(str::to_string),
    }
}

fn list(name: &str, label: &str, options: &[&str]) -> S3Field {
    S3Field {
        name: name.into(),
        label: Some(label.into()),
        holds: "list".into(),
        options: options.iter().map(|o| o.to_string()).collect(),
    }
}

impl Live {
    fn search_page(
        &self,
        user: &str,
        query: &S3FileQuery,
        limit: u32,
        after: Option<String>,
    ) -> Result<Answer, ProtocolError> {
        let asked = S3Payload::ObjectSearchRequest {
            instance_id: self.inst.clone(),
            query: query.clone(),
            limit,
            after,
        };
        match self.ask(user, asked)? {
            S3Payload::ObjectSearchResponse {
                files,
                next,
                fields,
                indexing,
                away,
                incomplete,
                ..
            } => Ok(Answer {
                files,
                next,
                fields,
                indexing,
                away: away.into_iter().map(|n| n.node_id).collect(),
                incomplete,
            }),
            other => panic!("{other:?}"),
        }
    }

    /// Searches until the index has taken over what was written and `ready`
    /// agrees.
    async fn search(
        &self,
        user: &str,
        query: &S3FileQuery,
        ready: impl Fn(&Answer) -> bool,
    ) -> Answer {
        for _ in 0..200 {
            let got = self.search_page(user, query, 100, None).unwrap();
            if !got.indexing && ready(&got) {
                return got;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let got = self.search_page(user, query, 100, None).unwrap();
        panic!("{query:?}: {:?}, indexing: {}", got.keys(), got.indexing);
    }

    fn describe(
        &self,
        user: &str,
        key: &str,
        set: Vec<S3FieldValue>,
        expected_etag: Option<&str>,
    ) -> Result<String, ProtocolError> {
        let asked = S3Payload::ObjectDescribeRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            key: key.into(),
            version_id: None,
            set,
            expected_etag: expected_etag.map(str::to_string),
        };
        match self.ask(user, asked)? {
            S3Payload::ObjectDescribeResponse { version_id, .. } => Ok(version_id),
            other => panic!("{other:?}"),
        }
    }

    fn described(&self, user: &str, key: &str) -> Result<Vec<S3FieldChange>, ProtocolError> {
        let asked = S3Payload::ObjectDescribedRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            key: key.into(),
        };
        match self.ask(user, asked)? {
            S3Payload::ObjectDescribedResponse { changes, .. } => Ok(changes),
            other => panic!("{other:?}"),
        }
    }

    fn look(&self, user: &str, key: &str) -> S3ObjectDetail {
        let asked = S3Payload::ObjectHeadRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            key: key.into(),
            version_id: None,
            source_version: None,
        };
        match self.ask(user, asked).unwrap() {
            S3Payload::ObjectHeadResponse { object, .. } => object,
            other => panic!("{other:?}"),
        }
    }

    fn set_fields(
        &self,
        user: &str,
        fields: Vec<S3Field>,
        revision: &str,
    ) -> Result<S3BucketConfig, ProtocolError> {
        let asked = S3Payload::BucketFieldsSetRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            fields,
            revision: Some(revision.into()),
        };
        match self.ask(user, asked)? {
            S3Payload::BucketFieldsSetResponse { config, .. } => Ok(config),
            other => panic!("{other:?}"),
        }
    }

    fn fields_config(&self, user: &str) -> S3BucketConfig {
        let asked = S3Payload::BucketConfigGetRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
        };
        match self.ask(user, asked).unwrap() {
            S3Payload::BucketConfigGetResponse { config, .. } => config,
            other => panic!("{other:?}"),
        }
    }
}

/// Every condition of the form finds the file by itself, a person finds only
/// what they may open, and nothing tells them that there is more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_search_finds_what_the_person_may_open() {
    let l = Live::start("search");
    let rights = ["s3.read", "s3.write", "s3.keys"];
    let (owner, other) = (l.user("owner", &rights), l.user("other", &rights));
    let reader = l.user("reader", &["s3.read"]);
    l.bucket(B, &owner, false).await;
    l.bucket("inne", &other, false).await;
    let (mine, theirs) = (l.key(&owner), l.key(&other));
    let by = |platform| [("x-amz-meta-platform", platform)];
    for (key, bucket, name, headers, content) in [
        (&mine, B, "badania/Próba-1.txt", by("NovaSeq X"), VCF),
        (&mine, B, "badania/opis.txt", by("NextSeq"), &b"opis"[..]),
        (&theirs, "inne", "obce.vcf", by("NovaSeq X"), VCF),
    ] {
        let got = l.s3(key, call("PUT", bucket, name, &[], &headers), content);
        assert!(got.await.ok(), "{name}");
    }

    let all = S3FileQuery::default();
    let found = l.search(&owner, &all, |a| a.files.len() == 2).await;
    assert!(found.files.iter().all(|f| f.bucket == B));
    assert_eq!((found.away.len(), found.incomplete), (0, false));
    assert!(found.fields.iter().any(|f| f.name == "platform"));
    // Told from the content, whatever the name says.
    let first = found.files.iter().find(|f| f.key.ends_with("-1.txt"));
    let first = first.unwrap();
    assert_eq!(first.kind.as_ref().unwrap().kind, "vcf");
    assert_eq!(first.metadata, [pair("platform", "NovaSeq X")]);
    let (when, size) = (first.modified_at_ms, VCF.len() as u64);

    let one = |q: S3FileQuery| {
        let found = l.search_page(&owner, &q, 100, None).unwrap();
        assert_eq!(found.keys(), ["badania/Próba-1.txt"], "{q:?}");
        assert_eq!(found.next, None);
    };
    let some = |s: &str| Some(s.to_string());
    let q = S3FileQuery::default;
    one(S3FileQuery {
        name: some("PRÓBA"),
        ..q()
    });
    one(S3FileQuery {
        kind: some("vcf"),
        bucket: some(B),
        ..q()
    });
    one(S3FileQuery {
        min_size: Some(size),
        max_size: Some(size),
        from_ms: Some(when),
        to_ms: Some(when + 1),
        ..q()
    });
    one(S3FileQuery {
        fields: vec![pair("platform", "novaseq*")],
        ..q()
    });
    let nothing = S3FileQuery {
        fields: vec![pair("platform", "nova")],
        ..q()
    };
    let found = l.search_page(&owner, &nothing, 100, None).unwrap();
    assert!(found.files.is_empty() && found.next.is_none());

    // A page at a time, and every file once.
    let page = l.search_page(&owner, &all, 1, None).unwrap();
    let rest = l.search_page(&owner, &all, 1, page.next.clone()).unwrap();
    assert_eq!((page.files.len(), rest.files.len()), (1, 1));
    assert_ne!(page.files[0].key, rest.files[0].key);
    if rest.next.is_some() {
        let end = l.search_page(&owner, &all, 1, rest.next).unwrap();
        assert!(end.files.is_empty() && end.next.is_none());
    }
    let made_up = l.search_page(&owner, &all, 1, some("AAAA"));
    assert_eq!(why(made_up.map(|a| a.next)), "search_stale");

    let found = l.search_page(&reader, &all, 100, None).unwrap();
    assert!(found.files.is_empty() && found.fields.is_empty());
    assert_eq!((found.next, found.incomplete), (None, false));
    l.acl("inne", ("user", &reader), "read", "allow");
    let found = l.search(&reader, &all, |a| !a.files.is_empty()).await;
    assert_eq!(found.keys(), ["obce.vcf"]);

    // Without the right to the application there is no search either.
    let stranger = l.user("stranger", &[]);
    let refused = l.search_page(&stranger, &all, 100, None);
    assert_eq!(why(refused.map(|a| a.next)), "role");
}

/// The part of a node names places of files its caller may not see, so it is
/// for the node that asks and never for a person's own session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_answers_for_its_buckets_only_to_another_node() {
    let l = Live::start("part");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    l.bucket(B, &owner, false).await;
    let key = l.key(&owner);
    let put = l.s3(&key, call("PUT", B, "a.vcf", &[], &[]), VCF);
    assert!(put.await.ok());
    let all = S3FileQuery::default();
    l.search(&owner, &all, |a| a.files.len() == 1).await;

    let part = || S3Payload::ObjectSearchPartRequest {
        instance_id: l.inst.clone(),
        query: serde_json::to_string(&tentaflow_s3::search::Query::default()).unwrap(),
    };
    let e = l.ask(&owner, part()).unwrap_err();
    assert_eq!(e.code, ProtocolErrorCode::BadRequest);
    let mut from_afar = l.ctx(&owner);
    from_afar.origin = crate::dispatch::RequestOrigin::Forwarded {
        origin_node_id: "node-x".into(),
    };
    match send(&from_afar, part()).unwrap() {
        S3Payload::ObjectSearchPartResponse { found, .. } => {
            let found: tentaflow_s3::search::Answer = serde_json::from_str(&found).unwrap();
            assert_eq!(found.files.len(), 1);
        }
        other => panic!("{other:?}"),
    }

    // A silent node: whoever knows a bucket on it is told its name.
    host(&l.state, &l.inst, "node-x");
    their_bucket(&l.state, &l.inst);
    let found = l.search_page(&owner, &all, 100, None).unwrap();
    assert_eq!(found.keys(), ["a.vcf"]);
    assert_eq!((found.away.len(), found.incomplete), (0, true));
    l.acl("theirs", ("user", &owner), "read", "allow");
    let found = l.search_page(&owner, &all, 100, None).unwrap();
    assert_eq!(found.away, ["node-x"]);
    // Asked about one bucket, the others are nobody's concern.
    let mine = S3FileQuery {
        bucket: Some(B.into()),
        ..all
    };
    let found = l.search_page(&owner, &mine, 100, None).unwrap();
    assert_eq!((found.away.len(), found.incomplete), (0, false));
}

/// A description made in the console is the metadata a program reads back;
/// contents, version and lock stay, and every change is told with its author.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_description_is_changed_and_its_changes_are_told() {
    let l = Live::start("describe");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    l.bucket(B, &owner, true).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let key = l.key(&owner);
    let headers = [
        ("x-amz-meta-platform", "NextSeq"),
        ("x-amz-meta-run", "17"),
        ("x-amz-object-lock-legal-hold", "ON"),
    ];
    let put = l.s3(&key, call("PUT", B, "a.vcf", &[], &headers), VCF);
    assert!(put.await.ok());
    let before = l.look(&owner, "a.vcf");
    assert_eq!(before.entry.kind.as_ref().unwrap().kind, "vcf");
    assert_eq!(before.sha256.as_ref().map(String::len), Some(64));
    assert_eq!(before.fields.len(), 4);
    let etag = before.entry.etag.clone();

    let set = vec![
        value("platform", None),
        value("operator", Some("Żaneta Łuć")),
    ];
    let version = l.describe(&owner, "a.vcf", set, Some(&etag)).unwrap();
    assert_eq!(version, before.entry.version_id);
    let after = l.look(&owner, "a.vcf");
    let now = [pair("operator", "Żaneta Łuć"), pair("run", "17")];
    assert_eq!(after.metadata, now);
    assert_eq!(after.entry.etag, before.entry.etag);
    assert_eq!(after.entry.protection, before.entry.protection);
    let got = l.s3(&key, call("GET", B, "a.vcf", &[], &[]), b"").await;
    assert_eq!(got.body, VCF);
    assert_eq!(got.headers["x-amz-meta-run"], "17");
    assert!(!got.headers.contains_key("x-amz-meta-platform"));

    let mut told = l.described(&reader, "a.vcf").unwrap();
    told.sort_by(|a, b| a.name.cmp(&b.name));
    let told: Vec<_> = told
        .iter()
        .map(|c| (c.name.as_str(), c.old.as_deref(), c.new.as_deref()))
        .collect();
    let operator = ("operator", None, Some("Żaneta Łuć"));
    assert_eq!(told, [operator, ("platform", Some("NextSeq"), None)]);
    let by = &l.described(&owner, "a.vcf").unwrap()[0];
    assert_eq!(by.by_name.as_deref(), Some("owner"));

    let one = |name: &str, v: &str| vec![value(name, Some(v))];
    let refused = |user: &str, set, etag| why(l.describe(user, "a.vcf", set, etag));
    assert_eq!(
        refused(&reader, one("operator", "X"), None),
        "access_denied"
    );
    assert_eq!(refused(&owner, one("run", "18"), None), "field_unknown");
    assert_eq!(refused(&owner, one("operator", " "), None), "field_value");
    let other = "0".repeat(32);
    let stale = refused(&owner, one("operator", "X"), Some(other.as_str()));
    assert_eq!(stale, "object_changed");
    assert_eq!(
        why(l.describe(&owner, "nie-ma", one("operator", "X"), None)),
        "no_such_key"
    );
    assert_eq!(l.look(&owner, "a.vcf").metadata, now);
    assert_eq!(l.described(&owner, "a.vcf").unwrap().len(), 2);
    // The log names the file and the fields, once per change that was made.
    let entries = l.audit("s3.object.describe");
    let [(_, about, details)] = entries.as_slice() else {
        panic!("{entries:?}");
    };
    assert_eq!(about, &format!("s3_object:{B}/a.vcf"));
    let details: serde_json::Value = serde_json::from_str(details).unwrap();
    let fields = serde_json::json!(["platform", "operator"]);
    assert_eq!(details["fields"], fields, "{details}");
    assert!(!details.to_string().contains("Żaneta"), "{details}");
    let stranger = l.user("stranger", &["s3.read"]);
    assert_eq!(why(l.described(&stranger, "a.vcf")), "access_denied");
}

/// What an earlier version was described with is told only to who may open that
/// version, also where the current one says what it replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changes_of_earlier_versions_need_the_right_to_them() {
    let l = Live::start("describe-versions");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    let latest = l.user("latest", &["s3.read"]);
    l.bucket(B, &owner, true).await;
    for user in [&reader, &latest] {
        l.acl(B, ("user", user), "read", "allow");
    }
    let policy = l.policy_text(&format!(
        r#"{{"Effect":"Deny","Principal":{{"AWS":"arn:aws:iam::org-1:user/latest"}},
             "Action":"s3:GetObjectVersion","Resource":"arn:aws:s3:::{B}/*"}}"#
    ));
    let engine = l.run().engine.clone();
    engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();

    let key = l.key(&owner);
    let write = |platform: &'static str| {
        let headers = [("x-amz-meta-platform", platform)];
        l.s3(&key, call("PUT", B, "a.vcf", &[], &headers), VCF)
    };
    assert!(write("NextSeq").await.ok());
    l.describe(&owner, "a.vcf", vec![value("operator", Some("OP-1"))], None)
        .unwrap();
    assert!(write("NovaSeq X").await.ok());
    l.describe(
        &owner,
        "a.vcf",
        vec![value("platform", Some("MinION"))],
        None,
    )
    .unwrap();

    let told = |user: &str| -> Vec<String> {
        let changes = l.described(user, "a.vcf").unwrap();
        let mut told: Vec<_> = changes
            .into_iter()
            .map(|c| format!("{}: {:?} {:?}", c.name, c.old, c.new).replace("Some", ""))
            .collect();
        told.sort();
        told
    };
    let of_now = r#"platform: ("NovaSeq X") ("MinION")"#;
    let all = [
        r#"operator: ("OP-1") None"#,
        r#"operator: None ("OP-1")"#,
        r#"platform: ("NextSeq") ("NovaSeq X")"#,
        of_now,
    ];
    assert_eq!(told(&owner), all);
    assert_eq!(told(&reader), all);
    assert_eq!(told(&latest), [of_now, r#"platform: None ("NovaSeq X")"#]);
}

/// The fields are the bucket administrator's; the second of two saves is
/// told, and a value has to be one of a list.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fields_of_a_bucket_are_saved_by_who_manages_it() {
    let l = Live::start("fields");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let first = l.fields_config(&owner);
    let usual = first.fields.clone();
    assert_eq!(usual.len(), 4);
    assert!(usual.iter().all(|f| f.label.is_none() && f.holds == "text"));

    let platform = list("platform", "Aparat", &["NovaSeq X", "NextSeq"]);
    let wanted = vec![platform.clone(), usual[3].clone()];
    let saved = l
        .set_fields(&owner, wanted.clone(), &first.fields_revision)
        .unwrap();
    assert_eq!(saved.fields, wanted);
    assert_eq!(l.fields_config(&owner).fields, wanted);
    let late = l.set_fields(&owner, usual.clone(), &first.fields_revision);
    assert_eq!(why(late), "fields_changed");

    let now = &saved.fields_revision;
    let odd = S3Field {
        holds: "colour".into(),
        ..platform.clone()
    };
    for bad in [
        vec![platform.clone(), platform.clone()],
        vec![list("platform", "Aparat", &[])],
        vec![odd],
    ] {
        let reason = l.set_fields(&owner, bad, now).unwrap_err().reason.unwrap();
        assert_eq!(reason.code, "invalid");
        assert_eq!(reason.params["field"], "fields");
    }
    assert!(l.set_fields(&reader, usual, now).is_err());
    assert_eq!(l.fields_config(&owner).fields, wanted);
    let entries = l.audit("s3.bucket.fields");
    assert_eq!(entries.len(), 1, "{entries:?}");

    let key = l.key(&owner);
    let headers = [("x-amz-meta-platform", "HiSeq")];
    // A program is not refused for a value it could not know was wrong.
    let put = l.s3(&key, call("PUT", B, "a.vcf", &[], &headers), VCF);
    assert!(put.await.ok());
    let set = |v: &str| l.describe(&owner, "a.vcf", vec![value("platform", Some(v))], None);
    assert_eq!(why(set("MiSeq")), "field_value");
    set("NextSeq").unwrap();
    let seen = l.look(&reader, "a.vcf");
    assert_eq!(seen.metadata, [pair("platform", "NextSeq")]);
    assert_eq!(seen.fields, wanted);
}

/// The index may be kept in the PostgreSQL of a bridge of the same
/// organization that is on; the others are not offered and not told apart
/// from ones that are not there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_database_of_the_index_is_one_of_the_organization() {
    let l = Live::start("where");
    let environment = crate::services::environment::get_node_environment(&l.state.db);
    let bridge = |org: &str, id: &str, enabled: bool| {
        let endpoint = r#"{"backend":"postgres","hosts":["db.example.test:5432"],
            "database":"dane","schema":"szpital","table":"message_log",
            "schema_mode":"external","retention_days":30}"#;
        let auth = r#"{"mechanism":"scram_sha_256","username":"tf"}"#;
        let conn = l.state.db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES (?1, ?1, ?1, datetime('now'))",
            [org],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, \
                 environment, endpoint_json, tls_json, auth_json, routes_json, key_uid, \
                 created_at_ms, updated_at_ms) \
             VALUES ('tentabus-00000001', ?1, ?2, ?2, 'message_log', ?3, ?4, ?5, '{}', ?6, \
                 '[]', ?2, 1, 1)",
            rusqlite::params![org, id, enabled, environment.as_str(), endpoint, auth],
        )
        .unwrap();
    };
    bridge("org-1", "baza", true);
    bridge("org-1", "stara", false);
    bridge("org-2", "obca", true);

    let c = ctx(&l.state, &l.admin, true);
    let check = |settings: Option<S3NodeSettings>| {
        let asked = S3Payload::NodeCheckRequest {
            instance_id: l.inst.clone(),
            settings,
        };
        match send(&c, asked).unwrap() {
            S3Payload::NodeCheckResponse {
                problem, index_dbs, ..
            } => (problem, index_dbs),
            other => panic!("{other:?}"),
        }
    };
    let (_, offered) = check(None);
    let [db] = &offered[..] else {
        panic!("{offered:?}")
    };
    assert_eq!(
        (db.name.as_str(), db.address.as_str(), db.schema.as_str()),
        ("baza", "db.example.test:5432", "szpital")
    );
    assert!(db.script.as_ref().unwrap().contains("szpital"));

    let with = |org: &str, id: &str| {
        let index_db = Some(S3IndexDb {
            instance_id: "tentabus-00000001".into(),
            org_id: org.into(),
            bridge_id: id.into(),
        });
        check(Some(S3NodeSettings {
            index_db,
            ..l.settings.clone()
        }))
        .0
        .map(|r| r.code)
    };
    assert_eq!(with("org-1", "baza"), None);
    assert_eq!(with("org-1", "stara").as_deref(), Some("index_db_unusable"));
    assert_eq!(with("org-1", "nie-ma").as_deref(), Some("index_db_missing"));
    assert_eq!(with("org-2", "obca").as_deref(), Some("index_db_missing"));
}
