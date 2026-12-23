//! The files of a bucket in the console, against an instance that runs.

use base64::Engine as _;
use sha2::{Digest, Sha256};
use tentaflow_protocol::s3::{S3ExpectedFile, S3Link, S3ObjectDetail, S3ObjectEntry, S3Pair};
use tentaflow_s3::sign::Unsigned;
use tentaflow_s3::store::lock::DAY_MS;

use super::live::{why, Got, Live};
use super::objects::refuse;
use super::*;

pub(super) fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn pairs(q: &[(&str, &str)]) -> Vec<(String, String)> {
    q.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub(super) fn call<'a>(
    method: &'a str,
    bucket: &'a str,
    key: &'a str,
    query: &[(&str, &str)],
    headers: &[(&str, &str)],
) -> Unsigned<'a> {
    Unsigned {
        method,
        bucket,
        key: (!key.is_empty()).then_some(key),
        query: pairs(query),
        headers: pairs(headers),
        ..Default::default()
    }
}

pub(super) const B: &str = "wyniki";

/// What a deletion for good did, or would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Gone {
    pub removed: u64,
    pub markers: u64,
    pub bytes: u64,
    /// Version ids with the reason codes.
    pub kept: Vec<(String, String)>,
    pub done: bool,
    pub plan: Option<String>,
    pub work: Option<String>,
}

impl Gone {
    pub fn of(p: S3Payload) -> Self {
        match p {
            S3Payload::ObjectPurgeResponse {
                removed,
                markers,
                bytes,
                kept,
                kept_total,
                done,
                plan,
                work,
                dry_run,
                ..
            } => {
                assert_eq!(kept_total, kept.len() as u64);
                assert_eq!(plan.is_some(), dry_run);
                assert_eq!(work.is_some(), !done);
                Self {
                    removed,
                    markers,
                    bytes,
                    kept: kept
                        .into_iter()
                        .map(|k| (k.version_id, k.reason.code))
                        .collect(),
                    done,
                    plan,
                    work,
                }
            }
            other => panic!("{other:?}"),
        }
    }

    pub fn counts(&self) -> (u64, u64, Vec<(String, String)>) {
        (self.removed, self.markers, self.kept.clone())
    }
}

impl Live {
    /// A file written by its owner; the version id.
    pub async fn file(&self, owner: &(String, String), key: &str, lock: &[(&str, &str)]) -> String {
        let got = self
            .s3(owner, call("PUT", B, key, &[], lock), b"content")
            .await;
        assert!(got.ok(), "{key}: {got:?}");
        got.headers["x-amz-version-id"].clone()
    }

    pub fn list(&self, user: &str, prefix: &str, view: &str) -> Result<S3Payload, ProtocolError> {
        self.ask(
            user,
            S3Payload::ObjectListRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                prefix: prefix.into(),
                view: view.into(),
                cursor: None,
                limit: 100,
            },
        )
    }

    pub fn listed(&self, user: &str, prefix: &str, view: &str) -> Vec<S3ObjectEntry> {
        match self.list(user, prefix, view).unwrap() {
            S3Payload::ObjectListResponse { objects, .. } => objects,
            other => panic!("{other:?}"),
        }
    }

    pub fn version_list(&self, user: &str, key: &str) -> Result<Vec<S3ObjectEntry>, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::ObjectVersionListRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                cursor: None,
                limit: 100,
            },
        );
        match asked? {
            S3Payload::ObjectVersionListResponse { versions, .. } => Ok(versions),
            other => panic!("{other:?}"),
        }
    }

    pub fn versions(&self, user: &str, key: &str) -> Vec<S3ObjectEntry> {
        self.version_list(user, key).unwrap()
    }

    pub fn head(
        &self,
        user: &str,
        key: &str,
        version: Option<&str>,
    ) -> Result<S3ObjectDetail, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::ObjectHeadRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                version_id: version.map(str::to_string),
                source_version: None,
            },
        );
        match asked? {
            S3Payload::ObjectHeadResponse { object, .. } => Ok(object),
            other => panic!("{other:?}"),
        }
    }

    /// The version id a write of the file opens, or why it does not.
    pub fn opened(&self, user: &str, bucket: &str, key: &str, write: &str) -> String {
        let asked = self.ask(
            user,
            S3Payload::ObjectHeadRequest {
                instance_id: self.inst.clone(),
                bucket: bucket.into(),
                key: key.into(),
                version_id: None,
                source_version: Some(write.into()),
            },
        );
        match asked {
            Ok(S3Payload::ObjectHeadResponse { object, .. }) => {
                assert_eq!(object.catalogue.unwrap().source_version, write);
                object.entry.version_id
            }
            Ok(other) => panic!("{other:?}"),
            Err(e) => e.reason.unwrap().code,
        }
    }

    /// Which of these writes the data catalogue may offer to open, and where.
    pub fn openable(
        &self,
        ctx: &HandlerContext,
        bucket_id: &str,
        key: &str,
        writes: &[String],
    ) -> (String, String, Vec<String>) {
        let asked = S3Payload::ObjectOpenableRequest {
            bucket_id: bucket_id.into(),
            key: key.into(),
            source_versions: writes.to_vec(),
        };
        match super::tests::send(ctx, asked).unwrap() {
            S3Payload::ObjectOpenableResponse {
                instance_id,
                bucket,
                source_versions,
            } => (instance_id, bucket, source_versions),
            other => panic!("{other:?}"),
        }
    }

    pub fn link(
        &self,
        user: &str,
        key: &str,
        operation: &str,
        change: impl FnOnce(&mut S3Payload),
    ) -> Result<Vec<S3Link>, ProtocolError> {
        let mut p = S3Payload::ObjectPresignRequest {
            instance_id: self.inst.clone(),
            bucket: B.into(),
            key: key.into(),
            operation: operation.into(),
            version_id: None,
            upload_id: None,
            part_numbers: vec![],
            content_type: None,
            download_name: None,
            ttl_secs: 3600,
            origin: None,
            only_new: false,
            expected_etag: None,
        };
        change(&mut p);
        match self.ask(user, p)? {
            S3Payload::ObjectPresignResponse { links, .. } => Ok(links),
            other => panic!("{other:?}"),
        }
    }

    /// `confirm` `None` = only counting.
    pub fn purge(
        &self,
        user: &str,
        key: &str,
        version_ids: &[&str],
        bypass_governance: bool,
        confirm: Option<&str>,
        plan: Option<&str>,
    ) -> Result<Gone, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::ObjectPurgeRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                version_ids: version_ids.iter().map(|v| v.to_string()).collect(),
                bypass_governance,
                dry_run: confirm.is_none(),
                confirm: confirm.unwrap_or_default().into(),
                plan: plan.map(str::to_string),
            },
        );
        asked.map(Gone::of)
    }

    pub fn retention(
        &self,
        user: &str,
        key: &str,
        version: &str,
        until_ms: Option<i64>,
        mode: Option<&str>,
        confirm: Option<&str>,
    ) -> Result<S3Payload, ProtocolError> {
        self.ask(
            user,
            S3Payload::ObjectRetentionSetRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                version_id: Some(version.into()),
                mode: mode.map(str::to_string),
                until_ms,
                confirm: confirm.map(str::to_string),
            },
        )
    }

    pub fn hold(
        &self,
        user: &str,
        key: &str,
        version: &str,
        on: bool,
        confirm: Option<&str>,
    ) -> Result<S3Payload, ProtocolError> {
        self.ask(
            user,
            S3Payload::ObjectLegalHoldSetRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                version_id: Some(version.into()),
                on,
                confirm: confirm.map(str::to_string),
            },
        )
    }

    pub fn delete(
        &self,
        user: &str,
        keys: &[&str],
        permanent: bool,
        expected: Vec<S3ExpectedFile>,
    ) -> Result<Vec<tentaflow_protocol::s3::S3DeleteResult>, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::ObjectDeleteRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                keys: keys.iter().map(|k| k.to_string()).collect(),
                permanent,
                expected,
            },
        )?;
        match asked {
            S3Payload::ObjectDeleteResponse { results, .. } => Ok(results),
            other => panic!("{other:?}"),
        }
    }

    pub fn restore(
        &self,
        user: &str,
        key: &str,
        version: Option<&str>,
    ) -> Result<Option<String>, ProtocolError> {
        let asked = self.ask(
            user,
            S3Payload::ObjectRestoreRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                version_id: version.map(str::to_string),
            },
        )?;
        match asked {
            S3Payload::ObjectRestoreResponse { version_id, .. } => Ok(version_id),
            other => panic!("{other:?}"),
        }
    }

    pub fn tag(
        &self,
        user: &str,
        key: &str,
        tags: &[(&str, &str)],
        expected_etag: Option<&str>,
    ) -> Result<S3Payload, ProtocolError> {
        self.ask(
            user,
            S3Payload::ObjectTagsSetRequest {
                instance_id: self.inst.clone(),
                bucket: B.into(),
                key: key.into(),
                version_id: None,
                tags: tags
                    .iter()
                    .map(|(name, value)| S3Pair {
                        name: name.to_string(),
                        value: value.to_string(),
                    })
                    .collect(),
                expected_etag: expected_etag.map(str::to_string),
            },
        )
    }

    pub fn policy_text(&self, statements: &str) -> String {
        format!(r#"{{"Version":"2012-10-17","Statement":[{statements}]}}"#)
    }
}

/// The statements the console writes for a person's rights in one folder: to
/// read there, also to write, or (`deny`) none at all.
pub(super) fn folder_rule(login: &str, folder: &str, level: &str) -> String {
    const READ: &str = r#""s3:GetObject","s3:GetObjectVersion","s3:GetObjectAttributes",
        "s3:GetObjectTagging","s3:GetObjectRetention","s3:GetObjectLegalHold""#;
    const WRITE: &str = r#","s3:PutObject","s3:PutObjectTagging","s3:DeleteObject",
        "s3:AbortMultipartUpload","s3:ListMultipartUploadParts""#;
    let who = format!(r#""Principal":{{"AWS":["arn:aws:iam::org-1:user/{login}"]}}"#);
    let files = format!(r#""Resource":["arn:aws:s3:::{B}/{folder}*"]"#);
    let (effect, actions) = match level {
        "read" => ("Allow", READ.to_string()),
        "write" => ("Allow", format!("{READ}{WRITE}")),
        "deny" => return format!(r#"{{"Effect":"Deny",{who},"Action":["s3:*"],{files}}}"#),
        other => panic!("{other}"),
    };
    format!(
        r#"{{"Effect":"{effect}",{who},"Action":[{actions}],{files}}},
           {{"Effect":"Allow",{who},"Action":["s3:ListBucket","s3:ListBucketVersions"],
             "Resource":["arn:aws:s3:::{B}"],
             "Condition":{{"StringLike":{{"s3:prefix":["{folder}*"]}}}}}}"#
    )
}

impl Live {
    /// Versions, or files, deleted by a program in one request. A refusal of
    /// any of them is a refusal here.
    async fn batch(
        &self,
        key: &(String, String),
        items: &[(&str, Option<&str>)],
        headers: &[(&str, &str)],
    ) -> Got {
        let items: String = items
            .iter()
            .map(|(k, v)| {
                let v = v.map(|v| format!("<VersionId>{v}</VersionId>"));
                format!("<Object><Key>{k}</Key>{}</Object>", v.unwrap_or_default())
            })
            .collect();
        let body = format!("<Delete>{items}</Delete>");
        let c = call("POST", B, "", &[("delete", "")], headers);
        let mut got = self.s3(key, c, body.as_bytes()).await;
        if got.ok() && String::from_utf8_lossy(&got.body).contains("<Code>AccessDenied</Code>") {
            got.status = 403;
        }
        got
    }

    /// Brings a file back as a program does: it looks for the deletion, takes
    /// it away, and where it may not, writes the last version again.
    async fn bring_back(
        &self,
        key: &(String, String),
        name: &str,
        version: &str,
        marker: &str,
    ) -> Got {
        let q = [("versions", ""), ("prefix", name)];
        let found = self.s3(key, call("GET", B, "", &q, &[]), b"").await;
        if !found.ok() {
            return found;
        }
        let q = [("versionId", marker)];
        let gone = self.s3(key, call("DELETE", B, name, &q, &[]), b"").await;
        if gone.ok() {
            return gone;
        }
        let source = format!("/{B}/{name}?versionId={version}");
        let h = [("x-amz-copy-source", source.as_str())];
        self.s3(key, call("PUT", B, name, &[], &h), b"").await
    }

    /// An upload in parts by a program.
    async fn in_parts(&self, key: &(String, String), name: &str) -> Got {
        let start = call("POST", B, name, &[("uploads", "")], &[]);
        let got = self.s3(key, start, b"").await;
        if !got.ok() {
            return got;
        }
        let x = crate::s3::console::Xml::parse(&got.body).unwrap();
        let id = x.text_of("UploadId").unwrap().to_string();
        let q = [("partNumber", "1"), ("uploadId", id.as_str())];
        let part = self.s3(key, call("PUT", B, name, &q, &[]), b"new").await;
        if !part.ok() {
            return part;
        }
        let body = parts_list(&part.headers["etag"]);
        let q = [("uploadId", id.as_str())];
        let c = call("POST", B, name, &q, &[]);
        self.s3(key, c, body.as_bytes()).await
    }

    /// The same through the links of the console; the answer to the last.
    pub async fn links_in_parts(
        &self,
        user: &str,
        name: &str,
        data: &[u8],
        last: impl FnOnce(&mut S3Payload),
    ) -> Result<Got, ProtocolError> {
        let of = |id: &str, parts: &[u32], p: &mut S3Payload| {
            if let S3Payload::ObjectPresignRequest {
                upload_id,
                part_numbers,
                ..
            } = p
            {
                *upload_id = Some(id.into());
                *part_numbers = parts.to_vec();
            }
        };
        let start = self.link(user, name, "upload_start", |_| {})?;
        let got = self.follow(&start[0], b"").await;
        assert!(got.ok(), "{got:?}");
        let x = crate::s3::console::Xml::parse(&got.body).unwrap();
        let id = x.text_of("UploadId").unwrap().to_string();
        let part = self.link(user, name, "upload_part", |p| of(&id, &[1], p))?;
        let got = self.follow(&part[0], data).await;
        assert!(got.ok(), "{got:?}");
        let end = self.link(user, name, "upload_complete", |p| {
            of(&id, &[], p);
            last(p);
        })?;
        let body = parts_list(&got.headers["etag"]);
        Ok(self.follow(&end[0], body.as_bytes()).await)
    }
}

fn parts_list(etag: &str) -> String {
    format!(
        "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{etag}</ETag></Part>\
         </CompleteMultipartUpload>"
    )
}

/// What a person may do is one rule: for everybody and everything the console
/// does with a file, the S3 API gives the same person the same answer, in a
/// folder they have rights to and outside of it. Both sides work on their own
/// file, prepared alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_console_and_the_s3_api_give_everybody_the_same_answer() {
    let l = Live::start("rights");
    let all = ["s3.read", "s3.write", "s3.admin", "s3.keys"];
    let data = ["s3.read", "s3.write"];
    let owner = l.user("owner", &all);
    let people = [
        ("owner with s3.admin", owner.clone()),
        ("reader by ACL", l.user("reader", &data)),
        ("writer by ACL", l.user("writer", &data)),
        ("administrator by ACL", l.user("acl-admin", &all)),
        ("ACL admin without s3.admin", l.user("acl-plain", &data)),
        ("in a group that reads", l.user("in-group", &data)),
        ("in the group, denied himself", l.user("denied", &all)),
        ("without a grant", l.user("nobody", &data)),
        ("reads by policy", l.user("by-policy", &data)),
        ("writer without s3.write", l.user("narrow", &["s3.read"])),
        ("s3.admin without a grant", l.admin.clone()),
        ("reads one folder", l.user("folder-reader", &data)),
        ("writes in one folder", l.user("folder-writer", &data)),
        ("writer, denied one folder", l.user("shut-out", &data)),
    ];
    let id = |name: &str| people.iter().find(|p| p.0 == name).unwrap().1.clone();
    l.bucket(B, &owner, true).await;
    let bucket_id = l.row(B).bucket_id;
    let node = app::local_node_id();
    repo::s3_bucket_set_archive(&l.state.db, &l.inst, &bucket_id, true, Some(&owner), &node)
        .unwrap();
    let group = repository::create_group(&l.state.db, "lekarze", "").unwrap();
    for name in ["in a group that reads", "in the group, denied himself"] {
        repository::add_user_to_group(&l.state.db, &group, &id(name)).unwrap();
    }
    l.acl(B, ("user", &id("reader by ACL")), "read", "allow");
    for action in ["read", "write"] {
        l.acl(B, ("user", &id("writer by ACL")), action, "allow");
        l.acl(B, ("user", &id("writer without s3.write")), action, "allow");
        let shut_out = id("writer, denied one folder");
        l.acl(B, ("user", &shut_out), action, "allow");
    }
    for action in ["read", "write", "admin"] {
        l.acl(B, ("user", &id("administrator by ACL")), action, "allow");
        l.acl(
            B,
            ("user", &id("ACL admin without s3.admin")),
            action,
            "allow",
        );
        l.acl(
            B,
            ("user", &id("in the group, denied himself")),
            action,
            "deny",
        );
    }
    l.acl(B, ("group", &group), "read", "allow");
    let owner_key = l.key(&owner);
    let policy = l.policy_text(&format!(
        r#"{{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/by-policy"}},
             "Action":"s3:ListBucket","Resource":"arn:aws:s3:::{B}",
             "Condition":{{"StringLike":{{"s3:prefix":"a/*"}}}}}},
           {{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/by-policy"}},
             "Action":["s3:GetObject","s3:PutObjectRetention","s3:BypassGovernanceRetention"],
             "Resource":"arn:aws:s3:::{B}/a/*"}},
           {{"Effect":"Deny","Principal":"*","Action":["s3:DeleteObject","s3:PutObjectTagging",
             "s3:BypassGovernanceRetention"],"Resource":"arn:aws:s3:::{B}/b/*"}},{},{},{}"#,
        folder_rule("folder-reader", "a/", "read"),
        folder_rule("folder-writer", "a/", "write"),
        folder_rule("shut-out", "a/", "deny"),
    ));
    let engine = l.run().engine.clone();
    engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();

    let until = now() + 30 * DAY_MS;
    let held = iso(until);
    let governance = [
        ("x-amz-object-lock-mode", "GOVERNANCE"),
        ("x-amz-object-lock-retain-until-date", held.as_str()),
    ];
    let compliance = [
        ("x-amz-object-lock-mode", "COMPLIANCE"),
        ("x-amz-object-lock-retain-until-date", held.as_str()),
    ];
    let hold = [("x-amz-object-lock-legal-hold", "ON")];
    let bypass = ("x-amz-bypass-governance-retention", "true");
    let retention = |mode: &str, ms: i64| {
        format!(
            "<Retention><Mode>{mode}</Mode><RetainUntilDate>{}</RetainUntilDate></Retention>",
            iso(ms)
        )
    };
    let hold_xml = |s: &str| format!("<LegalHold><Status>{s}</Status></LegalHold>");
    type Lock<'a> = &'a [(&'a str, &'a str)];
    let operations: &[(&str, Lock<'_>)] = &[
        ("list", &[]),
        ("list versions", &[]),
        ("versions of a file", &[]),
        ("head", &[]),
        ("head of a deleted file", &[]),
        ("download", &[]),
        ("upload", &[]),
        ("upload in parts", &[]),
        ("tags", &[]),
        ("delete", &[]),
        ("delete in a batch", &[]),
        ("restore", &[]),
        ("delete version", &[]),
        ("delete all versions", &[]),
        ("delete version GOVERNANCE", &governance),
        ("bypass version GOVERNANCE", &governance),
        ("bypass version COMPLIANCE", &compliance),
        ("bypass version held", &hold),
        ("extend", &governance),
        ("shorten", &governance),
        ("shorten COMPLIANCE", &compliance),
        ("hold", &[]),
        ("release", &hold),
        ("make current", &[]),
    ];
    let mut tally = std::collections::BTreeMap::<&str, [usize; 2]>::new();
    let mut differ = Vec::new();
    for (who, user) in &people {
        let key = l.key(user);
        // No rule speaks of the third folder: it tells something new only of
        // those who have one for the first.
        let by_rule = who.contains("folder") || who.contains("policy");
        for folder in &["a", "b", "c"][..if by_rule { 3 } else { 2 }] {
            for (n, (op, lock)) in operations.iter().enumerate() {
                let name = |via: &str| format!("{folder}/{n}-{user}-{via}");
                let (s3, con) = (name("s3"), name("console"));
                let v_s3 = l.file(&owner_key, &s3, lock).await;
                let v_con = l.file(&owner_key, &con, lock).await;
                let marker = match *op {
                    "head of a deleted file" | "restore" => {
                        // Not through the S3 API: nobody deletes in one of
                        // the folders.
                        let by = l.principal(&owner);
                        let gone = engine.delete_object(B, &con, None, false, Some(&by));
                        gone.await.unwrap();
                        let gone = engine.delete_object(B, &s3, None, false, Some(&by));
                        gone.await.unwrap().version_id.unwrap()
                    }
                    _ => String::new(),
                };
                let prefix = format!("{folder}/");
                let file = con.rsplit('/').next().unwrap();
                let version = [("versionId", v_s3.as_str())];
                let sent = |m: &'static str, q: &[(&str, &str)], h: Lock<'_>, body: String| {
                    let c = call(m, B, &s3, q, h);
                    let (l, key) = (&l, &key);
                    async move { l.s3(key, c, body.as_bytes()).await }
                };
                let none = String::new;
                let purged = |versions: &[&str], bypass: bool| {
                    let told = l.purge(user, &con, versions, bypass, None, None);
                    let done = l.purge(user, &con, versions, bypass, Some(file), None);
                    let code = |e: &ProtocolError| e.reason.as_ref().unwrap().code.clone();
                    assert_eq!(
                        told.as_ref().map(Gone::counts).map_err(code),
                        done.as_ref().map(Gone::counts).map_err(code),
                        "{who}, {folder}, {op}: counted is not done"
                    );
                    done.and_then(|gone| match gone.kept.first() {
                        None => Ok(()),
                        Some((_, code)) => Err(refuse(code, [])),
                    })
                };
                let later = until + DAY_MS;
                let sooner = until - DAY_MS;
                let (api, console): (Got, Result<(), ProtocolError>) = match *op {
                    "list" => (
                        {
                            let q = [("list-type", "2"), ("prefix", &prefix), ("delimiter", "/")];
                            l.s3(&key, call("GET", B, "", &q, &[]), b"").await
                        },
                        l.list(user, &prefix, "current").map(|_| ()),
                    ),
                    "list versions" => (
                        {
                            let q = [("versions", ""), ("prefix", &prefix), ("delimiter", "/")];
                            l.s3(&key, call("GET", B, "", &q, &[]), b"").await
                        },
                        l.list(user, &prefix, "latest").map(|_| ()),
                    ),
                    "versions of a file" => (
                        {
                            let q = [("versions", ""), ("prefix", &s3)];
                            l.s3(&key, call("GET", B, "", &q, &[]), b"").await
                        },
                        l.version_list(user, &con).map(|_| ()),
                    ),
                    "head" => (
                        sent("HEAD", &[], &[], none()).await,
                        l.head(user, &con, None).map(|_| ()),
                    ),
                    // S3 says only that it is deleted; the rest is in the
                    // list of its versions.
                    "head of a deleted file" => (
                        {
                            let head = sent("HEAD", &[], &[], none()).await;
                            match head.headers.contains_key("x-amz-delete-marker") {
                                true => {
                                    let q = [("versions", ""), ("prefix", &s3)];
                                    l.s3(&key, call("GET", B, "", &q, &[]), b"").await
                                }
                                false => head,
                            }
                        },
                        l.head(user, &con, None).map(|d| {
                            assert_eq!(d.entry.deleted.unwrap().last_version_id, Some(v_con));
                        }),
                    ),
                    "download" => (
                        sent("GET", &[], &[], none()).await,
                        match l.link(user, &con, "download", |_| {}) {
                            Ok(link) => {
                                let got = l.follow(&link[0], b"").await;
                                assert_eq!(got.body, b"content", "{who}");
                                Ok(())
                            }
                            Err(e) => Err(e),
                        },
                    ),
                    "upload" => (
                        sent("PUT", &[], &[], "new".into()).await,
                        match l.link(user, &con, "upload", |_| {}) {
                            Ok(link) => {
                                let got = l.follow(&link[0], b"new").await;
                                assert!(got.ok(), "{who}: {got:?}");
                                Ok(())
                            }
                            Err(e) => Err(e),
                        },
                    ),
                    "tags" => (
                        {
                            let set = "<Tagging><TagSet><Tag><Key>k</Key><Value>v</Value></Tag>\
                                       </TagSet></Tagging>";
                            sent("PUT", &[("tagging", "")], &[], set.into()).await
                        },
                        l.tag(user, &con, &[("k", "v")], None).map(|_| ()),
                    ),
                    "upload in parts" => (
                        l.in_parts(&key, &s3).await,
                        l.links_in_parts(user, &con, b"new", |_| {})
                            .await
                            .map(|got| assert!(got.ok(), "{who}: {got:?}")),
                    ),
                    "delete" | "delete in a batch" => (
                        match *op {
                            "delete" => sent("DELETE", &[], &[], none()).await,
                            _ => l.batch(&key, &[(&s3, None)], &[]).await,
                        },
                        l.delete(user, &[&con], false, vec![])
                            .and_then(|r| match &r[0].error {
                                None => Ok(()),
                                Some(e) => Err(refuse(&e.code, [])),
                            }),
                    ),
                    "restore" => (
                        l.bring_back(&key, &s3, &v_s3, &marker).await,
                        l.restore(user, &con, None).map(|_| ()),
                    ),
                    "delete version" | "delete version GOVERNANCE" => (
                        sent("DELETE", &version, &[], none()).await,
                        purged(&[&v_con], false),
                    ),
                    "delete all versions" => {
                        let second = l.file(&owner_key, &s3, &[]).await;
                        l.file(&owner_key, &con, &[]).await;
                        let every = [(s3.as_str(), Some(v_s3.as_str())), (&s3, Some(&second))];
                        (l.batch(&key, &every, &[]).await, purged(&[], false))
                    }
                    "bypass version GOVERNANCE"
                    | "bypass version COMPLIANCE"
                    | "bypass version held" => (
                        sent("DELETE", &version, &[bypass], none()).await,
                        purged(&[&v_con], true),
                    ),
                    "extend" => (
                        {
                            let body = retention("GOVERNANCE", later);
                            sent("PUT", &[("retention", "")], &[], body).await
                        },
                        l.retention(user, &con, &v_con, Some(later), Some("GOVERNANCE"), None)
                            .map(|_| ()),
                    ),
                    "shorten" | "shorten COMPLIANCE" => {
                        let mode = if *op == "shorten" {
                            "GOVERNANCE"
                        } else {
                            "COMPLIANCE"
                        };
                        (
                            {
                                let body = retention(mode, sooner);
                                sent("PUT", &[("retention", "")], &[bypass], body).await
                            },
                            l.retention(user, &con, &v_con, Some(sooner), Some(mode), Some(file))
                                .map(|_| ()),
                        )
                    }
                    "hold" => (
                        sent("PUT", &[("legal-hold", "")], &[], hold_xml("ON")).await,
                        l.hold(user, &con, &v_con, true, None).map(|_| ()),
                    ),
                    "release" => (
                        sent("PUT", &[("legal-hold", "")], &[], hold_xml("OFF")).await,
                        l.hold(user, &con, &v_con, false, Some(file)).map(|_| ()),
                    ),
                    "make current" => (
                        {
                            let source = format!("/{B}/{s3}?versionId={v_s3}");
                            sent("PUT", &[], &[("x-amz-copy-source", &source)], none()).await
                        },
                        l.restore(user, &con, Some(&v_con)).map(|_| ()),
                    ),
                    other => panic!("{other}"),
                };
                let allowed = api.ok();
                tally.entry(op).or_default()[usize::from(allowed)] += 1;
                if !allowed {
                    assert_eq!(api.status, 403, "{who}, {folder}, {op}: {api:?}");
                }
                if allowed != console.is_ok() {
                    differ.push(format!(
                        "{who}, {folder}, {op}: S3 {}, console {console:?}",
                        api.status
                    ));
                } else if let Err(e) = console {
                    let code = why(Err::<(), _>(e));
                    // S3 tells a reader that the file is deleted, too.
                    let deleted = *op == "head of a deleted file" && code == "object_deleted";
                    assert!(
                        deleted
                            || matches!(
                                code.as_str(),
                                "access_denied" | "retention" | "legal_hold"
                            ),
                        "{who}, {folder}, {op}: {code}"
                    );
                }
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    // The table says something only where some pass and some do not.
    for (op, [refused, allowed]) in &tally {
        assert!(*refused > 0, "{op}: nobody was refused");
        let never = [
            "delete version GOVERNANCE",
            "bypass version COMPLIANCE",
            "bypass version held",
            "shorten COMPLIANCE",
        ];
        assert_eq!(*allowed > 0, !never.contains(op), "{op}: {allowed} allowed");
    }
}

/// Whoever may not see the versions of a file does not bring it back, even
/// where they write and delete: over the S3 API they would not know what to
/// ask for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_file_comes_back_only_for_those_who_see_versions() {
    let l = Live::start("unseen");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let jan = l.user("jan", &["s3.read", "s3.write"]);
    l.bucket(B, &owner, true).await;
    l.file(&l.key(&owner), "a/f", &[]).await;
    let rule = |actions: &str, on: &str| {
        format!(
            r#"{{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/jan"}},
                 "Action":[{actions}],"Resource":"arn:aws:s3:::{B}{on}"}}"#
        )
    };
    let files = r#""s3:GetObject","s3:GetObjectVersion","s3:PutObject","s3:DeleteObject",
        "s3:DeleteObjectVersion""#;
    let set = |lists: &'static str| {
        let text = l.policy_text(&format!("{},{}", rule(lists, ""), rule(files, "/*")));
        let (engine, by) = (l.run().engine.clone(), l.principal(&owner));
        async move {
            let set = engine.put_bucket_policy(B, Some(&text), Some(&by));
            set.await.unwrap();
        }
    };

    set(r#""s3:ListBucket""#).await;
    let gone = l.delete(&jan, &["a/f"], false, vec![]).unwrap();
    assert!(gone[0].marker_version_id.is_some(), "{gone:?}");
    let refused = l.restore(&jan, "a/f", None).unwrap_err().reason.unwrap();
    assert_eq!(refused.code, "access_denied");
    assert_eq!(refused.params["operation"], "ListObjectVersions");
    assert!(l.listed(&owner, "a/", "current").is_empty());

    set(r#""s3:ListBucket","s3:ListBucketVersions""#).await;
    assert!(l.restore(&jan, "a/f", None).unwrap().is_some());
    assert_eq!(l.listed(&owner, "a/", "current").len(), 1);
}

/// The life of a file: what the folder shows, who deleted it and until when
/// it comes back, its versions, and its details.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_file_is_shown_and_comes_back() {
    use tentaflow_s3::store::lifecycle::{
        due_after, LifecycleConfig, LifecycleRule, NoncurrentExpiration,
    };
    let l = Live::start("files");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, true).await;
    let engine = l.run().engine.clone();
    let rules = LifecycleConfig {
        rules: vec![LifecycleRule {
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
        }],
    };
    engine
        .put_bucket_lifecycle(B, Some(rules), None)
        .await
        .unwrap();

    // A name with what XML, a URL and a path each treat in their own way.
    let name = "p&q/zażółć <1> 100% +.txt";
    let headers = [
        ("content-type", "text/plain"),
        ("x-amz-meta-autor", "K"),
        ("x-amz-tagging", "rok=2026"),
        ("x-amz-checksum-algorithm", "SHA256"),
    ];
    let put = l
        .s3(&key, call("PUT", B, name, &[], &headers), b"one")
        .await;
    assert!(put.ok(), "{put:?}");
    let first = put.headers["x-amz-version-id"].clone();
    let second = l.file(&key, name, &[]).await;
    l.file(&key, "p&q/other", &[]).await;

    let S3Payload::ObjectListResponse { folders, .. } = l.list(&owner, "", "current").unwrap()
    else {
        panic!("wrong answer")
    };
    assert_eq!(folders, ["p&q/"]);
    let shown = l.listed(&owner, "p&q/", "current");
    assert_eq!(shown.len(), 2);
    assert_eq!((shown[1].key.as_str(), shown[1].size), (name, 7));
    assert_eq!(shown[1].version_id, second);

    let head = |version: Option<&str>| l.head(&owner, name, version);
    let d = head(Some(&first)).unwrap();
    assert_eq!(d.content_type.as_deref(), Some("text/plain"));
    let pair = |n: &str, v: &str| S3Pair {
        name: n.into(),
        value: v.into(),
    };
    assert_eq!(d.metadata, [pair("autor", "K")]);
    assert_eq!(d.tags, Some(vec![pair("rok", "2026")]));
    assert_eq!(d.checksum_algorithm.as_deref(), Some("SHA256"));
    // echo -n one | shasum -a 256
    assert_eq!(
        d.checksum_hex.as_deref(),
        Some("7692c3ad3540bb803c020b3aee66cd8887123234ea0c6e7143c0add73ff431ed")
    );
    assert!(!d.entry.latest && d.entry.removed_at_ms.is_some());
    assert_eq!(why(head(Some("nothing"))), "no_such_version");

    let gone = l.delete(&owner, &[name], false, vec![]).unwrap();
    let marker = gone[0].marker_version_id.clone().unwrap();
    assert_eq!(l.listed(&owner, "p&q/", "current").len(), 1);
    let shown = l.listed(&owner, "p&q/", "latest");
    assert_eq!(shown.len(), 2);
    let f = &shown[1];
    assert_eq!((f.version_id.as_str(), f.size), (marker.as_str(), 7));
    let gone = f.deleted.clone().unwrap();
    assert_eq!(gone.by, Some(format!("user:{owner}")));
    assert_eq!(gone.by_name.as_deref(), Some("owner"));
    assert_eq!(gone.last_version_id.as_deref(), Some(second.as_str()));
    assert_eq!(
        gone.restorable_until_ms,
        Some(due_after(f.modified_at_ms, 30))
    );
    assert_eq!(head(None).unwrap().entry.deleted, Some(gone));
    let order: Vec<_> = l
        .versions(&owner, name)
        .into_iter()
        .map(|v| v.version_id)
        .collect();
    assert_eq!(order, [marker, second.clone(), first.clone()]);

    assert_eq!(l.restore(&owner, name, None).unwrap(), Some(second.clone()));
    // Once more is no mistake, and an older version comes back as a copy.
    assert_eq!(l.restore(&owner, name, None).unwrap(), Some(second));
    let copy = l.restore(&owner, name, Some(&first)).unwrap().unwrap();
    let d = head(None).unwrap();
    assert_eq!((d.entry.version_id, d.entry.size), (copy, 3));
    assert_eq!(d.content_type.as_deref(), Some("text/plain"));
    assert_eq!(d.tags, Some(vec![pair("rok", "2026")]));
    assert_eq!(l.versions(&owner, name).len(), 3);
    assert_eq!(why(l.restore(&owner, "nothing", None)), "no_such_key");

    // Without versions a copy over the file, or its deletion, is for good.
    engine
        .put_bucket_versioning(
            B,
            tentaflow_s3::store::lock::Versioning::Suspended,
            Some(&l.principal(&owner)),
        )
        .await
        .unwrap_err();
    l.bucket("plain", &owner, false).await;
    let got = l.s3(&key, call("PUT", "plain", "f", &[], &[]), b"x").await;
    assert!(got.ok(), "{got:?}");
    let delete = |permanent: bool| {
        l.ask(
            &owner,
            S3Payload::ObjectDeleteRequest {
                instance_id: l.inst.clone(),
                bucket: "plain".into(),
                keys: vec!["f".into()],
                permanent,
                expected: vec![],
            },
        )
    };
    let there = || async { l.s3(&key, call("HEAD", "plain", "f", &[], &[]), b"").await };
    assert_eq!(why(delete(false)), "delete_is_permanent");
    assert!(there().await.ok());
    delete(true).unwrap();
    assert_eq!(there().await.status, 404);
    let entries: Vec<_> = l.audit("s3.object.").into_iter().map(|a| a.0).collect();
    assert_eq!(
        entries,
        [
            "s3.object.refused",
            "s3.object.purge",
            "s3.object.purge_done"
        ]
    );
}

/// The catalogue is asked about the very write that is shown. Four files of the
/// same name and content are told apart, also across a deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_version_is_known_to_the_catalogue_by_its_own_write() {
    let l = Live::start("writes");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let stranger = l.user("stranger", &["s3.read"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, true).await;
    let mut versions = vec![];
    for _ in 0..2 {
        versions.push(l.file(&key, "a/f", &[]).await);
        versions.push(l.file(&key, "a/f", &[]).await);
        l.delete(&owner, &["a/f"], false, vec![]).unwrap();
    }
    let known: Vec<_> = versions
        .iter()
        .map(|v| l.head(&owner, "a/f", Some(v)).unwrap().catalogue.unwrap())
        .collect();
    let writes: BTreeSet<_> = known.iter().map(|k| &k.source_version).collect();
    assert_eq!(writes.len(), 4);
    assert_eq!(known[0].native_id, known[1].native_id);
    assert_eq!(known[2].native_id, known[3].native_id);
    assert_ne!(known[1].native_id, known[2].native_id);
    assert_eq!(l.head(&owner, "a/f", None).unwrap().catalogue, None);
    assert!(l.head(&stranger, "a/f", Some(&versions[0])).is_err());
}

/// From the catalogue a person comes to the version that was assessed there,
/// also after it was replaced or deleted. Nothing else is shown for one that
/// is gone, and a previous one needs the right to read versions.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_version_opens_by_its_write_and_nothing_takes_its_place() {
    let l = Live::start("bywrite");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let reader = l.user("reader", &["s3.read"]);
    let stranger = l.user("stranger", &["s3.read"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, true).await;
    let policy = l.policy_text(&format!(
        r#"{{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/reader"}},
             "Action":"s3:GetObject","Resource":"arn:aws:s3:::{B}/*"}}"#
    ));
    let engine = l.run().engine.clone();
    engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();
    let write_of = |version: &str| {
        let known = l.head(&owner, "a/f", Some(version)).unwrap().catalogue;
        known.unwrap().source_version
    };
    let first = l.file(&key, "a/f", &[]).await;
    let one = write_of(&first);
    assert_eq!(l.opened(&owner, B, "a/f", &one), first);
    assert_eq!(l.opened(&reader, B, "a/f", &one), first);
    assert_eq!(l.opened(&stranger, B, "a/f", &one), "access_denied");

    let second = l.file(&key, "a/f", &[]).await;
    assert_eq!(l.opened(&owner, B, "a/f", &one), first);
    assert_eq!(l.opened(&reader, B, "a/f", &one), "access_denied");
    l.delete(&owner, &["a/f"], false, vec![]).unwrap();
    assert_eq!(l.opened(&owner, B, "a/f", &write_of(&second)), second);
    l.file(&key, "a/f", &[]).await;
    assert_eq!(l.opened(&owner, B, "a/f", &one), first);
    // The id of a version is not the id of a write, nor is another file's.
    assert_eq!(l.opened(&owner, B, "a/f", &first), "no_such_version");
    assert_eq!(l.opened(&owner, B, "a/other", &one), "no_such_version");

    l.bucket("plain", &owner, false).await;
    let put = || async {
        let got = l.s3(&key, call("PUT", "plain", "f", &[], &[]), b"x").await;
        assert!(got.ok(), "{got:?}");
        let state = engine
            .version_states("plain", vec![("f".into(), None)])
            .await;
        state.unwrap().remove(0).unwrap().write_id.unwrap()
    };
    let gone = put().await;
    assert_eq!(l.opened(&owner, "plain", "f", &gone), "null");
    let kept = put().await;
    assert_eq!(l.opened(&owner, "plain", "f", &gone), "no_such_version");
    assert_eq!(l.opened(&owner, "plain", "f", &kept), "null");
}

/// The data catalogue offers to open exactly the versions that do open for
/// the person who reads it. Of a place where none does it learns nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_catalogue_offers_only_the_versions_that_open() {
    let l = Live::start("offer");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let reader = l.user("reader", &["s3.read"]);
    let stranger = l.user("stranger", &["s3.read"]);
    // Reads the catalogue and has nothing to do with the store.
    let outsider = l.user("outsider", &[]);
    let key = l.key(&owner);
    let id = l.bucket(B, &owner, true).await.bucket_id;
    let policy = l.policy_text(&format!(
        r#"{{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/reader"}},
             "Action":"s3:GetObject","Resource":"arn:aws:s3:::{B}/*"}},
           {{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/reader"}},
             "Action":"s3:GetObjectVersion","Resource":"arn:aws:s3:::{B}/*",
             "Condition":{{"StringEquals":{{"s3:ExistingObjectTag/stan":"gotowe"}}}}}}"#
    ));
    let engine = l.run().engine.clone();
    engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();
    let versions = [
        l.file(&key, "a/f", &[("x-amz-tagging", "stan=gotowe")])
            .await,
        l.file(&key, "a/f", &[]).await,
        l.file(&key, "a/f", &[]).await,
    ];
    let mut writes: Vec<String> = versions
        .iter()
        .map(|v| l.head(&owner, "a/f", Some(v)).unwrap())
        .map(|object| object.catalogue.unwrap().source_version)
        .collect();
    writes.push("gone".into());

    // The places of the offered ones in `writes`, each checked by opening it.
    let offered = |user: &str, file: &str| -> Vec<usize> {
        let (instance, bucket, open) = l.openable(&l.ctx(user), &id, file, &writes);
        let place = match open.is_empty() {
            true => ("", ""),
            false => (l.inst.as_str(), B),
        };
        assert_eq!((instance.as_str(), bucket.as_str()), place, "{user} {file}");
        for write in &writes {
            let opened = versions.contains(&l.opened(user, B, file, write));
            assert_eq!(open.contains(write), opened, "{user} {file} {write}");
        }
        (0..writes.len())
            .filter(|i| open.contains(&writes[*i]))
            .collect()
    };
    assert_eq!(offered(&owner, "a/f"), [0, 1, 2]);
    // A former version by its own label, the current one without the right to read versions.
    assert_eq!(offered(&reader, "a/f"), [0, 2]);
    assert!(offered(&stranger, "a/f").is_empty());
    assert!(offered(&outsider, "a/f").is_empty());
    assert!(offered(&owner, "a/other").is_empty());
    let elsewhere = super::tests::ctx_in(&l.state, &owner, true, "org-2", None);
    assert!(l.openable(&elsewhere, &id, "a/f", &writes).2.is_empty());

    l.delete(&owner, &["a/f"], false, vec![]).unwrap();
    assert_eq!(offered(&owner, "a/f"), [0, 1, 2]);
    assert_eq!(offered(&reader, "a/f"), [0]);
}

/// A deletion for good needs the file's name, is in the audit log before it
/// starts, keeps what is protected, and never lets an older version take the
/// place of the file it removes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_purge_keeps_what_is_protected_and_brings_nothing_back() {
    let l = Live::start("purge");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.admin"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, true).await;
    let until = iso(now() + DAY_MS);
    let governance = [
        ("x-amz-object-lock-mode", "GOVERNANCE"),
        ("x-amz-object-lock-retain-until-date", until.as_str()),
    ];
    let get = |k: &'static str| {
        let (l, key) = (&l, &key);
        async move { l.s3(key, call("GET", B, k, &[], &[]), b"").await.status }
    };

    let old = l.file(&key, "d/f", &governance).await;
    let held = l
        .file(&key, "d/f", &[("x-amz-object-lock-legal-hold", "ON")])
        .await;
    l.file(&key, "d/f", &[]).await;
    l.file(&key, "d/f2", &[]).await;

    for typed in ["", "d/f", "F"] {
        assert_eq!(
            why(l.purge(&owner, "d/f", &[], false, Some(typed), None)),
            "confirm_required"
        );
    }
    assert_eq!(get("d/f").await, 200);
    let refused = l.audit("s3.object.refused");
    assert_eq!(refused.len(), 3);
    assert_eq!(refused[0].1, format!("s3_object:{B}/d/f"));
    assert!(refused[0].2.contains("confirm_required"), "{refused:?}");

    let kept = vec![
        (old.clone(), "retention".to_string()),
        (held.clone(), "legal_hold".to_string()),
    ];
    // What the count says is what is then done.
    let count = |bypass: bool| {
        let told = l.purge(&owner, "d/f", &[], bypass, None, None).unwrap();
        told.counts()
    };
    let purge = |bypass: bool| {
        let told = count(bypass);
        let done = l.purge(&owner, "d/f", &[], bypass, Some("f"), None);
        let done = done.unwrap();
        assert!(done.done);
        assert_eq!(done.counts(), told);
        told
    };
    assert_eq!(count(false), (1, 0, kept.clone()));
    assert_eq!(count(true), (2, 0, vec![kept[1].clone()]));
    assert_eq!(get("d/f").await, 200, "counting deletes nothing");

    assert_eq!(purge(false), (1, 0, kept.clone()));
    assert_eq!(get("d/f").await, 404, "an older version took its place");
    assert_eq!(l.versions(&owner, "d/f").len(), 3);
    assert_eq!(purge(true), (1, 0, vec![kept[1].clone()]));
    assert_eq!(get("d/f").await, 404);
    l.hold(&owner, "d/f", &held, false, Some("f")).unwrap();
    // The deletion goes last, after the version it hid, and counts apart.
    assert_eq!(purge(false), (1, 1, vec![]));
    assert_eq!(why(l.restore(&owner, "d/f", None)), "no_such_key");
    assert_eq!(get("d/f2").await, 200, "another file lost its versions");

    let entries: Vec<_> = l
        .audit("s3.object.purge")
        .into_iter()
        .map(|a| a.0)
        .collect();
    assert_eq!(
        entries,
        ["s3.object.purge", "s3.object.purge_done"].repeat(3)
    );
}

/// Shortening a retention and removing a hold need the file's name typed in;
/// without it, or without the right, nothing changes and an entry says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn weaker_protection_needs_the_typed_name_and_leaves_an_entry() {
    let l = Live::start("locks");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.admin"]);
    let writer = l.user("writer", &["s3.read", "s3.write"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, true).await;
    l.acl(B, ("user", &writer), "write", "allow");
    l.acl(B, ("user", &writer), "read", "allow");
    let v = l.file(&key, "d/f", &[]).await;
    let (near, far) = (now() + DAY_MS, now() + 9 * DAY_MS);
    let protection = || {
        let p = l.versions(&owner, "d/f")[0].protection.clone();
        (p.mode, p.until_ms, p.legal_hold)
    };
    let gov = Some("GOVERNANCE");
    l.retention(&writer, "d/f", &v, Some(near), gov, None)
        .unwrap();
    l.retention(&writer, "d/f", &v, Some(far), gov, None)
        .unwrap();
    let set = (gov.map(str::to_string), Some(far), false);
    assert_eq!(protection(), set);

    // Who may not shorten it learns why; who may is asked for the name.
    let shorten = |user: &str, until: Option<i64>, typed: Option<&str>| {
        let mode = until.and(gov);
        l.retention(user, "d/f", &v, until, mode, typed)
    };
    assert_eq!(why(shorten(&writer, Some(near), Some("f"))), "retention");
    for (until, typed) in [(Some(near), None), (None, None), (None, Some("d/f"))] {
        assert_eq!(why(shorten(&owner, until, typed)), "confirm_required");
    }
    assert_eq!(protection(), set);
    assert_eq!(l.audit("s3.object.refused").len(), 4);
    // Nobody takes a COMPLIANCE retention back: it asks as well, and only an
    // archive takes one.
    let compliance = |typed| {
        l.retention(
            &owner,
            "d/f",
            &v,
            Some(far + DAY_MS),
            Some("COMPLIANCE"),
            typed,
        )
    };
    assert_eq!(why(compliance(None)), "confirm_required");
    assert_eq!(why(compliance(Some("f"))), "archive_only");
    shorten(&owner, Some(near), Some("f")).unwrap();
    assert_eq!(protection().1, Some(near));
    shorten(&owner, None, Some("f")).unwrap();
    assert_eq!(protection(), (None, None, false));

    l.hold(&writer, "d/f", &v, true, None).unwrap();
    assert_eq!(
        why(l.hold(&writer, "d/f", &v, false, Some("f"))),
        "access_denied"
    );
    assert_eq!(
        why(l.hold(&owner, "d/f", &v, false, None)),
        "confirm_required"
    );
    assert!(protection().2);
    // Who may list the versions but not read their protection is told that
    // it is not known, never that there is none.
    let lister = l.user("lister", &["s3.read"]);
    let policy = l.policy_text(&format!(
        r#"{{"Effect":"Allow","Principal":{{"AWS":"arn:aws:iam::org-1:user/lister"}},
             "Action":["s3:ListBucketVersions","s3:GetObject"],
             "Resource":["arn:aws:s3:::{B}","arn:aws:s3:::{B}/*"]}}"#
    ));
    l.run()
        .engine
        .put_bucket_policy(B, Some(&policy), Some(&l.principal(&owner)))
        .await
        .unwrap();
    let unseen = &l.versions(&lister, "d/f")[0].protection;
    assert!(!unseen.known && !unseen.legal_hold);
    assert!(l.versions(&owner, "d/f")[0].protection.known);
    let refused = l.audit("s3.object.refused");
    assert!(
        refused.last().unwrap().2.contains("legal_hold"),
        "{refused:?}"
    );
    l.hold(&owner, "d/f", &v, false, Some("f")).unwrap();
    assert!(!protection().2);
    assert_eq!(
        why(l.hold(&owner, "nothing", &v, true, None)),
        "no_such_version"
    );

    // A bucket that does not lock says so.
    let b2 = "bez-blokady";
    l.bucket(b2, &owner, false).await;
    let put = l.s3(&key, call("PUT", b2, "f", &[], &[]), b"x").await;
    assert!(put.ok());
    let held = l.ask(
        &owner,
        S3Payload::ObjectLegalHoldSetRequest {
            instance_id: l.inst.clone(),
            bucket: b2.into(),
            key: "f".into(),
            version_id: None,
            on: true,
            confirm: None,
        },
    );
    assert_eq!(why(held), "lock_off");
}

/// A link does one thing, for a week at the most, with the rights its maker
/// has when it is used. It is signed with a key of the console, which is not
/// among the person's keys and cannot be managed; neither is written down.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_has_the_rights_of_its_maker_at_the_moment_of_use() {
    let l = Live::start("links");
    let owner = l.user("owner", &["s3.read", "s3.write", "s3.keys"]);
    let reader = l.user("reader", &["s3.read", "s3.write", "s3.keys"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, true).await;
    l.acl(B, ("user", &reader), "read", "allow");
    l.file(&key, "f", &[]).await;

    let link = l
        .link(&reader, "f", "download", |p| {
            if let S3Payload::ObjectPresignRequest {
                download_name,
                ttl_secs,
                ..
            } = p
            {
                *download_name = Some("wynik ż.txt".into());
                *ttl_secs = 604_800;
            }
        })
        .unwrap()
        .remove(0);
    let got = l.follow(&link, b"").await;
    assert_eq!((got.status, got.body.as_slice()), (200, &b"content"[..]));
    assert_eq!(
        got.headers["content-disposition"],
        "attachment; filename=\"wynik _.txt\"; filename*=UTF-8''wynik%20%C5%BC.txt"
    );
    // Another file, another method, a longer life: not what was signed.
    let url = link.url.expose();
    for (method, url) in [
        ("GET", url.replace("/f?", "/g?")),
        ("PUT", url.to_string()),
        ("GET", url.replace("Expires=604800", "Expires=604801")),
        ("GET", url.replace("Expires=604800", "Expires=86400")),
    ] {
        let got = l.http(method, &url, &[], b"").await;
        assert!(!got.ok(), "{method} {url}: {got:?}");
    }
    for (op, change) in [("download", 604_801), ("download", 0)] {
        let asked = l.link(&reader, "f", op, |p| {
            if let S3Payload::ObjectPresignRequest { ttl_secs, .. } = p {
                *ttl_secs = change;
            }
        });
        assert_eq!(why(asked), "link_too_long");
    }
    assert_eq!(why(l.link(&reader, "f", "upload", |_| {})), "access_denied");
    assert_eq!(why(l.link(&reader, "g", "download", |_| {})), "no_such_key");

    // An account switched off takes its links along, as long as it is off.
    let active = |on: bool| {
        let conn = l.state.db.write().unwrap();
        conn.execute(
            "UPDATE user_accounts SET is_active = ?1 WHERE id = ?2",
            rusqlite::params![on, reader],
        )
        .unwrap();
        repo::bump_s3_generation();
    };
    active(false);
    assert_eq!(l.follow(&link, b"").await.status, 403);
    active(true);
    assert_eq!(l.follow(&link, b"").await.status, 200);

    // The right goes, and every link with it.
    l.acl(B, ("user", &reader), "read", "deny");
    repo::bump_s3_generation();
    assert_eq!(l.follow(&link, b"").await.status, 403);

    // Nothing written down opens anything.
    l.link(&owner, "f", "download", |_| {}).unwrap();
    let made = l.audit("s3.");
    let links = made.iter().filter(|a| a.0 == "s3.link.create").count();
    assert_eq!(links, 2, "each link for somebody else, however short");
    assert!(made
        .iter()
        .all(|a| !a.2.contains("X-Amz") && !a.2.contains("Signature")));
    let console: Vec<_> = repo::s3_key_list(&l.state.db, &l.inst)
        .unwrap()
        .into_iter()
        .filter(|k| k.kind == app::console::KIND && k.user_id.as_deref() == Some(&reader))
        .collect();
    assert_eq!(console.len(), 1, "one key for all requests of a person");
    let shown = l.ask(
        &reader,
        S3Payload::KeyListRequest {
            instance_id: l.inst.clone(),
        },
    );
    let S3Payload::KeyListResponse { keys, .. } = shown.unwrap() else {
        panic!("wrong answer")
    };
    assert!(keys.is_empty(), "{keys:?}");
    let delete = S3Payload::KeyDeleteRequest {
        instance_id: l.inst.clone(),
        access_key_id: console[0].access_key_id.clone(),
    };
    let e = l.ask(&reader, delete).unwrap_err();
    assert_eq!(e.code, ProtocolErrorCode::NotFound);
}

/// The console uploads a large file in parts through links, from its own
/// page: the browser may read the answers there, and nowhere else. Each link
/// is written down with its page (audit N5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_console_uploads_in_parts_from_its_own_page() {
    let l = Live::start("parts");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    l.bucket(B, &owner, true).await;
    let page = "https://tentaflow.example:8090";
    l.state.page_origin.set(page.into()).unwrap();
    let links = |op: &str, id: Option<&str>, parts: &[u32]| {
        l.link(&owner, "big", op, |p| {
            if let S3Payload::ObjectPresignRequest {
                upload_id,
                part_numbers,
                content_type,
                origin,
                ..
            } = p
            {
                *upload_id = id.map(str::to_string);
                *part_numbers = parts.to_vec();
                *content_type = Some("video/mp4".into());
                *origin = Some(page.into());
            }
        })
    };
    let from = |page: &str| vec![("origin".to_string(), page.to_string())];
    // The page says what it sends, which the link could not name.
    let with_sum = |data: &[u8]| {
        let sum = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(data));
        let mut headers = from(page);
        headers.push(("x-amz-checksum-sha256".into(), sum));
        headers
    };
    let start = links("upload_start", None, &[]).unwrap().remove(0);
    assert_eq!(start.headers[0].value, "video/mp4");
    let got = l.follow(&start, b"").await;
    assert!(got.ok(), "{got:?}");
    let x = crate::s3::console::Xml::parse(&got.body).unwrap();
    let id = x.text_of("UploadId").unwrap().to_string();

    let data = [vec![1u8; 5 << 20], vec![2u8; 10]];
    let parts = links("upload_part", Some(&id), &[1, 2]).unwrap();
    let mut body = String::from("<CompleteMultipartUpload>");
    for (link, data) in parts.iter().zip(&data) {
        let got = l
            .http("PUT", link.url.expose(), &with_sum(data), data)
            .await;
        assert!(got.ok(), "{got:?}");
        assert_eq!(got.headers["access-control-allow-origin"], page);
        assert!(got.headers["access-control-expose-headers"].contains("ETag"));
        body.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            link.part_number.unwrap(),
            got.headers["etag"]
        ));
    }
    body.push_str("</CompleteMultipartUpload>");
    let damaged = l
        .http("PUT", parts[0].url.expose(), &with_sum(b"other"), b"x")
        .await;
    assert_eq!(damaged.status, 400, "{damaged:?}");
    let mut copies = from(page);
    copies.push(("x-amz-copy-source".into(), format!("{B}/secret")));
    let copied = l.http("PUT", parts[0].url.expose(), &copies, b"").await;
    assert_eq!(copied.status, 403, "{copied:?}");
    let got = l
        .http(
            "PUT",
            parts[0].url.expose(),
            &from("https://evil.example"),
            b"x",
        )
        .await;
    assert!(!got.headers.contains_key("access-control-allow-origin"));
    let mut asks = from(page);
    asks.push(("access-control-request-method".into(), "PUT".into()));
    let preflight = l.http("OPTIONS", parts[0].url.expose(), &asks, b"").await;
    assert!(preflight.ok(), "{preflight:?}");
    // The part was sent again with other data: the real one once more.
    l.http("PUT", parts[0].url.expose(), &from(page), &data[0])
        .await;

    let complete = links("upload_complete", Some(&id), &[]).unwrap().remove(0);
    let got = l.follow(&complete, body.as_bytes()).await;
    assert!(got.ok(), "{got:?}");
    let f = &l.listed(&owner, "", "current")[0];
    assert_eq!(f.size, (5 << 20) + 10);
    assert_eq!(why(links("upload_part", Some(&id), &[0])), "invalid");
    assert_eq!(why(links("upload_part", None, &[1])), "invalid");
    let wrong_page = l.link(&owner, "big", "upload", |p| {
        if let S3Payload::ObjectPresignRequest { origin, .. } = p {
            *origin = Some("https://*.example".into());
        }
    });
    assert_eq!(why(wrong_page), "invalid");
    let made = l.audit("s3.link.create");
    let pages: Vec<_> = made
        .iter()
        .map(|(_, _, details)| {
            let details: serde_json::Value = serde_json::from_str(details).unwrap();
            details["origin"].as_str().unwrap_or_default().to_string()
        })
        .collect();
    assert_eq!(
        pages,
        [page, page, page],
        "upload_start, upload_part, upload_complete"
    );
}

/// Audit N5: a link answers only a page the instance knows: the console's
/// own, where this session runs, and an address of a host of the instance.
/// Each is written down, but the console's own short look at a picture.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_answers_only_a_page_the_instance_knows() {
    let l = Live::start("pages");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let key = l.key(&owner);
    l.bucket(B, &owner, false).await;
    let put = l.s3(&key, call("PUT", B, "f", &[], &[]), b"content").await;
    assert!(put.ok(), "{put:?}");
    let page = "https://tentaflow.example:8090";
    l.state.page_origin.set(page.into()).unwrap();
    let from_page = |page: &str| {
        l.link(&owner, "f", "download", |p| {
            if let S3Payload::ObjectPresignRequest { origin, .. } = p {
                *origin = Some(page.into());
            }
        })
    };
    for wrong in [
        "https://evil.example",
        "https://tentaflow.example:8091",
        "http://tentaflow.example:8090",
        "https://tentaflow.example:8090/",
    ] {
        assert_eq!(why(from_page(wrong)), "invalid", "{wrong}");
    }
    for known in [page, l.base.as_str()] {
        let link = from_page(known).unwrap().remove(0);
        let got = l
            .http(
                "GET",
                link.url.expose(),
                &[("origin".into(), known.into())],
                b"",
            )
            .await;
        assert!(got.ok(), "{known}: {got:?}");
        assert_eq!(got.headers["access-control-allow-origin"], known);
    }

    // The console's own short look at a picture is not written down one by
    // one; a longer link, one to share, one with a file name and one to
    // upload are.
    let written = || l.audit("s3.link.create").len();
    let before = written();
    let link = |op: &str, ttl: u32, page: Option<&str>, name: Option<&str>| {
        l.link(&owner, "f", op, |p| {
            if let S3Payload::ObjectPresignRequest {
                ttl_secs,
                origin,
                download_name,
                ..
            } = p
            {
                *ttl_secs = ttl;
                *origin = page.map(str::to_string);
                *download_name = name.map(str::to_string);
            }
        })
        .unwrap();
    };
    link("download", 60, Some(page), None);
    assert_eq!(written(), before, "a preview was written down");
    link("download", 61, Some(page), None);
    link("download", 60, None, None);
    link("download", 60, Some(page), Some("f.txt"));
    link("upload", 60, Some(page), None);
    assert_eq!(written(), before + 4);
}

/// Every message about files stops at the door: without a right to the
/// instance's data, from another organization, and where the instance does not
/// run. A bucket whose node is away is named only to whoever may know it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_messages_are_refused_at_the_door() {
    use super::tests::{ctx, ctx_in, host, instance, new_user, send, their_bucket};
    let (state, inst, admin) = instance();
    let every = |bucket: &str| {
        let (instance_id, bucket, key) = (inst.clone(), bucket.to_string(), "k".to_string());
        vec![
            S3Payload::ObjectListRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                prefix: String::new(),
                view: "current".into(),
                cursor: None,
                limit: 10,
            },
            S3Payload::ObjectVersionListRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                cursor: None,
                limit: 10,
            },
            S3Payload::ObjectHeadRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_id: None,
                source_version: None,
            },
            S3Payload::ObjectPresignRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                operation: "download".into(),
                version_id: None,
                upload_id: None,
                part_numbers: vec![],
                content_type: None,
                download_name: None,
                ttl_secs: 60,
                origin: None,
                only_new: false,
                expected_etag: None,
            },
            S3Payload::ObjectDeleteRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                keys: vec![key.clone()],
                permanent: false,
                expected: vec![],
            },
            S3Payload::ObjectRestoreRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_id: None,
            },
            S3Payload::ObjectPurgeRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_ids: vec![],
                bypass_governance: false,
                dry_run: false,
                confirm: "k".into(),
                plan: None,
            },
            S3Payload::ObjectPurgeStatusRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                work: "w".into(),
            },
            S3Payload::ObjectRetentionSetRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_id: None,
                mode: None,
                until_ms: None,
                confirm: None,
            },
            S3Payload::ObjectLegalHoldSetRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_id: None,
                on: true,
                confirm: None,
            },
            S3Payload::ObjectTagsSetRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_id: None,
                tags: vec![],
                expected_etag: None,
            },
            S3Payload::ObjectDescribeRequest {
                instance_id: instance_id.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
                version_id: None,
                set: vec![],
                expected_etag: None,
            },
            S3Payload::ObjectDescribedRequest {
                instance_id,
                bucket,
                key,
            },
        ]
    };
    let stranger = new_user(&state, &inst, "stranger", &["s3.keys"]);
    let reader = new_user(&state, &inst, "reader", &["s3.read"]);
    for p in every("b") {
        let e = send(&ctx(&state, &stranger, false), p.clone()).unwrap_err();
        assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{p:?}");
        let e = send(&ctx_in(&state, &admin, true, "org-2", None), p.clone()).unwrap_err();
        assert_eq!(e.message, "the instance belongs to another organization");
        assert_eq!(why(send(&ctx(&state, &reader, false), p)), "not_running");
    }
    host(&state, &inst, "node-x");
    their_bucket(&state, &inst);
    for p in every("theirs") {
        let e = send(&ctx(&state, &admin, false), p.clone()).unwrap_err();
        let r = e.reason.clone().unwrap_or_else(|| panic!("{e:?}"));
        assert_eq!(
            (r.code.as_str(), r.params["node"].as_str()),
            ("node_unreachable", "node-x")
        );
        // This node has no mesh here, so the request did not leave it.
        assert!(!r.params.contains_key("outcome"));
        let e = send(&ctx(&state, &reader, false), p).unwrap_err();
        assert!(!format!("{e:?}").contains("node-x"), "{e:?}");
        assert_eq!(e.reason.unwrap().code, "bucket_unreachable");
    }
}
