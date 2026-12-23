// =============================================================================
// File: dispatch/s3/search.rs - finding files in the console and describing
//       them.
//
//       A search goes to every node that keeps buckets of the instance. Each
//       runs it as an S3 request of the person who asked (`GET /_search`, the
//       same one a program sends), so what they may not list and open is not
//       there, and the node that was asked puts the parts together.
//
//       A description belongs to a version of a file. Changing one is a write
//       of the file for the rights, although the contents and the lock stay;
//       who changed what stays in the bucket's history. No S3 request does it,
//       so the audit log gets an entry (`s3.object.describe`) with the names of
//       the fields; the values may tell who a patient is.
// =============================================================================

use std::collections::HashMap;
use std::sync::LazyLock;

use tentaflow_protocol::s3::{
    S3Field, S3FieldChange, S3FieldValue, S3FileKind, S3FileQuery, S3FoundFile, S3Pair,
};
use tentaflow_protocol::ErrorReason;
use tentaflow_s3::search::{self as engine, Answer, Criteria, Query};
use tentaflow_s3::store::fields::{Field, Holds, MAX_META};
use tentaflow_s3::store::kind::{Class, Doubt, Packing};
use tentaflow_s3::store::meta::Expects;

use super::objects::{
    ask, audit, expected_etag, person, reason, refuse, require_files, subject_name,
};
use super::rights::{everywhere, org_buckets};
use super::*;
use crate::s3::console::Person;

/// Most files in one answer.
const MAX_FILES: usize = 500;
/// Changes of a description in one answer.
const CHANGES: usize = 200;

/// Seals the place the next answer begins at. The console goes on asking the
/// node it talks to, so nobody else needs the key; after a restart of the
/// node the person searches again.
static SEAL: LazyLock<[u8; 32]> = LazyLock::new(rand::random);

fn unread(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("s3: a part of a search does not read: {e}"))
}

pub(super) fn find(
    ctx: &HandlerContext,
    instance_id: &str,
    q: &S3FileQuery,
    limit: u32,
    after: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    require_files(ctx, instance_id)?;
    let limit = (limit as usize).clamp(1, MAX_FILES);
    let after = after
        .map(|a| engine::open_with(&[*SEAL], a))
        .transpose()
        .map_err(|_| refuse("search_stale", []))?;
    let pairs = |all: &[S3Pair]| {
        let each = all.iter().map(|p| (p.name.clone(), p.value.clone()));
        each.collect::<Vec<_>>()
    };
    let query = Query {
        criteria: Criteria {
            name: q.name.clone(),
            kind: q.kind.clone(),
            from_ms: q.from_ms,
            to_ms: q.to_ms,
            min_size: q.min_size,
            max_size: q.max_size,
            sha256: None,
            meta: pairs(&q.fields),
            tags: pairs(&q.tags),
            versions: q.versions,
        },
        bucket: q.bucket.clone(),
        limit: Some(limit),
        after,
    };
    let mut buckets = org_buckets(ctx, instance_id)?;
    if let Some(name) = &q.bucket {
        buckets.retain(|b| b.bucket == *name);
    }
    let request = S3Payload::ObjectSearchPartRequest {
        instance_id: instance_id.to_string(),
        query: serde_json::to_string(&query).map_err(unread)?,
    };
    let all = everywhere(
        ctx,
        instance_id,
        buckets,
        request,
        |_, _| here(ctx, instance_id, &query),
        |p| match p {
            S3Payload::ObjectSearchPartResponse { found, .. } => serde_json::from_str(&found)
                .inspect_err(|e| tracing::warn!("s3: a part of a search does not read: {e}"))
                .ok(),
            _ => None,
        },
    )?;
    let (away, incomplete) = (all.away, all.incomplete);
    let found = engine::merge(all.parts, limit);
    Ok(S3Payload::ObjectSearchResponse {
        instance_id: instance_id.to_string(),
        files: found.files.into_iter().map(found_file).collect(),
        next: found.upto.map(|place| engine::seal_with(&SEAL, place)),
        fields: found.fields.iter().map(field_to_wire).collect(),
        indexing: found.behind,
        away,
        incomplete,
    })
}

/// What this node finds, for the node the person asked.
pub(super) fn find_part(
    ctx: &HandlerContext,
    instance_id: &str,
    query: &str,
) -> Result<S3Payload, ProtocolError> {
    require_files(ctx, instance_id)?;
    // The part names places also of files its caller may not see.
    if ctx.origin.is_local() {
        return Err(ProtocolError::bad_request(
            "only a node of the instance asks for a part of a search",
        ));
    }
    let query = serde_json::from_str(query).map_err(unread)?;
    let found = here(ctx, instance_id, &query)?;
    Ok(S3Payload::ObjectSearchPartResponse {
        instance_id: instance_id.to_string(),
        found: serde_json::to_string(&found).map_err(unread)?,
    })
}

fn here(ctx: &HandlerContext, instance_id: &str, query: &Query) -> Result<Answer, ProtocolError> {
    let person = Person::open(
        &ctx.state.db,
        &cipher(ctx)?,
        instance_id,
        org_of(ctx)?,
        user_id(ctx)?,
        None,
    )
    .map_err(db_err)?
    .ok_or_else(|| not_running(instance_id))?;
    let answer = block_on(async {
        let call = person.search_call(query).await.map_err(engine_err)?;
        ask(&person, "SearchFiles", call, String::new()).await
    })?;
    match answer {
        Ok(a) => serde_json::from_slice(&a.body).map_err(unread),
        Err(e) => {
            let busy = e.reason.as_ref().is_some_and(|r| r.code == "busy");
            Err(if busy {
                refuse("index_unavailable", [])
            } else {
                e
            })
        }
    }
}

fn found_file(f: engine::File) -> S3FoundFile {
    let modified_at_ms = chrono::DateTime::parse_from_rfc3339(&f.last_modified)
        .map(|t| t.timestamp_millis())
        .unwrap_or_default();
    S3FoundFile {
        kind: f.kind.map(|kind| S3FileKind {
            kind,
            packing: packing_name(f.packing),
            doubt: f.doubt.as_ref().map(doubt_reason),
        }),
        bucket: f.bucket,
        key: f.key,
        version_id: f.version_id,
        latest: f.is_latest,
        size: f.size,
        modified_at_ms,
        metadata: f
            .metadata
            .into_iter()
            .map(|(name, value)| S3Pair { name, value })
            .collect(),
    }
}

fn packing_name(p: Option<Packing>) -> Option<String> {
    p.map(|p| p.as_str().to_string())
}

fn doubt_reason(d: &Doubt) -> ErrorReason {
    let mut why = reason(d.why.as_str(), []);
    for (name, kind) in [("looks", d.looks), ("named", d.named)] {
        let known = kind.map(|k| (name.to_string(), k.as_str().to_string()));
        why.params.extend(known);
    }
    why
}

pub(super) fn kind_to_wire(c: &Class) -> S3FileKind {
    S3FileKind {
        kind: c.kind_str().to_string(),
        packing: packing_name(c.packing),
        doubt: c.kind.as_ref().err().map(doubt_reason),
    }
}

pub(super) fn field_to_wire(f: &Field) -> S3Field {
    S3Field {
        name: f.name.clone(),
        label: f.label.clone(),
        holds: f.holds.as_str().to_string(),
        options: f.options.clone(),
    }
}

/// `None` = there is no field that holds this.
pub(super) fn field_from_wire(f: &S3Field) -> Option<Field> {
    Some(Field {
        name: f.name.trim().to_string(),
        label: f.label.clone().filter(|l| !l.trim().is_empty()),
        holds: Holds::parse(&f.holds)?,
        options: f.options.clone(),
    })
}

/// What a person sets about a file of the bucket.
async fn fields_of(person: &Person, bucket: &str) -> Result<Vec<Field>, ProtocolError> {
    let settings = person.settings(bucket).await.map_err(engine_err)?;
    let (_, settings) = settings.ok_or_else(|| refuse("no_such_bucket", []))?;
    Ok(settings.settable())
}

pub(super) fn describe(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    set: &[S3FieldValue],
    etag: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id, bucket)?;
    let expects = expected_etag(etag)?.map(|etag| Expects::File {
        version_id: None,
        etag: Some(etag),
    });
    let who = caller_principal(ctx)?.owner_id;
    let named: Vec<&str> = set.iter().map(|s| s.name.as_str()).collect();
    let version_id = block_on(async {
        let may = person.may("PutObject", bucket, Some(key), version_id);
        if !may.await.map_err(engine_err)? {
            let params = [("operation", "PutObject".to_string())];
            return Err(refuse("access_denied", params));
        }
        let fields = fields_of(&person, bucket).await?;
        for s in set {
            let named = || [("name", s.name.clone())];
            let field = fields.iter().find(|f| f.name == s.name);
            let field = field.ok_or_else(|| refuse("field_unknown", named()))?;
            if s.value.as_ref().is_some_and(|v| !field.fits(v)) {
                return Err(refuse("field_value", named()));
            }
        }
        let set = set.iter().map(|s| (s.name.clone(), s.value.clone()));
        person
            .describe(bucket, key, version_id, set.collect(), who, expects)
            .await
            .map_err(|e| match e {
                tentaflow_s3::Error::PreconditionFailed => refuse("object_changed", []),
                tentaflow_s3::Error::NoSuchKey => refuse("no_such_key", []),
                tentaflow_s3::Error::NoSuchVersion => refuse("no_such_version", []),
                // The values were looked at above: together they are too long.
                tentaflow_s3::Error::InvalidArgument(_) => {
                    refuse("description_too_long", [("max", MAX_META.to_string())])
                }
                e => engine_err(e),
            })
    })??;
    let details = serde_json::json!({ "version_id": version_id, "fields": named });
    audit(
        ctx,
        instance_id,
        bucket,
        Some(key),
        "s3.object.describe",
        details,
    )?;
    Ok(S3Payload::ObjectDescribeResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        version_id,
    })
}

pub(super) fn described(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id, bucket)?;
    let changes = block_on(async {
        // Old values say as much as the file itself.
        let may = person.may("GetObject", bucket, Some(key), None);
        if !may.await.map_err(engine_err)? {
            let params = [("operation", "GetObject".to_string())];
            return Err(refuse("access_denied", params));
        }
        // An earlier version is opened with a right of its own, and what it
        // was described with says as much.
        let current = person.states(bucket, vec![(key.to_string(), None)]);
        let current = current.await.map_err(engine_err)?.into_iter().flatten();
        let mut opens: HashMap<_, _> = current.map(|v| (v.version_id, true)).collect();
        let changes = person.described(bucket, key, CHANGES).await;
        let mut told = Vec::new();
        for mut c in changes.map_err(engine_err)? {
            for id in [&c.version_id, &c.old_version].into_iter().flatten() {
                if !opens.contains_key(id) {
                    let may = person.may("GetObject", bucket, Some(key), Some(id));
                    opens.insert(id.clone(), may.await.map_err(engine_err)?);
                }
            }
            let shown = |id: &Option<String>| id.as_ref().is_none_or(|id| opens[id]);
            if !shown(&c.old_version) {
                c.old = None;
            }
            if shown(&c.version_id) && (c.old.is_some() || c.new.is_some()) {
                told.push(c);
            }
        }
        Ok(told)
    })??;
    let changes = changes
        .into_iter()
        .map(|c| {
            Ok(S3FieldChange {
                at_ms: c.time_ms,
                by_name: match &c.actor {
                    Some(who) => subject_name(ctx, instance_id, who)?,
                    None => None,
                },
                by: c.actor,
                version_id: c.version_id,
                name: c.name,
                old: c.old,
                new: c.new,
            })
        })
        .collect::<Result<_, ProtocolError>>()?;
    Ok(S3Payload::ObjectDescribedResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        changes,
    })
}
