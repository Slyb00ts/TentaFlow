// ============ File: directory.rs - Notify opted-in SDK panels when their project directory changes ============

use std::time::Duration;

use anyhow::Result;
use tentaflow_sdk_spec::{
    protocol::{
        knowledge::{KnowledgeProject, PROJECT_ACCESS_REVISION},
        ui::{
            bind::{PathSegment, StatePath},
            patch::{PatchOp, PatchOpKind},
            state::StatePatch,
        },
        value::Value,
    },
    UiPayload,
};

use super::{background, interactive_user, AddonState};
use crate::addon::{
    host_functions::ui::{route_ui_payload, RoutePolicy},
    ui_session::{global_registry, CallId, CompletionMark, LaneTicket, UiCallKind, UiCallStamp},
};
use crate::project_studio;

pub(super) fn projects(org: &str, user: &str) -> Result<Vec<KnowledgeProject>> {
    if project_studio::db::pool().is_err() {
        return Ok(Vec::new());
    }
    Ok(project_studio::knowledge::readable_projects(org, user)?
        .into_iter()
        .map(|p| KnowledgeProject {
            id: p.project_id,
            name: p.name,
            archived: p.status != "active" || p.lifecycle != "active",
        })
        .collect())
}

pub(in crate::addon) fn requested(payload: &UiPayload) -> bool {
    match payload {
        UiPayload::PanelShell(shell) => shell.initial_state.iter().any(|entry| {
            matches!(&entry.value, Value::Text(value) if value.is_empty())
                && matches!(entry.path.segments.as_slice(),
                    [PathSegment::Key(key)] if key == PROJECT_ACCESS_REVISION)
        }),
        UiPayload::Batch(batch) => batch.members.iter().any(|member| requested(&member.body)),
        _ => false,
    }
}

struct Watch {
    stamp: UiCallStamp,
    addon: String,
    user: String,
    visible: Option<Vec<KnowledgeProject>>,
}

impl Watch {
    fn snapshot(&self) -> Option<Vec<KnowledgeProject>> {
        let manager = background::manager()?;
        let manifest = manager.load_addon_manifest(&self.addon).ok()?;
        if manifest.addon_id != self.addon
            || !manifest
                .declared_permissions
                .iter()
                .any(|permission| permission.id == "projects.read")
            || !manager
                .permission_checker()
                .check(&self.addon, &self.user, "projects.read", None)
                .is_granted()
            || !crate::db::repository::is_active_org_member(
                &manager.db,
                &self.stamp.org_id,
                &self.user,
            )
            .ok()?
            || !crate::db::repository::is_addon_visible_to_user(
                &manager.db,
                &self.addon,
                &self.user,
            )
            .ok()?
            || crate::db::repository::get_addon_enabled(&manager.db, &self.addon).ok()?
                != Some(true)
        {
            return None;
        }
        let mut projects = projects(&self.stamp.org_id, &self.user).ok()?;
        // A project moving to the top of a recent-items list is not an
        // access change and must not interrupt a draft in the panel.
        projects.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Some(projects)
    }

    fn refresh(mut self) -> Option<Self> {
        let registry = global_registry()?;
        let connection = registry.get(self.stamp.connection_id)?;
        if !connection.belongs_to(&self.user, &self.stamp.org_id)
            || connection
                .lock()
                .panel_at_epoch(&self.addon, &self.stamp.panel_id, self.stamp.panel_epoch)
                .is_err()
        {
            return None;
        }
        let current = self.snapshot();
        if current == self.visible {
            return Some(self);
        }
        // Use the ordinary revisioned state stream. A raw project event or
        // a global counter would reveal activity in inaccessible projects.
        let payload = UiPayload::StatePatch(StatePatch {
            addon_id: self.addon.clone(),
            panel_id: self.stamp.panel_id.clone(),
            panel_epoch: self.stamp.panel_epoch,
            base_revision: 0,
            new_revision: 0,
            ops: vec![PatchOp {
                path: StatePath::new(vec![PathSegment::Key(PROJECT_ACCESS_REVISION.into())]),
                op: PatchOpKind::Set {
                    value: Value::Text(uuid::Uuid::new_v4().simple().to_string()),
                },
            }],
        });
        if route_ui_payload(
            registry,
            &self.addon,
            Some(&self.user),
            Some(&self.stamp),
            CompletionMark::now(),
            CallId::next(),
            payload,
            &RoutePolicy::default(),
        )
        .is_ok_and(|delivered| delivered > 0)
        {
            self.visible = current;
        }
        Some(self)
    }
}

pub(in crate::addon) fn observe(state: &AddonState) {
    let Some((_, user)) = interactive_user(state, "projects.read") else {
        return;
    };
    let Some(call) = state.call_provenance.ui.as_ref() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let mut changes = project_studio::repository::project_access_changes();
    let mut watch = Watch {
        stamp: UiCallStamp {
            kind: UiCallKind::Background,
            ticket: LaneTicket::new(),
            ..call.clone()
        },
        addon: state.addon_id.clone(),
        user: user.to_owned(),
        visible: None,
    };
    watch.visible = watch.snapshot();
    runtime.spawn(async move {
        loop {
            // Membership expiry and permission changes can occur without a
            // project write. No document, search or graph is read here.
            tokio::select! {
                result = changes.changed() => if result.is_err() { return },
                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
            let Ok(Some(next)) = tokio::task::spawn_blocking(move || watch.refresh()).await else {
                return;
            };
            watch = next;
        }
    });
}
