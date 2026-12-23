// ============ File: transfers.rs - what a bucket asks of those who send files, the journal of files sent, and missing checksums ============

use super::objects::Names;
use super::settings::save_seen;
use super::*;
use tentaflow_protocol::s3::{S3Transfer, S3TransferChecking, S3TransferRules};
use tentaflow_s3::store::meta::ConfigChange;
use tentaflow_s3::store::transfer::{Lines, TransferRules};

/// Most lines of one answer.
const MAX_LINES: usize = 1000;

pub(super) fn rules_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    rules: S3TransferRules,
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let change = ConfigChange::Transfer(Some(TransferRules {
        checksum_required: rules.checksum_required,
        refuse_same_content: rules.refuse_same_content,
    }));
    let config = save_seen(ctx, instance_id, &row, change, seen, "transfer_changed")?;
    Ok(S3Payload::BucketTransferSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

pub(super) fn list(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    mut lines: Lines,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    lines.limit = lines.limit.clamp(1, MAX_LINES);
    let page = on_bucket(&row, run.engine.transfers(&row.bucket, lines))?;
    let mut names = Names::new(ctx, instance_id);
    let told = page.lines.into_iter().map(|t| {
        Ok(S3Transfer {
            id: t.id,
            at_ms: t.time_ms,
            key: t.key,
            size: t.size,
            outcome: t.outcome.as_str().to_string(),
            algorithm: t.algorithm,
            claimed: t.claimed,
            computed: t.computed,
            source_id: t.source_id,
            by_name: match &t.actor {
                Some(who) => names.of(who)?,
                None => None,
            },
            by: t.actor,
            part: t.part,
            version_id: t.version_id,
            stored_as: t.stored_as,
        })
    });
    Ok(S3Payload::TransferListResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        transfers: told.collect::<Result<_, ProtocolError>>()?,
        checking: page
            .checking
            .into_iter()
            .map(|f| S3TransferChecking {
                key: f.key,
                size: f.size,
            })
            .collect(),
        next: page.next,
    })
}

pub(super) fn sums(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    run_them: Option<bool>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    if let Some(on) = run_them {
        on_bucket(&row, run.engine.sum_older(&row.bucket, on))?;
    }
    let left = on_bucket(&row, run.engine.unsummed(&row.bucket))?;
    Ok(S3Payload::BucketSumsResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        files: left.files,
        bytes: left.bytes,
        running: left.running,
    })
}
