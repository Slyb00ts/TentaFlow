// =============================================================================
// File: dispatch/s3/rights.rs - who may do what, and why (S3-7).
//
//       The answers come from the check every S3 request goes through
//       (`tentaflow_s3::authz`), asked about a request that is not made. A
//       bucket's home node answers for it, with the policy and the settings
//       it keeps; a question about all buckets is put to every node that
//       keeps some, and a node that is away is named in the answer.
//
//       Anybody may ask about themselves and about their own keys. The rights
//       of somebody else are shown to whoever administers the bucket, of
//       somebody else's key to an `s3.admin`.
// =============================================================================

use std::time::Duration;

use parking_lot::Mutex;
use tentaflow_protocol::s3::{
    S3Address, S3KeyBucketRights, S3KeyRights, S3KeyScope, S3NodeRef, S3Right, S3SharedBucket,
    S3SharedBucketAdmin,
};
use tentaflow_protocol::ErrorReason;
use tentaflow_s3::authz::{self, Answer, Caller, ConnInfo, Question, Refusal};
use tentaflow_s3::policy::Facts;

use super::objects::{reason, refuse, require_files, subject_name};
use super::settings::naming_to_wire;
use super::*;
use crate::auth::ready_roles::right;
use crate::dispatch::read_rights;
use crate::s3::platform::Ground;

/// Most folders of one bucket whose rights are told apart.
const MAX_PLACES: usize = 100;
/// Most keys in one question.
const MAX_KEYS: usize = 100;
/// How long one node may take to answer a question put to all of them.
const ASK_LIMIT: Duration = Duration::from_secs(15);
/// A name no pattern is written for.
const ANY: &str = "5d0c1f7e9a";

/// A part of a bucket with rights of its own.
struct Place {
    /// `folder/`, the name of a file, or a pattern.
    shown: String,
    key: String,
    /// The folder, when it is one that can be listed.
    list: Option<String>,
}

impl Place {
    fn of(pattern: &str) -> Self {
        let fixed = pattern.strip_suffix('*').unwrap_or(pattern);
        if fixed != pattern && !fixed.contains(['*', '?']) {
            return Self {
                shown: fixed.to_string(),
                key: format!("{fixed}{ANY}"),
                list: Some(fixed.to_string()),
            };
        }
        // A prefix condition may name the folder itself.
        Self {
            shown: pattern.to_string(),
            key: pattern.replace('*', ANY).replace('?', "x"),
            list: pattern.ends_with('/').then(|| pattern.to_string()),
        }
    }
}

/// Somebody whose rights in one bucket are asked about.
struct Asked<'a> {
    ctx: &'a HandlerContext,
    run: &'a app::Running,
    instance_id: &'a str,
    bucket: &'a repo::DbS3Bucket,
    row: &'a repo::DbS3AccessKey,
    scope: &'a S3KeyScope,
    caller: &'a Caller,
    places: Vec<Place>,
}

impl<'a> Asked<'a> {
    async fn new(
        ctx: &'a HandlerContext,
        run: &'a app::Running,
        instance_id: &'a str,
        bucket: &'a repo::DbS3Bucket,
        who: &'a Who,
    ) -> Result<Self, ProtocolError> {
        let settings = run.engine.bucket_settings(&bucket.bucket).await;
        let mut patterns: BTreeSet<String> = settings
            .map_err(engine_err)?
            .and_then(|(_, c)| Some(c.policy.as_ref()?.parsed.key_patterns(&bucket.bucket)))
            .unwrap_or_default();
        patterns.extend(
            who.scope
                .prefixes
                .iter()
                .filter_map(|p| p.split_once('/'))
                .filter(|(b, _)| *b == bucket.bucket)
                .map(|(_, p)| format!("{p}*")),
        );
        let mut places: Vec<Place> = patterns.iter().map(|p| Place::of(p)).collect();
        places.sort_by(|a, b| a.shown.cmp(&b.shown));
        places.dedup_by(|a, b| a.shown == b.shown);
        places.truncate(MAX_PLACES);
        Ok(Self {
            ctx,
            run,
            instance_id,
            bucket,
            row: &who.row,
            scope: &who.scope,
            caller: &who.caller,
            places,
        })
    }

    /// Whether one request would pass, and why. A `version` is asked about by
    /// its id, as the request names it.
    async fn ask(
        &self,
        operation: &str,
        key: Option<&str>,
        list: Option<&str>,
        version: Option<&str>,
    ) -> Result<(bool, ErrorReason), ProtocolError> {
        let ground = Mutex::new(None);
        let own = |req: &tentaflow_s3::AuthzRequest<'_>| {
            let g = self.run.platform.weigh(self.row, self.scope, req)?;
            *ground.lock() = Some(g);
            g.grant()
                .ok_or_else(|| tentaflow_s3::Error::AccessDenied(String::new()))
        };
        let q = Question {
            operation,
            bucket: Some(&self.bucket.bucket),
            key,
            list_prefix: list,
            away: false,
            facts: Facts {
                prefix: list.filter(|p| !p.is_empty()).map(str::to_string),
                version_id: version.map(str::to_string),
                ..Default::default()
            },
        };
        let answer = authz::explain(&self.run.engine, self.caller, q, &own)
            .await
            .map_err(engine_err)?;
        let action = crate::s3::platform::op_action(operation);
        let ground = *ground.lock();
        let allowed = !matches!(answer, Answer::Refused(_));
        let why = match answer {
            Answer::Own | Answer::Refused(Refusal::Own(_)) => match ground {
                Some(g) => self.ground(g, action)?,
                None => reason("no_grant", []),
            },
            Answer::Policy => reason("policy", []),
            Answer::Refused(Refusal::BucketPolicy) => reason("policy_deny", []),
            Answer::Refused(Refusal::LockByPolicy) => reason("policy_no_lock", []),
            Answer::Refused(_) => reason("no_grant", []),
        };
        Ok((allowed, why))
    }

    fn ground(&self, g: Ground, action: &str) -> Result<ErrorReason, ProtocolError> {
        Ok(match g {
            Ground::Owner => reason("owner", []),
            Ground::Acl => self.by_acl("acl", action, "allow")?,
            Ground::AclDeny => self.by_acl("acl_deny", action, "deny")?,
            Ground::HoldAclDeny => self.by_acl("acl_deny", "admin", "deny")?,
            Ground::OrgAdmin => reason("org_admin", []),
            Ground::Scope | Ground::MayNotCreate => reason("key_scope", []),
            Ground::Address => reason("key_address", []),
            Ground::Role(a) => reason("role", [("permission", format!("s3.{a}"))]),
            Ground::Tables => reason("tables_bucket", []),
            Ground::Session | Ground::NotAPerson => reason("person_only", []),
            Ground::NotAdministrator => reason("not_administrator", []),
            Ground::NoGrant | Ground::NoBucket => reason("no_grant", []),
        })
    }

    /// Whose entry of the access list decides: the person's or program's own,
    /// or a group's. Their own comes first, as in the check itself.
    fn by_acl(&self, code: &str, action: &str, level: &str) -> Result<ErrorReason, ProtocolError> {
        let rows = repository::resource_permissions::list_for_resource(
            &self.ctx.state.db,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(self.instance_id, &self.bucket.bucket_id),
        )
        .map_err(db_err)?;
        let decides = |r: &repository::resource_permissions::ResourcePermission| {
            r.access_level == level && (r.action == action || r.action == "*")
        };
        let user = self
            .row
            .user_id
            .as_deref()
            .filter(|_| self.row.kind != "service");
        let own = match user {
            Some(u) => ("user", u),
            None => (
                "api_key",
                self.row.api_key_uid.as_deref().unwrap_or_default(),
            ),
        };
        let itself = rows
            .iter()
            .any(|r| decides(r) && (r.subject_type.as_str(), r.subject_id.as_str()) == own);
        if let Some(user) = user.filter(|_| !itself) {
            for g in repository::get_user_groups(&self.ctx.state.db, user).map_err(db_err)? {
                let its = |r: &&repository::resource_permissions::ResourcePermission| {
                    decides(r) && r.subject_type == "group" && r.subject_id == g.id
                };
                if rows.iter().find(its).is_some() {
                    return Ok(reason(
                        code,
                        [("via", "group".to_string()), ("group", g.name)],
                    ));
                }
            }
        }
        Ok(reason(code, [("via", "own".to_string())]))
    }

    /// Whether all the operations pass at one place; the reason is the one of
    /// the first refusal, or of the first operation.
    async fn all(
        &self,
        operations: &[&str],
        place: Option<&Place>,
    ) -> Result<(bool, ErrorReason), ProtocolError> {
        let (key, list) = match place {
            Some(p) => (p.key.as_str(), p.list.as_deref()),
            None => (ANY, Some("")),
        };
        let mut first = None;
        for op in operations {
            let answer = if op.starts_with("List") {
                // A single file or a pattern is not listed by itself.
                let Some(prefix) = list else { continue };
                self.ask(op, None, Some(prefix), None).await?
            } else {
                let version = *op == "DeleteObjectVersion";
                let op = if version { "DeleteObject" } else { op };
                self.ask(op, Some(key), None, version.then_some(ANY))
                    .await?
            };
            if !answer.0 {
                return Ok(answer);
            }
            first.get_or_insert(answer);
        }
        Ok(first.unwrap_or_else(|| (false, reason("no_grant", []))))
    }

    /// The right to do all of `operations`, in the bucket and where a part of
    /// it differs.
    async fn right(&self, action: &str, operations: &[&str]) -> Result<S3Right, ProtocolError> {
        let (allowed, why) = self.all(operations, None).await?;
        let mut right = S3Right {
            action: action.to_string(),
            allowed,
            reason: why,
            folders: vec![],
            except: vec![],
        };
        // Sorted: a folder comes before what is in it.
        let mut differs: Vec<(&str, bool)> = Vec::new();
        for p in &self.places {
            let (here, _) = self.all(operations, Some(p)).await?;
            let around = differs
                .iter()
                .rev()
                .find(|(f, _)| p.shown.starts_with(f))
                .map_or(allowed, |(_, a)| *a);
            if here != around {
                differs.push((&p.shown, here));
                if here {
                    right.folders.push(p.shown.clone());
                } else {
                    right.except.push(p.shown.clone());
                }
            }
        }
        Ok(right)
    }

    async fn read(&self) -> Result<S3Right, ProtocolError> {
        self.right("read", &["GetObject", "ListObjectsV2"]).await
    }

    async fn write(&self) -> Result<S3Right, ProtocolError> {
        self.right("write", &["PutObject"]).await
    }

    /// Changing the settings of the bucket. For a person it is the console's
    /// rule (`require_bucket_admin`), which also lets the owner with `s3.keys`
    /// do it; a program goes by the S3 API's.
    async fn settings(&self) -> Result<S3Right, ProtocolError> {
        let person = self.row.user_id.as_deref();
        let person = person.filter(|_| self.row.kind == app::console::KIND);
        let Some(user) = person else {
            let (allowed, why) = self
                .ask("PutBucketLifecycleConfiguration", None, None, None)
                .await?;
            return Ok(plain("settings", allowed, why));
        };
        let holds = |action: &str| self.run.platform.matrix(user, action);
        if holds("admin") {
            return Ok(plain("settings", true, reason("org_admin", [])));
        }
        if !holds("keys") {
            let need = [("permission", "s3.keys".to_string())];
            return Ok(plain("settings", false, reason("role", need)));
        }
        let owner = self.bucket.owner_subject() == format!("user:{user}");
        let acl = bucket_acl(self.ctx, self.instance_id, self.bucket, "admin", user)?;
        Ok(match acl {
            Some(true) => plain("settings", true, self.by_acl("acl", "admin", "allow")?),
            Some(false) => plain("settings", false, self.by_acl("acl_deny", "admin", "deny")?),
            None if owner => plain("settings", true, reason("owner", [])),
            None => plain("settings", false, reason("not_administrator", [])),
        })
    }
}

fn plain(action: &str, allowed: bool, reason: ErrorReason) -> S3Right {
    S3Right {
        action: action.to_string(),
        allowed,
        reason,
        folders: vec![],
        except: vec![],
    }
}

fn anywhere(r: &S3Right) -> bool {
    r.allowed || !r.folders.is_empty()
}

/// A person or a key as the S3 check sees them.
struct Who {
    row: repo::DbS3AccessKey,
    /// Without the addresses it may be used from: the question is what it may
    /// do there.
    scope: S3KeyScope,
    caller: Caller,
}

impl Who {
    fn key(run: &app::Running, row: repo::DbS3AccessKey) -> Result<Self, ProtocolError> {
        let scope: S3KeyScope = serde_json::from_str(&row.scope_json)
            .map_err(|_| ProtocolError::internal("the key's scope does not read"))?;
        let principal = run.platform.principal_of(&row).map_err(db_err)?;
        Ok(Self {
            scope: S3KeyScope {
                source_ips: vec![],
                ..scope
            },
            caller: Caller {
                principal: Some(principal),
                session_policy: None,
                conn: ConnInfo {
                    ip: None,
                    secure: true,
                },
            },
            row,
        })
    }

    /// A person with no key in between, as the console uses the API for them.
    fn person(
        run: &app::Running,
        instance_id: &str,
        org_id: &str,
        user_id: &str,
    ) -> Result<Self, ProtocolError> {
        Self::key(
            run,
            repo::DbS3AccessKey {
                access_key_id: String::new(),
                instance_id: instance_id.to_string(),
                org_id: org_id.to_string(),
                kind: app::console::KIND.into(),
                user_id: Some(user_id.to_string()),
                project_id: None,
                api_key_uid: None,
                name: String::new(),
                scope_json: "{}".into(),
                status: "active".into(),
                created_at: 0,
                created_by: user_id.to_string(),
                expires_at: None,
                last_used_at: None,
                updated_at: 0,
                status_version: String::new(),
            },
        )
    }
}

/// Whether the caller may read, or write, the files of a bucket of this node under
/// `prefix`, by the check every S3 request of theirs goes through: what the console
/// lets them do there. The save of a flow asks it of a block that reads or writes there;
/// a bucket of another organization or another node is not theirs to name.
pub(crate) fn person_may(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    prefix: &str,
    write: bool,
) -> Result<bool, ProtocolError> {
    if require_files(ctx, instance_id).is_err() {
        return Ok(false);
    }
    may_as(ctx, user_id(ctx)?, instance_id, bucket, prefix, write)
}

/// Whether the person who chose a bucket for a block, account `user`, may still read, or
/// write, its files under `prefix`: what a run of the flow will ask for them. A closed
/// account may not. The save of a flow asks it to know whether the block needs another
/// person to choose the bucket.
pub(crate) fn grantor_may(
    ctx: &HandlerContext,
    user: &str,
    instance_id: &str,
    bucket: &str,
    prefix: &str,
    write: bool,
) -> Result<bool, ProtocolError> {
    let account = repository::get_user_account_by_id(&ctx.state.db, user).map_err(db_err)?;
    if !account.is_some_and(|account| account.is_active) {
        return Ok(false);
    }
    may_as(ctx, user, instance_id, bucket, prefix, write)
}

/// What the S3 check lets a person of the caller's organization do with the files of a
/// bucket of this node under `prefix`.
fn may_as(
    ctx: &HandlerContext,
    user: &str,
    instance_id: &str,
    bucket: &str,
    prefix: &str,
    write: bool,
) -> Result<bool, ProtocolError> {
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let org = org_of(ctx)?;
    let Some(row) = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket)
        .map_err(db_err)?
        .filter(|b| b.org_id == org && b.home_node == app::local_node_id())
    else {
        return Ok(false);
    };
    let who = Who::person(&run, instance_id, org, user)?;
    let operation = if write { "PutObject" } else { "GetObject" };
    let key = format!("{prefix}{ANY}");
    let may = about(&row, async {
        let asked = Asked::new(ctx, &run, instance_id, &row, &who).await?;
        Ok(asked.ask(operation, Some(&key), None, None).await?.0)
    })?;
    Ok(may.unwrap_or(false))
}

/// The caller's own row of the question, before anything about it is said.
pub(super) fn require_bucket_rights(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    subject_type: &str,
    subject_id: &str,
) -> Result<(), ProtocolError> {
    let mine = match subject_type {
        "me" => true,
        "user" => subject_id == user_id(ctx)?,
        "key" => own_key(ctx, instance_id, subject_id)?,
        _ => return Err(refuse("invalid", [("field", "subject_type".to_string())])),
    };
    if mine {
        require_files(ctx, instance_id)
    } else {
        require_bucket_admin(ctx, instance_id, bucket).map(|_| ())
    }
}

fn own_key(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
) -> Result<bool, ProtocolError> {
    let me = user_id(ctx)?;
    Ok(repo::s3_key_get(&ctx.state.db, access_key_id)
        .map_err(db_err)?
        .is_some_and(|k| {
            k.instance_id == instance_id && k.kind != "service" && k.user_id.as_deref() == Some(me)
        }))
}

pub(super) fn of_bucket(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    subject_type: &str,
    subject_id: &str,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_rights(ctx, instance_id, bucket, subject_type, subject_id)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let org = org_of(ctx)?;
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket)
        .map_err(db_err)?
        .filter(|b| b.org_id == org)
        .ok_or_else(|| refuse("no_such_bucket", []))?;
    let row = the_one_meant(row)?;
    let (who, subject_name, usable) = match subject_type {
        "key" => {
            let key = key_of_instance(ctx, instance_id, subject_id)?;
            if key.org_id != org {
                return Err(no_such_key());
            }
            let usable = run.platform.usable(&key.access_key_id).map_err(db_err)?;
            let name = key.name.clone();
            (Who::key(&run, key)?, Some(name), usable)
        }
        _ => {
            let user = match subject_type {
                "me" => user_id(ctx)?,
                _ => subject_id,
            };
            // Of a person outside the bucket's organization not even that
            // the account exists is told (audit N7).
            if user != user_id(ctx)? && !in_organization(ctx, &row.org_id, "user", user)? {
                return Err(refuse("no_such_user", []));
            }
            let usable = repository::get_user_account_by_id(&ctx.state.db, user)
                .map_err(db_err)?
                .ok_or_else(|| refuse("no_such_user", []))?
                .is_active;
            let name = subject_name(ctx, instance_id, &format!("user:{user}"))?;
            (Who::person(&run, instance_id, org, user)?, name, usable)
        }
    };
    let rights = async {
        let a = Asked::new(ctx, &run, instance_id, &row, &who).await?;
        let write = a.write().await?;
        let mut naming = None;
        if write.allowed || !write.folders.is_empty() {
            // Settings that do not read let nobody in; the rights say so.
            let cfg = run.engine.bucket_config(&row.bucket).await.ok();
            let rules = cfg.and_then(|c| c.naming).filter(|n| n.enabled);
            naming = rules.as_ref().map(naming_to_wire);
        }
        let rights = vec![
            a.read().await?,
            write,
            a.right("delete", &["DeleteObject"]).await?,
            // `DeleteObject` only hides a file where versions are kept.
            a.right("purge", &["DeleteObjectVersion", "ListObjectVersions"])
                .await?,
            a.right("protect", &["PutObjectRetention", "PutObjectLegalHold"])
                .await?,
            a.settings().await?,
            a.right(
                "bypass_governance",
                &["BypassGovernanceRetention", "DeleteObjectVersion"],
            )
            .await?,
            plain("delete_compliance", false, reason("compliance_never", [])),
            a.right("remove_legal_hold", &["RemoveObjectLegalHold"])
                .await?,
        ];
        Ok((rights, naming))
    };
    let (rights, naming) = about(&row, rights)?.ok_or_else(|| refuse("no_such_bucket", []))?;
    // The screen of a bucket opens with this question, so to somebody who came
    // by a link and has no right there the answer is the refusal.
    if subject_type == "me"
        && !rights.iter().any(anywhere)
        && require_bucket_admin(ctx, instance_id, bucket).is_err()
    {
        crate::audit::access::refused(
            &ctx.state.db,
            Some(user_id(ctx)?),
            "S3BucketRightsRequest",
            Some(format!("s3_bucket:{bucket}")),
            "no_right",
            "",
        );
    }
    Ok(S3Payload::BucketRightsResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        subject_name: subject_name.unwrap_or_default(),
        usable,
        rights,
        naming,
    })
}

/// What is found out about the bucket `row` names, and no other one; `None`
/// when it is gone by now.
fn about<T>(
    row: &repo::DbS3Bucket,
    questions: impl std::future::Future<Output = Result<T, ProtocolError>>,
) -> Result<Option<T>, ProtocolError> {
    let asked = authz::on_bucket(&row.bucket, &row.bucket_id, questions);
    match block_on(asked)? {
        Ok(told) => Ok(Some(told)),
        Err(e)
            if e.reason
                .as_ref()
                .is_some_and(|r| r.code == "no_such_bucket") =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// What a person or key may do with the files of a bucket; `None` when it is
/// gone by now, or when its settings do not read: nobody may use it then, and
/// the lists still tell of the other buckets of its node.
fn read_and_write(
    ctx: &HandlerContext,
    run: &app::Running,
    instance_id: &str,
    row: &repo::DbS3Bucket,
    who: &Who,
) -> Result<Option<(S3Right, S3Right)>, ProtocolError> {
    let told = about(row, async {
        let a = Asked::new(ctx, run, instance_id, row, who).await?;
        Ok((a.read().await?, a.write().await?))
    });
    match told {
        Err(e)
            if e.reason
                .as_ref()
                .is_some_and(|r| r.code == "settings_unreadable") =>
        {
            Ok(None)
        }
        told => told,
    }
}

/// The answers of every node that keeps buckets of the instance: `here` for
/// this one, the same request passed on to the others.
pub(super) struct Everywhere<T> {
    pub parts: Vec<T>,
    pub away: Vec<S3NodeRef>,
    /// The buckets of the nodes that did not answer.
    pub silent: Vec<repo::DbS3Bucket>,
    pub incomplete: bool,
}

/// Every bucket of the caller's organization.
pub(super) fn org_buckets(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<Vec<repo::DbS3Bucket>, ProtocolError> {
    let org = org_of(ctx)?;
    let mut rows = repo::s3_bucket_list(&ctx.state.db, instance_id).map_err(db_err)?;
    rows.retain(|b| b.org_id == org);
    Ok(rows)
}

/// `buckets` are those the question is about, as this node knows them.
pub(super) fn everywhere<T: Send>(
    ctx: &HandlerContext,
    instance_id: &str,
    buckets: Vec<repo::DbS3Bucket>,
    request: S3Payload,
    here: impl FnOnce(&app::Running, Vec<repo::DbS3Bucket>) -> Result<T, ProtocolError>,
    take: impl Fn(S3Payload) -> Option<T>,
) -> Result<Everywhere<T>, ProtocolError> {
    let local = app::local_node_id();
    let mut homes: BTreeMap<String, Vec<repo::DbS3Bucket>> = BTreeMap::new();
    for b in buckets {
        homes.entry(b.home_node.clone()).or_default().push(b);
    }
    let mine = homes.remove(&local).unwrap_or_default();
    let mut out = Everywhere {
        parts: vec![],
        away: vec![],
        silent: vec![],
        incomplete: false,
    };
    let mut missing = Vec::new();
    match app::running(instance_id) {
        Some(run) => out.parts.push(here(&run, mine)?),
        // The node that asked counts this one among those that are away.
        None if !ctx.origin.is_local() => return Err(not_running(instance_id)),
        None if !mine.is_empty() => missing.push((local, mine)),
        None => {}
    }
    // The node that was asked puts the answers together.
    if ctx.origin.is_local() && !homes.is_empty() {
        let body = tentaflow_protocol::cbor::encode(&MessageBody::S3Body(request))
            .map_err(|e| ProtocolError::internal(format!("message body encode failed: {e}")))?;
        let asked = homes.keys().map(|node| {
            let ask = super::super::app_route::forward_to_node(ctx, node, body.clone());
            tokio::time::timeout(ASK_LIMIT, ask)
        });
        // The limit needs the runtime from the start.
        let answers = block_on(async { futures::future::join_all(asked).await })?;
        for (home, answer) in homes.into_iter().zip(answers) {
            let part = match answer {
                Ok(Ok(MessageBody::S3Body(p))) => take(p),
                Ok(Ok(_)) => None,
                Ok(Err(e)) => {
                    tracing::info!(peer = %home.0, "s3: no answer from there: {}", e.message);
                    None
                }
                Err(_) => {
                    tracing::info!(peer = %home.0, "s3: no answer from there in time");
                    None
                }
            };
            match part {
                Some(p) => out.parts.push(p),
                None => missing.push(home),
            }
        }
    }
    for (node, buckets) in missing {
        let mut known = false;
        for b in &buckets {
            known = known || may_know_home(ctx, instance_id, b)?;
        }
        out.silent.extend(buckets);
        if known {
            out.away.push(S3NodeRef {
                name: super::super::app_route::node_display_name(ctx, &node),
                node_id: node,
            });
        } else {
            out.incomplete = true;
        }
    }
    Ok(out)
}

pub(super) fn shared_buckets(
    ctx: &HandlerContext,
    instance_id: &str,
    person: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let me = match person {
        Some(person) if person != user_id(ctx)? => {
            read_rights::require(ctx, right::IAM_READ)?;
            if !in_organization(ctx, org_of(ctx)?, "user", person)? {
                return Err(refuse("no_such_user", []));
            }
            person
        }
        _ => {
            require_files(ctx, instance_id)?;
            user_id(ctx)?
        }
    };
    let here = |run: &app::Running, rows: Vec<repo::DbS3Bucket>| {
        let who = Who::person(run, instance_id, org_of(ctx)?, me)?;
        let mut out = Vec::new();
        for row in &rows {
            let Some((read, write)) = read_and_write(ctx, run, instance_id, row, &who)? else {
                continue;
            };
            let mine = row.owner_subject() == format!("user:{me}");
            if mine || anywhere(&read) || anywhere(&write) {
                let kept = kept_here(instance_id, row)?;
                let admin = administers(ctx, instance_id, row)?.then(|| S3SharedBucketAdmin {
                    quota: quota_of(row),
                    used: kept.used,
                    project_id: row.project_id.clone(),
                });
                out.push(S3SharedBucket {
                    name: row.bucket.clone(),
                    owner: row.owner_subject(),
                    owner_name: subject_name(ctx, instance_id, &row.owner_subject())?,
                    mine,
                    home_node: row.home_node.clone(),
                    versioning: row.versioning.clone(),
                    object_lock: row.object_lock_enabled,
                    read,
                    write,
                    template: kept.template,
                    admin,
                });
            }
        }
        Ok(out)
    };
    let all = everywhere(
        ctx,
        instance_id,
        org_buckets(ctx, instance_id)?,
        S3Payload::SharedBucketListRequest {
            instance_id: instance_id.to_string(),
            person: person.map(str::to_string),
        },
        here,
        |p| match p {
            S3Payload::SharedBucketListResponse { buckets, .. } => Some(buckets),
            _ => None,
        },
    )?;
    let mut buckets: Vec<_> = all.parts.into_iter().flatten().collect();
    buckets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(S3Payload::SharedBucketListResponse {
        instance_id: instance_id.to_string(),
        buckets,
        away: all.away,
        incomplete: all.incomplete,
    })
}

/// The bucket the data catalogue names by its id, with its instance; `None` for a caller whom that
/// instance would refuse anyway.
fn catalogued(
    ctx: &HandlerContext,
    bucket_id: &str,
) -> Result<Option<(String, repo::DbS3Bucket)>, ProtocolError> {
    let org = org_of(ctx)?;
    let db = &ctx.state.db;
    for (instance_id, ..) in repository::list_package_instances(db, PACKAGE_ID).map_err(db_err)? {
        let row = repo::s3_bucket_by_id(db, &instance_id, bucket_id).map_err(db_err)?;
        let Some(row) = row else { continue };
        let owner = repo::s3_instance_org(db, &instance_id).map_err(db_err)?;
        let admitted = row.org_id == org
            && owner.as_deref() == Some(org)
            && require_files(ctx, &instance_id).is_ok();
        return Ok(admitted.then_some((instance_id, row)));
    }
    Ok(None)
}

/// Which versions of a file the caller may open, by the check the request that opens one goes
/// through. The bucket's home answers. Everything else is left out without a reason: whoever reads
/// the catalogue learns nothing here about a place that is not theirs.
pub(super) fn openable(
    ctx: &HandlerContext,
    bucket_id: &str,
    key: &str,
    source_versions: &[String],
) -> Result<S3Payload, ProtocolError> {
    if source_versions.len() > MAX_KEYS {
        return Err(refuse("too_many", [("limit", MAX_KEYS.to_string())]));
    }
    let answer = |instance_id, bucket, source_versions| S3Payload::ObjectOpenableResponse {
        instance_id,
        bucket,
        source_versions,
    };
    let nothing = || answer(String::new(), String::new(), vec![]);
    let Some((instance_id, row)) = catalogued(ctx, bucket_id)? else {
        return Ok(nothing());
    };
    let bucket = row.bucket.clone();
    let here = |run: &app::Running, rows: Vec<repo::DbS3Bucket>| {
        // Another node keeps the bucket.
        let Some(row) = rows.first() else {
            return Ok(vec![]);
        };
        let who = Who::person(run, &instance_id, org_of(ctx)?, user_id(ctx)?)?;
        let open = about(row, async {
            let asked = Asked::new(ctx, run, &instance_id, row, &who).await?;
            let held = run
                .engine
                .versions_written(&row.bucket, key, source_versions.to_vec())
                .await
                .map_err(engine_err)?;
            let mut open = Vec::new();
            for (write, version) in source_versions.iter().zip(held) {
                let Some((version_id, latest)) = version else {
                    continue;
                };
                // The current version is opened without naming it: whoever reads the file need
                // not have the right to read versions.
                let version = (!latest).then_some(version_id.as_str());
                if asked.ask("GetObject", Some(key), None, version).await?.0 {
                    open.push(write.clone());
                }
            }
            Ok(open)
        })?;
        Ok(open.unwrap_or_default())
    };
    let all = everywhere(
        ctx,
        &instance_id,
        vec![row],
        S3Payload::ObjectOpenableRequest {
            bucket_id: bucket_id.to_string(),
            key: key.to_string(),
            source_versions: source_versions.to_vec(),
        },
        here,
        |p| match p {
            S3Payload::ObjectOpenableResponse {
                source_versions, ..
            } => Some(source_versions),
            _ => None,
        },
    )?;
    let open: Vec<String> = all.parts.into_iter().flatten().collect();
    if open.is_empty() {
        return Ok(nothing());
    }
    Ok(answer(instance_id, bucket, open))
}

/// What the data catalogue may tell the caller about files of one bucket: its name and, for each
/// of `keys`, whether they may read that file; `None` when they may not know the bucket. Another
/// node is not asked about a bucket it keeps, which could hold the answer about all the others:
/// who may know of that bucket is known here, who may read a file of it is not.
pub(crate) fn known_files(
    ctx: &HandlerContext,
    bucket_id: &str,
    keys: &[&str],
) -> Result<Option<(String, Vec<bool>)>, ProtocolError> {
    let Some((instance_id, row)) = catalogued(ctx, bucket_id)? else {
        return Ok(None);
    };
    let here = row.home_node == app::local_node_id();
    let Some(run) = app::running(&instance_id).filter(|_| here) else {
        let known = may_know_home(ctx, &instance_id, &row)?;
        return Ok(known.then(|| (row.bucket.clone(), vec![false; keys.len()])));
    };
    let who = Who::person(&run, &instance_id, org_of(ctx)?, user_id(ctx)?)?;
    let readable = about(&row, async {
        let asked = Asked::new(ctx, &run, &instance_id, &row, &who).await?;
        let mut readable = Vec::with_capacity(keys.len());
        for key in keys {
            readable.push(asked.ask("GetObject", Some(key), None, None).await?.0);
        }
        Ok(readable)
    })?;
    Ok(readable
        .filter(|files| files.contains(&true))
        .map(|files| (row.bucket.clone(), files)))
}

pub(super) fn of_keys(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_ids: &[String],
) -> Result<S3Payload, ProtocolError> {
    if access_key_ids.len() > MAX_KEYS {
        return Err(refuse("too_many", [("limit", MAX_KEYS.to_string())]));
    }
    require_files(ctx, instance_id)?;
    let org = org_of(ctx)?;
    let mut keys = Vec::new();
    let mut by_key: BTreeMap<String, S3KeyRights> = BTreeMap::new();
    for id in access_key_ids {
        if !own_key(ctx, instance_id, id)? {
            require(ctx, instance_id, "s3.admin")?;
        }
        let key = key_of_instance(ctx, instance_id, id)?;
        if key.org_id != org {
            return Err(no_such_key());
        }
        let entry = S3KeyRights {
            access_key_id: id.clone(),
            buckets: vec![],
            last_used_at_ms: key.last_used_at,
        };
        by_key.insert(id.clone(), entry);
        keys.push(key);
    }
    let here = |run: &app::Running, rows: Vec<repo::DbS3Bucket>| {
        let mut out: Vec<S3KeyRights> = Vec::new();
        for key in keys {
            let (id, last_used_at_ms) = (key.access_key_id.clone(), key.last_used_at);
            let who = Who::key(run, key)?;
            let mut buckets = Vec::new();
            for row in &rows {
                let Some((read, write)) = read_and_write(ctx, run, instance_id, row, &who)? else {
                    continue;
                };
                if anywhere(&read) || anywhere(&write) {
                    buckets.push(S3KeyBucketRights {
                        bucket: row.bucket.clone(),
                        read,
                        write,
                    });
                }
            }
            out.push(S3KeyRights {
                access_key_id: id,
                buckets,
                last_used_at_ms,
            });
        }
        Ok(out)
    };
    let all = everywhere(
        ctx,
        instance_id,
        org_buckets(ctx, instance_id)?,
        S3Payload::KeyRightsRequest {
            instance_id: instance_id.to_string(),
            access_key_ids: access_key_ids.to_vec(),
        },
        here,
        |p| match p {
            S3Payload::KeyRightsResponse { keys, .. } => Some(keys),
            _ => None,
        },
    )?;
    for k in all.parts.into_iter().flatten() {
        if let Some(entry) = by_key.get_mut(&k.access_key_id) {
            entry.buckets.extend(k.buckets);
            entry.last_used_at_ms = entry.last_used_at_ms.max(k.last_used_at_ms);
        }
    }
    let mut keys: Vec<_> = by_key.into_values().collect();
    for k in &mut keys {
        k.buckets.sort_by(|a, b| a.bucket.cmp(&b.bucket));
    }
    Ok(S3Payload::KeyRightsResponse {
        instance_id: instance_id.to_string(),
        keys,
        away: all.away,
        incomplete: all.incomplete,
    })
}

/// Where and how programs connect: what everybody with a right to the data
/// may know of the hosts.
pub(super) fn overview(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<S3Payload, ProtocolError> {
    require_files(ctx, instance_id)?;
    let mut addresses = Vec::new();
    let serving = super::hosts::serving(ctx, instance_id)?;
    for h in super::hosts::hosts(ctx, instance_id)? {
        let settings = app::node_settings(&ctx.state.db, instance_id, &h.node_id);
        let Some(s) = settings.map_err(db_err)? else {
            continue;
        };
        let name = super::super::app_route::node_display_name(ctx, &h.node_id);
        addresses.push(S3Address {
            url: app::console::public_base(&s, &format!("https://{}", s.bind), &name),
            region: s.region,
            running: serving.contains_key(&h.node_id),
            name,
            node_id: h.node_id,
        });
    }
    Ok(S3Payload::InstanceOverviewResponse {
        instance_id: instance_id.to_string(),
        addresses,
        path_style: true,
        administers: super::hosts::administers_hosts(ctx, instance_id),
    })
}

/// The certificate a client must trust to connect to this node, with the rest
/// of its chain: the one its port shows now.
pub(super) fn certificate(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<S3Payload, ProtocolError> {
    require_files(ctx, instance_id)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let c = app::certificate(&run).map_err(db_err)?;
    Ok(S3Payload::CertificateGetResponse {
        instance_id: instance_id.to_string(),
        node_id: app::local_node_id(),
        pem: c.pem,
        sha256: c.sha256,
        not_after_ms: c.not_after_ms,
        self_signed: c.self_signed,
    })
}
