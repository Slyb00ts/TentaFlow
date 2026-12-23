//! How full a disk, a bucket or all the buckets of the organization were day
//! by day, when their room ends, and what of them could go.

use tentaflow_protocol::s3::{S3HeldDay, S3Outlook, S3Spare};
use tentaflow_s3::store::lock::DAY_MS;
use tentaflow_s3::store::occupancy::{day_of, forecast, together, Day, Outlook};
use tentaflow_s3::store::volume;

use super::rights::{everywhere, org_buckets};
use super::*;

/// Most things that could go in one answer.
const MOST_SPARE: usize = 10;

/// Noon of the day, so that it is the same day wherever it is read.
fn day_to_wire(day: i64) -> i64 {
    day * DAY_MS + DAY_MS / 2
}

fn day_from_wire(d: &S3HeldDay) -> Day {
    Day {
        day: day_of(d.at_ms),
        bytes: d.bytes,
    }
}

fn outlook(days: &[Day], room: Option<u64>) -> S3Outlook {
    let told = forecast(days, room, day_of(chrono::Utc::now().timestamp_millis()));
    let of = |state: &str| S3Outlook {
        state: state.to_string(),
        weekly: told.weekly,
        ..Default::default()
    };
    match told.outlook {
        Outlook::Early { from } => S3Outlook {
            from_ms: Some(day_to_wire(from)),
            ..of("early")
        },
        Outlook::Unsteady => of("unsteady"),
        Outlook::Open => of("open"),
        Outlook::Full => of("full"),
        Outlook::Far => of("far"),
        Outlook::Ends {
            first,
            likely,
            last,
        } => S3Outlook {
            first_ms: Some(day_to_wire(first)),
            likely_ms: Some(day_to_wire(likely)),
            last_ms: Some(day_to_wire(last)),
            ..of("ends")
        },
    }
}

/// `disk`: the one of this node; otherwise `bucket`, or every bucket of the
/// organization without one.
pub(super) fn held(
    ctx: &HandlerContext,
    instance_id: &str,
    disk: bool,
    bucket: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let here = || app::running(instance_id).ok_or_else(|| not_running(instance_id));
    let mut away = Vec::new();
    let (days, room) = if disk {
        require(ctx, instance_id, "s3.admin")?;
        let run = here()?;
        let space = volume::space(run.engine.volume().root());
        let days = block_on(run.engine.disk_held())?.map_err(engine_err)?;
        (days, space.ok().map(|s| s.total))
    } else if let Some(bucket) = bucket {
        let row = require_bucket_admin(ctx, instance_id, bucket)?;
        let days = on_bucket(&row, here()?.engine.bucket_held(&row.bucket_id))?;
        (days, quota_of(&row).bytes)
    } else {
        require(ctx, instance_id, "s3.admin")?;
        let told = everywhere(
            ctx,
            instance_id,
            org_buckets(ctx, instance_id)?,
            S3Payload::OccupancyRequest {
                instance_id: instance_id.to_string(),
                disk,
                bucket: None,
            },
            |run, rows| {
                let days = rows
                    .iter()
                    .map(|row| on_bucket(row, run.engine.bucket_held(&row.bucket_id)));
                Ok(together(days.collect::<Result<_, _>>()?))
            },
            |p| match p {
                S3Payload::OccupancyResponse { days, .. } => {
                    Some(days.iter().map(day_from_wire).collect())
                }
                _ => None,
            },
        )?;
        away = told.away;
        let limits = app::quota::list(&ctx.state.db, instance_id).map_err(db_err)?;
        let whole = limits
            .into_iter()
            .find(|(scope, _)| scope == app::quota::INSTANCE_SCOPE);
        (together(told.parts), whole.and_then(|(_, l)| l.bytes))
    };
    Ok(S3Payload::OccupancyResponse {
        instance_id: instance_id.to_string(),
        outlook: outlook(&days, room),
        days: days
            .into_iter()
            .map(|d| S3HeldDay {
                at_ms: day_to_wire(d.day),
                bytes: d.bytes,
            })
            .collect(),
        room,
        away,
    })
}

fn spare_here(
    run: &app::Running,
    rows: &[repo::DbS3Bucket],
) -> Result<Vec<S3Spare>, ProtocolError> {
    let mut out = Vec::new();
    for row in rows {
        let spare = match on_bucket(row, run.engine.spare(&row.bucket)) {
            Ok(spare) => spare,
            // One bucket that does not read hides nothing of the others.
            Err(e) => {
                tracing::info!(bucket = %row.bucket, "s3: what could go is not known: {}", e.message);
                continue;
            }
        };
        let all = [
            ("versions", spare.versions),
            ("old", spare.old),
            ("uploads", spare.uploads),
        ];
        out.extend(
            all.into_iter()
                .filter(|(_, bytes)| *bytes > 0)
                .map(|(what, bytes)| S3Spare {
                    bucket: row.bucket.clone(),
                    what: what.to_string(),
                    bytes,
                }),
        );
    }
    Ok(out)
}

/// What could go when room is short, the largest first; whose, as in
/// [`held`].
pub(super) fn spare(
    ctx: &HandlerContext,
    instance_id: &str,
    disk: bool,
    bucket: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let here = || app::running(instance_id).ok_or_else(|| not_running(instance_id));
    let mut away = Vec::new();
    let mut spare = if let Some(bucket) = bucket.filter(|_| !disk) {
        let row = require_bucket_admin(ctx, instance_id, bucket)?;
        spare_here(&*here()?, &[row])?
    } else {
        require(ctx, instance_id, "s3.admin")?;
        let mut rows = org_buckets(ctx, instance_id)?;
        if disk {
            let local = app::local_node_id();
            rows.retain(|b| b.home_node == local);
            spare_here(&*here()?, &rows)?
        } else {
            let told = everywhere(
                ctx,
                instance_id,
                rows,
                S3Payload::SpareListRequest {
                    instance_id: instance_id.to_string(),
                    disk,
                    bucket: None,
                },
                |run, rows| spare_here(run, &rows),
                |p| match p {
                    S3Payload::SpareListResponse { spare, .. } => Some(spare),
                    _ => None,
                },
            )?;
            away = told.away;
            told.parts.into_iter().flatten().collect()
        }
    };
    spare.sort_by_key(|s| std::cmp::Reverse(s.bytes));
    spare.truncate(MOST_SPARE);
    Ok(S3Payload::SpareListResponse {
        instance_id: instance_id.to_string(),
        spare,
        away,
    })
}
