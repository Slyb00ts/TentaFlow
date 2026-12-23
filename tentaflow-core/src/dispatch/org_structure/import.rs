//! `ImportDryRunRequest`: a structure file read into the operations of the
//! editor's draft. Nothing is saved here - the administrator loads the answer
//! into the draft and saves it like any other edit.

use std::collections::HashMap;

use tentaflow_protocol::org_structure as wire;
use tentaflow_protocol::org_structure::OrgStructurePayload as P;
use tentaflow_protocol::{MessageBody, ProtocolError};

use super::{db_error, fmt, format_of, opt_day, read_error, require_admin};
use crate::dispatch::HandlerContext;
use crate::services::org_structure::import as file;
use crate::services::org_structure::import::plan::{Op, OpKind, PositionRef, UnitRef, UnitTypeRef};
use crate::services::org_structure::WriteCtx;

/// The work is disk and CPU for seconds on a big file, so it runs off the
/// async runtime.
pub(super) async fn dry_run(
    ctx: &HandlerContext,
    format: wire::OrgFileFormat,
    bytes: &[u8],
    mode: wire::OrgImportMode,
    as_of: Option<&str>,
    resolutions: &[wire::OrgImportResolution],
) -> Result<MessageBody, ProtocolError> {
    let org = require_admin(ctx)?;
    if resolutions.len() > file::MAX_RESOLUTIONS {
        return Err(ProtocolError::bad_request(format!(
            "more than {} decisions in one request",
            file::MAX_RESOLUTIONS
        )));
    }
    let as_of = opt_day(as_of)?;
    let format = format_of(format);
    let mode = match mode {
        wire::OrgImportMode::Upsert => file::Mode::Upsert,
        wire::OrgImportMode::Replace => file::Mode::Replace,
    };
    let resolutions: Vec<file::Resolution> = resolutions
        .iter()
        .map(|r| file::Resolution {
            row: r.row,
            login: r.login.clone(),
            action: match r.action {
                wire::OrgImportAction::UseSuggestedLogin => {
                    file::ResolutionAction::UseSuggestedLogin
                }
                wire::OrgImportAction::LeaveVacant => file::ResolutionAction::LeaveVacant,
                wire::OrgImportAction::SkipRow => file::ResolutionAction::SkipRow,
            },
        })
        .collect();

    let pool = ctx.state.db.clone();
    let (org_id, user_id) = (org.org_id.clone(), org.user_id.clone());
    let bytes = bytes.to_vec();
    let report = tokio::task::spawn_blocking(move || {
        let write_ctx = WriteCtx {
            org_id: &org_id,
            actor_user_id: &user_id,
            confirm_backdated: false,
        };
        file::run(
            &pool,
            &write_ctx,
            &file::ImportRequest {
                format,
                bytes: &bytes,
                mode,
                as_of,
                resolutions: &resolutions,
            },
        )
    })
    .await
    .map_err(|e| db_error(format!("import task: {e}")))?
    .map_err(read_error)?;
    Ok(MessageBody::OrgStructureBody(P::ImportReportResponse {
        report: report_to_wire(report),
    }))
}

/// The temporary ids of what the file creates, by the key the plan names it with.
#[derive(Default)]
struct Made {
    unit_types: HashMap<String, String>,
    units: HashMap<String, String>,
    positions: HashMap<String, String>,
}

impl Made {
    fn unit_type(&self, reference: &UnitTypeRef) -> Option<String> {
        match reference {
            UnitTypeRef::Existing(id) => Some(id.clone()),
            UnitTypeRef::New(key) => self.unit_types.get(key).cloned(),
        }
    }

    // The plan names only what an earlier operation of it creates, so a lookup finds it.
    fn unit(&self, reference: &UnitRef) -> String {
        match reference {
            UnitRef::Existing(id) => id.clone(),
            UnitRef::New(key) => self.units.get(key).cloned().unwrap_or_default(),
        }
    }

    fn position(&self, reference: &PositionRef) -> String {
        match reference {
            PositionRef::Existing(id) => id.clone(),
            PositionRef::New(key) => self.positions.get(key).cloned().unwrap_or_default(),
        }
    }
}

fn ops_to_wire(ops: &[Op]) -> Vec<wire::OrgWriteOp> {
    let mut made = Made::default();
    ops.iter()
        .enumerate()
        .map(|(index, op)| {
            let own_id = format!("tmp:file{index}");
            let temp_id = match &op.kind {
                OpKind::CreateUnitType { key, .. } => {
                    made.unit_types.insert(key.clone(), own_id.clone());
                    Some(own_id)
                }
                OpKind::CreateUnit { key, .. } => {
                    made.units.insert(key.clone(), own_id.clone());
                    Some(own_id)
                }
                OpKind::CreatePosition { key, .. } => {
                    made.positions.insert(key.clone(), own_id.clone());
                    Some(own_id)
                }
                _ => None,
            };
            wire::OrgWriteOp {
                temp_id,
                request: request_of(&made, &op.kind),
            }
        })
        .collect()
}

fn request_of(made: &Made, kind: &OpKind) -> P {
    let from = fmt(kind.date());
    let confirm_backdated = false;
    match kind {
        OpKind::CreateUnitType { name, .. } => P::UnitTypeCreateRequest {
            name: name.clone(),
            color: None,
            icon: None,
        },
        OpKind::CreateUnit {
            name,
            code,
            short_name,
            type_ref,
            parent,
            ..
        } => P::UnitCreateRequest {
            name: name.clone(),
            code: Some(code.clone()),
            type_id: type_ref.as_ref().and_then(|t| made.unit_type(t)),
            parent_unit_id: parent.as_ref().map(|p| made.unit(p)),
            color: None,
            short_name: short_name.clone(),
            valid_from: from,
            valid_to: None,
            confirm_backdated,
        },
        OpKind::UpdateUnit {
            unit_id,
            name,
            short_name,
            type_ref,
            ..
        } => P::UnitUpdateRequest {
            unit_id: unit_id.clone(),
            name: name.clone(),
            code: None,
            type_id: type_ref
                .as_ref()
                .and_then(|t| t.as_ref())
                .and_then(|t| made.unit_type(t)),
            color: None,
            short_name: short_name.clone(),
            clear: match type_ref {
                Some(None) => vec!["type_id".to_string()],
                _ => Vec::new(),
            },
            from,
            confirm_backdated,
        },
        OpKind::MoveUnit {
            unit_id, parent, ..
        } => P::UnitMoveRequest {
            unit_id: unit_id.clone(),
            new_parent_unit_id: parent.as_ref().map(|p| made.unit(p)),
            from,
            confirm_backdated,
        },
        OpKind::CreatePosition {
            unit,
            name,
            code,
            staff,
            manager,
            ..
        } => P::PositionCreateRequest {
            unit_id: made.unit(unit),
            name: name.clone(),
            code: Some(code.clone()),
            role_id: None,
            is_manager: None,
            is_staff: *staff,
            parent_position_id: manager.as_ref().map(|m| made.position(m)),
            valid_from: from,
            valid_to: None,
            confirm_backdated,
        },
        OpKind::UpdatePosition {
            position_id,
            name,
            staff,
            ..
        } => P::PositionUpdateRequest {
            position_id: position_id.clone(),
            name: name.clone(),
            code: None,
            role_id: None,
            is_manager: None,
            is_staff: *staff,
            clear: Vec::new(),
            from,
            confirm_backdated,
        },
        OpKind::MovePosition {
            position_id,
            manager,
            ..
        } => P::PositionMoveRequest {
            position_id: position_id.clone(),
            new_parent_position_id: manager.as_ref().map(|m| made.position(m)),
            from,
            confirm_backdated,
        },
        OpKind::SetHead { unit, position, .. } => P::HeadSetRequest {
            unit_id: made.unit(unit),
            head_position_id: position.as_ref().map(|p| made.position(p)),
            from,
            confirm_backdated,
        },
        OpKind::SetDeputies {
            unit, positions, ..
        } => P::DeputyHeadsSetRequest {
            unit_id: made.unit(unit),
            position_ids: positions.iter().map(|p| made.position(p)).collect(),
            from,
            confirm_backdated,
        },
        OpKind::DemotePrimary { assignment_id, .. } => P::AssignmentUpdateRequest {
            assignment_id: assignment_id.clone(),
            assignment_type: None,
            share: None,
            is_primary: Some(false),
            from,
            confirm_backdated,
        },
        OpKind::Assign {
            position,
            subject,
            share,
            primary,
            ..
        } => P::AssignRequest {
            position_id: made.position(position),
            subject: subject.clone().into(),
            assignment_type: wire::OrgAssignmentType::Permanent,
            share: *share,
            is_primary: *primary,
            valid_from: from,
            valid_to: None,
            confirm_backdated,
        },
        OpKind::UpdateAssignment {
            assignment_id,
            share,
            primary,
            ..
        } => P::AssignmentUpdateRequest {
            assignment_id: assignment_id.clone(),
            assignment_type: None,
            share: *share,
            is_primary: *primary,
            from,
            confirm_backdated,
        },
        OpKind::EndAssignment { assignment_id, .. } => P::AssignmentEndRequest {
            assignment_id: assignment_id.clone(),
            from,
            confirm_backdated,
        },
        OpKind::EndPosition { position_id, .. } => P::PositionEndRequest {
            position_id: position_id.clone(),
            from,
            confirm_backdated,
        },
        OpKind::EndUnit { unit_id, .. } => P::UnitEndRequest {
            unit_id: unit_id.clone(),
            from,
            confirm_backdated,
        },
    }
}

fn issue_to_wire(issue: file::report::Issue) -> wire::OrgImportIssue {
    wire::OrgImportIssue {
        row: issue.row,
        rows: issue.rows,
        column: issue.column.map(|c| c.key().to_string()),
        kind: issue.kind.code().to_string(),
        value: issue.value,
        message: issue.message,
        suggestion: issue.suggestion,
        suggestion_label: issue.suggestion_label,
        code: issue.code.map(str::to_string),
    }
}

fn report_to_wire(report: file::report::Report) -> wire::OrgImportReport {
    use file::report::RowStatus;
    let counts = report.counts;
    wire::OrgImportReport {
        mode: match report.mode {
            file::Mode::Upsert => wire::OrgImportMode::Upsert,
            file::Mode::Replace => wire::OrgImportMode::Replace,
        },
        as_of: fmt(report.as_of),
        preview_at: fmt(report.preview_at),
        file_error: report.file_error.map(|error| wire::OrgOpError {
            code: error.code().to_string(),
            message: error.to_string(),
            field: error.column().map(|c| c.key().to_string()),
            ..Default::default()
        }),
        sheet: report.sheet,
        ended: report
            .ended
            .into_iter()
            .map(|e| wire::OrgImportEnded {
                kind: e.kind.to_string(),
                code: e.code,
                name: e.name,
                holders: e.holders,
            })
            .collect(),
        max_file_bytes: file::MAX_FILE_BYTES as u32,
        max_rows: file::MAX_ROWS as u32,
        counts: wire::OrgImportCounts {
            rows: counts.rows,
            added: counts.added,
            changed: counts.changed,
            unchanged: counts.unchanged,
            errors: counts.errors,
            issues: counts.issues,
            units_added: counts.units_added,
            units_changed: counts.units_changed,
            units_ended: counts.units_ended,
            positions_added: counts.positions_added,
            positions_changed: counts.positions_changed,
            positions_ended: counts.positions_ended,
            assignments_added: counts.assignments_added,
            assignments_changed: counts.assignments_changed,
            assignments_ended: counts.assignments_ended,
        },
        rows: report
            .rows
            .into_iter()
            .map(|row| wire::OrgImportRow {
                row: row.row,
                status: match row.status {
                    RowStatus::Added => wire::OrgImportRowStatus::Added,
                    RowStatus::Changed => wire::OrgImportRowStatus::Changed,
                    RowStatus::Unchanged => wire::OrgImportRowStatus::Unchanged,
                    RowStatus::Error => wire::OrgImportRowStatus::Error,
                },
                effect: match row.effect {
                    RowStatus::Added => wire::OrgImportRowStatus::Added,
                    RowStatus::Changed => wire::OrgImportRowStatus::Changed,
                    _ => wire::OrgImportRowStatus::Unchanged,
                },
                cells: row
                    .cells
                    .into_iter()
                    .map(|(header, value)| wire::OrgImportCell { header, value })
                    .collect(),
                unit_code: row.unit_code,
                position_code: row.position_code,
                person: row.person,
                changes: row
                    .changes
                    .into_iter()
                    .map(|c| wire::OrgImportFieldChange {
                        entity: c.entity.to_string(),
                        field: c.field.to_string(),
                        before: c.before,
                        after: c.after,
                    })
                    .collect(),
                unit_id: row.unit_id,
                position_id: row.position_id,
            })
            .collect(),
        errors: report.errors.into_iter().map(issue_to_wire).collect(),
        warnings: report.warnings.into_iter().map(issue_to_wire).collect(),
        preview: report.preview.map(Into::into),
        preview_partial: report.preview_partial,
        ops: ops_to_wire(&report.ops),
    }
}
