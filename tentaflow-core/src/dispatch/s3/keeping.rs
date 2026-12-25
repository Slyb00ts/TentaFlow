// =============================================================================
// File: dispatch/s3/keeping.rs - how long the files of a bucket stay and what
//       comes then (ST-O 10, GEN 20): the setting with what a person has to
//       know before it is saved, how the last files went, and the same about
//       one file.
//
//       The bucket's home node runs them, for whoever administers the bucket.
//       The archive may be on any node. The files are written there with the
//       rights of whoever sets it, so it is tried with them first.
// =============================================================================

use tentaflow_protocol::s3::{
    S3FileKeeping, S3FileStays, S3FilesAlike, S3Keeping, S3KeepingProgress, S3KindTerm,
};
use tentaflow_protocol::ErrorReason;
use tentaflow_s3::carry;
use tentaflow_s3::store::keeping::{Alike, Keeping, Kept, Problem, Progress, Term, Then, Why};
use tentaflow_s3::store::kind::Kind;
use tentaflow_s3::store::meta::ConfigChange;

use super::objects::{error_of, reason, refuse};
use super::*;

pub(super) fn to_wire(k: &Keeping) -> S3Keeping {
    let kinds = k.kinds.iter().map(|(kind, term)| S3KindTerm {
        kind: kind.as_str().to_string(),
        days: (*term).into(),
    });
    S3Keeping {
        days: k.term.into(),
        kinds: kinds.collect(),
        archive: match &k.then {
            Then::Remove => None,
            Then::Archive(bucket) => Some(bucket.clone()),
        },
        starts_ms: k.starts_ms(),
    }
}

pub(super) fn file_to_wire(k: &Kept) -> S3FileKeeping {
    S3FileKeeping {
        own_days: k.own.map(u32::from),
        usual_days: k.usual.into(),
        days: k.term.into(),
        due_ms: k.due_ms,
        starts_ms: k.starts_ms,
        archive: matches!(k.then, Then::Archive(_)),
        locked: k.locked,
        problem: k.problem.as_ref().map(why_to_wire),
    }
}

fn why_to_wire(p: &Problem) -> ErrorReason {
    let code = match p.why {
        Why::ArchiveSilent => "archive_silent",
        Why::ArchiveGone => "archive_gone",
        Why::ArchiveDenied => "archive_denied",
        Why::ArchiveFull => "archive_full",
        Why::ArchiveUnversioned => "archive_unversioned",
        Why::Nobody => "archive_nobody",
        Why::OwnFault => "keeping_failed",
        Why::Locked => "file_locked",
        Why::CustomerKey => "file_sealed",
        Why::Damaged => "file_damaged",
        Why::CopyDiffers => "copy_differs",
        Why::NameTooLong => "copy_name_too_long",
        Why::CameBack => "file_came_back",
        Why::Refused => "copy_refused",
        Why::NamedElsewhere => return reason("file_in_table", [("table", p.code.clone())]),
    };
    reason(code, [("code", p.code.clone())])
}

fn progress_to_wire(p: Progress) -> S3KeepingProgress {
    S3KeepingProgress {
        ran_ms: p.ran_ms,
        rests_until_ms: p.rests_until_ms,
        problem: p.problem.as_ref().map(why_to_wire),
        gone: p.gone,
        waiting: p.waiting,
        staying: p.staying,
        stay: p
            .stay
            .into_iter()
            .map(|(key, why)| S3FileStays {
                key,
                why: why_to_wire(&why),
            })
            .collect(),
    }
}

pub(super) fn get(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    count: bool,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let files = if count {
        on_bucket(&row, run.engine.files_alike(bucket))?
    } else {
        Vec::new()
    };
    let progress = on_bucket(&row, run.engine.keeping_progress(bucket))?;
    let to_wire = |a: Alike| S3FilesAlike {
        kind: a.kind,
        days: a.own.map(u32::from),
        locked: a.locked,
        sealed: a.sealed,
        files: a.files,
        bytes: a.bytes,
        oldest_ms: a.oldest_ms,
    };
    Ok(S3Payload::BucketKeepingGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        files: files.into_iter().map(to_wire).collect(),
        starts_ms: Keeping::starts_after(chrono::Utc::now().timestamp_millis()),
        progress: progress.map(progress_to_wire),
    })
}

pub(super) fn set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    keeping: Option<&S3Keeping>,
    understood: bool,
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let invalid = |field: &str| refuse("invalid", [("field", field.to_string())]);
    let who = caller_principal(ctx)?;
    let read = |k: &S3Keeping| {
        let term = |days: u32| Term::try_from(days).map_err(|_| invalid("days"));
        let kinds = k.kinds.iter().map(|k| {
            let kind = Kind::parse(&k.kind).ok_or_else(|| invalid("kinds"))?;
            Ok((kind, term(k.days)?))
        });
        let then = match &k.archive {
            Some(archive) => Then::Archive(archive.clone()),
            None => Then::Remove,
        };
        let kinds = kinds.collect::<Result<Vec<_>, ProtocolError>>()?;
        let read = Keeping::new(term(k.days)?, kinds, then, &who);
        read.validate(bucket).map_err(|_| invalid("kinds"))?;
        Ok::<_, ProtocolError>(read)
    };
    let keeping = match keeping {
        Some(k) if k.archive.as_deref() == Some(bucket) => return Err(invalid("archive")),
        Some(k) => Some(read(k)?),
        None => None,
    };
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    if let Some(k) = &keeping {
        match &k.then {
            Then::Archive(archive) => {
                let (engine, service) = (&run.engine, &run.service);
                let tried = carry::try_archive(engine, service, &who.owner_id, bucket, archive);
                if let Some(p) = block_on(tried)?.map_err(engine_err)? {
                    return Err(error_of(why_to_wire(&p)));
                }
            }
            Then::Remove if !understood => {
                let files = on_bucket(&row, run.engine.files_alike(bucket))?;
                let go = |a: &&Alike| k.term_of(a.kind.as_deref(), a.own).days().is_some();
                let count: u64 = files.iter().filter(go).map(|a| a.files).sum();
                if count > 0 {
                    return Err(refuse("keeping_removes", [("count", count.to_string())]));
                }
            }
            Then::Remove => {}
        }
    }
    let change = ConfigChange::Keeping(keeping);
    let config = settings::save_seen(ctx, instance_id, &row, change, seen, "keeping_changed")?;
    Ok(S3Payload::BucketKeepingSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}
