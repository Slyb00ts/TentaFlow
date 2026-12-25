// =============================================================================
// Plik: sync/core_materializer.rs
// Opis: Bezpieczne aplikowanie odebranych operacji Core Sync do glownej SQLite.
// =============================================================================

use super::core_registry::{descriptor_for_table, CoreSyncResourceKind, CORE_SYNC_ADDON_ID};
use super::ledger::{
    ActionType, FieldValue, HybridLogicalTimestamp, LedgerResult, SyncLedgerError, SyncOperation,
};
use crate::addon::storage_sql::{store_outage, StoreOutage};
use crate::db::migrations::{
    knowledge_agent_params, knowledge_agent_prompt, knowledge_agent_tools, upgraded_flow_json,
};
use crate::db::DbPool;
use crate::services::org::repo::COMPLIANCE_PERMISSIONS;
use crate::services::org::BUILT_IN_ROLE_IDS;
use rusqlite::OptionalExtension;

/// Resource kinds that multiple nodes may edit concurrently. Their writes go
/// through HLC last-writer-wins: an incoming operation is applied only when its
/// HLC strictly exceeds the version recorded in `core_resource_versions`. A kind
/// whose rows are removed or revoked belongs here even when its rows never
/// change: the recorded version of the removal is what stops an older add that
/// arrives, or stops waiting for its user or group, only afterwards.
fn is_lww_tracked(kind: CoreSyncResourceKind) -> bool {
    matches!(
        kind,
        CoreSyncResourceKind::Flow
            | CoreSyncResourceKind::Skill
            | CoreSyncResourceKind::SkillFile
            | CoreSyncResourceKind::Agent
            | CoreSyncResourceKind::UserAccount
            | CoreSyncResourceKind::Organization
            | CoreSyncResourceKind::Role
            | CoreSyncResourceKind::GroupMember
            | CoreSyncResourceKind::OrgMembership
            | CoreSyncResourceKind::UserIdentityKey
            | CoreSyncResourceKind::NodeUserAssignment
            | CoreSyncResourceKind::SyncExplicitShare
            | CoreSyncResourceKind::FlowModelBinding
            | CoreSyncResourceKind::FlowVersion
            // `sync_nodes` is deliberately NOT here. Whole-row last-writer-wins
            // would let a node freeze its entire registry row - including the
            // operator flag it may not write - simply by describing itself with
            // a clock from the future, and an administrator's later decision
            // would then be dropped silently as "stale". `apply_sync_node`
            // versions the one revocation-bearing field on its own instead; see
            // `OPERATOR_VERSION_RESOURCE_TYPE`.
            | CoreSyncResourceKind::UserGroup
            | CoreSyncResourceKind::SyncPolicy
            | CoreSyncResourceKind::SyncResourceAcl
            | CoreSyncResourceKind::SyncUserOrgProfile
            | CoreSyncResourceKind::SharedSettingSecret
            | CoreSyncResourceKind::AddonInstance
            | CoreSyncResourceKind::AddonConfig
            // The app-permission matrix is revocation-bearing: an admin's deny
            // (or a row removal) must never be resurrected by a stale allow
            // that took the long way round - same reason as resource_permissions.
            | CoreSyncResourceKind::AddonPermission
            | CoreSyncResourceKind::AddonPermissionDefault
            | CoreSyncResourceKind::AddonVisibility
            | CoreSyncResourceKind::ApiKey
            | CoreSyncResourceKind::ResourcePermission
            | CoreSyncResourceKind::Prompt
            | CoreSyncResourceKind::PromptVersion
            | CoreSyncResourceKind::PiiRule
            | CoreSyncResourceKind::SttCorrection
            | CoreSyncResourceKind::TtsReadingRule
            | CoreSyncResourceKind::DocumentFile
            | CoreSyncResourceKind::DocumentBrandKit
            | CoreSyncResourceKind::DocumentPurpose
            | CoreSyncResourceKind::DocumentTemplate
            | CoreSyncResourceKind::ComplianceDataCategory
            | CoreSyncResourceKind::ComplianceProcessingActivity
            | CoreSyncResourceKind::ComplianceLegalBasis
            | CoreSyncResourceKind::ComplianceRetentionPolicy
            | CoreSyncResourceKind::ComplianceProcessor
            | CoreSyncResourceKind::TokenUsageDaily
            | CoreSyncResourceKind::TokenQuota
            | CoreSyncResourceKind::TokenLease
            | CoreSyncResourceKind::ModelMetricsRollup
            | CoreSyncResourceKind::ModelPricing
            | CoreSyncResourceKind::ModelAlias
            | CoreSyncResourceKind::CameraCvPipeline
            | CoreSyncResourceKind::VisionModel
            // Code Studio: every one of these is revocable, and a revocation must
            // not be resurrected by a stale grant that took the long way round.
            // LWW makes the Delete tombstone win over the older Insert, the same
            // reason `resource_permissions` is tracked.
            | CoreSyncResourceKind::CodeWorkspace
            | CoreSyncResourceKind::CodeWorkspaceMember
            | CoreSyncResourceKind::CodeWorkspaceCreatorGrant
            | CoreSyncResourceKind::CodeWorkspaceProjectLink
            | CoreSyncResourceKind::CodeWorkspaceAllowlist
            // TentaVM (plan §6.1): "LWW stays as the ORDER, not as the
            // authorization". Ownership decides who may write a registry row;
            // this decides which of the owner's own writes - and which restated
            // row after a baseline reset - is the later one. Without it a
            // re-seeded copy of an old host row could overwrite a newer one that
            // took a shorter path through the mesh.
            | CoreSyncResourceKind::VmHost
            | CoreSyncResourceKind::VmConnector
            | CoreSyncResourceKind::VmConnectorSecretGrant
            | CoreSyncResourceKind::VmHostGpu
            | CoreSyncResourceKind::VmStoragePool
            | CoreSyncResourceKind::VmNetwork
            | CoreSyncResourceKind::VmImage
            | CoreSyncResourceKind::VmImageLocation
            | CoreSyncResourceKind::VmHostGrant
            | CoreSyncResourceKind::VmInstanceSetting
            | CoreSyncResourceKind::VmGuest
            | CoreSyncResourceKind::VmGuestMember
            | CoreSyncResourceKind::VmGuestDisk
            | CoreSyncResourceKind::VmGuestNic
            | CoreSyncResourceKind::VmGuestDevice
            | CoreSyncResourceKind::VmSnapshot
            | CoreSyncResourceKind::VmJob
            | CoreSyncResourceKind::VmTag
            | CoreSyncResourceKind::VmAccessRequest
            | CoreSyncResourceKind::VmAccessDecision
            // M2 (PLAN-M2 §1c): both bus resources are concurrently edited
            // (a topic's config from any node; a partition's assignment on
            // every leader/replica-set change), so both need the same
            // HLC-LWW gate every other multi-writer resource above uses.
            // `BusPartitionAssignment` gets an ADDITIONAL epoch/node_id gate
            // ON TOP of this one - see `apply_bus_partition_assignment`'s
            // doc; HLC-LWW alone is not enough to prevent two same-epoch
            // leaders from clobbering each other (K-M2-2/K-M2-3).
            | CoreSyncResourceKind::BusTopic
            | CoreSyncResourceKind::BusPartitionAssignment
            // SUM/tentabus/POLITYKI-POL.md (01.09.2026): a policy row can be
            // edited from any node the same way a topic's own config can -
            // same HLC-LWW gate as its sibling bus resources above.
            | CoreSyncResourceKind::BusFieldPolicy
            // PLAN-F3 §7 (schema registry, 02.09.2026): a subject's mutable
            // config (compatibility mode, soft-delete) can be edited from
            // any node - same HLC-LWW gate as `BusFieldPolicy`.
            // `BusSchemaVersion` is deliberately ABSENT here: version rows
            // are immutable after insert, so they use insert-if-absent
            // semantics in `apply_bus_schema_version` instead of HLC-LWW.
            | CoreSyncResourceKind::BusSchemaSubject
            // M5: a bridge's configuration is edited from any node hosting the
            // instance - same HLC-LWW gate as `BusFieldPolicy`.
            | CoreSyncResourceKind::BusBridge
            // S3 buckets and keys are changed from any node hosting the
            // instance. What is written about one key is merged whatever its
            // order (`key_merged` in `apply_core_operation`).
            | CoreSyncResourceKind::S3Bucket
            | CoreSyncResourceKind::S3AccessKey
            // An administrator changes a service or a schedule from any node.
            | CoreSyncResourceKind::ExternalService
            | CoreSyncResourceKind::ScheduledJob
            // A cluster is edited from any node in it, and removing a member is
            // a revocation - LWW makes the Delete tombstone win over an older
            // add that arrived the long way round.
            | CoreSyncResourceKind::Cluster
            | CoreSyncResourceKind::ClusterMember
            // Agent provider accounts: every one of these is revocable or
            // editable from any node, and a revocation must not be resurrected
            // by a stale grant that took the long way round. LWW makes the
            // Delete tombstone win over the older Insert, the same reason
            // `CodeWorkspaceMember` is tracked.
            | CoreSyncResourceKind::ProviderAccount
            | CoreSyncResourceKind::ProviderAccountGrant
            | CoreSyncResourceKind::AgentRuntimeNode
            | CoreSyncResourceKind::AgentRuntimeEngine
            // Shared map: a site is renamed, a scene is handed to another node
            // and a device is unassigned, all from any node with the
            // permission. Unassigning is a revocation, so the Delete tombstone
            // has to beat an older add that arrived the long way round.
            | CoreSyncResourceKind::MapSite
            | CoreSyncResourceKind::MapScene
            | CoreSyncResourceKind::MapDevicePlacement
            // Org structure: units are moved, positions reassigned and people
            // taken off a position from any node; a removal must beat an older
            // add that arrived the long way round.
            | CoreSyncResourceKind::OrgUnitType
            | CoreSyncResourceKind::OrgUnit
            | CoreSyncResourceKind::OrgPosition
            | CoreSyncResourceKind::OrgUnitDeputyHead
            | CoreSyncResourceKind::OrgReportingLine
            | CoreSyncResourceKind::OrgExternalPerson
            | CoreSyncResourceKind::OrgAssignment
            | CoreSyncResourceKind::OrgStructureSettings
            | CoreSyncResourceKind::OrgChangeSet
            | CoreSyncResourceKind::OrgDeputy
            | CoreSyncResourceKind::OrgAbsence
            | CoreSyncResourceKind::OrgPersonPhoto
            // SLA policies are edited from any node, and lifting a policy from a
            // service is a revocation: the Delete has to beat an older assignment
            // that arrived the long way round.
            | CoreSyncResourceKind::SlaPolicy
            | CoreSyncResourceKind::SlaAssignment
    )
}

/// The id an operation's row has in `core_resource_versions`, the one its local
/// writes use. For rows named by several columns it comes from those columns:
/// `core.org_membership` has been restated by peers under another spelling of
/// the resource id, and two ids for one row would be two orders.
fn version_resource_id(
    kind: CoreSyncResourceKind,
    operation: &SyncOperation,
) -> LedgerResult<String> {
    let field = |name| field_string(operation, name);
    Ok(match kind {
        CoreSyncResourceKind::GroupMember => {
            crate::db::repository::group_member_resource_id(&field("group_id")?, &field("user_id")?)
        }
        CoreSyncResourceKind::OrgMembership => {
            super::resource_id::org_membership_resource_id(&field("org_id")?, &field("user_id")?)
        }
        CoreSyncResourceKind::NodeUserAssignment => {
            crate::db::repository::node_user_assignment_core_id(
                &field("node_id")?,
                &field("user_id")?,
                &field("assignment_mode")?,
            )
        }
        CoreSyncResourceKind::SyncExplicitShare => {
            super::resource_id::scoped_explicit_share_resource_id(
                &field("org_id")?,
                &field("addon_id")?,
                &field("resource_type")?,
                &field("resource_id")?,
                &field("subject_type")?,
                &field("subject_id")?,
                &field("action")?,
            )
        }
        _ => operation.body.resource_id.clone(),
    })
}

thread_local! {
    /// Set while this thread applies an operation its own node just minted.
    static APPLYING_OWN_OPERATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `apply_core_operation` for an operation this node minted itself (the
/// author converging its own row at mint time, `runtime::
/// apply_core_operation_locally`). The row is not news to this node, so it
/// does not wake the replication poll: that wake is for rows that arrive
/// from peers, and an author acting on its own proposal before the majority
/// admitted it would stop the old leader mid-transfer and read its own
/// election as a failover.
pub fn apply_own_core_operation(pool: &DbPool, operation: &SyncOperation) -> LedgerResult<usize> {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            APPLYING_OWN_OPERATION.with(|flag| flag.set(self.0));
        }
    }
    let _reset = Reset(APPLYING_OWN_OPERATION.with(|flag| flag.replace(true)));
    apply_core_operation(pool, operation)
}

pub fn apply_core_operation(pool: &DbPool, operation: &SyncOperation) -> LedgerResult<usize> {
    if operation.body.addon_id != CORE_SYNC_ADDON_ID {
        return Err(SyncLedgerError::Runtime(format!(
            "operation is not core sync: {}",
            operation.body.addon_id
        )));
    }
    let descriptor = descriptor_for_table(&operation.body.table_name).ok_or_else(|| {
        SyncLedgerError::Runtime(format!(
            "unknown core sync table: {}",
            operation.body.table_name
        ))
    })?;
    if descriptor.resource_type != operation.body.resource_type {
        return Err(SyncLedgerError::Runtime(format!(
            "core sync resource type mismatch for table {}",
            operation.body.table_name
        )));
    }
    // Fold the incoming HLC into the local clock so the next locally-minted
    // operation is strictly later than anything we have observed from the mesh.
    crate::sync::runtime::observe_core_hlc(&operation.body.hlc_timestamp);

    let lww_tracked = is_lww_tracked(descriptor.kind);
    let version_id = version_resource_id(descriptor.kind, operation)?;
    let mut conn = pool
        .write()
        .map_err(|e| SyncLedgerError::Runtime(format!("Błąd blokady bazy: {e}")))?;
    // The write lock is taken up front, so a database that does not grant it
    // fails here and not in the middle of an arm.
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql_error)?;

    // HLC last-writer-wins gate: drop stale concurrent edits before touching the
    // target row, so a slower-but-older write never clobbers a newer one.
    // `core.bus_topic` and `core.bus_schema_subject` are ordered by their
    // incarnation first (`bus_topic_op_wins`, `bus_schema_subject_op_wins`).
    let wins = |tx: &rusqlite::Transaction<'_>| match descriptor.kind {
        CoreSyncResourceKind::BusTopic => bus_topic_op_wins(tx, operation),
        CoreSyncResourceKind::BusSchemaSubject => bus_schema_subject_op_wins(tx, operation),
        _ => incoming_hlc_wins(
            tx,
            &operation.body.resource_type,
            &version_id,
            &operation.body.hlc_timestamp,
        ),
    };
    // The session thresholds of an S3 instance only move forward: they are
    // merged by maximum whatever the order of arrival (audit S3-6-2 N10,
    // W8), so the last-writer order does not apply to them.
    let max_merged = descriptor.kind == CoreSyncResourceKind::AddonConfig
        && operation.body.action != ActionType::Delete
        && field_string(operation, "key").is_ok_and(|k| crate::s3::security::is_monotone_key(&k));
    // So are the rows about one S3 key (`s3_key_apply_tx`): a node that wrote
    // its old row anew must not bring a revoked key back.
    let key_merged = descriptor.kind == CoreSyncResourceKind::S3AccessKey;
    // An operation about a membership that is late for the row may still be the
    // latest word on the member's own compliance rights (`apply_org_membership`).
    let field_merged = descriptor.kind == CoreSyncResourceKind::OrgMembership;
    let newest = !lww_tracked || wins(&tx)?;
    if !newest && !max_merged && !key_merged && !field_merged {
        let merged = if descriptor.kind == CoreSyncResourceKind::BusSchemaSubject {
            merge_losing_bus_schema_subject(&tx, operation)?
        } else {
            0
        };
        // A deletion is not undone by an edit made elsewhere at a later instant.
        let deleted = descriptor.kind == CoreSyncResourceKind::Organization
            && apply_organization_deletion(&tx, operation)?;
        // Nor is a new password, by an edit of the same account that came first.
        let signed_out = descriptor.kind == CoreSyncResourceKind::UserAccount
            && end_sign_ins(&tx, operation)?;
        tx.commit().map_err(sql_error)?;
        drop(conn);
        if signed_out {
            crate::auth::sessions::changed();
        }
        if merged > 0 {
            crate::bus::schema_registry::bump_generation();
        }
        if deleted {
            crate::services::org::erasure::organization_deleted(&operation.body.resource_id);
        }
        return Ok(0);
    }

    let rights_before = match descriptor.kind {
        CoreSyncResourceKind::UserAccount => account_rights(&tx, &operation.body.resource_id)?,
        _ => None,
    };
    let policy_before = match descriptor.kind {
        CoreSyncResourceKind::S3Bucket => s3_bucket_policy(&tx, operation)?,
        _ => None,
    };
    // Only an operation whose author had a title earns a place in the LWW
    // order. Arms with no ownership rule of their own are authorized by the
    // descriptor alone, so they keep the old behaviour.
    let mut authorized = true;
    let mut organization_deleted = false;
    let mut signed_out = false;
    let rows = match descriptor.kind {
        CoreSyncResourceKind::Organization => {
            let rows = apply_organization(&tx, operation)?;
            organization_deleted = apply_organization_deletion(&tx, operation)?;
            rows
        }
        CoreSyncResourceKind::UserAccount => {
            signed_out = end_sign_ins(&tx, operation)?;
            apply_user_account(&tx, operation)?
        }
        CoreSyncResourceKind::UserGroup => apply_user_group(&tx, operation)?,
        CoreSyncResourceKind::GroupMember => apply_group_member(&tx, operation)?,
        CoreSyncResourceKind::Role => apply_role(&tx, operation)?,
        CoreSyncResourceKind::OrgMembership => apply_org_membership(&tx, operation, newest)?,
        CoreSyncResourceKind::SyncNode => apply_sync_node(&tx, operation)?,
        CoreSyncResourceKind::UserIdentityKey => {
            let applied = apply_user_identity_key(&tx, operation)?;
            authorized = applied.authorized;
            applied.rows
        }
        CoreSyncResourceKind::NodeUserAssignment => apply_node_user_assignment(&tx, operation)?,
        CoreSyncResourceKind::SyncUserOrgProfile => apply_sync_user_org_profile(&tx, operation)?,
        CoreSyncResourceKind::Flow => apply_flow(&tx, operation)?,
        CoreSyncResourceKind::FlowModelBinding => apply_flow_model_binding(&tx, operation)?,
        CoreSyncResourceKind::Skill => apply_skill(&tx, operation)?,
        CoreSyncResourceKind::SkillFile => apply_skill_file(&tx, operation)?,
        CoreSyncResourceKind::Agent => apply_agent(&tx, operation)?,
        CoreSyncResourceKind::SyncPolicy => apply_sync_policy(&tx, operation)?,
        CoreSyncResourceKind::SyncResourceAcl => apply_sync_resource_acl(&tx, operation)?,
        CoreSyncResourceKind::SyncExplicitShare => apply_sync_explicit_share(&tx, operation)?,
        CoreSyncResourceKind::SharedSettingSecret => apply_shared_setting_secret(&tx, operation)?,
        CoreSyncResourceKind::AddonInstance => apply_addon_instance(&tx, operation)?,
        CoreSyncResourceKind::AddonConfig => apply_addon_config(&tx, operation)?,
        CoreSyncResourceKind::AddonPermission => apply_addon_permission(&tx, operation)?,
        CoreSyncResourceKind::AddonPermissionDefault => {
            apply_addon_permission_default(&tx, operation)?
        }
        CoreSyncResourceKind::AddonVisibility => apply_addon_visibility(&tx, operation)?,
        CoreSyncResourceKind::ApiKey => apply_api_key(&tx, operation)?,
        CoreSyncResourceKind::ResourcePermission => apply_resource_permission(&tx, operation)?,
        CoreSyncResourceKind::FlowVersion => {
            let applied = apply_flow_version(&tx, operation)?;
            authorized = applied.authorized;
            applied.rows
        }
        CoreSyncResourceKind::Prompt => apply_prompt(&tx, operation)?,
        CoreSyncResourceKind::PromptVersion => apply_prompt_version(&tx, operation)?,
        CoreSyncResourceKind::ModelEvent => apply_model_event(&tx, operation)?,
        CoreSyncResourceKind::PiiRule => apply_pii_rule(&tx, operation)?,
        CoreSyncResourceKind::SttCorrection => apply_stt_correction(&tx, operation)?,
        CoreSyncResourceKind::TtsReadingRule => apply_tts_reading_rule(&tx, operation)?,
        CoreSyncResourceKind::DocumentFile => apply_document_file(&tx, operation)?,
        CoreSyncResourceKind::DocumentBrandKit => apply_document_brand_kit(&tx, operation)?,
        CoreSyncResourceKind::DocumentPurpose => apply_document_purpose(&tx, operation)?,
        CoreSyncResourceKind::DocumentTemplate => apply_document_template(&tx, operation)?,
        CoreSyncResourceKind::ComplianceDataCategory => {
            apply_compliance_data_category(&tx, operation)?
        }
        CoreSyncResourceKind::ComplianceProcessingActivity => {
            apply_compliance_processing_activity(&tx, operation)?
        }
        CoreSyncResourceKind::ComplianceChange => {
            if operation.body.action != ActionType::Insert {
                return Err(SyncLedgerError::Runtime("a register revision is immutable".into()));
            }
            crate::compliance::governance::replication::receive(
                &tx,
                &operation.body.org_id,
                &operation.body.resource_id,
                &field_string(operation, "body")?,
            ).map_err(|error| SyncLedgerError::Runtime(error.to_string()))?
        }
        CoreSyncResourceKind::ComplianceLegalBasis => apply_compliance_legal_basis(&tx, operation)?,
        CoreSyncResourceKind::ComplianceRetentionPolicy => {
            apply_compliance_retention_policy(&tx, operation)?
        }
        CoreSyncResourceKind::ComplianceProcessor => apply_compliance_processor(&tx, operation)?,
        CoreSyncResourceKind::TokenUsageDaily => apply_token_usage_daily(&tx, operation)?,
        CoreSyncResourceKind::TokenQuota => apply_token_quota(&tx, operation)?,
        CoreSyncResourceKind::TokenLease => apply_token_lease(&tx, operation)?,
        CoreSyncResourceKind::ModelMetricsRollup => apply_model_metrics_rollup(&tx, operation)?,
        CoreSyncResourceKind::ModelPricing => apply_model_pricing(&tx, operation)?,
        CoreSyncResourceKind::ModelAlias => {
            let applied = apply_model_alias(&tx, operation)?;
            authorized = applied.authorized;
            applied.rows
        }
        CoreSyncResourceKind::CameraCvPipeline => apply_camera_cv_pipeline(&tx, operation)?,
        CoreSyncResourceKind::VisionModel => apply_vision_model(&tx, operation)?,
        CoreSyncResourceKind::CodeWorkspace => apply_code_workspace(&tx, operation)?,
        CoreSyncResourceKind::CodeWorkspaceMember => apply_code_workspace_member(&tx, operation)?,
        CoreSyncResourceKind::CodeWorkspaceCreatorGrant => {
            apply_code_workspace_creator_grant(&tx, operation)?
        }
        CoreSyncResourceKind::CodeWorkspaceProjectLink => {
            apply_code_workspace_project_link(&tx, operation)?
        }
        CoreSyncResourceKind::CodeWorkspaceAllowlist => {
            apply_code_workspace_allowlist(&tx, operation)?
        }
        // Eighteen tables, one arm: what differs between them is who owns a row,
        // and that is data (`tentavm_registry::OwnerRule`), not eighteen copies
        // of the same SQL. See `sync/tentavm_registry.rs`.
        //
        // This is the one arm that reports whether the author had a TITLE, not
        // just how many rows moved - see the `authorized` flag below.
        CoreSyncResourceKind::VmHost
        | CoreSyncResourceKind::VmConnector
        | CoreSyncResourceKind::VmConnectorSecretGrant
        | CoreSyncResourceKind::VmHostGpu
        | CoreSyncResourceKind::VmStoragePool
        | CoreSyncResourceKind::VmNetwork
        | CoreSyncResourceKind::VmImage
        | CoreSyncResourceKind::VmImageLocation
        | CoreSyncResourceKind::VmHostGrant
        | CoreSyncResourceKind::VmInstanceSetting
        | CoreSyncResourceKind::VmGuest
        | CoreSyncResourceKind::VmGuestMember
        | CoreSyncResourceKind::VmGuestDisk
        | CoreSyncResourceKind::VmGuestNic
        | CoreSyncResourceKind::VmGuestDevice
        | CoreSyncResourceKind::VmSnapshot
        | CoreSyncResourceKind::VmJob
        | CoreSyncResourceKind::VmTag
        | CoreSyncResourceKind::VmAccessRequest
        | CoreSyncResourceKind::VmAccessDecision => {
            let applied = crate::sync::tentavm_registry::apply(&tx, descriptor, operation)?;
            authorized = applied.authorized();
            applied.rows()
        }
        CoreSyncResourceKind::BusTopic => apply_bus_topic(&tx, operation)?,
        CoreSyncResourceKind::BusPartitionAssignment => {
            let applied = apply_bus_partition_assignment(&tx, operation)?;
            authorized = applied.orders_the_resource;
            applied.rows
        }
        CoreSyncResourceKind::BusFieldPolicy => apply_bus_field_policy(&tx, operation)?,
        CoreSyncResourceKind::BusSchemaSubject => apply_bus_schema_subject(&tx, operation)?,
        CoreSyncResourceKind::BusSchemaVersion => apply_bus_schema_version(&tx, operation)?,
        CoreSyncResourceKind::BusBridge => apply_bus_bridge(&tx, operation)?,
        CoreSyncResourceKind::S3Bucket => {
            let applied = apply_s3_bucket(&tx, operation)?;
            authorized = applied.is_some();
            applied.unwrap_or(0)
        }
        CoreSyncResourceKind::S3AccessKey => apply_s3_access_key(&tx, operation, newest)?,
        CoreSyncResourceKind::ExternalService => apply_external_service(&tx, operation)?,
        CoreSyncResourceKind::ScheduledJob => apply_scheduled_job(&tx, operation)?,
        CoreSyncResourceKind::Cluster => apply_cluster(&tx, operation)?,
        CoreSyncResourceKind::ClusterMember => apply_cluster_member(&tx, operation)?,
        CoreSyncResourceKind::ProviderAccount => apply_provider_account(&tx, operation)?,
        CoreSyncResourceKind::ProviderAccountGrant => apply_provider_account_grant(&tx, operation)?,
        CoreSyncResourceKind::AgentRuntimeNode => apply_agent_runtime_node(&tx, operation)?,
        CoreSyncResourceKind::AgentRuntimeEngine => apply_agent_runtime_engine(&tx, operation)?,
        CoreSyncResourceKind::MapSite => apply_map_site(&tx, operation)?,
        CoreSyncResourceKind::MapScene => apply_map_scene(&tx, operation)?,
        CoreSyncResourceKind::MapDevicePlacement => apply_map_device_placement(&tx, operation)?,
        CoreSyncResourceKind::OrgUnitType
        | CoreSyncResourceKind::OrgUnit
        | CoreSyncResourceKind::OrgPosition
        | CoreSyncResourceKind::OrgUnitDeputyHead
        | CoreSyncResourceKind::OrgReportingLine
        | CoreSyncResourceKind::OrgExternalPerson
        | CoreSyncResourceKind::OrgAssignment
        | CoreSyncResourceKind::OrgStructureSettings
        | CoreSyncResourceKind::OrgChangeSet
        | CoreSyncResourceKind::OrgDeputy
        | CoreSyncResourceKind::OrgAbsence
        | CoreSyncResourceKind::OrgPersonPhoto => {
            use crate::services::org_structure::replication as org_repl;
            let rows = org_repl::apply(&tx, descriptor.kind, operation)?;
            // A write that touched nothing because the row belongs to another organization is
            // not the author's to order.
            authorized =
                rows > 0 || !org_repl::row_is_owned_elsewhere(&tx, descriptor.kind, operation)?;
            rows
        }
        CoreSyncResourceKind::SlaPolicy | CoreSyncResourceKind::SlaAssignment => {
            let rows = crate::sla::repository::apply(&tx, descriptor.kind, operation)?;
            authorized = rows > 0
                || !crate::sla::repository::row_is_owned_elsewhere(&tx, descriptor.kind, operation)?;
            rows
        }
    };

    if lww_tracked && newest && authorized && !max_merged {
        upsert_resource_version(
            &tx,
            &operation.body.resource_type,
            &version_id,
            &operation.body.hlc_timestamp,
        )?;
    }
    // The outbox caches targets by epoch. SQL and document transactions
    // also compare it at commit, including writes already in a room queue.
    if rows > 0 {
        use crate::db::repository as db;
        let moved = match descriptor.kind {
            CoreSyncResourceKind::OrgMembership
            | CoreSyncResourceKind::SyncExplicitShare
            | CoreSyncResourceKind::SyncResourceAcl
            | CoreSyncResourceKind::SyncUserOrgProfile => {
                let org_id = field_string(operation, "org_id")?;
                db::bump_sync_permission_epoch_with_conn(&tx, &org_id).map(|_| ())
            }
            CoreSyncResourceKind::NodeUserAssignment
            | CoreSyncResourceKind::UserGroup
            | CoreSyncResourceKind::GroupMember
            | CoreSyncResourceKind::AddonPermission
            | CoreSyncResourceKind::AddonPermissionDefault
            | CoreSyncResourceKind::AddonVisibility => {
                db::bump_every_sync_permission_epoch_with_conn(&tx)
            }
            CoreSyncResourceKind::AddonInstance
                if operation.body.action != ActionType::Update
                    || operation.body.changed_fields.contains_key("is_enabled")
                    || operation.body.changed_fields.contains_key("admin_only") =>
            {
                db::bump_every_sync_permission_epoch_with_conn(&tx)
            }
            CoreSyncResourceKind::UserAccount
                if account_rights(&tx, &operation.body.resource_id)? != rights_before =>
            {
                db::bump_every_sync_permission_epoch_with_conn(&tx)
            }
            _ => Ok(()),
        };
        moved.map_err(|e| store_error("sync permission epoch", e))?;
    }
    // Who may reach the files of a bucket: an entry of its access list, or its
    // policy, which comes with everything else about the bucket.
    let s3_access_changed = rows > 0
        && match descriptor.kind {
            CoreSyncResourceKind::ResourcePermission => {
                field_string(operation, "resource_type")?
                    == crate::db::repository::s3::S3_BUCKET_ACL_TYPE
            }
            CoreSyncResourceKind::S3Bucket => s3_bucket_policy(&tx, operation)? != policy_before,
            _ => false,
        };

    tx.commit().map_err(sql_error)?;
    // The writer lock goes before any post-commit hook: several of them read
    // the applied rows back, and on a pool without readers `read()` is the
    // writer mutex itself.
    drop(conn);

    if organization_deleted {
        crate::services::org::erasure::organization_deleted(&operation.body.resource_id);
    }
    if signed_out {
        crate::auth::sessions::changed();
    }
    // A change of rights made on another node ends what this one has cached the
    // way a local one does.
    if rows > 0 {
        match descriptor.kind {
            CoreSyncResourceKind::OrgMembership => crate::services::org::repo::membership_changed(
                &field_string(operation, "org_id")?,
                &field_string(operation, "user_id")?,
            ),
            CoreSyncResourceKind::Role => {
                crate::services::rbac::PermissionMatrix::global().invalidate_all()
            }
            CoreSyncResourceKind::UserAccount
                if operation.body.changed_fields.contains_key("is_active") =>
            {
                crate::services::org::repo::membership_changed(
                    crate::services::org::DEFAULT_ORG_ID,
                    &operation.body.resource_id,
                )
            }
            _ => {}
        }
    }

    // A row that moves a partition to this node (a transfer) is acted on by the
    // replication manager's poll, which this wakes instead of leaving the row to
    // wait for the poll's next tick. Only rows that came from a peer: a row
    // this node minted is applied by its poll as it always was.
    if rows > 0 && descriptor.kind == CoreSyncResourceKind::BusPartitionAssignment {
        crate::bus::replication::assignment::notify_row_materialized(
            APPLYING_OWN_OPERATION.with(|flag| flag.get()),
        );
    }

    // The gates of this node are built from the stored policies, so an applied
    // change has to move the generation the registry compares against, exactly
    // as a local edit does.
    if rows > 0
        && matches!(
            descriptor.kind,
            CoreSyncResourceKind::SlaPolicy | CoreSyncResourceKind::SlaAssignment
        )
    {
        crate::sla::bump_generation();
    }
    // Speech rules are compiled once and kept in memory; a replicated change
    // drops that copy, as a local save does.
    if rows > 0 && descriptor.kind == CoreSyncResourceKind::SttCorrection {
        crate::text_rules::stt::invalidate();
    }
    if rows > 0 && descriptor.kind == CoreSyncResourceKind::TtsReadingRule {
        crate::tts::clean_cache::invalidate();
    }
    // A replicated alias must reach the router the way a local edit does, or
    // requests keep resolving through the cache loaded before the write.
    if rows > 0 && descriptor.kind == CoreSyncResourceKind::ModelAlias {
        if let Some(router) = crate::routing::router::active_router() {
            router.reload_alias_cache();
            router.rebuild_catalog();
        }
    }
    // A synced flow edit/delete/status change must drop the FlowDispatcher's
    // compiled-flow cache (same guarantee the local save handlers give), else a
    // remote change is masked by a cached compile until the TTL. Post-commit +
    // best-effort: `None` before the dispatcher exists just means nothing is
    // cached. `FlowModelBinding` affects model→flow resolution, so it counts too.
    if rows > 0
        && matches!(
            descriptor.kind,
            CoreSyncResourceKind::Flow | CoreSyncResourceKind::FlowModelBinding
        )
    {
        if let Some(d) = crate::flow_engine::dispatcher::global_flow_dispatcher() {
            d.invalidate_cache();
        }
    }
    // PLAN-F3 §4.2 (schema registry validator cache, R3): a subject or
    // version applied from the mesh must invalidate `BusService`'s compiled
    // validator cache the same way a local registration would, or a
    // publisher on a DIFFERENT node than the one that registered a new
    // version keeps validating against a stale schema until restart.
    // `bus::mod::BusService::resolve_validator` reads this counter; bumping
    // it here on every applied write (including deletes/deprecation) is
    // deliberately cheap and coarse - one global counter, not a per-subject
    // one - because schema registration is rare next to publish volume, so
    // invalidating every cached validator on any registry change is not a
    // hot path. The counter itself lives in `bus::schema_registry` (moved
    // there once that module's registration logic landed, per the frozen
    // PLAN-F3 contract) - both this materializer and a local registry write
    // (`bus::schema_registry::registry::{register,set_compatibility,delete}`)
    // reach it the same way, with no import cycle either direction.
    if rows > 0
        && matches!(
            descriptor.kind,
            CoreSyncResourceKind::BusSchemaSubject | CoreSyncResourceKind::BusSchemaVersion
        )
    {
        crate::bus::schema_registry::bump_generation();
    }
    // A topic's access entries decide what an open TentaBus consumer may read,
    // and a consumer re-checks only when the ACL generation moves
    // (`bus_authorizer::bump_acl_generation`). A replicated entry - and a
    // topic op, whose create/delete removes the topic's entries here - moves
    // it like a local write does, or a deny set on another node would not
    // reach a consumer already reading on this one.
    // Every node caches the topic configs its publishes and deliveries read;
    // a replicated change retires those entries, or the node would keep
    // enforcing the old settings until it restarts.
    if rows > 0 && descriptor.kind == CoreSyncResourceKind::BusTopic {
        crate::bus::topics::bump_config_generation();
    }
    // An op that removed a topic or replaced its incarnation left a mark of the
    // data this node still has of it (`bus_topic_erasures`).
    if descriptor.kind == CoreSyncResourceKind::BusTopic {
        crate::bus::erasure::wake();
    }
    // The S3 key cache of a serving instance revalidates when the generation
    // moves; bumped only after the commit, so a reader that sees the new
    // generation also sees the new row (a disabled key stops at once).
    if rows > 0
        && matches!(
            descriptor.kind,
            CoreSyncResourceKind::S3Bucket | CoreSyncResourceKind::S3AccessKey
        )
    {
        crate::db::repository::s3::bump_s3_generation();
    }
    if s3_access_changed {
        crate::db::repository::s3::s3_access_changed();
    }
    // The name of a deleted bucket is free at once on every node, for that
    // bucket's reservation only (review S3-8-1 R-6).
    if authorized
        && descriptor.kind == CoreSyncResourceKind::S3Bucket
        && operation.body.action == ActionType::Delete
    {
        if let Ok(row) = s3_bucket_row(operation) {
            crate::s3::cluster::forget_claim(&row.instance_id, &row.bucket, &row.bucket_id);
        }
    }
    // A node became a host of an S3 instance, or stopped being one.
    if rows > 0 && descriptor.kind == CoreSyncResourceKind::AddonConfig {
        let key = field_string(operation, "key")?;
        if key.starts_with(crate::db::repository::s3::S3_NODE_SETTINGS_PREFIX) {
            crate::s3::hosts_changed(pool, &field_string(operation, "addon_id")?);
        }
    }
    if descriptor.kind == CoreSyncResourceKind::BusTopic
        || (descriptor.kind == CoreSyncResourceKind::ResourcePermission
            && field_string(operation, "resource_type").is_ok_and(|t| t == "topic"))
    {
        crate::services::bus_authorizer::bump_acl_generation();
    }
    // An agent-account credential is NOT on the ledger, so these two rows are
    // the only way a revocation and a withdrawn runtime flag reach the node
    // holding a copy: the account row carries the revoked revision, and the
    // runtime-node row carries whether this node may hold credentials at all.
    // Both decisions are only enforced once somebody looks at what is stored
    // here, which is what the reconcile does.
    if rows > 0
        && matches!(
            descriptor.kind,
            CoreSyncResourceKind::ProviderAccount | CoreSyncResourceKind::AgentRuntimeNode
        )
    {
        // A replicated account DELETE took its credential row with it through
        // the FK cascade, so the reconcile - which looks at stored rows - can no
        // longer see it. The file the bridge holds is dropped from here instead.
        if descriptor.kind == CoreSyncResourceKind::ProviderAccount
            && operation.body.action == ActionType::Delete
        {
            crate::provider_accounts::credential_sync::spawn_account_drop(
                &operation.body.resource_id,
            );
        }
        crate::provider_accounts::credential_sync::spawn_reconcile(pool);
    }
    Ok(rows)
}

/// What an account allows in every organization: whether it is active and an
/// administrator's. `None` when there is no such account.
fn account_rights(
    tx: &rusqlite::Transaction<'_>,
    user_id: &str,
) -> LedgerResult<Option<(bool, bool)>> {
    tx.query_row(
        "SELECT is_active, is_admin FROM user_accounts WHERE id = ?1",
        [user_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(sql_error)
}

/// True when the operation writes an account, role or membership row. The
/// addon permission checker keeps the admin list and the per-member expansion
/// of group grants in memory, so an applied one must refresh it the way the
/// local IAM handler does - otherwise a user created on another node is
/// refused every addon action here. The inbox drain collects these and
/// refreshes once per batch (`runtime::apply_unapplied_inbox_round`): a full
/// reload per row made a first sync with N memberships do N reloads.
pub(crate) fn changes_cached_identity(operation: &SyncOperation) -> bool {
    descriptor_for_table(&operation.body.table_name).is_some_and(|descriptor| {
        matches!(
            descriptor.kind,
            CoreSyncResourceKind::UserAccount
                | CoreSyncResourceKind::UserGroup
                | CoreSyncResourceKind::GroupMember
                | CoreSyncResourceKind::AddonPermission
                | CoreSyncResourceKind::AddonPermissionDefault
        )
    })
}

/// Returns true when `incoming` strictly exceeds the HLC currently recorded for
/// `(resource_type, resource_id)` in `core_resource_versions`. A missing row
/// (never-seen resource) always wins. Comparison uses the total HLC order from
/// phase A (wall, logical, node_id tie-break).
///
/// Shared with the replicated `addon.kv` materializer (`runtime::apply_kv_operation`):
/// that path is the same concurrent-edit class as LWW-tracked core resources, so it
/// reuses this exact comparison instead of re-deriving HLC order.
pub(crate) fn incoming_hlc_wins(
    tx: &rusqlite::Transaction<'_>,
    resource_type: &str,
    resource_id: &str,
    incoming: &HybridLogicalTimestamp,
) -> LedgerResult<bool> {
    let current = stored_resource_version(tx, resource_type, resource_id).map_err(sql_error)?;
    Ok(current.is_none_or(|current| *incoming > current))
}

pub(crate) fn stored_resource_version(
    conn: &rusqlite::Connection,
    resource_type: &str,
    resource_id: &str,
) -> rusqlite::Result<Option<HybridLogicalTimestamp>> {
    conn.query_row(
        "SELECT hlc_wall, hlc_logical, hlc_node FROM core_resource_versions \
         WHERE resource_type = ?1 AND resource_id = ?2",
        rusqlite::params![resource_type, resource_id],
        |row| {
            Ok(HybridLogicalTimestamp {
                wall_time_ms: row.get(0)?,
                logical: row.get::<_, i64>(1)? as u32,
                node_id: row.get(2)?,
            })
        },
    )
    .optional()
}

/// Mints the stamp of a local write to a resource and records it as the
/// resource's version. It is above the version stored, whatever this process's
/// clock has seen of it: a process without the sync runtime (the CLI) has seen
/// nothing, and every replica would refuse a write stamped below the last one.
/// Nor does such a process know which node it is, and the operation goes out
/// under the node's own id: the stamp takes it from the database.
pub(crate) fn stamp_local_write(
    tx: &rusqlite::Transaction<'_>,
    resource_type: &str,
    resource_id: &str,
) -> rusqlite::Result<HybridLogicalTimestamp> {
    let mut hlc = local_stamp(tx)?;
    // The write may state a field that is ordered on a slot of its own.
    let field_slot = FIELD_VERSION_SLOTS.into_iter().find_map(|(kind, slot)| {
        let row = super::core_registry::descriptor_for_kind(kind).resource_type;
        (row == resource_type).then_some(slot)
    });
    for slot in std::iter::once(resource_type).chain(field_slot) {
        if let Some(stored) = stored_resource_version(tx, slot, resource_id)? {
            hlc = super::hlc::raised_above(hlc, &stored);
        }
    }
    write_resource_version(tx, resource_type, resource_id, &hlc)?;
    Ok(hlc)
}

/// The clock's stamp for a write of this node, not yet above any stored
/// version, under the id the node's writes go out under (`stamp_local_write`).
pub(crate) fn local_stamp(tx: &rusqlite::Connection) -> rusqlite::Result<HybridLogicalTimestamp> {
    let mut hlc = super::runtime::core_hlc_now();
    if hlc.node_id == super::runtime::UNIDENTIFIED_NODE {
        if let Some(node_id) = local_node_id(tx)? {
            hlc.node_id = node_id;
        }
    }
    Ok(hlc)
}

/// The stamp of an operation this node is about to mint for a resource: above
/// the version stored, whatever this process's clock has seen of it, or the
/// materializer would drop the operation here too. Unlike `stamp_local_write`
/// it records nothing; applying the operation does.
pub(crate) fn stamp_above_stored(
    pool: &DbPool,
    resource_type: &str,
    resource_id: &str,
) -> anyhow::Result<HybridLogicalTimestamp> {
    let stored = stored_resource_version(&*pool.read()?, resource_type, resource_id)?;
    let now = super::runtime::core_hlc_now();
    Ok(match stored {
        Some(stored) => super::hlc::raised_above(now, &stored),
        None => now,
    })
}

/// Stamps a resource's position in the LWW order.
///
/// The slot is meant to move FORWARD ONLY: it is what `incoming_hlc_wins`
/// compares an incoming operation against, so a stamp that moves it backwards
/// makes an already-rejected operation acceptable again. This function does not
/// enforce it: stamp with the HLC of an operation that won, or with the one
/// `stamp_local_write` minted.
pub(crate) fn upsert_resource_version(
    tx: &rusqlite::Transaction<'_>,
    resource_type: &str,
    resource_id: &str,
    hlc: &HybridLogicalTimestamp,
) -> LedgerResult<()> {
    write_resource_version(tx, resource_type, resource_id, hlc).map_err(sql_error)
}

pub(crate) fn write_resource_version(
    tx: &rusqlite::Connection,
    resource_type: &str,
    resource_id: &str,
    hlc: &HybridLogicalTimestamp,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO core_resource_versions (resource_type, resource_id, hlc_wall, hlc_logical, hlc_node) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(resource_type, resource_id) DO UPDATE SET \
         hlc_wall = excluded.hlc_wall, hlc_logical = excluded.hlc_logical, hlc_node = excluded.hlc_node",
        rusqlite::params![
            resource_type,
            resource_id,
            hlc.wall_time_ms,
            hlc.logical as i64,
            hlc.node_id,
        ],
    )
    .map(|_| ())
}

fn apply_shared_setting_secret(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let key = field_string(operation, "key")?;
    // Deny by default: only allowlisted non-secret fleet config materializes.
    // Secrets are refused here as well as at admission, so that no ledger path
    // can write one into `settings`.
    if !crate::db::repository::is_shared_setting_key(&key) {
        return Err(SyncLedgerError::Runtime(format!(
            "setting is not syncable through the ledger: {key}"
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let value = field_string(operation, "value")?;
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = datetime('now')",
                rusqlite::params![key, value],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "UPDATE settings SET value = '', updated_at = datetime('now') WHERE key = ?1",
                rusqlite::params![key],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated installed-addon-instance op to the local `addons` table.
/// Insert carries the full row (the origin's package is identical here, but
/// carrying the row keeps the receiver from re-deriving anything in this tx).
/// Update covers the enable/disable toggle. The runtime is loaded/unloaded by a
/// post-commit reconcile (see sync runtime), NOT here - no wasmtime in a tx.
fn apply_addon_instance(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let addon_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO addons \
                 (addon_id, name, display_name, version, package_id, package_version, description, \
                  author, platforms, manifest_json, is_enabled, is_system, skill_md, keywords_json, \
                  category, disambiguation_json, icon, runtime, wasm_size_bytes, license, show_in_catalog, \
                  admin_only) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22) \
                 ON CONFLICT(addon_id) DO UPDATE SET \
                 name=excluded.name, display_name=excluded.display_name, version=excluded.version, \
                 package_id=excluded.package_id, package_version=excluded.package_version, \
                 description=excluded.description, author=excluded.author, platforms=excluded.platforms, \
                 manifest_json=excluded.manifest_json, is_enabled=excluded.is_enabled, \
                 is_system=excluded.is_system, skill_md=excluded.skill_md, keywords_json=excluded.keywords_json, \
                 category=excluded.category, disambiguation_json=excluded.disambiguation_json, \
                 icon=excluded.icon, runtime=excluded.runtime, wasm_size_bytes=excluded.wasm_size_bytes, \
                 license=excluded.license, show_in_catalog=excluded.show_in_catalog, \
                 admin_only=excluded.admin_only, \
                 updated_at=datetime('now')",
                rusqlite::params![
                    addon_id,
                    field_string(operation, "name")?,
                    field_string_or(operation, "display_name", "")?,
                    field_string(operation, "version")?,
                    field_string_or(operation, "package_id", "")?,
                    field_string_or(operation, "package_version", "")?,
                    field_string_or(operation, "description", "")?,
                    field_string_or(operation, "author", "")?,
                    field_string_or(operation, "platforms", "all")?,
                    field_string(operation, "manifest_json")?,
                    field_bool_or(operation, "is_enabled", true)?,
                    field_bool_or(operation, "is_system", false)?,
                    field_optional_string(operation, "skill_md")?,
                    field_string_or(operation, "keywords_json", "[]")?,
                    field_string_or(operation, "category", "")?,
                    field_string_or(operation, "disambiguation_json", "[]")?,
                    field_optional_string(operation, "icon")?,
                    field_string_or(operation, "runtime", "wasmtime")?,
                    field_i64_or(operation, "wasm_size_bytes", 0)?,
                    field_string_or(operation, "license", "")?,
                    field_bool_or(operation, "show_in_catalog", true)?,
                    field_bool_or(operation, "admin_only", false)?,
                ],
            )
            .map_err(sql_error)
            .and_then(|written| {
                if !field_bool_or(operation, "explicit_display_name", false)? {
                    crate::db::migrations::restore_bundled_instance_name(tx, addon_id)
                        .map_err(sql_error)?;
                }
                Ok(written)
            }),
        ActionType::Update => tx
            .execute(
                "UPDATE addons SET is_enabled = ?2, updated_at = datetime('now') WHERE addon_id = ?1",
                rusqlite::params![addon_id, field_bool_or(operation, "is_enabled", true)?],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => {
            // The keys of a removed S3 instance stay on every node (owner
            // decision P13, SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md §18.4);
            // its organization is recorded before the instance's rows go,
            // so the administrators of that organization can export and
            // purge them.
            //
            // The organization is the one the instance was installed in, as
            // its settings recorded it (owner decisions P16, P17), never the
            // one the sending node put on the operation (audit S3-6-3 N27).
            tx.execute(
                "INSERT INTO s3_removed_instances (instance_id, org_id, removed_at, org_trusted) \
                 SELECT ?1, COALESCE((SELECT value FROM addon_config \
                                      WHERE addon_id = ?1 AND key = ?4), ?2), ?3, 1 \
                 WHERE EXISTS (SELECT 1 FROM s3_instance_keys WHERE instance_id = ?1) \
                 ON CONFLICT(instance_id) DO NOTHING",
                rusqlite::params![
                    addon_id,
                    crate::services::org::DEFAULT_ORG_ID,
                    chrono::Utc::now().timestamp_millis(),
                    crate::db::repository::s3::S3_ORG_KEY,
                ],
            )
            .map_err(sql_error)?;
            // Purge scoped rows too (no FKs) so a later reinstall of the same
            // addon_id never inherits stale synced config/limits/rules. Mirrors
            // the local uninstall cleanup. Per-instance SQLite file + data dir
            // are removed by the reconcile hook (it has fs access).
            for table in [
                "addon_storage",
                "addon_permissions",
                "addon_permission_defaults",
                "addon_visibility",
                "addon_permission_catalog",
                "addon_secrets",
                "addon_resource_limits",
                "addon_config",
                "addon_network_rules",
                "addon_migrations_applied",
            ] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE addon_id = ?1"),
                    rusqlite::params![addon_id],
                )
                .map_err(sql_error)?;
            }
            // The addon's materialized skill goes too (mirrors the local
            // uninstall cleanup). The origin also emits a core.skill Delete op,
            // which then applies as a harmless no-op here. FK cascade drops the
            // skill's reference files.
            tx.execute(
                "DELETE FROM skills WHERE source = 'addon' AND source_ref = ?1",
                rusqlite::params![addon_id],
            )
            .map_err(sql_error)?;
            crate::db::repository::s3::s3_instance_forget_tx(tx, addon_id)
                .map_err(|e| store_error("s3 instance removal", e))?;
            tx.execute(
                "DELETE FROM addons WHERE addon_id = ?1",
                rusqlite::params![addon_id],
            )
            .map_err(sql_error)
        }
    }
}

/// Apply a replicated NON-secret addon-config row. Components travel in the
/// fields (`addon_id`, `key`, `value`); the resource id is `addon_id:key` for
/// per-key LWW. Always stored with is_secret=0 (secret rows never sync). No FK on
/// `addon_config`, so a row arriving before its instance is a harmless orphan
/// until the instance lands.
fn apply_addon_config(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let addon_id = field_string(operation, "addon_id")?;
    let key = field_string(operation, "key")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            // A threshold that would move back is not applied (see
            // `max_merged` in `apply_core_operation`). One further ahead of
            // this node's clock than a session can be stamped is clamped; a
            // value that is no number is refused (audit S3-6-3 N26). Both
            // are audited.
            // The organization of an S3 instance is recorded once and never
            // moves (owner decision P16).
            let mut value = field_string(operation, "value")?;
            let now_ms = chrono::Utc::now().timestamp_millis();
            if crate::s3::security::is_monotone_key(&key) {
                let refused = |what: &str| {
                    crate::db::repository::log_audit_tx(
                        tx,
                        None,
                        Some(&addon_id),
                        what,
                        Some(&format!("s3_instance:{addon_id}")),
                        Some(
                            &serde_json::json!({
                                "key": key,
                                "value": value.chars().take(64).collect::<String>(),
                                "from_node": operation.body.actor_node_id,
                            })
                            .to_string(),
                        ),
                        None,
                        None,
                    )
                    .map_err(|e| SyncLedgerError::Runtime(format!("{e:#}")))
                };
                match crate::s3::security::clamp_threshold(&value, now_ms) {
                    None => {
                        tracing::warn!(addon_id = %addon_id, key = %key,
                            actor = %operation.body.actor_node_id,
                            "s3: session threshold from a peer is no number, refused");
                        refused("s3.sts.threshold_refused")?;
                        return Ok(0);
                    }
                    Some(clamped) if clamped.to_string() != value.trim() => {
                        tracing::warn!(addon_id = %addon_id, key = %key,
                            actor = %operation.body.actor_node_id,
                            "s3: session threshold from a peer ahead of the clock, clamped");
                        refused("s3.sts.threshold_clamped")?;
                        value = clamped.to_string();
                    }
                    Some(_) => {}
                }
            }
            let only_forward = if crate::s3::security::is_monotone_key(&key) {
                " WHERE CAST(excluded.value AS INTEGER) > CAST(addon_config.value AS INTEGER)"
            } else if key == crate::db::repository::s3::S3_ORG_KEY {
                " WHERE excluded.value = addon_config.value"
            } else {
                ""
            };
            let rows = tx
                .execute(
                    &format!(
                        "INSERT INTO addon_config (addon_id, key, value, is_secret, updated_at) \
                         VALUES (?1, ?2, ?3, 0, datetime('now')) \
                         ON CONFLICT(addon_id, key) DO UPDATE SET \
                            value = excluded.value, is_secret = 0, updated_at = datetime('now')\
                         {only_forward}"
                    ),
                    rusqlite::params![addon_id, key, value],
                )
                .map_err(sql_error)?;
            // Two nodes recorded different organizations for one instance:
            // the one held stays (above) and the difference is audited, so
            // it does not stay unnoticed (audit S3-6-4 N39).
            if rows == 0 && key == crate::db::repository::s3::S3_ORG_KEY {
                let held: String = tx
                    .query_row(
                        "SELECT value FROM addon_config WHERE addon_id = ?1 AND key = ?2",
                        rusqlite::params![addon_id, key],
                        |r| r.get(0),
                    )
                    .map_err(sql_error)?;
                tracing::warn!(addon_id = %addon_id, held = %held,
                    actor = %operation.body.actor_node_id,
                    "s3: a peer recorded another organization for the instance, not taken over");
                crate::db::repository::log_audit_tx(
                    tx,
                    None,
                    Some(&addon_id),
                    "s3.instance.org_conflict",
                    Some(&format!("s3_instance:{addon_id}")),
                    Some(
                        &serde_json::json!({
                            "held": held,
                            "offered": value,
                            "from_node": operation.body.actor_node_id,
                        })
                        .to_string(),
                    ),
                    None,
                    None,
                )
                .map_err(|e| SyncLedgerError::Runtime(format!("{e:#}")))?;
            }
            // A node that becomes a host of an S3 instance gets its data
            // keys (SharedSecretsSync); the first time is recorded and
            // audited, so the console can show it (audit S3-6-2 N4).
            if let Some(node) = key.strip_prefix(crate::db::repository::s3::S3_NODE_SETTINGS_PREFIX)
            {
                crate::db::repository::s3::s3_host_announcement_record_tx(
                    tx,
                    &addon_id,
                    node,
                    &operation.body.actor_node_id,
                    chrono::Utc::now().timestamp_millis(),
                )
                .map_err(|e| SyncLedgerError::Runtime(format!("{e:#}")))?;
            }
            Ok(rows)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM addon_config WHERE addon_id = ?1 AND key = ?2",
                rusqlite::params![addon_id, key],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated external-app API key. Insert/Update are full-row upserts
/// keyed on `uid`; the replicated set carries the verifier (NEVER the raw key),
/// prefix, name, type, subject, rate limit and active flag. `last_used_at` is
/// node-local and intentionally absent from the synced fields, so the UPSERT must
/// preserve the existing local value rather than reset it to NULL (mirrors the
/// skills use_count/last_used_at preservation).
fn apply_api_key(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    let uid = &operation.body.resource_id;
    // A bridge's key has no token and never gets one: an update that would
    // replace its placeholder with a real verifier (a rogue or older node
    // rotating it) is dropped, wherever the bridge is hosted.
    if operation.body.action != ActionType::Delete {
        let stored: Option<String> = tx
            .query_row(
                "SELECT key_verifier FROM api_keys WHERE uid = ?1",
                rusqlite::params![uid],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let placeholder = crate::db::repository::bus_bridges::NO_TOKEN_VERIFIER_PREFIX;
        if stored.is_some_and(|v| v.starts_with(placeholder))
            && !field_string(operation, "key_verifier")?.starts_with(placeholder)
        {
            tracing::warn!(key = %uid, "api key sync: refused to give a bridge key a token verifier");
            return Ok(0);
        }
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO api_keys \
                 (uid, key_verifier, key_prefix, name, key_type, subject_id, rate_limit_rps, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(uid) DO UPDATE SET \
                 key_verifier = excluded.key_verifier, key_prefix = excluded.key_prefix, \
                 name = excluded.name, key_type = excluded.key_type, \
                 subject_id = excluded.subject_id, rate_limit_rps = excluded.rate_limit_rps, \
                 is_active = excluded.is_active",
                rusqlite::params![
                    uid,
                    field_string(operation, "key_verifier")?,
                    field_string(operation, "key_prefix")?,
                    field_string(operation, "name")?,
                    field_string(operation, "key_type")?,
                    field_optional_string(operation, "subject_id")?,
                    field_i64_or(operation, "rate_limit_rps", 0)?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => {
            let removed = tx
                .execute(
                    "DELETE FROM api_keys WHERE uid = ?1",
                    rusqlite::params![uid],
                )
                .map_err(sql_error)?;
            // A key's own field-policy rules go with it on every node, however
            // the rules' own tombstones fared on the way (an older node deletes
            // the key without publishing them, a publish may have failed): a
            // rule must never outlive the key it names.
            tx.execute(
                "DELETE FROM bus_field_policies WHERE subject_type = 'api_key' AND subject_id = ?1",
                rusqlite::params![uid],
            )
            .map_err(sql_error)?;
            // A SOAP login stays on the node where it was made; it goes with
            // its key wherever the key goes.
            tx.execute(
                crate::db::repository::soap_logins::FORGET_KEY,
                rusqlite::params![uid],
            )
            .map_err(sql_error)?;
            Ok(removed)
        }
    }
}

/// Apply a replicated resource ACL rule. The four key components travel in the
/// fields (`resource_type`, `resource_id`, `subject_type`, `subject_id`), plus
/// `action` (migration 168, `topic-acl-actions`) defaulting to `"*"` for a
/// pre-168 op that never carried the field. A `clear` on the origin replicates
/// as Delete (tombstone): the LWW gate in `apply_core_operation` records the
/// clear's HLC in `core_resource_versions`, so a later-arriving but OLDER
/// `allow` for the same rule loses the comparison and is dropped - the
/// cleared rule is never resurrected.
///
/// The composite id's shape depends on `action` the SAME way
/// `db::repository::resource_permission_resource_id_for_action` computes it
/// on the capture side: `action = "*"` (every pre-168 op, and every non-bus
/// resource type) is the plain 4-segment id, so an already-replicated op's
/// LWW slot never moves; a genuinely action-scoped op gets its own 5-segment
/// id, so independent read/write/admin grants for the same (resource,
/// subject) pair never contend for one LWW slot.
fn apply_resource_permission(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let resource_type = field_string(operation, "resource_type")?;
    let resource_id = field_string(operation, "resource_id")?;
    let subject_type = field_string(operation, "subject_type")?;
    let subject_id = field_string(operation, "subject_id")?;
    let action = field_string_or(operation, "action", "*")?;
    // Bind the LWW slot to the rule we actually write: the gate in
    // `apply_core_operation` keys on `operation.body.resource_id`, so a stale op
    // whose composite id points at rule C but whose fields encode rule B would
    // pass C's freshness check and then resurrect B. Reject any op whose fields
    // do not recompute to the composite id it claims.
    let expected_id = if action == "*" {
        crate::sync::resource_id::composite_resource_id(&[
            &resource_type,
            &resource_id,
            &subject_type,
            &subject_id,
        ])
    } else {
        crate::sync::resource_id::composite_resource_id(&[
            &resource_type,
            &resource_id,
            &subject_type,
            &subject_id,
            &action,
        ])
    };
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "resource_permission composite id mismatch: body={}, fields={}",
            operation.body.resource_id, expected_id
        )));
    }
    // Same rule as the local write path (`set_with_action_tx`): only a topic
    // is ever asked about an addon actor, so an addon row anywhere else would
    // be stored and never enforced.
    if subject_type == "addon" && resource_type != "topic" {
        return Err(SyncLedgerError::Runtime(format!(
            "resource_permission: subject_type 'addon' is only valid on a topic, got '{resource_type}'"
        )));
    }
    // Grants on a bucket are bound to its id. One bound to a name comes from
    // a node before S3-8; the bucket's home writes it again under the id.
    if resource_type == crate::db::repository::s3::S3_BUCKET_ACL_TYPE
        && !crate::db::repository::s3::is_acl_resource_id(&resource_id)
    {
        tracing::debug!(resource = %resource_id, "s3: grant bound to a bucket name, skipped");
        return Ok(0);
    }
    // A topic's access entry names its topic through the ACL's composite
    // `(instance_id, org_id, topic)` id (`bus_authorizer::topic_acl_resource_id`).
    if resource_type == "topic" && operation.body.action != ActionType::Delete {
        if let Some([instance_id, org_id, topic]) =
            crate::sync::resource_id::decode_segments(&resource_id).as_deref()
        {
            if topic_rule_write_is_stale(
                tx,
                instance_id,
                org_id,
                topic,
                &operation.body.hlc_timestamp,
            )? {
                return Ok(0);
            }
        }
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO resource_permissions \
                 (resource_type, resource_id, subject_type, subject_id, action, access_level) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(resource_type, resource_id, subject_type, subject_id, action) \
                 DO UPDATE SET access_level = excluded.access_level",
                rusqlite::params![
                    resource_type,
                    resource_id,
                    subject_type,
                    subject_id,
                    action,
                    field_string(operation, "access_level")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM resource_permissions \
                 WHERE resource_type = ?1 AND resource_id = ?2 \
                   AND subject_type = ?3 AND subject_id = ?4 AND action = ?5",
                rusqlite::params![resource_type, resource_id, subject_type, subject_id, action],
            )
            .map_err(sql_error),
    }
}

fn apply_addon_permission(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let addon_id = field_string(operation, "addon_id")?;
    let subject_type = field_string(operation, "subject_type")?;
    let subject_id = field_string(operation, "subject_id")?;
    let permission_id = field_string(operation, "permission_id")?;
    // Same composite-id binding as resource_permissions: an op whose fields
    // encode a different rule than its LWW slot claims must not apply.
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &addon_id,
        &subject_type,
        &subject_id,
        &permission_id,
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "addon_permission composite id mismatch: body={}, fields={}",
            operation.body.resource_id, expected_id
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let grant_mode = field_string(operation, "grant_mode")?;
            // `updated_by` stays NULL on receivers: the FK to user_accounts has
            // no cross-partition ordering guarantee, and last-edit attribution
            // is origin-local UX, not authorization state.
            tx.execute(
                "INSERT INTO addon_permissions \
                 (addon_id, subject_type, subject_id, permission_id, granted, grant_mode, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, datetime('now')) \
                 ON CONFLICT(addon_id, subject_type, subject_id, permission_id) DO UPDATE SET \
                   granted = excluded.granted, \
                   grant_mode = excluded.grant_mode, \
                   updated_at = datetime('now')",
                rusqlite::params![
                    addon_id,
                    subject_type,
                    subject_id,
                    permission_id,
                    (grant_mode == "allow") as i64,
                    grant_mode,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM addon_permissions \
                 WHERE addon_id = ?1 AND subject_type = ?2 AND subject_id = ?3 AND permission_id = ?4",
                rusqlite::params![addon_id, subject_type, subject_id, permission_id],
            )
            .map_err(sql_error),
    }
}

fn apply_addon_permission_default(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let addon_id = field_string(operation, "addon_id")?;
    let permission_id = field_string(operation, "permission_id")?;
    let expected_id = crate::sync::resource_id::composite_resource_id(&[&addon_id, &permission_id]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "addon_permission_default composite id mismatch: body={}, fields={}",
            operation.body.resource_id, expected_id
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO addon_permission_defaults (addon_id, permission_id, grant_mode) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(addon_id, permission_id) DO UPDATE SET \
                   grant_mode = excluded.grant_mode, \
                   updated_at = datetime('now')",
                rusqlite::params![
                    addon_id,
                    permission_id,
                    field_string(operation, "grant_mode")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM addon_permission_defaults \
                 WHERE addon_id = ?1 AND permission_id = ?2",
                rusqlite::params![addon_id, permission_id],
            )
            .map_err(sql_error),
    }
}

fn apply_addon_visibility(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let addon_id = field_string(operation, "addon_id")?;
    let group_id = field_string(operation, "group_id")?;
    let expected_id = crate::sync::resource_id::composite_resource_id(&[&addon_id, &group_id]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "addon_visibility composite id mismatch: body={}, fields={}",
            operation.body.resource_id, expected_id
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                // The WHERE EXISTS guard keeps a missing user_groups parent (its
                // Delete tombstone raced ahead of this op) from tripping the FK
                // and poisoning the drain: the group is gone, so its visibility
                // row is correctly skipped (CASCADE removed it on the origin too).
                "INSERT INTO addon_visibility (addon_id, group_id, visible) \
                 SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM user_groups WHERE id = ?2) \
                 ON CONFLICT(addon_id, group_id) DO UPDATE SET \
                   visible = excluded.visible",
                rusqlite::params![
                    addon_id,
                    group_id,
                    field_bool_or(operation, "visible", true)? as i64,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM addon_visibility WHERE addon_id = ?1 AND group_id = ?2",
                rusqlite::params![addon_id, group_id],
            )
            .map_err(sql_error),
    }
}

/// `deleted` is the end of an organization: no operation takes it back, whatever
/// its order, because by the time one arrives the data may be gone.
fn apply_organization(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    match operation.body.action {
        // Created when the node that made it says (`created_at`), as it wrote it
        // down: the list is ordered by it. An operation recorded without it, by
        // an earlier build, gives the time it was written, in the form
        // `repo::create_organization` uses.
        ActionType::Insert => tx
            .execute(
                "INSERT INTO organizations \
                 (org_id, name, slug, contact_email, dpo_contact, retention_policy_json, status, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, \
                         COALESCE(?8, strftime('%Y-%m-%dT%H:%M:%SZ', ?9 / 1000, 'unixepoch'))) \
                 ON CONFLICT(org_id) DO UPDATE SET \
                 name = excluded.name, slug = excluded.slug, contact_email = excluded.contact_email, \
                 dpo_contact = excluded.dpo_contact, retention_policy_json = excluded.retention_policy_json, \
                 status = CASE WHEN organizations.status = 'deleted' THEN 'deleted' ELSE excluded.status END",
                rusqlite::params![
                    operation.body.resource_id,
                    field_string(operation, "name")?,
                    field_string(operation, "slug")?,
                    field_optional_string(operation, "contact_email")?,
                    field_optional_string(operation, "dpo_contact")?,
                    field_optional_string(operation, "retention_policy_json")?,
                    organization_status(operation)?.unwrap_or_else(|| "active".to_string()),
                    field_optional_string(operation, "created_at")?,
                    operation.body.hlc_timestamp.wall_time_ms,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE organizations SET \
                 name = COALESCE(?2, name), \
                 contact_email = CASE WHEN ?3 THEN ?4 ELSE contact_email END, \
                 dpo_contact = CASE WHEN ?5 THEN ?6 ELSE dpo_contact END, \
                 retention_policy_json = CASE WHEN ?7 THEN ?8 ELSE retention_policy_json END, \
                 status = CASE WHEN status = 'deleted' THEN 'deleted' ELSE COALESCE(?9, status) END \
                 WHERE org_id = ?1",
                rusqlite::params![
                    operation.body.resource_id,
                    optional_present_string(operation, "name")?,
                    nullable_update_string(operation, "contact_email")?.0,
                    nullable_update_string(operation, "contact_email")?.1,
                    nullable_update_string(operation, "dpo_contact")?.0,
                    nullable_update_string(operation, "dpo_contact")?.1,
                    nullable_update_string(operation, "retention_policy_json")?.0,
                    nullable_update_string(operation, "retention_policy_json")?.1,
                    organization_status(operation)?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        // `apply_organization_deletion` writes it.
        ActionType::Delete => Ok(1),
    }
}

/// The status an operation gives its organization, short of deleting it.
fn organization_status(operation: &SyncOperation) -> LedgerResult<Option<String>> {
    Ok(optional_present_string(operation, "status")?.filter(|status| status != "deleted"))
}

/// What an operation says about the end of its organization, applied whether it
/// won the last-writer order or lost it: the deletion itself, with the record
/// that this node has data to clear, the word of the administrator that an
/// external database was cleared, and the account of the node that has cleared
/// its own data. `true` when the organization is deleted by it.
/// The default organization is never deleted, whoever says so.
fn apply_organization_deletion(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<bool> {
    use crate::db::repository::erasures;
    let org_id = &operation.body.resource_id;
    let failed = |e: anyhow::Error| SyncLedgerError::Runtime(format!("organization delete: {e}"));
    let deletes = org_id != crate::services::org::DEFAULT_ORG_ID
        && (operation.body.action == ActionType::Delete
            || optional_present_string(operation, "status")?.as_deref() == Some("deleted"));
    let mut deleted = false;
    if deletes {
        tx.execute(
            "UPDATE organizations SET status = 'deleted' WHERE org_id = ?1 AND status != 'deleted'",
            rusqlite::params![org_id],
        )
        .map_err(sql_error)?;
        if erasures::org_is_deleted_tx(tx, org_id).map_err(sql_error)? {
            let request = optional_present_string(operation, erasures::REQUEST_FIELD)?
                .and_then(|json| serde_json::from_str(&json).ok())
                // Asked for on a build that does not say by whom.
                .unwrap_or_else(|| erasures::OrgErasureRequest {
                    request_id: String::new(),
                    requested_by: None,
                    requested_on_node: operation.body.actor_node_id.clone(),
                    requested_at_ms: operation.body.hlc_timestamp.wall_time_ms,
                });
            deleted = erasures::org_erasure_begin_tx(tx, org_id, &request).map_err(failed)?;
        }
    }
    if let Some(confirmed) = optional_present_string(operation, erasures::CONFIRMATION_FIELD)?
        .and_then(|json| serde_json::from_str::<erasures::DatabaseConfirmation>(&json).ok())
    {
        erasures::org_erasure_database_confirm_tx(tx, org_id, &confirmed).map_err(failed)?;
    }
    if let Some(account) = optional_present_string(operation, erasures::FINISHED_FIELD)? {
        erasures::remember_finished_tx(tx, org_id, &operation.body.actor_node_id, &account)
            .map_err(failed)?;
    }
    Ok(deleted)
}

/// Ends on this node the sign-ins an operation takes from its account: with a new
/// password, a block or a deletion. `true` when it took any. A change made on
/// this node has ended them itself, all but the one it was made from.
fn end_sign_ins(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<bool> {
    let body = &operation.body;
    let ends = body.action == ActionType::Delete
        || body.changed_fields.contains_key("password_changed")
        || optional_present_bool(operation, "is_active")? == Some(false);
    if !ends || APPLYING_OWN_OPERATION.with(|flag| flag.get()) {
        return Ok(false);
    }
    let at_ms = body.hlc_timestamp.wall_time_ms;
    crate::auth::sessions::end_older(tx, &body.resource_id, at_ms).map_err(sql_error)?;
    Ok(true)
}

fn apply_user_account(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO user_accounts \
                 (id, username, password_hash, display_name, email, is_active, is_admin, role, must_change_password) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1) \
                 ON CONFLICT(id) DO UPDATE SET \
                 display_name = excluded.display_name, email = excluded.email, \
                 is_active = excluded.is_active, is_admin = excluded.is_admin, role = excluded.role, \
                 updated_at = datetime('now')",
                rusqlite::params![
                    id,
                    field_string(operation, "username")?,
                    "!synced-account-no-local-password!",
                    field_string_or(operation, "display_name", "")?,
                    field_string_or(operation, "email", "")?,
                    field_bool_or(operation, "is_active", true)?,
                    field_bool_or(operation, "is_admin", false)?,
                    field_string_or(operation, "role", "user")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => {
            if operation.body.changed_fields.contains_key("password_changed") {
                return Ok(0);
            }
            tx.execute(
                "UPDATE user_accounts SET \
                 display_name = COALESCE(?2, display_name), email = COALESCE(?3, email), \
                 is_active = COALESCE(?4, is_active), is_admin = COALESCE(?5, is_admin), \
                 role = COALESCE(?6, role), updated_at = datetime('now') \
                 WHERE id = ?1",
                rusqlite::params![
                    id,
                    optional_present_string(operation, "display_name")?,
                    optional_present_string(operation, "email")?,
                    optional_present_bool(operation, "is_active")?,
                    optional_present_bool(operation, "is_admin")?,
                    optional_present_string(operation, "role")?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation))
        }
        ActionType::Delete => {
            delete_replicated_row(tx, CoreSyncResourceKind::UserAccount, id).map_err(sql_error)
        }
    }
}

fn apply_user_group(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO user_groups (id, name, description) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description",
                rusqlite::params![
                    id,
                    field_string(operation, "name")?,
                    field_string_or(operation, "description", "")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE user_groups SET name = COALESCE(?2, name), description = COALESCE(?3, description) \
                 WHERE id = ?1",
                rusqlite::params![
                    id,
                    optional_present_string(operation, "name")?,
                    optional_present_string(operation, "description")?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => {
            delete_replicated_row(tx, CoreSyncResourceKind::UserGroup, id).map_err(sql_error)
        }
    }
}

fn apply_group_member(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let group_id = field_string(operation, "group_id")?;
    let user_id = field_string(operation, "user_id")?;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT OR IGNORE INTO group_members (group_id, user_id) VALUES (?1, ?2)",
                rusqlite::params![group_id, user_id],
            )
            .map_err(sql_error),
        ActionType::Update => Err(SyncLedgerError::Runtime(
            "group_members update is not supported".to_string(),
        )),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM group_members WHERE group_id = ?1 AND user_id = ?2",
                rusqlite::params![group_id, user_id],
            )
            .map_err(sql_error),
    }
}

fn apply_role(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    match operation.body.action {
        ActionType::Insert => crate::services::org::repo::store_replicated_role(
            tx,
            &operation.body.resource_id,
            &field_string(operation, "name")?,
            &field_string(operation, "permissions_json")?,
        )
        .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE roles SET name = COALESCE(?2, name), permissions_json = COALESCE(?3, permissions_json) \
                 WHERE role_id = ?1",
                rusqlite::params![
                    operation.body.resource_id,
                    optional_present_string(operation, "name")?,
                    optional_present_string(operation, "permissions_json")?.filter(|_| {
                        !BUILT_IN_ROLE_IDS.contains(&operation.body.resource_id.as_str())
                    }),
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM roles WHERE role_id = ?1",
                rusqlite::params![operation.body.resource_id],
            )
            .map_err(sql_error),
    }
}

/// Version slot for the compliance rights a member has of their own.
///
/// They are ordered apart from the row of the membership, because most writes of
/// that row say nothing about them: a node that has not heard of the membership
/// adds it again, a rebuilt ledger restates it. Decided by the version of the
/// row, such a later write would give withdrawn rights back. The slot moves only
/// with an operation that names the field, where null means "as the role has it",
/// and with a removal: these rights end with the membership they were set for, so
/// somebody who joins again starts from the role.
pub(crate) const COMPLIANCE_VERSION_RESOURCE_TYPE: &str = "core.org_membership.compliance";

/// The fields ordered apart from their row: the kind of the row and the slot of
/// the field, whose versions are stored under the id of the row.
pub(crate) const FIELD_VERSION_SLOTS: [(CoreSyncResourceKind, &str); 2] = [
    (
        CoreSyncResourceKind::SyncNode,
        OPERATOR_VERSION_RESOURCE_TYPE,
    ),
    (
        CoreSyncResourceKind::OrgMembership,
        COMPLIANCE_VERSION_RESOURCE_TYPE,
    ),
];

/// Applies the two things an operation can state about a membership, each in its
/// own order: the row, for which `newest` says whether this is the latest word,
/// and the member's own compliance rights (`COMPLIANCE_VERSION_RESOURCE_TYPE`).
/// Neither order looks at the other, so the outcome does not depend on the order
/// of arrival.
fn apply_org_membership(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
    newest: bool,
) -> LedgerResult<usize> {
    let org_id = field_string(operation, "org_id")?;
    let user_id = field_string(operation, "user_id")?;
    let mut rows = if newest {
        apply_org_membership_row(tx, operation, &org_id, &user_id)?
    } else {
        0
    };
    let (stated, own_rights) = match operation.body.action {
        ActionType::Delete => (true, None),
        _ => nullable_update_string(operation, COMPLIANCE_PERMISSIONS)?,
    };
    let id = super::resource_id::org_membership_resource_id(&org_id, &user_id);
    let hlc = &operation.body.hlc_timestamp;
    if stated && incoming_hlc_wins(tx, COMPLIANCE_VERSION_RESOURCE_TYPE, &id, hlc)? {
        let changed = tx
            .execute(
                "UPDATE org_memberships SET compliance_permissions_json = ?3 \
                 WHERE org_id = ?1 AND user_id = ?2 AND compliance_permissions_json IS NOT ?3",
                rusqlite::params![org_id, user_id, own_rights],
            )
            .map_err(sql_error)?;
        rows = rows.max(changed);
        upsert_resource_version(tx, COMPLIANCE_VERSION_RESOURCE_TYPE, &id, hlc)?;
    }
    Ok(rows)
}

fn apply_org_membership_row(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
    org_id: &str,
    user_id: &str,
) -> LedgerResult<usize> {
    match operation.body.action {
        // Both carry the whole row. Rights that waited for the row could run out
        // of tries, and the membership would arrive without them.
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
                 VALUES (?1, ?2, ?3, datetime('now'), ?4) \
                 ON CONFLICT(org_id, user_id) DO UPDATE SET \
                 role_id = excluded.role_id, granted_by = excluded.granted_by",
                rusqlite::params![
                    org_id,
                    user_id,
                    field_string(operation, "role_id")?,
                    field_string_or(operation, "granted_by", "sync")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM org_memberships WHERE org_id = ?1 AND user_id = ?2",
                rusqlite::params![org_id, user_id],
            )
            .map_err(sql_error),
    }
}

/// The `sync_nodes` columns the ORGANIZATION decides, and which therefore
/// replicate to every node, the one they describe included.
///
/// Everything else on that row is knowledge a node has about itself first-hand:
/// its keys (`public_key`, `public_key_type`), whether this node trusts it
/// (`trust_status`), how it participates in sync (`sync_profile`) and whose it
/// is (`owner_user_id`). The two sets are complementary **by construction** -
/// `is_organizational_node_field` is the only predicate, and a column added to
/// `sync_nodes` later falls on the protected side without anyone remembering to
/// put it there.
///
/// Why the protected side matters: `list_permission_filtered_sync_targets`
/// selects on `trust_status = 'trusted' AND sync_profile IN (...)`, so a peer
/// that could write either of those on THIS node's row would switch this node's
/// synchronization off. The baseline importer already refuses to overwrite this
/// row (`core_baseline.rs`, `if n.node_id == local_node_id { continue }`); the
/// operation path had no such rule.
const ORGANIZATIONAL_NODE_FIELDS: &[&str] = &["operator", "node_kind", "display_name"];

fn is_organizational_node_field(key: &str) -> bool {
    ORGANIZATIONAL_NODE_FIELDS.contains(&key)
}

/// The subset of the organizational fields a node may assert about ITSELF.
/// `operator` is missing on purpose: self-description exists so `node_kind`
/// becomes worth reading, not so a peer can promote itself.
const SELF_DESCRIBED_NODE_FIELDS: &[&str] = &["display_name", "node_kind"];

/// How much of a registry row one operation is allowed to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeWriteScope {
    /// Somebody else's row: every column the operation carries.
    FullRow,
    /// THIS node's own row: the organizational fields only. The rest is dropped
    /// rather than refused, because a reseed replays whole rows and a terminal
    /// conflict on every peer is a worse answer than ignoring the half of the
    /// row the wire has no business stating.
    OrganizationalOnly,
}

/// Version slot for the one `sync_nodes` field that carries a revocation.
///
/// Taking a node off the operator list must not be undone by an older
/// `operator = 1` that reached this node the long way round - the reason
/// `resource_permissions` is last-writer-wins. Versioning the FIELD rather than
/// the row keeps that guarantee while denying a self-describing peer any way to
/// touch the slot: only an operator's operation ever carries `operator`, so only
/// an operator's clock ever moves it.
pub(crate) const OPERATOR_VERSION_RESOURCE_TYPE: &str = "core.sync_node.operator";

/// What this operation states about the operator flag, or `None` when it states
/// nothing about it.
///
/// **The only reading of that field in this module**, and the reason it exists
/// as a function: the version-slot check, the floor and the upsert used to
/// answer this question three different ways, and an `Insert` that simply
/// omitted the column meant "no statement" to two of them and "clear the flag"
/// to the third. One operation from the wire then emptied the operator list
/// without ever naming the field. Absence means "not stating it" everywhere now,
/// the upsert included - see `apply_peer_node_row`.
fn stated_operator(operation: &SyncOperation) -> LedgerResult<Option<bool>> {
    optional_present_bool(operation, "operator")
}

/// `node_kind` is a device hint a peer states about itself, so an unknown value
/// degrades to the column's default instead of tripping the SQL CHECK (which
/// would turn the inbox entry into a terminal conflict carrying raw SQL). Same
/// treatment, same reason, as `skill_status_or_active`.
fn node_kind_or_unknown(kind: String) -> String {
    match kind.as_str() {
        "unknown" | "phone" | "tablet" | "laptop" | "desktop" | "server" | "shared"
        | "authority" => kind,
        _ => "unknown".to_string(),
    }
}

/// `trust_status`, `sync_profile` and `public_key_type` cannot be guessed the
/// way a device kind can - reject with our own message so the conflict reason is
/// readable, not a raw `SQLITE_CONSTRAINT`. Same shape as `check_skill_source`.
fn check_node_enum_field(field: &str, value: &str, allowed: &[&str]) -> LedgerResult<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(SyncLedgerError::Runtime(format!(
            "replicated sync node has invalid {field}: '{value}'"
        )))
    }
}

fn check_node_row_enums(operation: &SyncOperation) -> LedgerResult<()> {
    for (field, allowed) in [
        (
            "trust_status",
            &["untrusted", "pending", "trusted", "revoked"][..],
        ),
        (
            "sync_profile",
            &[
                "standard",
                "limited",
                "authority",
                "storage_only",
                "ephemeral",
            ][..],
        ),
        ("public_key_type", &["ed25519", "secp256k1"][..]),
    ] {
        if let Some(value) = optional_present_string(operation, field)? {
            check_node_enum_field(field, &value, allowed)?;
        }
    }
    Ok(())
}

/// Is `node_id` on the organization's operator list, as THIS node currently
/// knows it? Read inside the apply transaction, so it sees every operation
/// already materialized ahead of this one.
pub(crate) fn node_is_operator(
    tx: &rusqlite::Transaction<'_>,
    node_id: &str,
) -> LedgerResult<bool> {
    let flag: Option<i64> = tx
        .query_row(
            "SELECT operator FROM sync_nodes WHERE node_id = ?1",
            rusqlite::params![node_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    Ok(flag.unwrap_or(0) != 0)
}

/// Which node this installation is, read from the database inside the apply
/// transaction rather than from the process-global sync runtime.
///
/// The global works in production and is invisible in tests - a unit test never
/// initializes it, so a rule written against it silently evaporates and no
/// mutation of that call site can be caught. `sync::runtime::init` records the
/// same id in `settings` (`LOCAL_NODE_ID_SETTING`) precisely so this decision can
/// be made from data every test can seed.
fn local_node_id(tx: &rusqlite::Connection) -> rusqlite::Result<Option<String>> {
    tx.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        rusqlite::params![crate::db::repository::LOCAL_NODE_ID_SETTING],
        |row| row.get::<_, String>(0),
    )
    .optional()
}

/// How many nodes this registry currently counts as operators - the same
/// question, in the same words, that the local admin edit and the baseline
/// importer ask (`repository::count_operator_nodes`).
fn operator_count(tx: &rusqlite::Transaction<'_>) -> LedgerResult<i64> {
    crate::db::repository::count_operator_nodes(tx).map_err(sql_error)
}

/// The operator list must never empty out from the wire.
///
/// With zero operators no `core.sync_node` and no `core.node_user_assignment`
/// operation can be authorized on any node ever again, and the registry stops
/// converging until a person edits every node by hand. Deferrable rather than
/// terminal: a promotion queued behind this demotion makes it legal.
fn check_operator_floor(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<()> {
    let target = operation.body.resource_id.as_str();
    let removes_the_flag = match operation.body.action {
        ActionType::Delete => true,
        _ => stated_operator(operation)? == Some(false),
    };
    if !removes_the_flag || !node_is_operator(tx, target)? {
        return Ok(());
    }
    if operator_count(tx)? <= 1 {
        return Err(SyncLedgerError::DeferredOrdering(format!(
            "node '{target}' is the last operator in this registry, so the wire may not remove it"
        )));
    }
    Ok(())
}

/// Provenance gate for `sync_nodes`. Answers WHO may write and HOW MUCH.
///
/// Two ways in, and no third: the operation comes from a node on the operator
/// list, or it is a node describing itself within `SELF_DESCRIBED_NODE_FIELDS`.
/// Whichever it is, an operation about THIS node's own row is narrowed to the
/// organizational fields - the wire does not get to state this node's keys, its
/// trust or its sync profile.
///
/// Until this existed, `actor_node_id` was not consulted at all - any trusted
/// peer could write any node's row, `node_kind` included, which is exactly why
/// `node_kind` could not be believed.
///
/// A refusal for "the author is not an operator here" is DEFERRABLE, not
/// terminal: the operation that puts the author on the list may still be behind
/// this one in the inbox. A self-description reaching outside its field set can
/// never become valid, so that one is terminal.
fn authorize_sync_node_origin(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
    local_node_id: Option<&str>,
) -> LedgerResult<NodeWriteScope> {
    let actor = operation.body.actor_node_id.as_str();
    let target = operation.body.resource_id.as_str();
    if !node_is_operator(tx, actor)? {
        if actor != target {
            return Err(SyncLedgerError::DeferredOrdering(format!(
                "node '{actor}' may not write the registry row of node '{target}': \
                 it is not on the operator list"
            )));
        }
        if !matches!(operation.body.action, ActionType::Update) {
            return Err(SyncLedgerError::Runtime(format!(
                "node '{actor}' may only describe itself with an update, not {:?}",
                operation.body.action
            )));
        }
        for key in operation.body.changed_fields.keys() {
            if !SELF_DESCRIBED_NODE_FIELDS.contains(&key.as_str()) {
                return Err(SyncLedgerError::Runtime(format!(
                    "node '{actor}' may not assert '{key}' about itself"
                )));
            }
        }
    }
    check_operator_floor(tx, operation)?;
    if local_node_id == Some(target) {
        if matches!(operation.body.action, ActionType::Delete) {
            return Err(SyncLedgerError::Runtime(format!(
                "node '{actor}' may not delete this node's own registry row"
            )));
        }
        return Ok(NodeWriteScope::OrganizationalOnly);
    }
    Ok(NodeWriteScope::FullRow)
}

/// True when this `sync_nodes` operation asks for exactly what the row already
/// holds.
///
/// One question, one implementation: `operation_changes_nothing` compares the
/// columns the operation names against the columns the table has, so a column
/// added to `sync_nodes` later is compared without anybody adding it to a second
/// list. The list this used to carry was that second list, and a write touching
/// only a column missing from it would have been dropped as a no-op.
fn sync_node_operation_changes_nothing(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<bool> {
    operation_changes_nothing(
        tx,
        "sync_nodes",
        &["node_id"],
        std::slice::from_ref(&operation.body.resource_id),
        operation,
    )
}

/// A registry row may only be CREATED for a node this installation actually
/// knows: one it has paired with (`trusted_nodes`) or itself.
///
/// Without it an operator could put an invented node into the registry with
/// `operator = 1` - a node nobody can reach, that nobody can unpair, and that
/// counts towards the operator floor forever. The rule is about creation only:
/// an existing row keeps working after an unpair, which is what lets the prune
/// path (`repository::delete_sync_node`) be the one thing that removes it.
///
/// Deferrable, not terminal: pairing hands the joiner the whole trusted set
/// (`net/iroh/pairing.rs`), but a registry operation about a third node can
/// still arrive before that set does.
fn require_known_node(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<()> {
    if matches!(operation.body.action, ActionType::Delete) {
        // A delete creates nothing. Refusing one for a node we never had would
        // only turn an already-harmless tombstone into a conflict.
        return Ok(());
    }
    let target = operation.body.resource_id.as_str();
    let known: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_nodes WHERE node_id = ?1) \
                 OR EXISTS(SELECT 1 FROM trusted_nodes WHERE node_id = ?1 AND is_active = 1) \
                 OR EXISTS(SELECT 1 FROM settings WHERE key = ?2 AND value = ?1)",
            rusqlite::params![target, crate::db::repository::LOCAL_NODE_ID_SETTING],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if known {
        Ok(())
    } else {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "no registry row may be created for node '{target}': this node has never paired with it"
        )))
    }
}

fn apply_sync_node(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let changes_nothing = sync_node_operation_changes_nothing(tx, operation)?;
    let local = local_node_id(tx).map_err(sql_error)?;
    let scope = match authorize_sync_node_origin(tx, operation, local.as_deref()) {
        Ok(scope) => scope,
        // An operation that asks for exactly what the row already holds
        // exercises no authority, so it needs none: it is ignored rather than
        // refused. `reseed_core_state_from_current_rows` replays a whole-row
        // `Insert` for every node on every baseline reset, and most of those
        // rows every peer already agrees with - refusing them would fill every
        // inbox with conflicts about rows nobody was changing. Ignoring also
        // keeps it away from the version slot below, where an unauthorized peer
        // could otherwise pin the order with a clock from the future while
        // "changing nothing".
        Err(_) if changes_nothing => return Ok(0),
        Err(error) => return Err(error),
    };
    check_node_row_enums(operation)?;
    require_known_node(tx, operation)?;

    // The operator flag carries a revocation, so it is ordered by its own clock
    // (see `OPERATOR_VERSION_RESOURCE_TYPE`). The slot advances on every
    // AUTHORIZED statement about the flag, a statement that restates the value
    // already held included: it is still a real author saying something at a
    // real time, and skipping it leaves a hole in the order that a later-arriving
    // older operation walks straight through. An operation that lost this race is
    // dropped whole - it is one administrator decision, and applying the device
    // kind out of a decision the mesh has already superseded would record half of
    // something that no longer holds.
    let carries_operator = stated_operator(operation)?.is_some();
    if carries_operator {
        if !incoming_hlc_wins(
            tx,
            OPERATOR_VERSION_RESOURCE_TYPE,
            &operation.body.resource_id,
            &operation.body.hlc_timestamp,
        )? {
            return Ok(0);
        }
        upsert_resource_version(
            tx,
            OPERATOR_VERSION_RESOURCE_TYPE,
            &operation.body.resource_id,
            &operation.body.hlc_timestamp,
        )?;
    }
    if changes_nothing {
        return Ok(0);
    }

    match scope {
        NodeWriteScope::OrganizationalOnly => apply_own_node_row(tx, operation),
        NodeWriteScope::FullRow => apply_peer_node_row(tx, operation),
    }
}

/// This node's own registry row: only the organizational fields are taken from
/// the wire, whatever the operation says about the rest.
///
/// `Insert` and `Update` mean the same thing here - merge what the organization
/// decided - because a reseed states the whole row as an `Insert` and this node's
/// row always exists already (`ensure_local_node_in_sync_identity` at boot).
fn apply_own_node_row(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let dropped: Vec<&String> = operation
        .body
        .changed_fields
        .keys()
        .filter(|key| !is_organizational_node_field(key))
        .collect();
    if !dropped.is_empty() {
        tracing::warn!(
            actor = %operation.body.actor_node_id,
            fields = ?dropped,
            "core sync: ignoring a peer's statement about this node's own identity fields"
        );
    }
    let display_name = optional_present_string(operation, "display_name")?;
    let node_kind = optional_present_string(operation, "node_kind")?.map(node_kind_or_unknown);
    let operator = stated_operator(operation)?;
    if display_name.is_none() && node_kind.is_none() && operator.is_none() {
        return Ok(0);
    }
    tx.execute(
        "UPDATE sync_nodes SET \
         display_name = COALESCE(?2, display_name), node_kind = COALESCE(?3, node_kind), \
         operator = COALESCE(?4, operator) \
         WHERE node_id = ?1",
        rusqlite::params![
            operation.body.resource_id,
            display_name,
            node_kind,
            operator,
        ],
    )
    .map_err(sql_error)
    .and_then(require_existing(operation))
}

/// Somebody else's registry row.
///
/// `Insert` is an upsert, and every column it carries is written **by presence**:
/// a field the operation does not name is left where it is on an existing row,
/// and takes the column default on a genuinely new one. It used to substitute a
/// default instead, which turned an `Insert` about a display name into a silent
/// `operator = 0`, `trust_status = 'untrusted'` and `sync_profile = 'standard'`
/// for a row that said otherwise. `owner_user_id` needs `nullable_update_string`
/// rather than `optional_present_string` to say it: that column is nullable, so
/// "not named" and "named as null" are two different statements and only the
/// second one clears it. `public_key` stays required: an `Insert` that introduces
/// a node has to say which node.
fn apply_peer_node_row(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO sync_nodes \
                 (node_id, public_key, public_key_type, display_name, node_kind, trust_status, owner_user_id, sync_profile, operator) \
                 VALUES (?1, ?2, COALESCE(?3, 'ed25519'), COALESCE(?4, ''), COALESCE(?5, 'unknown'), \
                         COALESCE(?6, 'untrusted'), ?8, COALESCE(?9, 'standard'), COALESCE(?10, 0)) \
                 ON CONFLICT(node_id) DO UPDATE SET \
                 public_key = ?2, public_key_type = COALESCE(?3, sync_nodes.public_key_type), \
                 display_name = COALESCE(?4, sync_nodes.display_name), \
                 node_kind = COALESCE(?5, sync_nodes.node_kind), \
                 trust_status = COALESCE(?6, sync_nodes.trust_status), \
                 owner_user_id = CASE WHEN ?7 THEN ?8 ELSE sync_nodes.owner_user_id END, \
                 sync_profile = COALESCE(?9, sync_nodes.sync_profile), \
                 operator = COALESCE(?10, sync_nodes.operator)",
                rusqlite::params![
                    operation.body.resource_id,
                    field_string(operation, "public_key")?,
                    optional_present_string(operation, "public_key_type")?,
                    optional_present_string(operation, "display_name")?,
                    optional_present_string(operation, "node_kind")?.map(node_kind_or_unknown),
                    optional_present_string(operation, "trust_status")?,
                    nullable_update_string(operation, "owner_user_id")?.0,
                    nullable_update_string(operation, "owner_user_id")?.1,
                    optional_present_string(operation, "sync_profile")?,
                    stated_operator(operation)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE sync_nodes SET \
                 public_key = COALESCE(?2, public_key), public_key_type = COALESCE(?3, public_key_type), \
                 display_name = COALESCE(?4, display_name), node_kind = COALESCE(?5, node_kind), \
                 trust_status = COALESCE(?6, trust_status), \
                 owner_user_id = CASE WHEN ?7 THEN ?8 ELSE owner_user_id END, \
                 sync_profile = COALESCE(?9, sync_profile), \
                 operator = COALESCE(?10, operator) \
                 WHERE node_id = ?1",
                rusqlite::params![
                    operation.body.resource_id,
                    optional_present_string(operation, "public_key")?,
                    optional_present_string(operation, "public_key_type")?,
                    optional_present_string(operation, "display_name")?,
                    optional_present_string(operation, "node_kind")?.map(node_kind_or_unknown),
                    optional_present_string(operation, "trust_status")?,
                    nullable_update_string(operation, "owner_user_id")?.0,
                    nullable_update_string(operation, "owner_user_id")?.1,
                    optional_present_string(operation, "sync_profile")?,
                    stated_operator(operation)?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM sync_nodes WHERE node_id = ?1",
                rusqlite::params![operation.body.resource_id],
            )
            .map_err(sql_error)
            .and_then(|removed| {
                // The same cleanup the LOCAL removal runs
                // (`db::repository::delete_sync_node`), in the same transaction
                // and for the same reason: `agent_runtime_nodes` and the accounts
                // homed on this node have no FK to `sync_nodes` (migration 156),
                // so a bare DELETE leaves a row in the fleet view and - worse -
                // leaves `home_node_id` pointing at a node that is gone from the
                // registry, with no lost-home state on the account card. The
                // invariant has to hold no matter WHICH node applied the removal,
                // so this is the store's own call rather than a second copy of it.
                if removed > 0 {
                    crate::provider_accounts::repository::forget_node_tx(
                        tx,
                        operation.body.resource_id.as_str(),
                    )
                    .map_err(|e| store_error("removed node's accounts", e))?;
                }
                Ok(removed)
            }),
    }
}

/// Provenance gate for `user_identity_keys`.
///
/// Until this existed the table had NO origin rule at all: any trusted peer
/// could overwrite the identity key of any user, and the key is what an
/// administrator's decision will be signed with (plan §6.1, step 15). Publishing
/// a key for somebody else is the whole attack - the verifier only asks whether
/// an active key of that user signed the message, so adding one is as good as
/// replacing one.
///
/// The rule is the one plan §6.1 gives for the other identity-registry table,
/// `node_user_assignments`: the organization's operator nodes write it. That is
/// what the mesh can check today; binding a key to the person it belongs to
/// needs the signature step 15 brings, and this gate is what step 15 widens.
///
/// Deferrable, for the same reason as `sync_nodes`: the operation that puts the
/// author on the operator list may still be queued behind this one.
fn authorize_user_identity_key_origin(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<()> {
    let actor = operation.body.actor_node_id.as_str();
    if node_is_operator(tx, actor)? {
        return Ok(());
    }
    Err(SyncLedgerError::DeferredOrdering(format!(
        "node '{actor}' may not write user identity keys: it is not on the operator list"
    )))
}

/// Whether an update of a key revokes it. A writer that revokes says so with
/// `status`, and one that does not leaves no time of revocation; an update that
/// says both, or only half of one, is refused whatever the row holds.
fn revokes_identity_key(operation: &SyncOperation) -> LedgerResult<bool> {
    let status = optional_present_string(operation, "status")?;
    let revoked_at = nullable_update_string(operation, "revoked_at")?;
    match (status.as_deref(), revoked_at) {
        (Some("revoked"), (false, _) | (true, Some(_))) => Ok(true),
        (None, (false, _)) => Ok(false),
        (Some(status), (true, None)) if status != "revoked" => Ok(false),
        (status, (_, revoked_at)) => Err(SyncLedgerError::Runtime(format!(
            "update of identity key '{}' contradicts itself: status {status:?}, \
             revoked_at {revoked_at:?}",
            operation.body.resource_id
        ))),
    }
}

fn apply_user_identity_key(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<AppliedRow> {
    // A restatement of a key everybody already agrees on exercises no authority,
    // so it needs none - `reseed_core_state_from_current_rows` replays this whole
    // table after every baseline reset, from whichever node happens to reset.
    if let Err(error) = authorize_user_identity_key_origin(tx, operation) {
        if operation_changes_nothing(
            tx,
            "user_identity_keys",
            &["key_id"],
            std::slice::from_ref(&operation.body.resource_id),
            operation,
        )? {
            return Ok(AppliedRow::REFUSED);
        }
        return Err(error);
    }
    let rows = match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO user_identity_keys (key_id, user_id, key_type, public_key, purpose, status, revoked_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(key_id) DO UPDATE SET \
                 user_id = excluded.user_id, key_type = excluded.key_type, public_key = excluded.public_key, \
                 purpose = excluded.purpose, status = excluded.status, revoked_at = excluded.revoked_at",
                rusqlite::params![
                    operation.body.resource_id,
                    field_string(operation, "user_id")?,
                    field_string(operation, "key_type")?,
                    field_string(operation, "public_key")?,
                    field_string_or(operation, "purpose", "sync")?,
                    field_string_or(operation, "status", "active")?,
                    field_optional_string(operation, "revoked_at")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => {
            let revokes = revokes_identity_key(operation)?;
            tx.execute(
                "UPDATE user_identity_keys SET \
                 status = COALESCE(?2, status), revoked_at = CASE WHEN ?3 THEN ?4 ELSE revoked_at END \
                 WHERE key_id = ?1",
                rusqlite::params![
                    operation.body.resource_id,
                    optional_present_string(operation, "status")?,
                    nullable_update_string(operation, "revoked_at")?.0,
                    nullable_update_string(operation, "revoked_at")?.1,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing_unless(revokes, operation))
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM user_identity_keys WHERE key_id = ?1",
                rusqlite::params![operation.body.resource_id],
            )
            .map_err(sql_error),
    }?;
    Ok(AppliedRow {
        rows,
        authorized: true,
    })
}

/// Provenance gate for `node_user_assignments`.
///
/// An assignment says which person a node acts for, so an unchecked one lets any
/// trusted peer point any node at any user. Only the organization's operator
/// nodes write it. Deferrable for the same reason as `sync_nodes`: the operation
/// that puts the author on the list may still be queued behind this one.
fn authorize_node_user_assignment_origin(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<()> {
    let actor = operation.body.actor_node_id.as_str();
    if node_is_operator(tx, actor)? {
        return Ok(());
    }
    Err(SyncLedgerError::DeferredOrdering(format!(
        "node '{actor}' may not write node/user assignments: it is not on the operator list"
    )))
}

fn apply_node_user_assignment(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    authorize_node_user_assignment_origin(tx, operation)?;
    let node_id = field_string(operation, "node_id")?;
    let user_id = field_string(operation, "user_id")?;
    let assignment_mode = field_string(operation, "assignment_mode")?;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO node_user_assignments (node_id, user_id, assignment_mode, valid_until, created_by) \
                 VALUES (?1, ?2, ?3, NULL, ?4) \
                 ON CONFLICT(node_id, user_id, assignment_mode) DO UPDATE SET \
                 valid_until = NULL, created_by = excluded.created_by",
                rusqlite::params![
                    node_id,
                    user_id,
                    assignment_mode,
                    optional_present_string(operation, "created_by")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE node_user_assignments SET valid_until = CASE WHEN ?4 THEN ?5 ELSE valid_until END \
                 WHERE node_id = ?1 AND user_id = ?2 AND assignment_mode = ?3",
                rusqlite::params![
                    node_id,
                    user_id,
                    assignment_mode,
                    nullable_update_string(operation, "valid_until")?.0,
                    nullable_update_string(operation, "valid_until")?.1,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing_unless(
                optional_present_string(operation, "valid_until")?.is_some(),
                operation,
            )),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM node_user_assignments WHERE node_id = ?1 AND user_id = ?2 AND assignment_mode = ?3",
                rusqlite::params![node_id, user_id, assignment_mode],
            )
            .map_err(sql_error),
    }
}

fn apply_sync_user_org_profile(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let org_id = field_string(operation, "org_id")?;
    let user_id = field_string(operation, "user_id")?;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO sync_user_org_profiles \
                 (org_id, user_id, department_id, manager_user_id, is_department_manager) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(org_id, user_id) DO UPDATE SET \
                 department_id = excluded.department_id, manager_user_id = excluded.manager_user_id, \
                 is_department_manager = excluded.is_department_manager",
                rusqlite::params![
                    org_id,
                    user_id,
                    field_optional_string(operation, "department_id")?,
                    optional_present_string(operation, "manager_user_id")?,
                    field_bool_or(operation, "is_department_manager", false)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE sync_user_org_profiles SET \
                 department_id = CASE WHEN ?3 THEN ?4 ELSE department_id END, \
                 manager_user_id = CASE WHEN ?5 THEN ?6 ELSE manager_user_id END, \
                 is_department_manager = COALESCE(?7, is_department_manager) \
                 WHERE org_id = ?1 AND user_id = ?2",
                rusqlite::params![
                    org_id,
                    user_id,
                    nullable_update_string(operation, "department_id")?.0,
                    nullable_update_string(operation, "department_id")?.1,
                    nullable_update_string(operation, "manager_user_id")?.0,
                    nullable_update_string(operation, "manager_user_id")?.1,
                    optional_present_bool(operation, "is_department_manager")?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM sync_user_org_profiles WHERE org_id = ?1 AND user_id = ?2",
                rusqlite::params![org_id, user_id],
            )
            .map_err(sql_error),
    }
}

fn apply_flow(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    // Flow graphs, flow versions and agents pass through the v218 rename
    // (`knowledge_*`) and flow graphs through the v221 TentaGraf rewiring: an
    // operation captured before a peer upgraded still names
    // `project_knowledge` / `core.project_*` or the removed graph blocks and
    // must not undo either.
    let id = &operation.body.resource_id;

    // Seed-guard for system flows (ps-chat & co.). System flows are seeded
    // per-node with a fixed id and refreshed by the LOCAL seed, so the mesh is
    // never their source of truth: EVERY remote write (Insert/Update/Delete)
    // reaching a row locally marked is_system=1 is rejected - a synced write
    // would desync one node's copy of a platform resource and break the module
    // that depends on it (project chat dispatches ps-chat by this fixed id).
    // The wire is_system flag is never trusted either: no node legitimately
    // produces an is_system=true op (flow captures always send false, the seed
    // writes raw SQL without capture), so Insert/Update below coerce it to 0.
    if is_system_flow(tx, id).map_err(sql_error)? {
        tracing::warn!(
            flow_id = %id,
            action = ?operation.body.action,
            "sync: rejected remote write to a local system flow (seed-owned)"
        );
        return Ok(0);
    }

    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO flows \
                 (id, name, description, is_default, service_type, flow_json, status, published_model_name, is_system) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, description = excluded.description, is_default = excluded.is_default, \
                 service_type = excluded.service_type, flow_json = excluded.flow_json, \
                 status = excluded.status, published_model_name = excluded.published_model_name, \
                 is_system = excluded.is_system, \
                 updated_at = datetime('now')",
                rusqlite::params![
                    id,
                    field_string(operation, "name")?,
                    field_optional_string(operation, "description")?,
                    field_bool_or(operation, "is_default", false)?,
                    field_optional_string(operation, "service_type")?,
                    upgraded_flow_json(id, field_string(operation, "flow_json")?),
                    field_string_or(operation, "status", "draft")?,
                    field_optional_string(operation, "published_model_name")?,
                    false,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE flows SET \
                 name = COALESCE(?2, name), \
                 description = CASE WHEN ?3 THEN ?4 ELSE description END, \
                 is_default = COALESCE(?5, is_default), \
                 service_type = CASE WHEN ?6 THEN ?7 ELSE service_type END, \
                 flow_json = COALESCE(?8, flow_json), status = COALESCE(?9, status), \
                 published_model_name = CASE WHEN ?10 THEN ?11 ELSE published_model_name END, \
                 is_system = COALESCE(?12, is_system), \
                 version = version + 1, updated_at = datetime('now') \
                 WHERE id = ?1",
                rusqlite::params![
                    id,
                    optional_present_string(operation, "name")?,
                    nullable_update_string(operation, "description")?.0,
                    nullable_update_string(operation, "description")?.1,
                    optional_present_bool(operation, "is_default")?,
                    nullable_update_string(operation, "service_type")?.0,
                    nullable_update_string(operation, "service_type")?.1,
                    optional_present_string(operation, "flow_json")?
                        .map(|json| upgraded_flow_json(id, json)),
                    optional_present_string(operation, "status")?,
                    nullable_update_string(operation, "published_model_name")?.0,
                    nullable_update_string(operation, "published_model_name")?.1,
                    false,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => {
            delete_replicated_row(tx, CoreSyncResourceKind::Flow, id).map_err(sql_error)
        }
    }
}

fn is_system_flow(tx: &rusqlite::Transaction<'_>, id: &str) -> rusqlite::Result<bool> {
    let sql = "SELECT EXISTS(SELECT 1 FROM flows WHERE id = ?1 AND is_system <> 0)";
    tx.query_row(sql, [id], |row| row.get(0))
}

/// What a replicated deletion of one row removes, by the id the row has in
/// `core_resource_versions`. A deletion reaches a node as an operation or inside
/// a baseline (`core_baseline::remove_what_the_donor_deleted`, an account in
/// `core_baseline::remove_an_account_the_donor_deleted`) and has to do the same
/// both ways, so the kinds a baseline deletes by are here.
pub(crate) fn delete_replicated_row(
    tx: &rusqlite::Transaction<'_>,
    kind: CoreSyncResourceKind,
    id: &str,
) -> rusqlite::Result<usize> {
    match kind {
        CoreSyncResourceKind::UserAccount => {
            let gone = tx.execute("DELETE FROM user_accounts WHERE id = ?1", [id])?;
            crate::db::repository::forget_second_factor_tx(tx, id)?;
            Ok(gone)
        }
        // Seeded by every node for itself, see `apply_flow`.
        CoreSyncResourceKind::Flow if is_system_flow(tx, id)? => Ok(0),
        CoreSyncResourceKind::Flow => tx.execute("DELETE FROM flows WHERE id = ?1", [id]),
        CoreSyncResourceKind::FlowModelBinding => {
            tx.execute("DELETE FROM flow_model_bindings WHERE id = ?1", [id])
        }
        CoreSyncResourceKind::UserGroup => {
            tx.execute("DELETE FROM user_groups WHERE id = ?1", [id])
        }
        CoreSyncResourceKind::SyncResourceAcl => {
            match super::resource_id::decode_segments(id).as_deref() {
                Some(key @ [_, _, _, _]) => tx.execute(
                    "DELETE FROM sync_resource_acl \
                     WHERE org_id = ?1 AND addon_id = ?2 AND resource_type = ?3 AND resource_id = ?4",
                    rusqlite::params_from_iter(key),
                ),
                _ => Ok(0),
            }
        }
        _ => Ok(0),
    }
}

fn apply_flow_model_binding(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    // An update that states the whole row puts it back where an older deletion
    // has removed it, and waits for nothing but the flow.
    let states_whole_row = operation.body.action == ActionType::Insert
        || ["flow_id", "model_pattern", "priority"]
            .iter()
            .all(|field| operation.body.changed_fields.contains_key(*field));
    match operation.body.action {
        ActionType::Insert | ActionType::Update if states_whole_row => tx
            .execute(
                "INSERT INTO flow_model_bindings (id, flow_id, model_pattern, priority) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(id) DO UPDATE SET \
                 flow_id = excluded.flow_id, model_pattern = excluded.model_pattern, priority = excluded.priority",
                rusqlite::params![
                    id,
                    field_string(operation, "flow_id")?,
                    field_string(operation, "model_pattern")?,
                    field_i64_or(operation, "priority", 0)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "UPDATE flow_model_bindings SET flow_id = COALESCE(?2, flow_id), \
                 model_pattern = COALESCE(?3, model_pattern), priority = COALESCE(?4, priority) \
                 WHERE id = ?1",
                rusqlite::params![
                    id,
                    optional_present_string(operation, "flow_id")?,
                    optional_present_string(operation, "model_pattern")?,
                    optional_present_i64(operation, "priority")?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => {
            delete_replicated_row(tx, CoreSyncResourceKind::FlowModelBinding, id)
                .map_err(sql_error)
        }
    }
}

/// Remote skill fields are untrusted peer input: an out-of-set `status`
/// degrades to 'active' instead of tripping the SQL CHECK (which would turn
/// the inbox entry into a terminal conflict with a raw SQL message).
fn skill_status_or_active(status: String) -> String {
    match status.as_str() {
        "active" | "disabled" | "quarantine" | "archived" => status,
        _ => "active".to_string(),
    }
}

/// A `source` outside the CHECK set cannot be guessed - reject the operation
/// with our own message so the conflict reason is readable, not raw SQL.
fn check_skill_source(source: &str) -> LedgerResult<()> {
    if matches!(source, "user" | "addon" | "hub") {
        Ok(())
    } else {
        Err(SyncLedgerError::Runtime(format!(
            "replicated skill has invalid source: '{source}'"
        )))
    }
}

/// Mirrors the size cap every local write path enforces
/// (`repository::validate_skill_params`) so sync cannot smuggle oversized rows.
fn check_skill_content(content: &str) -> LedgerResult<()> {
    if content.chars().count() > crate::db::repository::SKILL_CONTENT_MAX_CHARS {
        Err(SyncLedgerError::Runtime(format!(
            "replicated skill content exceeds {} chars",
            crate::db::repository::SKILL_CONTENT_MAX_CHARS
        )))
    } else {
        Ok(())
    }
}

/// Apply a replicated skill row. Inserts are full-row upserts (the origin emits
/// every upsert as Insert with the complete synced field set). `use_count` /
/// `last_used_at` / `created_by` / `created_at` are node-local and never touched
/// here, so a synced edit cannot reset local usage stats. Source/status/content
/// are validated against the local write rules before touching the table.
fn apply_skill(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert => {
            let source = field_string(operation, "source")?;
            check_skill_source(&source)?;
            let content = field_string(operation, "content")?;
            check_skill_content(&content)?;
            let status = skill_status_or_active(field_string_or(operation, "status", "active")?);
            tx.execute(
                "INSERT INTO skills \
                 (id, name, display_name, description, content, tags_json, category, source, source_ref, status, created_by) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
                 ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, display_name = excluded.display_name, \
                 description = excluded.description, content = excluded.content, \
                 tags_json = excluded.tags_json, category = excluded.category, \
                 source = excluded.source, source_ref = excluded.source_ref, \
                 status = excluded.status, updated_at = datetime('now')",
                rusqlite::params![
                    id,
                    field_string(operation, "name")?,
                    field_optional_string(operation, "display_name")?,
                    field_string(operation, "description")?,
                    content,
                    field_string_or(operation, "tags_json", "[]")?,
                    field_optional_string(operation, "category")?,
                    source,
                    field_optional_string(operation, "source_ref")?,
                    status,
                    field_optional_string(operation, "created_by")?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Update => {
            let content = optional_present_string(operation, "content")?;
            if let Some(content) = content.as_deref() {
                check_skill_content(content)?;
            }
            let status = optional_present_string(operation, "status")?.map(skill_status_or_active);
            let display_name = nullable_update_string(operation, "display_name")?;
            let category = nullable_update_string(operation, "category")?;
            tx.execute(
                "UPDATE skills SET \
                 name = COALESCE(?2, name), \
                 display_name = CASE WHEN ?3 THEN ?4 ELSE display_name END, \
                 description = COALESCE(?5, description), content = COALESCE(?6, content), \
                 tags_json = COALESCE(?7, tags_json), \
                 category = CASE WHEN ?8 THEN ?9 ELSE category END, \
                 status = COALESCE(?10, status), updated_at = datetime('now') \
                 WHERE id = ?1",
                rusqlite::params![
                    id,
                    optional_present_string(operation, "name")?,
                    display_name.0,
                    display_name.1,
                    optional_present_string(operation, "description")?,
                    content,
                    optional_present_string(operation, "tags_json")?,
                    category.0,
                    category.1,
                    status,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation))
        }
        ActionType::Delete => tx
            .execute("DELETE FROM skills WHERE id = ?1", rusqlite::params![id])
            .map_err(sql_error),
    }
}

/// Apply a replicated skill reference file. Components travel in the fields
/// (`skill_id`, `path`, `content`); the resource id is the composite
/// (skill_id, path) for per-file LWW. `skill_files` carries an FK to `skills`,
/// so a file landing before its skill is a causal-ordering gap - surfaced as
/// DeferredOrdering to keep the inbox entry retryable until the skill arrives.
fn apply_skill_file(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let skill_id = field_string(operation, "skill_id")?;
    let path = field_string(operation, "path")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let skill_exists: bool = tx
                .query_row(
                    "SELECT 1 FROM skills WHERE id = ?1",
                    rusqlite::params![skill_id],
                    |_| Ok(true),
                )
                .optional()
                .map_err(sql_error)?
                .unwrap_or(false);
            if !skill_exists {
                return Err(SyncLedgerError::DeferredOrdering(format!(
                    "skill_files target skill not found: {skill_id}"
                )));
            }
            tx.execute(
                "INSERT INTO skill_files (skill_id, path, content) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(skill_id, path) DO UPDATE SET content = excluded.content",
                rusqlite::params![skill_id, path, field_string(operation, "content")?],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM skill_files WHERE skill_id = ?1 AND path = ?2",
                rusqlite::params![skill_id, path],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated agent row (Harness §3.3). Like skills, every local upsert
/// is emitted as a full-row Insert, so the Insert arm is the primary path; the
/// Update arm covers partial captures for completeness. `agent_runs` are runtime
/// state and never reach this materializer.
fn apply_agent(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO agents \
                 (id, name, display_name, description, system_prompt, model, tools_json, \
                  skills_json, params_json, max_iterations, timeout_secs, max_subagents, \
                  max_spawn_depth, flow_id, routable, is_enabled, on_child_complete, runtime_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                  ?17, ?18) \
                 ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, display_name = excluded.display_name, \
                 description = excluded.description, system_prompt = excluded.system_prompt, \
                 model = excluded.model, tools_json = excluded.tools_json, \
                 skills_json = excluded.skills_json, params_json = excluded.params_json, \
                 max_iterations = excluded.max_iterations, timeout_secs = excluded.timeout_secs, \
                 max_subagents = excluded.max_subagents, max_spawn_depth = excluded.max_spawn_depth, \
                 flow_id = excluded.flow_id, routable = excluded.routable, \
                 is_enabled = excluded.is_enabled, on_child_complete = excluded.on_child_complete, \
                 runtime_json = excluded.runtime_json, \
                 updated_at = datetime('now')",
                rusqlite::params![
                    id,
                    field_string(operation, "name")?,
                    field_optional_string(operation, "display_name")?,
                    field_string(operation, "description")?,
                    field_optional_string(operation, "system_prompt")?.map(knowledge_agent_prompt),
                    field_optional_string(operation, "model")?,
                    knowledge_agent_tools(field_string_or(operation, "tools_json", "[]")?),
                    field_string_or(operation, "skills_json", "{}")?,
                    knowledge_agent_params(field_string_or(operation, "params_json", "{}")?),
                    field_i64_or(operation, "max_iterations", 25)?,
                    field_i64_or(operation, "timeout_secs", 600)?,
                    field_i64_or(operation, "max_subagents", 0)?,
                    field_i64_or(operation, "max_spawn_depth", 1)?,
                    field_optional_string(operation, "flow_id")?,
                    field_bool_or(operation, "routable", true)?,
                    field_bool_or(operation, "is_enabled", true)?,
                    field_string_or(operation, "on_child_complete", "notify")?,
                    // A peer built before migration 156 sends no runtime at
                    // all; its agents are the plain LLM kind, which is exactly
                    // what the column default says.
                    field_string_or(
                        operation,
                        "runtime_json",
                        crate::agents::LLM_RUNTIME_JSON,
                    )?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => {
            let display_name = nullable_update_string(operation, "display_name")?;
            let system_prompt = nullable_update_string(operation, "system_prompt")?;
            let system_prompt = (system_prompt.0, system_prompt.1.map(knowledge_agent_prompt));
            let model = nullable_update_string(operation, "model")?;
            let flow_id = nullable_update_string(operation, "flow_id")?;
            tx.execute(
                "UPDATE agents SET \
                 name = COALESCE(?2, name), \
                 display_name = CASE WHEN ?3 THEN ?4 ELSE display_name END, \
                 description = COALESCE(?5, description), \
                 system_prompt = CASE WHEN ?6 THEN ?7 ELSE system_prompt END, \
                 model = CASE WHEN ?8 THEN ?9 ELSE model END, \
                 tools_json = COALESCE(?10, tools_json), \
                 skills_json = COALESCE(?11, skills_json), \
                 params_json = COALESCE(?12, params_json), \
                 max_iterations = COALESCE(?13, max_iterations), \
                 timeout_secs = COALESCE(?14, timeout_secs), \
                 max_subagents = COALESCE(?15, max_subagents), \
                 max_spawn_depth = COALESCE(?16, max_spawn_depth), \
                 flow_id = CASE WHEN ?17 THEN ?18 ELSE flow_id END, \
                 routable = COALESCE(?19, routable), \
                 is_enabled = COALESCE(?20, is_enabled), \
                 on_child_complete = COALESCE(?21, on_child_complete), \
                 runtime_json = COALESCE(?22, runtime_json), \
                 updated_at = datetime('now') \
                 WHERE id = ?1",
                rusqlite::params![
                    id,
                    optional_present_string(operation, "name")?,
                    display_name.0,
                    display_name.1,
                    optional_present_string(operation, "description")?,
                    system_prompt.0,
                    system_prompt.1,
                    model.0,
                    model.1,
                    optional_present_string(operation, "tools_json")?.map(knowledge_agent_tools),
                    optional_present_string(operation, "skills_json")?,
                    optional_present_string(operation, "params_json")?.map(knowledge_agent_params),
                    optional_present_i64(operation, "max_iterations")?,
                    optional_present_i64(operation, "timeout_secs")?,
                    optional_present_i64(operation, "max_subagents")?,
                    optional_present_i64(operation, "max_spawn_depth")?,
                    flow_id.0,
                    flow_id.1,
                    optional_present_bool(operation, "routable")?,
                    optional_present_bool(operation, "is_enabled")?,
                    optional_present_string(operation, "on_child_complete")?,
                    optional_present_string(operation, "runtime_json")?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation))
        }
        ActionType::Delete => tx
            .execute("DELETE FROM agents WHERE id = ?1", rusqlite::params![id])
            .map_err(sql_error),
    }
}

fn apply_sync_policy(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    // A partial update and a deletion may carry only the policy id. Invalidate
    // what the row actually changed belongs to.
    let scope = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(String, String)> {
        Ok((row.get(0)?, row.get(1)?))
    };
    let changed = match operation.body.action {
        ActionType::Insert => tx
            .query_row(
                "INSERT INTO sync_policies \
                 (policy_id, org_id, addon_id, resource_type, resource_id, mode, authority_node_id, retention_days, is_enabled) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(org_id, addon_id, resource_type, resource_id) DO UPDATE SET \
                 policy_id = excluded.policy_id, mode = excluded.mode, authority_node_id = excluded.authority_node_id, \
                 retention_days = excluded.retention_days, is_enabled = excluded.is_enabled RETURNING org_id, addon_id",
                rusqlite::params![
                    operation.body.resource_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "addon_id")?,
                    field_string_or(operation, "resource_type", "")?,
                    field_string_or(operation, "resource_id", "")?,
                    field_string(operation, "mode")?,
                    field_optional_string(operation, "authority_node_id")?,
                    optional_present_i64(operation, "retention_days")?,
                    field_bool_or(operation, "is_enabled", true)?,
                ],
                scope,
            )
            .optional(),
        ActionType::Update => tx
            .query_row(
                "UPDATE sync_policies SET \
                 mode = COALESCE(?2, mode), \
                 authority_node_id = CASE WHEN ?3 THEN ?4 ELSE authority_node_id END, \
                 retention_days = CASE WHEN ?5 THEN ?6 ELSE retention_days END, \
                 is_enabled = COALESCE(?7, is_enabled) \
                 WHERE policy_id = ?1 RETURNING org_id, addon_id",
                rusqlite::params![
                    operation.body.resource_id,
                    optional_present_string(operation, "mode")?,
                    nullable_update_string(operation, "authority_node_id")?.0,
                    nullable_update_string(operation, "authority_node_id")?.1,
                    nullable_update_i64(operation, "retention_days")?.0,
                    nullable_update_i64(operation, "retention_days")?.1,
                    optional_present_bool(operation, "is_enabled")?,
                ],
                scope,
            )
            .optional(),
        ActionType::Delete => tx
            .query_row(
                "DELETE FROM sync_policies WHERE policy_id = ?1 RETURNING org_id, addon_id",
                rusqlite::params![operation.body.resource_id],
                scope,
            )
            .optional(),
    }
    .map_err(sql_error)?;
    let Some((org_id, addon_id)) = changed else {
        return if operation.body.action == ActionType::Update {
            require_existing(operation)(0)
        } else {
            Ok(0)
        };
    };
    crate::db::repository::bump_sync_policy_epochs_with_conn(tx, &org_id, &addon_id)
        .map_err(|e| store_error("sync permission epoch", e))?;
    Ok(1)
}

fn apply_sync_resource_acl(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let org_id = field_string(operation, "org_id")?;
    let addon_id = field_string(operation, "addon_id")?;
    let resource_type = field_string(operation, "resource_type")?;
    let resource_id = field_string(operation, "resource_id")?;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO sync_resource_acl \
                 (org_id, addon_id, resource_type, resource_id, owner_user_id, assigned_user_id, department_id, manager_user_id, visibility_scope) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(org_id, addon_id, resource_type, resource_id) DO UPDATE SET \
                 owner_user_id = excluded.owner_user_id, assigned_user_id = excluded.assigned_user_id, \
                 department_id = excluded.department_id, manager_user_id = excluded.manager_user_id, visibility_scope = excluded.visibility_scope",
                rusqlite::params![
                    org_id,
                    addon_id,
                    resource_type,
                    resource_id,
                    optional_present_string(operation, "owner_user_id")?,
                    optional_present_string(operation, "assigned_user_id")?,
                    field_optional_string(operation, "department_id")?,
                    optional_present_string(operation, "manager_user_id")?,
                    field_string_or(operation, "visibility_scope", "assigned")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE sync_resource_acl SET \
                 owner_user_id = CASE WHEN ?5 THEN ?6 ELSE owner_user_id END, \
                 assigned_user_id = CASE WHEN ?7 THEN ?8 ELSE assigned_user_id END, \
                 department_id = CASE WHEN ?9 THEN ?10 ELSE department_id END, \
                 manager_user_id = CASE WHEN ?11 THEN ?12 ELSE manager_user_id END, \
                 visibility_scope = COALESCE(?13, visibility_scope) \
                 WHERE org_id = ?1 AND addon_id = ?2 AND resource_type = ?3 AND resource_id = ?4",
                rusqlite::params![
                    org_id,
                    addon_id,
                    resource_type,
                    resource_id,
                    nullable_update_string(operation, "owner_user_id")?.0,
                    nullable_update_string(operation, "owner_user_id")?.1,
                    nullable_update_string(operation, "assigned_user_id")?.0,
                    nullable_update_string(operation, "assigned_user_id")?.1,
                    nullable_update_string(operation, "department_id")?.0,
                    nullable_update_string(operation, "department_id")?.1,
                    nullable_update_string(operation, "manager_user_id")?.0,
                    nullable_update_string(operation, "manager_user_id")?.1,
                    optional_present_string(operation, "visibility_scope")?,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing(operation)),
        ActionType::Delete => {
            let key = super::resource_id::scoped_acl_resource_id(
                &org_id,
                &addon_id,
                &resource_type,
                &resource_id,
            );
            delete_replicated_row(tx, CoreSyncResourceKind::SyncResourceAcl, &key)
                .map_err(sql_error)
        }
    }
}

fn apply_sync_explicit_share(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let org_id = field_string(operation, "org_id")?;
    let addon_id = field_string(operation, "addon_id")?;
    let resource_type = field_string(operation, "resource_type")?;
    let resource_id = field_string(operation, "resource_id")?;
    let subject_type = field_string(operation, "subject_type")?;
    let subject_id = field_string(operation, "subject_id")?;
    let action = field_string(operation, "action")?;
    match operation.body.action {
        ActionType::Insert => tx
            .execute(
                "INSERT INTO sync_explicit_shares \
                 (org_id, addon_id, resource_type, resource_id, subject_type, subject_id, action, granted_by, revoked_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL) \
                 ON CONFLICT(org_id, addon_id, resource_type, resource_id, subject_type, subject_id, action) DO UPDATE SET \
                 granted_by = excluded.granted_by, granted_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), revoked_at = NULL",
                rusqlite::params![
                    org_id,
                    addon_id,
                    resource_type,
                    resource_id,
                    subject_type,
                    subject_id,
                    action,
                    optional_present_string(operation, "granted_by")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Update => tx
            .execute(
                "UPDATE sync_explicit_shares SET revoked_at = CASE WHEN ?8 THEN ?9 ELSE revoked_at END \
                 WHERE org_id = ?1 AND addon_id = ?2 AND resource_type = ?3 AND resource_id = ?4 \
                 AND subject_type = ?5 AND subject_id = ?6 AND action = ?7",
                rusqlite::params![
                    org_id,
                    addon_id,
                    resource_type,
                    resource_id,
                    subject_type,
                    subject_id,
                    action,
                    nullable_update_string(operation, "revoked_at")?.0,
                    nullable_update_string(operation, "revoked_at")?.1,
                ],
            )
            .map_err(sql_error)
            .and_then(require_existing_unless(
                optional_present_string(operation, "revoked_at")?.is_some(),
                operation,
            )),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM sync_explicit_shares \
                 WHERE org_id = ?1 AND addon_id = ?2 AND resource_type = ?3 AND resource_id = ?4 \
                 AND subject_type = ?5 AND subject_id = ?6 AND action = ?7",
                rusqlite::params![
                    org_id,
                    addon_id,
                    resource_type,
                    resource_id,
                    subject_type,
                    subject_id,
                    action,
                ],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated flow_versions snapshot. The history is append-only, so
/// Insert and Update both upsert the full row; the id is the resource id. The
/// FK to `flows(id)` means a snapshot landing before its parent flow is a
/// causal-ordering gap - surfaced as DeferredOrdering so the inbox retries it
/// until the flow arrives (mirrors `apply_skill_file`).
///
/// `version_num` is allocated per node as `MAX + 1`, so two nodes that edited
/// the same flow independently each hold a DIFFERENT snapshot under the same
/// number. The number is only a display ordinal (every reference goes by id),
/// so a snapshot whose number is taken locally by another id is kept under the
/// next free number instead of being rejected, and a row that already exists
/// keeps the number this node gave it.
fn apply_flow_version(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<AppliedRow> {
    let id = &operation.body.resource_id;
    let rows = match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let flow_id = field_string(operation, "flow_id")?;
            let flow_exists: bool = tx
                .query_row(
                    "SELECT 1 FROM flows WHERE id = ?1",
                    rusqlite::params![flow_id],
                    |_| Ok(true),
                )
                .optional()
                .map_err(sql_error)?
                .unwrap_or(false);
            if !flow_exists {
                return Err(SyncLedgerError::DeferredOrdering(format!(
                    "flow_versions target flow not found: {flow_id}"
                )));
            }
            let wanted = field_i64_or(operation, "version_num", 0)?;
            let taken_by_other: bool = tx
                .query_row(
                    "SELECT 1 FROM flow_versions WHERE flow_id = ?1 AND version_num = ?2 AND id != ?3",
                    rusqlite::params![flow_id, wanted, id],
                    |_| Ok(true),
                )
                .optional()
                .map_err(sql_error)?
                .unwrap_or(false);
            let version_num = if taken_by_other {
                tx.query_row(
                    "SELECT COALESCE(MAX(version_num), 0) + 1 FROM flow_versions WHERE flow_id = ?1",
                    rusqlite::params![flow_id],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(sql_error)?
            } else {
                wanted
            };
            tx.execute(
                "INSERT INTO flow_versions \
                 (id, flow_id, version_num, name, description, status, created_by, flow_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(id) DO UPDATE SET \
                 flow_id = excluded.flow_id, \
                 name = excluded.name, description = excluded.description, \
                 status = excluded.status, created_by = excluded.created_by, \
                 flow_json = excluded.flow_json",
                rusqlite::params![
                    id,
                    flow_id,
                    version_num,
                    field_string(operation, "name")?,
                    field_optional_string(operation, "description")?,
                    field_string(operation, "status")?,
                    field_optional_string(operation, "created_by")?,
                    upgraded_flow_json(&flow_id, field_string(operation, "flow_json")?),
                ],
            )
            .map_err(sql_error)
        }
        // A factory row (`<flow id>-factory`) is seeded by every node for
        // itself and compared with by its seed; a peer's delete (a prune by a
        // build that did not spare it) never removes it, and earns no place in
        // the order of the row it was refused for.
        ActionType::Delete if id.ends_with("-factory") => return Ok(AppliedRow::REFUSED),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM flow_versions WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }?;
    Ok(AppliedRow {
        rows,
        authorized: true,
    })
}

/// A prompt of the library as its last author left it. A row that travels was
/// edited by a person, so the texts TentaFlow ships no longer replace it here.
fn apply_prompt(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    if operation.body.action == ActionType::Delete {
        return crate::prompts::store::remove_as_told(tx, id)
            .map_err(|e| store_error("prompt delete", e));
    }
    let prompt = crate::prompts::store::Prompt {
        id: id.clone(),
        key: field_string(operation, "prompt_id")?,
        language: field_string(operation, "language")?,
        name: field_string(operation, "name")?,
        description: field_string(operation, "description")?,
        content: field_string(operation, "content")?,
        version: field_i64_or(operation, "version", 1)?,
        version_id: field_string(operation, "version_id")?,
        is_system: false,
        updated_at: field_string(operation, "updated_at")?,
        updated_by: field_optional_string(operation, "updated_by")?,
    };
    crate::prompts::store::put_prompt(tx, &prompt).map_err(sql_error)
}

/// A version of a prompt. One of a prompt this server saw deleted belongs to
/// nothing any more; one that came before its prompt waits for it.
fn apply_prompt_version(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    if operation.body.action == ActionType::Delete {
        // Versions leave only together with their prompt.
        return Ok(0);
    }
    let prompt_id = field_string(operation, "prompt_id")?;
    let held: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM prompts WHERE id = ?1)",
            [&prompt_id],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    if !held {
        if stored_resource_version(tx, "core.prompt", &prompt_id)
            .map_err(sql_error)?
            .is_some()
        {
            return Ok(0);
        }
        return Err(SyncLedgerError::DeferredOrdering(format!(
            "prompt_versions target prompt not found: {prompt_id}"
        )));
    }
    let version = crate::prompts::store::Version {
        info: crate::prompts::store::VersionInfo {
            id: id.clone(),
            prompt_id,
            version: field_i64_or(operation, "version", 1)?,
            name: field_string(operation, "name")?,
            description: field_string(operation, "description")?,
            note: field_string(operation, "note")?,
            restored_from: field_optional_string(operation, "restored_from")?,
            created_at: field_string(operation, "created_at")?,
            created_by: field_optional_string(operation, "created_by")?,
            node_id: field_optional_string(operation, "node_id")?,
        },
        content: field_string(operation, "content")?,
    };
    crate::prompts::store::put_version(tx, &version).map_err(sql_error)
}

/// An event of a model that happened on another server. Events are never changed or deleted.
fn apply_model_event(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    if operation.body.action == ActionType::Delete {
        return Ok(0);
    }
    let event = crate::model_history::store::Row {
        event_id: operation.body.resource_id.clone(),
        node_id: field_string(operation, "node_id")?,
        org_id: field_string(operation, "org_id")?,
        model_id: field_string(operation, "model_id")?,
        model_name: field_string(operation, "model_name")?,
        origin: field_string(operation, "origin")?,
        version_id: field_string(operation, "version_id")?,
        stage: field_string(operation, "stage")?,
        place: field_string(operation, "place")?,
        at: field_string(operation, "at")?,
        actor_id: field_optional_string(operation, "actor_id")?,
        details: field_string(operation, "details")?,
    };
    crate::model_history::store::put(tx, &event).map_err(sql_error)
}

/// Apply a replicated PII redaction rule. Insert/Update are full-row upserts
/// keyed on the UUID `id`; `org_id` travels in the fields to satisfy the NOT
/// NULL column. `created_at` is node-local and preserved on conflict.
fn apply_pii_rule(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO pii_rules \
                 (id, org_id, name, category, pattern, replacement, is_active, priority, description, test_examples) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, category = excluded.category, pattern = excluded.pattern, \
                 replacement = excluded.replacement, is_active = excluded.is_active, \
                 priority = excluded.priority, description = excluded.description, \
                 test_examples = excluded.test_examples",
                rusqlite::params![
                    id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "name")?,
                    field_string(operation, "category")?,
                    field_string(operation, "pattern")?,
                    field_string_or(operation, "replacement", "[UKRYTY]")?,
                    field_bool_or(operation, "is_active", true)?,
                    field_i64_or(operation, "priority", 0)?,
                    field_optional_string(operation, "description")?,
                    field_optional_string(operation, "test_examples")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM pii_rules WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated STT correction: a full-row upsert keyed on the UUID
/// `id`. The usage counter and timestamps are node-local and kept on conflict.
fn apply_stt_correction(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO stt_corrections \
                 (id, heard, replacement, match_mode, case_insensitive, language, description, priority, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(id) DO UPDATE SET \
                 heard = excluded.heard, replacement = excluded.replacement, \
                 match_mode = excluded.match_mode, case_insensitive = excluded.case_insensitive, \
                 language = excluded.language, description = excluded.description, \
                 priority = excluded.priority, is_active = excluded.is_active, \
                 updated_at = datetime('now')",
                rusqlite::params![
                    id,
                    field_string(operation, "heard")?,
                    field_string(operation, "replacement")?,
                    field_string(operation, "match_mode")?,
                    field_bool_or(operation, "case_insensitive", true)?,
                    field_string(operation, "language")?,
                    field_optional_string(operation, "description")?,
                    field_i64_or(operation, "priority", 0)?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM stt_corrections WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated TTS reading rule: a full-row upsert keyed on `id`. A
/// factory rule has the same id on every node, so an edit of it lands on the
/// receiver's own copy.
fn apply_tts_reading_rule(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO tts_cleaning_rules \
                 (id, rule_type, pattern, replacement, match_mode, case_insensitive, language, description, priority, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(id) DO UPDATE SET \
                 rule_type = excluded.rule_type, pattern = excluded.pattern, \
                 replacement = excluded.replacement, match_mode = excluded.match_mode, \
                 case_insensitive = excluded.case_insensitive, language = excluded.language, \
                 description = excluded.description, priority = excluded.priority, \
                 is_active = excluded.is_active",
                rusqlite::params![
                    id,
                    field_string(operation, "rule_type")?,
                    field_string(operation, "pattern")?,
                    field_string_or(operation, "replacement", "")?,
                    field_string(operation, "match_mode")?,
                    field_bool_or(operation, "case_insensitive", false)?,
                    field_string(operation, "language")?,
                    field_optional_string(operation, "description")?,
                    field_i64_or(operation, "priority", 0)?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM tts_cleaning_rules WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated document file row (template, font or logo). The row is
/// content-addressed, so an insert never changes an existing one; its bytes
/// arrive separately as `core.blob` chunks under the same hash.
fn apply_document_file(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let sha = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO document_files (sha256, org_id, kind, file_name, mime, size_bytes, created_by) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(sha256) DO UPDATE SET kind = excluded.kind, file_name = excluded.file_name, \
                 mime = excluded.mime, size_bytes = excluded.size_bytes",
                rusqlite::params![
                    sha,
                    field_string_or(operation, "org_id", &operation.body.org_id)?,
                    field_string(operation, "kind")?,
                    field_string(operation, "file_name")?,
                    field_string(operation, "mime")?,
                    field_i64_or(operation, "size_bytes", 0)?,
                    field_optional_string(operation, "created_by")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM document_files WHERE sha256 = ?1",
                rusqlite::params![sha],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated brand kit, keyed by its organization.
fn apply_document_brand_kit(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let org_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO document_brand_kits (org_id, kit_json, updated_at, updated_by) \
                 VALUES (?1, ?2, datetime('now'), ?3) \
                 ON CONFLICT(org_id) DO UPDATE SET kit_json = excluded.kit_json, \
                 updated_at = excluded.updated_at, updated_by = excluded.updated_by",
                rusqlite::params![
                    org_id,
                    field_string(operation, "kit_json")?,
                    field_optional_string(operation, "updated_by")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM document_brand_kits WHERE org_id = ?1",
                rusqlite::params![org_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated document purpose: a full-row upsert keyed on `id`. The
/// default purposes carry the same id on every node, so an edit lands on the
/// receiver's own copy.
fn apply_document_purpose(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO document_purposes \
                 (id, org_id, name, description, instructions, skill_name, formats_json, group_ids_json, \
                  enabled, sort_order, updated_at, updated_by) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, datetime('now'), ?11) \
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description, \
                 instructions = excluded.instructions, skill_name = excluded.skill_name, \
                 formats_json = excluded.formats_json, group_ids_json = excluded.group_ids_json, \
                 enabled = excluded.enabled, sort_order = excluded.sort_order, \
                 updated_at = excluded.updated_at, updated_by = excluded.updated_by",
                rusqlite::params![
                    id,
                    field_string_or(operation, "org_id", &operation.body.org_id)?,
                    field_string(operation, "name")?,
                    field_string_or(operation, "description", "")?,
                    field_string_or(operation, "instructions", "")?,
                    field_optional_string(operation, "skill_name")?,
                    field_string_or(operation, "formats_json", "[]")?,
                    field_string_or(operation, "group_ids_json", "[]")?,
                    field_bool_or(operation, "enabled", true)?,
                    field_i64_or(operation, "sort_order", 0)?,
                    field_optional_string(operation, "updated_by")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => {
            // Templates of a deleted purpose replicate their own deletes, but a
            // receiver that missed one must not keep a template of nothing.
            tx.execute(
                "DELETE FROM document_templates WHERE purpose_id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error)?;
            tx.execute(
                "DELETE FROM document_purposes WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error)
        }
    }
}

/// Apply a replicated template version, keyed on `id`.
fn apply_document_template(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO document_templates \
                 (id, org_id, purpose_id, format, version, file_sha256, file_name, layout_map_json, uploaded_by) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(id) DO UPDATE SET purpose_id = excluded.purpose_id, format = excluded.format, \
                 version = excluded.version, file_sha256 = excluded.file_sha256, \
                 file_name = excluded.file_name, layout_map_json = excluded.layout_map_json",
                rusqlite::params![
                    id,
                    field_string_or(operation, "org_id", &operation.body.org_id)?,
                    field_string(operation, "purpose_id")?,
                    field_string(operation, "format")?,
                    field_i64_or(operation, "version", 1)?,
                    field_string(operation, "file_sha256")?,
                    field_string(operation, "file_name")?,
                    field_string_or(operation, "layout_map_json", "{}")?,
                    field_optional_string(operation, "uploaded_by")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM document_templates WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated compliance data-category row. `org_id` travels in the
/// fields; the receiver upserts the full synced config column set (runtime
/// timestamps stay node-local).
fn apply_compliance_data_category(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let category_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO compliance_data_categories \
                 (category_id, org_id, slug, name_translations, description_translations, \
                  personal_data, sensitive_data, risk_class, source_scope, addon_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(category_id) DO UPDATE SET \
                 slug = excluded.slug, name_translations = excluded.name_translations, \
                 description_translations = excluded.description_translations, \
                 personal_data = excluded.personal_data, sensitive_data = excluded.sensitive_data, \
                 risk_class = excluded.risk_class, source_scope = excluded.source_scope, \
                 addon_id = excluded.addon_id",
                rusqlite::params![
                    category_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "slug")?,
                    field_string_or(operation, "name_translations", "{}")?,
                    field_string_or(operation, "description_translations", "{}")?,
                    field_bool_or(operation, "personal_data", true)?,
                    field_bool_or(operation, "sensitive_data", false)?,
                    field_string_or(operation, "risk_class", "standard")?,
                    field_string_or(operation, "source_scope", "core")?,
                    field_optional_string(operation, "addon_id")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM compliance_data_categories WHERE category_id = ?1",
                rusqlite::params![category_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated compliance processing-activity row. Such a row is one the
/// system prepared: a node set up lately states it as a draft when it joins, an
/// older one holds it in force. Only a register revision withdraws an entry in
/// force, so a draft never takes the place of the status held here.
fn apply_compliance_processing_activity(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let activity_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO compliance_processing_activities \
                 (activity_id, org_id, slug, name_translations, purpose_translations, \
                  controller_role, owner_user_id, system_scope, addon_id, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(activity_id) DO UPDATE SET \
                 slug = excluded.slug, name_translations = excluded.name_translations, \
                 purpose_translations = excluded.purpose_translations, \
                 controller_role = excluded.controller_role, owner_user_id = excluded.owner_user_id, \
                 system_scope = excluded.system_scope, addon_id = excluded.addon_id, \
                 status = CASE excluded.status WHEN 'draft' \
                          THEN compliance_processing_activities.status ELSE excluded.status END \
                 WHERE compliance_processing_activities.revision=0 \
                 AND compliance_processing_activities.org_id=excluded.org_id",
                rusqlite::params![
                    activity_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "slug")?,
                    field_string_or(operation, "name_translations", "{}")?,
                    field_string_or(operation, "purpose_translations", "{}")?,
                    field_string_or(operation, "controller_role", "controller")?,
                    field_optional_string(operation, "owner_user_id")?,
                    field_string_or(operation, "system_scope", "core")?,
                    field_optional_string(operation, "addon_id")?,
                    field_string_or(operation, "status", "active")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM compliance_processing_activities WHERE activity_id = ?1 AND org_id=?2 AND revision=0",
                rusqlite::params![activity_id, operation.body.org_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated compliance legal-basis row. The FK to activity/category
/// is satisfied by their own replicated rows; both are nullable here.
fn apply_compliance_legal_basis(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let legal_basis_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO compliance_legal_basis \
                 (legal_basis_id, org_id, activity_id, category_id, basis_kind, basis_reference, \
                  description_translations, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(legal_basis_id) DO UPDATE SET \
                 activity_id = excluded.activity_id, category_id = excluded.category_id, \
                 basis_kind = excluded.basis_kind, basis_reference = excluded.basis_reference, \
                 description_translations = excluded.description_translations, \
                 is_active = excluded.is_active",
                rusqlite::params![
                    legal_basis_id,
                    field_string(operation, "org_id")?,
                    field_optional_string(operation, "activity_id")?,
                    field_optional_string(operation, "category_id")?,
                    field_string(operation, "basis_kind")?,
                    field_string_or(operation, "basis_reference", "")?,
                    field_string_or(operation, "description_translations", "{}")?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM compliance_legal_basis WHERE legal_basis_id = ?1",
                rusqlite::params![legal_basis_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated compliance retention-policy row.
fn apply_compliance_retention_policy(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let retention_policy_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO compliance_retention_policies \
                 (retention_policy_id, org_id, slug, name_translations, scope_kind, category_id, \
                  retention_days, minimum_days, action_after_retention, is_default, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
                 ON CONFLICT(retention_policy_id) DO UPDATE SET \
                 slug = excluded.slug, name_translations = excluded.name_translations, \
                 scope_kind = excluded.scope_kind, category_id = excluded.category_id, \
                 retention_days = excluded.retention_days, minimum_days = excluded.minimum_days, \
                 action_after_retention = excluded.action_after_retention, \
                 is_default = excluded.is_default, is_active = excluded.is_active",
                rusqlite::params![
                    retention_policy_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "slug")?,
                    field_string_or(operation, "name_translations", "{}")?,
                    field_string(operation, "scope_kind")?,
                    field_optional_string(operation, "category_id")?,
                    field_i64_or(operation, "retention_days", 0)?,
                    field_i64_or(operation, "minimum_days", 0)?,
                    field_string_or(operation, "action_after_retention", "delete")?,
                    field_bool_or(operation, "is_default", false)?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM compliance_retention_policies WHERE retention_policy_id = ?1",
                rusqlite::params![retention_policy_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated compliance processor row.
fn apply_compliance_processor(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let processor_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO compliance_processors \
                 (processor_id, org_id, name, role, country, transfer_mechanism, dpa_reference, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(processor_id) DO UPDATE SET \
                 name = excluded.name, role = excluded.role, country = excluded.country, \
                 transfer_mechanism = excluded.transfer_mechanism, dpa_reference = excluded.dpa_reference, \
                 is_active = excluded.is_active",
                rusqlite::params![
                    processor_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "name")?,
                    field_string(operation, "role")?,
                    field_string_or(operation, "country", "")?,
                    field_string_or(operation, "transfer_mechanism", "")?,
                    field_string_or(operation, "dpa_reference", "")?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM compliance_processors WHERE processor_id = ?1",
                rusqlite::params![processor_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated `token_usage_daily` row. Counters are single-writer (the
/// owning node), so the synced cumulative value is authoritative - we replace the
/// whole counter set. `updated_at` is a node-local watermark and is NOT synced,
/// so it is omitted: an INSERT keeps the column DEFAULT and an UPDATE leaves the
/// receiver's own watermark untouched.
fn apply_token_usage_daily(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO token_usage_daily \
                 (id, node_id, org_id, user_id, model_id, usage_day, \
                  prompt_tokens, completion_tokens, total_tokens, request_count, \
                  audio_ms, images, embedding_tokens) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
                 ON CONFLICT(id) DO UPDATE SET \
                 node_id = excluded.node_id, org_id = excluded.org_id, \
                 user_id = excluded.user_id, model_id = excluded.model_id, \
                 usage_day = excluded.usage_day, prompt_tokens = excluded.prompt_tokens, \
                 completion_tokens = excluded.completion_tokens, \
                 total_tokens = excluded.total_tokens, request_count = excluded.request_count, \
                 audio_ms = excluded.audio_ms, images = excluded.images, \
                 embedding_tokens = excluded.embedding_tokens",
                rusqlite::params![
                    id,
                    field_string(operation, "node_id")?,
                    field_string(operation, "org_id")?,
                    field_string(operation, "user_id")?,
                    field_string(operation, "model_id")?,
                    field_string(operation, "usage_day")?,
                    field_i64_or(operation, "prompt_tokens", 0)?,
                    field_i64_or(operation, "completion_tokens", 0)?,
                    field_i64_or(operation, "total_tokens", 0)?,
                    field_i64_or(operation, "request_count", 0)?,
                    field_i64_or(operation, "audio_ms", 0)?,
                    field_i64_or(operation, "images", 0)?,
                    field_i64_or(operation, "embedding_tokens", 0)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM token_usage_daily WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated `token_quota` row. `created_at` is node-local and preserved
/// on UPSERT (omitted from both the INSERT column list and the conflict update).
fn apply_token_quota(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO token_quota \
                 (id, org_id, scope_type, subject_id, model_id, period, max_total_tokens, is_active) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(id) DO UPDATE SET \
                 org_id = excluded.org_id, scope_type = excluded.scope_type, \
                 subject_id = excluded.subject_id, model_id = excluded.model_id, \
                 period = excluded.period, max_total_tokens = excluded.max_total_tokens, \
                 is_active = excluded.is_active",
                rusqlite::params![
                    id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "scope_type")?,
                    field_optional_string(operation, "subject_id")?,
                    field_optional_string(operation, "model_id")?,
                    field_string(operation, "period")?,
                    field_i64_or(operation, "max_total_tokens", 0)?,
                    field_bool_or(operation, "is_active", true)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM token_quota WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated `token_lease` row (coordinator-written). `created_at` is
/// node-local and preserved on UPSERT.
fn apply_token_lease(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO token_lease \
                 (id, org_id, quota_id, node_id, period_key, base_used, granted_tokens, \
                  coordinator_node_id, expires_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT(id) DO UPDATE SET \
                 org_id = excluded.org_id, quota_id = excluded.quota_id, \
                 node_id = excluded.node_id, period_key = excluded.period_key, \
                 base_used = excluded.base_used, granted_tokens = excluded.granted_tokens, \
                 coordinator_node_id = excluded.coordinator_node_id, \
                 expires_at = excluded.expires_at",
                rusqlite::params![
                    id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "quota_id")?,
                    field_string(operation, "node_id")?,
                    field_string(operation, "period_key")?,
                    field_i64_or(operation, "base_used", 0)?,
                    field_i64_or(operation, "granted_tokens", 0)?,
                    field_string(operation, "coordinator_node_id")?,
                    field_string(operation, "expires_at")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM token_lease WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated `model_metrics_rollup` row. Counters/histograms are
/// single-writer (the owning node), so the synced cumulative value is
/// authoritative - we replace the whole set. `updated_at` is a node-local
/// watermark and is NOT synced, so it is omitted (INSERT keeps DEFAULT, UPDATE
/// leaves the receiver's own watermark untouched). Mirrors `apply_token_usage_daily`.
fn apply_model_metrics_rollup(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO model_metrics_rollup \
                 (id, node_id, org_id, user_id, model_id, service_key, backend, modality, \
                  hour_bucket, histogram_version, request_count, success_count, error_count, \
                  prompt_tokens, completion_tokens, total_tokens, embedding_tokens, audio_ms, images, \
                  prefill_secs_sum, decode_secs_sum, e2e_latency_ms_sum, queue_ms_sum, \
                  ttft_b0, ttft_b1, ttft_b2, ttft_b3, ttft_b4, ttft_b5, ttft_b6, ttft_b7, ttft_b8, ttft_b9, \
                  ttft_sample_count, \
                  decode_tps_b0, decode_tps_b1, decode_tps_b2, decode_tps_b3, decode_tps_b4, \
                  decode_tps_b5, decode_tps_b6, decode_tps_b7, decode_tps_sample_count, \
                  e2e_b0, e2e_b1, e2e_b2, e2e_b3, e2e_b4, e2e_b5, e2e_b6, e2e_b7, e2e_b8, e2e_b9, \
                  e2e_sample_count, usage_missing_count, account_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
                  ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, \
                  ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?42, ?43, ?44, ?45, ?46, ?47, ?48, ?49, ?50, ?51, \
                  ?52, ?53, ?54, ?55, ?56) \
                 ON CONFLICT(id) DO UPDATE SET \
                 node_id = excluded.node_id, org_id = excluded.org_id, user_id = excluded.user_id, \
                 model_id = excluded.model_id, service_key = excluded.service_key, \
                 backend = excluded.backend, modality = excluded.modality, \
                 hour_bucket = excluded.hour_bucket, histogram_version = excluded.histogram_version, \
                 request_count = excluded.request_count, success_count = excluded.success_count, \
                 error_count = excluded.error_count, prompt_tokens = excluded.prompt_tokens, \
                 completion_tokens = excluded.completion_tokens, total_tokens = excluded.total_tokens, \
                 embedding_tokens = excluded.embedding_tokens, audio_ms = excluded.audio_ms, \
                 images = excluded.images, prefill_secs_sum = excluded.prefill_secs_sum, \
                 decode_secs_sum = excluded.decode_secs_sum, \
                 e2e_latency_ms_sum = excluded.e2e_latency_ms_sum, queue_ms_sum = excluded.queue_ms_sum, \
                 ttft_b0 = excluded.ttft_b0, ttft_b1 = excluded.ttft_b1, ttft_b2 = excluded.ttft_b2, \
                 ttft_b3 = excluded.ttft_b3, ttft_b4 = excluded.ttft_b4, ttft_b5 = excluded.ttft_b5, \
                 ttft_b6 = excluded.ttft_b6, ttft_b7 = excluded.ttft_b7, ttft_b8 = excluded.ttft_b8, \
                 ttft_b9 = excluded.ttft_b9, ttft_sample_count = excluded.ttft_sample_count, \
                 decode_tps_b0 = excluded.decode_tps_b0, decode_tps_b1 = excluded.decode_tps_b1, \
                 decode_tps_b2 = excluded.decode_tps_b2, decode_tps_b3 = excluded.decode_tps_b3, \
                 decode_tps_b4 = excluded.decode_tps_b4, decode_tps_b5 = excluded.decode_tps_b5, \
                 decode_tps_b6 = excluded.decode_tps_b6, decode_tps_b7 = excluded.decode_tps_b7, \
                 decode_tps_sample_count = excluded.decode_tps_sample_count, \
                 e2e_b0 = excluded.e2e_b0, e2e_b1 = excluded.e2e_b1, e2e_b2 = excluded.e2e_b2, \
                 e2e_b3 = excluded.e2e_b3, e2e_b4 = excluded.e2e_b4, e2e_b5 = excluded.e2e_b5, \
                 e2e_b6 = excluded.e2e_b6, e2e_b7 = excluded.e2e_b7, e2e_b8 = excluded.e2e_b8, \
                 e2e_b9 = excluded.e2e_b9, e2e_sample_count = excluded.e2e_sample_count, \
                 usage_missing_count = excluded.usage_missing_count, \
                 account_id = excluded.account_id",
                rusqlite::params![
                    id,
                    field_string(operation, "node_id")?,
                    field_string(operation, "org_id")?,
                    field_string(operation, "user_id")?,
                    field_string(operation, "model_id")?,
                    field_string(operation, "service_key")?,
                    field_string(operation, "backend")?,
                    field_string(operation, "modality")?,
                    field_string(operation, "hour_bucket")?,
                    field_i64_or(operation, "histogram_version", 1)?,
                    field_i64_or(operation, "request_count", 0)?,
                    field_i64_or(operation, "success_count", 0)?,
                    field_i64_or(operation, "error_count", 0)?,
                    field_i64_or(operation, "prompt_tokens", 0)?,
                    field_i64_or(operation, "completion_tokens", 0)?,
                    field_i64_or(operation, "total_tokens", 0)?,
                    field_i64_or(operation, "embedding_tokens", 0)?,
                    field_i64_or(operation, "audio_ms", 0)?,
                    field_i64_or(operation, "images", 0)?,
                    field_f64_or(operation, "prefill_secs_sum", 0.0)?,
                    field_f64_or(operation, "decode_secs_sum", 0.0)?,
                    field_i64_or(operation, "e2e_latency_ms_sum", 0)?,
                    field_i64_or(operation, "queue_ms_sum", 0)?,
                    field_i64_or(operation, "ttft_b0", 0)?,
                    field_i64_or(operation, "ttft_b1", 0)?,
                    field_i64_or(operation, "ttft_b2", 0)?,
                    field_i64_or(operation, "ttft_b3", 0)?,
                    field_i64_or(operation, "ttft_b4", 0)?,
                    field_i64_or(operation, "ttft_b5", 0)?,
                    field_i64_or(operation, "ttft_b6", 0)?,
                    field_i64_or(operation, "ttft_b7", 0)?,
                    field_i64_or(operation, "ttft_b8", 0)?,
                    field_i64_or(operation, "ttft_b9", 0)?,
                    field_i64_or(operation, "ttft_sample_count", 0)?,
                    field_i64_or(operation, "decode_tps_b0", 0)?,
                    field_i64_or(operation, "decode_tps_b1", 0)?,
                    field_i64_or(operation, "decode_tps_b2", 0)?,
                    field_i64_or(operation, "decode_tps_b3", 0)?,
                    field_i64_or(operation, "decode_tps_b4", 0)?,
                    field_i64_or(operation, "decode_tps_b5", 0)?,
                    field_i64_or(operation, "decode_tps_b6", 0)?,
                    field_i64_or(operation, "decode_tps_b7", 0)?,
                    field_i64_or(operation, "decode_tps_sample_count", 0)?,
                    field_i64_or(operation, "e2e_b0", 0)?,
                    field_i64_or(operation, "e2e_b1", 0)?,
                    field_i64_or(operation, "e2e_b2", 0)?,
                    field_i64_or(operation, "e2e_b3", 0)?,
                    field_i64_or(operation, "e2e_b4", 0)?,
                    field_i64_or(operation, "e2e_b5", 0)?,
                    field_i64_or(operation, "e2e_b6", 0)?,
                    field_i64_or(operation, "e2e_b7", 0)?,
                    field_i64_or(operation, "e2e_b8", 0)?,
                    field_i64_or(operation, "e2e_b9", 0)?,
                    field_i64_or(operation, "e2e_sample_count", 0)?,
                    field_i64_or(operation, "usage_missing_count", 0)?,
                    // The field map is keyed by NAME and a missing key takes the
                    // default, so the account dimension travels without a
                    // `SCHEMA_VERSION` bump: a peer that predates it sends no
                    // `account_id` and its rows are the no-account bucket, which
                    // is exactly what `''` means - a totals-correct row missing
                    // one breakdown, never a row read as something else.
                    field_string_or(operation, "account_id", "")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM model_metrics_rollup WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated `model_pricing` row. `updated_at` is node-local and
/// preserved on UPSERT (omitted from both the INSERT column list and the conflict
/// update). Mirrors `apply_token_quota`.
fn apply_model_pricing(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO model_pricing \
                 (id, org_id, model_id, prompt_per_1k, completion_per_1k, audio_per_min, image_each, \
                  embedding_per_1k) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(id) DO UPDATE SET \
                 org_id = excluded.org_id, model_id = excluded.model_id, \
                 prompt_per_1k = excluded.prompt_per_1k, \
                 completion_per_1k = excluded.completion_per_1k, \
                 audio_per_min = excluded.audio_per_min, image_each = excluded.image_each, \
                 embedding_per_1k = excluded.embedding_per_1k",
                rusqlite::params![
                    id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "model_id")?,
                    field_f64_or(operation, "prompt_per_1k", 0.0)?,
                    field_f64_or(operation, "completion_per_1k", 0.0)?,
                    field_f64_or(operation, "audio_per_min", 0.0)?,
                    field_f64_or(operation, "image_each", 0.0)?,
                    field_f64_or(operation, "embedding_per_1k", 0.0)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM model_pricing WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Outcome of applying an operation its author may have no title to.
/// `authorized` is false when it was refused for that, so a refused write does
/// not advance the row's position in the LWW order.
#[derive(Debug)]
struct AppliedRow {
    rows: usize,
    authorized: bool,
}

impl AppliedRow {
    const REFUSED: Self = Self {
        rows: 0,
        authorized: false,
    };
}

/// Aliases are keyed by name; the local integer `id` is kept on conflict
/// because owner, visibility and consumer rows hang off it. Addon-owned
/// aliases belong to this node's install of that addon, and platform aliases
/// are recreated by the seed, so neither can be written over or deleted by a
/// peer. The sender validated the chain rules inside its own transaction; the
/// receiver does not repeat them.
fn apply_model_alias(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<AppliedRow> {
    let alias = &operation.body.resource_id;
    if alias.trim().is_empty() {
        return Ok(AppliedRow::REFUSED);
    }
    let replicates = crate::db::repository::model_alias_replicates(tx, alias)
        .map_err(|e| store_error("model alias owner", e))?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            if !replicates {
                return Ok(AppliedRow::REFUSED);
            }
            let rows = tx
                .execute(
                    "INSERT INTO model_aliases \
                     (alias, target_model, is_active, fallback_targets, strategy) \
                     VALUES (?1, ?2, ?3, ?4, ?5) \
                     ON CONFLICT(alias) DO UPDATE SET \
                     target_model = excluded.target_model, is_active = excluded.is_active, \
                     fallback_targets = excluded.fallback_targets, strategy = excluded.strategy",
                    rusqlite::params![
                        alias,
                        field_string(operation, "target_model")?,
                        field_bool_or(operation, "is_active", true)?,
                        field_optional_string(operation, "fallback_targets")?,
                        field_optional_string(operation, "strategy")?,
                    ],
                )
                .map_err(sql_error)?;
            Ok(AppliedRow {
                rows,
                authorized: true,
            })
        }
        ActionType::Delete => {
            if !replicates || crate::db::seed::is_platform_seeded_alias(alias) {
                return Ok(AppliedRow::REFUSED);
            }
            let rows = tx
                .execute(
                    "DELETE FROM model_aliases WHERE alias = ?1",
                    rusqlite::params![alias],
                )
                .map_err(sql_error)?;
            Ok(AppliedRow {
                rows,
                authorized: true,
            })
        }
    }
}

/// Captures carry the full row (name, pipeline_json, is_default), so Insert and
/// Update are the same upsert. Timestamps are node-local (unix seconds), like
/// the `flows` materializer's `datetime('now')`.
fn apply_camera_cv_pipeline(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let pipeline_json = field_string(operation, "pipeline_json")?;
            // A malformed replicated pipeline must not land in the table the
            // engine reads from - skip the write (the sender's local validator
            // should have rejected it; a bad payload here means a buggy or
            // hostile peer). Alias existence is deliberately NOT checked:
            // `model_aliases` rows may replicate after the pipeline does.
            // The schema lives in `camera_ingest`, so a build without camera ingest
            // cannot validate it - and does not need to: nothing here runs the
            // pipeline, the row is inert. It is still written so the ledger
            // converges, and every node that does run cameras validates its own copy.
            #[cfg(feature = "camera")]
            {
                let structurally_valid = serde_json::from_str::<
                    crate::services::camera_ingest::cv_pipeline::CvPipeline,
                >(&pipeline_json)
                .map_err(|e| e.to_string())
                .and_then(|p| {
                    crate::services::camera_ingest::cv_pipeline::validate(&p)
                        .map_err(|e| e.to_string())
                });
                if let Err(err) = structurally_valid {
                    tracing::warn!(
                        "core sync: skipping invalid camera cv pipeline '{}' from node '{}': {}",
                        id,
                        operation.body.actor_node_id,
                        err
                    );
                    return Ok(0);
                }
            }
            // The default flag is seed-owned: only the fixed seed row may carry
            // is_default=1 (the partial unique index enforces at most one).
            // Any other replicated row is forced to 0 so two nodes can never
            // converge into a constraint violation.
            let is_default = id == crate::db::seed::CAMERA_CV_PIPELINE_ID
                && field_bool_or(operation, "is_default", false)?;
            // Pre-org-scope senders omit org_id - default them into the
            // single default org, matching the v110 column default.
            let org_id =
                field_string_or(operation, "org_id", crate::services::org::DEFAULT_ORG_ID)?;
            tx.execute(
                "INSERT INTO camera_cv_pipelines \
                 (id, name, pipeline_json, is_default, org_id, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, CAST(strftime('%s','now') AS INTEGER), \
                 CAST(strftime('%s','now') AS INTEGER)) \
                 ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, pipeline_json = excluded.pipeline_json, \
                 is_default = excluded.is_default, org_id = excluded.org_id, \
                 updated_at = CAST(strftime('%s','now') AS INTEGER)",
                rusqlite::params![
                    id,
                    field_string(operation, "name")?,
                    pipeline_json,
                    is_default,
                    org_id,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => {
            // A replicated delete must win mesh-wide, but local cameras may
            // still point at the row - clear those references explicitly
            // (they fall back to the default pipeline) instead of leaving
            // dangling ids behind.
            let referencing: Vec<String> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT camera_id FROM cameras \
                         WHERE cv_pipeline_id = ?1 AND removed_at IS NULL",
                    )
                    .map_err(sql_error)?;
                let rows = stmt
                    .query_map(rusqlite::params![id], |r| r.get::<_, String>(0))
                    .map_err(sql_error)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(sql_error)?;
                rows
            };
            if !referencing.is_empty() {
                tracing::warn!(
                    "core sync: pipeline '{}' deleted by node '{}' while assigned to cameras [{}] - clearing to default",
                    id,
                    operation.body.actor_node_id,
                    referencing.join(", ")
                );
                tx.execute(
                    "UPDATE cameras SET cv_pipeline_id = NULL WHERE cv_pipeline_id = ?1",
                    rusqlite::params![id],
                )
                .map_err(sql_error)?;
            }
            tx.execute(
                "DELETE FROM camera_cv_pipelines WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error)
        }
    }
}

/// Apply a replicated `vision_models` row. Only the row METADATA replicates -
/// the ONNX file stays on the node that published it, and the local `onnx-cv`
/// service reconciler skips rows whose file is absent, so a metadata-only node
/// never advertises a model it cannot serve. Structural validation reuses the
/// exact checks local registration enforces (bad op/contract, path-traversing
/// file_name, malformed JSON) so a hostile peer cannot land a poisoned row.
fn apply_vision_model(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let model_name = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let op = field_string(operation, "op")?;
            let file_name = field_string(operation, "file_name")?;
            let sha256 = field_string(operation, "sha256")?;
            let classes_json = field_string_or(operation, "classes_json", "[]")?;
            let preprocess_json = field_string_or(operation, "preprocess_json", "{}")?;
            let output_contract = field_string(operation, "output_contract")?;
            let source = field_string(operation, "source")?;
            let default_threshold = match operation.body.changed_fields.get("default_threshold") {
                Some(FieldValue::Decimal(v)) => v.parse::<f64>().ok(),
                Some(FieldValue::I64(v)) => Some(*v as f64),
                Some(FieldValue::U64(v)) => Some(*v as f64),
                _ => None,
            };
            let org_id =
                field_string_or(operation, "org_id", crate::services::org::DEFAULT_ORG_ID)?;
            let project_id = field_optional_string(operation, "project_id")?;
            let source_model_id = field_optional_string(operation, "source_model_id")?;
            if let Err(err) = crate::db::repository::validate_vision_model_fields(
                model_name,
                &op,
                &file_name,
                &sha256,
                &classes_json,
                &preprocess_json,
                &output_contract,
                &source,
            ) {
                tracing::warn!(
                    "core sync: skipping invalid vision model '{}' from node '{}': {}",
                    model_name,
                    operation.body.actor_node_id,
                    err
                );
                return Ok(0);
            }
            // Org-guarded upsert (mirror of the local `register_vision_model`):
            // `model_name` is the PK, so a replicated row from ANOTHER org must
            // not overwrite an existing row - 0 changed rows means a cross-org
            // name collision, which we log and skip instead of hijacking.
            let changed = tx
                .execute(
                    "INSERT INTO vision_models \
                     (model_name, op, file_name, sha256, classes_json, preprocess_json, \
                      output_contract, source, default_threshold, org_id, project_id, \
                      source_model_id, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, \
                     CAST(strftime('%s','now') AS INTEGER), CAST(strftime('%s','now') AS INTEGER)) \
                     ON CONFLICT(model_name) DO UPDATE SET \
                     op = excluded.op, file_name = excluded.file_name, sha256 = excluded.sha256, \
                     classes_json = excluded.classes_json, \
                     preprocess_json = excluded.preprocess_json, \
                     output_contract = excluded.output_contract, source = excluded.source, \
                     default_threshold = excluded.default_threshold, \
                     project_id = excluded.project_id, \
                     source_model_id = excluded.source_model_id, \
                     updated_at = CAST(strftime('%s','now') AS INTEGER) \
                     WHERE vision_models.org_id = excluded.org_id",
                    rusqlite::params![
                        model_name,
                        op,
                        file_name,
                        sha256,
                        classes_json,
                        preprocess_json,
                        output_contract,
                        source,
                        default_threshold,
                        org_id,
                        project_id,
                        source_model_id,
                    ],
                )
                .map_err(sql_error)?;
            if changed == 0 {
                tracing::warn!(
                    "core sync: vision model '{}' from node '{}' collides with another org's \
                     row - skipped",
                    model_name,
                    operation.body.actor_node_id
                );
            }
            Ok(changed)
        }
        ActionType::Delete => {
            let org_id =
                field_string_or(operation, "org_id", crate::services::org::DEFAULT_ORG_ID)?;
            tx.execute(
                "DELETE FROM vision_models WHERE model_name = ?1 AND org_id = ?2",
                rusqlite::params![model_name, org_id],
            )
            .map_err(sql_error)
        }
    }
}

// =============================================================================
// Code Studio registry (plan §5.1)
// =============================================================================

/// Every satellite table carries an FK to `code_workspaces`. A satellite row
/// landing before its workspace is a causal-ordering gap, not a conflict, so it
/// stays retryable until the workspace op arrives.
fn require_code_workspace(tx: &rusqlite::Transaction<'_>, workspace_id: &str) -> LedgerResult<()> {
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM code_workspaces WHERE id = ?1",
            rusqlite::params![workspace_id],
            |_| Ok(true),
        )
        .optional()
        .map_err(sql_error)?
        .unwrap_or(false);
    if exists {
        Ok(())
    } else {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "code studio target workspace not found: {workspace_id}"
        )))
    }
}

/// Apply a replicated workspace row. Every local mutation is captured as a
/// full-row Insert, so the Insert arm is the primary path and a replicated edit
/// never depends on UPDATE-after-INSERT ordering.
///
/// `secret_ref` is a HANDLE into the node-local vault, never material (§5.2): on
/// a node that does not hold the secret it resolves to nothing, which is exactly
/// the `secret_missing` answer the plan asks for instead of a silent failure.
fn apply_code_workspace(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO code_workspaces \
                 (id, org_id, owner_user_id, name, slug, node_id, exec_mode, container_image, \
                  egress_enforcement, repo_kind, repo_url, repo_auth_kind, secret_ref, \
                  ssh_host_fingerprint, default_branch, target_branch, autonomy_ceiling, \
                  egress_policy, index_enabled, quota_disk_bytes, quota_sessions, status, \
                  status_detail, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                         ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, datetime('now')) \
                 ON CONFLICT(id) DO UPDATE SET \
                    org_id = excluded.org_id, owner_user_id = excluded.owner_user_id, \
                    name = excluded.name, slug = excluded.slug, node_id = excluded.node_id, \
                    exec_mode = excluded.exec_mode, container_image = excluded.container_image, \
                    egress_enforcement = excluded.egress_enforcement, \
                    repo_kind = excluded.repo_kind, repo_url = excluded.repo_url, \
                    repo_auth_kind = excluded.repo_auth_kind, secret_ref = excluded.secret_ref, \
                    ssh_host_fingerprint = excluded.ssh_host_fingerprint, \
                    default_branch = excluded.default_branch, \
                    target_branch = excluded.target_branch, \
                    autonomy_ceiling = excluded.autonomy_ceiling, \
                    egress_policy = excluded.egress_policy, \
                    index_enabled = excluded.index_enabled, \
                    quota_disk_bytes = excluded.quota_disk_bytes, \
                    quota_sessions = excluded.quota_sessions, status = excluded.status, \
                    status_detail = excluded.status_detail, updated_at = datetime('now')",
                rusqlite::params![
                    id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "owner_user_id")?,
                    field_string(operation, "name")?,
                    field_string(operation, "slug")?,
                    field_string(operation, "node_id")?,
                    field_string(operation, "exec_mode")?,
                    field_optional_string(operation, "container_image")?,
                    field_string(operation, "egress_enforcement")?,
                    field_string(operation, "repo_kind")?,
                    field_optional_string(operation, "repo_url")?,
                    field_optional_string(operation, "repo_auth_kind")?,
                    field_optional_string(operation, "secret_ref")?,
                    field_optional_string(operation, "ssh_host_fingerprint")?,
                    field_optional_string(operation, "default_branch")?,
                    field_optional_string(operation, "target_branch")?,
                    field_string(operation, "autonomy_ceiling")?,
                    field_string(operation, "egress_policy")?,
                    field_bool_or(operation, "index_enabled", false)?,
                    optional_present_i64(operation, "quota_disk_bytes")?,
                    optional_present_i64(operation, "quota_sessions")?,
                    field_string(operation, "status")?,
                    field_optional_string(operation, "status_detail")?,
                    field_string(operation, "created_at")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM code_workspaces WHERE id = ?1",
                rusqlite::params![id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated workspace membership. Identity is (workspace_id, user_id);
/// `added_by` travels because the project mirror recognises its own grants by it
/// (`ps:<project_id>`) and must not revoke a hand-made membership.
fn apply_code_workspace_member(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let workspace_id = field_string(operation, "workspace_id")?;
    let user_id = field_string(operation, "user_id")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            require_code_workspace(tx, &workspace_id)?;
            tx.execute(
                "INSERT INTO code_workspace_members \
                 (workspace_id, user_id, role, added_by, added_at) VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(workspace_id, user_id) DO UPDATE SET \
                    role = excluded.role, added_by = excluded.added_by",
                rusqlite::params![
                    workspace_id,
                    user_id,
                    field_string(operation, "role")?,
                    field_string(operation, "added_by")?,
                    field_string(operation, "added_at")?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM code_workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                rusqlite::params![workspace_id, user_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated creator grant. It carries no FK, so it can land before any
/// workspace exists - which is the point: the right to CREATE one must reach a
/// node that holds nothing yet.
fn apply_code_workspace_creator_grant(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let org_id = field_string(operation, "org_id")?;
    let user_id = field_string(operation, "user_id")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO code_workspace_creator_grants \
                 (org_id, user_id, granted_by, created_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(org_id, user_id) DO UPDATE SET granted_by = excluded.granted_by",
                rusqlite::params![
                    org_id,
                    user_id,
                    field_string(operation, "granted_by")?,
                    field_string(operation, "created_at")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM code_workspace_creator_grants WHERE org_id = ?1 AND user_id = ?2",
                rusqlite::params![org_id, user_id],
            )
            .map_err(sql_error),
    }
}

fn apply_code_workspace_project_link(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let workspace_id = field_string(operation, "workspace_id")?;
    let project_id = field_string(operation, "project_id")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            require_code_workspace(tx, &workspace_id)?;
            tx.execute(
                "INSERT INTO code_workspace_project_links \
                 (workspace_id, project_id, linked_by, created_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(workspace_id, project_id) DO UPDATE SET \
                    linked_by = excluded.linked_by",
                rusqlite::params![
                    workspace_id,
                    project_id,
                    field_string(operation, "linked_by")?,
                    field_string(operation, "created_at")?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM code_workspace_project_links \
                 WHERE workspace_id = ?1 AND project_id = ?2",
                rusqlite::params![workspace_id, project_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated standing capability grant. The local `id` is left to the
/// receiver's AUTOINCREMENT and never travels - identity is the UNIQUE triple
/// (workspace_id, capability, pattern), so the same grant converges to one row
/// on every node instead of colliding with a foreign rowid.
fn apply_code_workspace_allowlist(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let workspace_id = field_string(operation, "workspace_id")?;
    let capability = field_string(operation, "capability")?;
    let pattern = field_string(operation, "pattern")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            require_code_workspace(tx, &workspace_id)?;
            tx.execute(
                "INSERT INTO code_workspace_allowlist \
                 (workspace_id, capability, pattern, created_by, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(workspace_id, capability, pattern) DO UPDATE SET \
                    created_by = excluded.created_by",
                rusqlite::params![
                    workspace_id,
                    capability,
                    pattern,
                    field_string(operation, "created_by")?,
                    field_string(operation, "created_at")?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM code_workspace_allowlist \
                 WHERE workspace_id = ?1 AND capability = ?2 AND pattern = ?3",
                rusqlite::params![workspace_id, capability, pattern],
            )
            .map_err(sql_error),
    }
}

/// SUM/tentabus/DECYZJE-2026-09-22.md, `R4-9e-ledger-leak`: "full isolation -
/// a node materializes only the metadata of the TentaBus instances it
/// hosts." Every `apply_bus_*` function below calls this FIRST, on the
/// `row.instance_id`/`incoming.instance_id` its own payload names, and
/// returns `Ok(0)` (the same "accept the op, write nothing" shape
/// `apply_core_operation`'s own stale-HLC skip above already uses) when it
/// is `false` - the op is still acked/consumed normally, so replication
/// bookkeeping never retries it forever, but no row for a SIBLING node's
/// instance is ever written here.
///
/// SELF-AUTHORED OPS ALWAYS PASS, before the catalog check below is even
/// read: `bus::replication::assignment::AssignmentStore::propose`
/// deliberately materializes the author's OWN op locally at mint time
/// (`sync::runtime::apply_core_operation_locally`'s doc - "LOCAL
/// MATERIALIZATION AT MINT TIME", the fix for a measured ~40s leadership
/// regression) via this SAME `apply_core_operation` entry point a peer's
/// inbound op also goes through. At THAT instant a brand-new instance's
/// `addons` catalog row may not exist yet - a topic being created IS this
/// node hosting the instance, whether or not a separate install record has
/// caught up - so gating a node's own freshly-minted op on that catalog
/// row would make the very first write of a new instance vanish. A peer
/// cannot forge this bypass: `actor_node_id` is set by the authoring node
/// and is covered by the op's signature (`validate_integrity`), so a
/// SIBLING node's op still carries the SIBLING's id here, never ours.
///
/// "Hosts" (for a REMOTE-authored op) means an `addons` row exists for
/// `(package_id = "tentabus", addon_id = instance_id)` - installed,
/// REGARDLESS of enabled/disabled: a disabled instance (`disable_semantics
/// = "drain"`) still needs its own local data to keep draining, so gating
/// on `is_enabled` too would delete a live instance's data out from under
/// it the moment an operator disables it. An instance never installed on
/// this node at all has no such row - that is exactly the sibling-node
/// case this rung closes. Reads through the SAME transaction the caller is
/// about to write into (rather than a fresh `DbPool` connection), so the
/// check observes this transaction's own prior writes and stays inside the
/// one all-or-nothing commit boundary every other guard in this file
/// already uses.
///
/// Nothing of a deleted organization comes back either: an operation written
/// where the delete was not known yet, or a late one, is taken and writes
/// nothing. A delete still applies.
fn bus_row_belongs_here(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
    instance_id: &str,
    org_id: &str,
) -> LedgerResult<bool> {
    if operation.body.action != ActionType::Delete
        && crate::db::repository::erasures::org_is_deleted_tx(tx, org_id).map_err(sql_error)?
    {
        return Ok(false);
    }
    if crate::sync::runtime::local_node_id().as_deref()
        == Some(operation.body.actor_node_id.as_str())
    {
        return Ok(true);
    }
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2)",
        rusqlite::params![crate::bus::instance::BusInstanceId::PACKAGE_ID, instance_id],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

/// Materializes a replicated `core.bus_topic` op into `bus_topics`
/// (migration v141; M2 makes this table ledger-tracked, K-M2-4). Payload
/// shape: unlike every `apply_*` function above (one `FieldValue` per
/// column), the WHOLE row travels as a single JSON-encoded field,
/// `changed_fields["row_json"]` - the serialized `DbBusTopic`
/// (`db/repository.rs`, which derives `Serialize`/`Deserialize`
/// specifically for this). Chosen deliberately for this resource:
/// `DbBusTopic` has 23 columns, every write replaces the row wholesale (no
/// per-field partial-update semantics to preserve), and the capture side
/// (`bus::mod::create_topic`/`update_topic`, wave 2 agent S) already has a
/// complete `DbBusTopic` in hand before writing it locally - re-flattening
/// it into 23 individual `FieldValue`s would be pure busywork with no
/// correctness benefit this resource actually needs. The producer is
/// `db::repository::publish_bus_topic_capture`, called by every local
/// `bus_topics` writer (create, update - including the startup legacy-DLQ
/// durability sweep - delete, and the `__dlq.*` auto-create).
fn apply_bus_topic(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let row_json = field_string(operation, "row_json")?;
    let mut row: crate::db::repository::DbBusTopic = serde_json::from_str(&row_json)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid bus_topic payload: {e}")))?;
    if !bus_row_belongs_here(tx, operation, &row.instance_id, &row.org_id)? {
        return Ok(0);
    }
    // Defensive: the op's own resource_id must match the composite key
    // embedded in the payload (mirrors `apply_resource_permission`'s
    // `expected_id` check) so a malformed/mismatched payload cannot land
    // under a DIFFERENT topic's ledger slot than the one it claims to be.
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &row.instance_id,
        &row.org_id,
        &row.name,
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "bus_topic composite id mismatch: body={}, payload={}",
            operation.body.resource_id, expected_id
        )));
    }
    // Z12 needs no check here, and adding one would be dead code: an op whose
    // `body.environment` is not this node's is rejected at LEDGER ADMISSION,
    // before any materializer runs (`sync/ledger/fjall_store.rs`'s two
    // `operation.body.environment != local_environment` gates, pinned by
    // `inbox_rejects_operation_from_other_environment`). That fence is
    // generic - it covers `core.bus_topic` exactly as it covers every other
    // core resource - so the row this function writes is always an
    // same-environment row, and `row.environment` is the environment being
    // recorded rather than a second thing to verify against.
    //
    // C7: `delivery = 'fire_and_forget'` is refused at the local admin
    // boundary (`bus::topics::reject_fire_and_forget`) because nothing in
    // this build implements the mode - every topic is served at-least-once
    // whatever the column says. Replication is the same trust boundary: the
    // upsert below writes the payload's `delivery` verbatim, so without this
    // a peer on an older build would still land the value on this node.
    // Coerced rather than rejected deliberately - the field drives no
    // runtime behaviour here, so dropping a whole synced topic over it would
    // cost far more than storing the mode this node actually serves. Rows
    // already on disk are untouched (this only rewrites what an INCOMING op
    // persists) and `DeliveryMode::parse` still accepts the old string, so
    // such a row keeps loading.
    if row.delivery == crate::bus::topics::DeliveryMode::FireAndForget.as_str() {
        tracing::warn!(
            "core sync: bus topic '{}/{}' from node '{}' asks for \
             delivery=fire_and_forget, which this build does not implement - \
             storing at_least_once instead",
            row.org_id,
            row.name,
            operation.body.actor_node_id
        );
        row.delivery = crate::bus::topics::DeliveryMode::AtLeastOnce
            .as_str()
            .to_string();
    }
    // The description is shown as is and must pass the local validation of
    // the next update made here, so an over-long or control-character-bearing
    // one (a peer on another build) is cut to what this build accepts
    // instead of being stored verbatim. `None` (a peer from before the
    // column) keeps the stored one.
    if let Some(description) = row.description.as_mut() {
        let clean = crate::bus::topics::sanitize_description(description);
        if clean != *description {
            tracing::warn!(
                "core sync: bus topic '{}/{}' from node '{}' carries a description this \
                 build does not accept - storing it shortened / without control characters",
                row.org_id,
                row.name,
                operation.body.actor_node_id
            );
            *description = clean;
        }
    }
    // A guarantee this build does not know (a peer on a later build) would
    // break the column's check: the stored one is kept, as for a peer on a
    // build before the column (`None`).
    if row
        .ack_guarantee
        .as_deref()
        .is_some_and(|g| crate::bus::topics::AckGuarantee::parse(g).is_none())
    {
        tracing::warn!(
            "core sync: bus topic '{}/{}' from node '{}' names an acknowledgement guarantee \
             this build does not know - keeping the stored one",
            row.org_id,
            row.name,
            operation.body.actor_node_id
        );
        row.ack_guarantee = None;
    }
    // A row from a peer on a build before topic incarnations carries no
    // generation (`0` by serde default). That says nothing about which
    // incarnation it updates, so it keeps the one this node already holds
    // instead of resetting it and orphaning every current placement.
    let held = match topic_incarnation(tx, &row.instance_id, &row.org_id, &row.name)? {
        TopicIncarnation::Current(current) => Some(current),
        _ => None,
    };
    if row.generation == 0 {
        if let Some(current) = held {
            row.generation = current;
        }
    }
    if operation.body.action != ActionType::Delete {
        if let Some(source) = row.name.strip_prefix(crate::bus::dlq::DLQ_TOPIC_PREFIX) {
            if !dead_letter_topic_has_its_source(tx, &row, source)? {
                return Ok(0);
            }
        }
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO bus_topics \
                 (instance_id, org_id, name, partitions, retention_ms, retention_bytes, \
                  cleanup_policy, delivery, idempotency_key, dedup_window_ms, \
                  max_delivery_attempts, retry_backoff_ms, schema_id, validation, content_type, \
                  replication_factor, acks, durability, max_inline_bytes, compression, \
                  environment, created_at_ms, updated_at_ms, durability_class, generation, \
                  description, created_by, ack_guarantee) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,COALESCE(?26, ''),?27,COALESCE(?28, 'majority')) \
                 ON CONFLICT(instance_id, org_id, name) DO UPDATE SET \
                 created_at_ms = CASE WHEN generation = excluded.generation \
                                 THEN created_at_ms ELSE excluded.created_at_ms END, \
                 created_by = CASE WHEN generation = excluded.generation \
                              THEN COALESCE(created_by, excluded.created_by) \
                              ELSE excluded.created_by END, \
                 description = COALESCE(?26, bus_topics.description), \
                 ack_guarantee = CASE WHEN ?28 IS NOT NULL THEN ?28 \
                                 WHEN generation = excluded.generation THEN bus_topics.ack_guarantee \
                                 ELSE 'majority' END, \
                 generation = excluded.generation, \
                 partitions = excluded.partitions, retention_ms = excluded.retention_ms, \
                 retention_bytes = excluded.retention_bytes, cleanup_policy = excluded.cleanup_policy, \
                 delivery = excluded.delivery, idempotency_key = excluded.idempotency_key, \
                 dedup_window_ms = excluded.dedup_window_ms, \
                 max_delivery_attempts = excluded.max_delivery_attempts, \
                 retry_backoff_ms = excluded.retry_backoff_ms, schema_id = excluded.schema_id, \
                 validation = excluded.validation, content_type = excluded.content_type, \
                 replication_factor = excluded.replication_factor, acks = excluded.acks, \
                 durability = excluded.durability, max_inline_bytes = excluded.max_inline_bytes, \
                 compression = excluded.compression, environment = excluded.environment, \
                 updated_at_ms = excluded.updated_at_ms, durability_class = excluded.durability_class",
                rusqlite::params![
                    row.instance_id,
                    row.org_id,
                    row.name,
                    row.partitions,
                    row.retention_ms,
                    row.retention_bytes,
                    row.cleanup_policy,
                    row.delivery,
                    row.idempotency_key,
                    row.dedup_window_ms,
                    row.max_delivery_attempts,
                    row.retry_backoff_ms,
                    row.schema_id,
                    row.validation,
                    row.content_type,
                    row.replication_factor,
                    row.acks,
                    row.durability,
                    row.max_inline_bytes,
                    row.compression,
                    row.environment,
                    row.created_at_ms,
                    row.updated_at_ms,
                    row.durability_class,
                    row.generation as i64,
                    row.description,
                    row.created_by,
                    row.ack_guarantee,
                ],
            )
            .map_err(sql_error)
            .and_then(|rows| {
                // A newer incarnation that replaced the row without this node
                // having applied the delete in between: the old incarnation's
                // placements must not outlive it here either.
                drop_placements_of_other_incarnations(tx, &row)?;
                // Same for its rules and its dead letters: whatever this node
                // holds under the name from before this incarnation - the old
                // incarnation's, whether or not this node ever held that
                // incarnation's row or applied its delete.
                if row.generation != 0 && held != Some(row.generation) {
                    let created = generation_instant(row.generation);
                    drop_topic_rules_written_before(tx, &row, &created)?;
                    drop_dead_letter_topic(
                        tx,
                        &row,
                        Some(row.generation),
                        created.wall_time_ms,
                    )?;
                    // And its data: the delete of the held incarnation will
                    // find this row and win nothing here any more.
                    if let Some(replaced) = held {
                        crate::db::repository::erasures::topic_erasure_mark_tx(
                            tx,
                            &row.instance_id,
                            &row.org_id,
                            &row.name,
                            replaced,
                            created.wall_time_ms,
                        )
                        .map_err(sql_error)?;
                    }
                }
                Ok(rows)
            }),
        ActionType::Delete => {
            // The tombstone names the generation actually removed here, or
            // the op's own if later - the op's may be `0` (a peer from before
            // incarnations, already read as the held one above) or name an
            // incarnation this node never held.
            let removed: Option<i64> = tx
                .query_row(
                    "SELECT generation FROM bus_topics \
                     WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
                    rusqlite::params![row.instance_id, row.org_id, row.name],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            let deleted = tx
                .execute(
                    "DELETE FROM bus_topics WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
                    rusqlite::params![row.instance_id, row.org_id, row.name],
                )
                .map_err(sql_error)?;
            // At least the generation the op concerns: a delete of a newer
            // incarnation than the one held here also closes the order for
            // everything up to that incarnation - recorded as the older one
            // it happened to remove, the newer one's own late insert would
            // bring it back on this node alone.
            let removed = removed
                .map(|g| (g as u64).max(row.generation))
                .unwrap_or(row.generation);
            // An op of a build that does not say when the topic was deleted was
            // written down at about that instant.
            let deleted_at_ms = match operation
                .body
                .changed_fields
                .get(crate::db::repository::TOPIC_DELETED_AT_FIELD)
            {
                Some(FieldValue::I64(at)) => *at,
                _ => operation.body.hlc_timestamp.wall_time_ms,
            };
            record_bus_topic_tombstone(
                tx,
                &row.instance_id,
                &row.org_id,
                &row.name,
                removed,
                deleted_at_ms,
            )?;
            // The deleted incarnation's placements go with it. Left behind,
            // they kept electing leaders for a topic that no longer existed.
            // The delete itself stays in the LWW order through
            // `core_resource_versions`, which is what a late placement of the
            // deleted incarnation is judged against
            // (`apply_bus_partition_assignment`).
            tx.execute(
                "DELETE FROM bus_partition_assignments \
                 WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3",
                rusqlite::params![row.instance_id, row.org_id, row.name],
            )
            .map_err(sql_error)?;
            drop_topic_rules_written_before(tx, &row, &operation.body.hlc_timestamp)?;
            drop_dead_letter_topic(tx, &row, None, deleted_at_ms)?;
            Ok(deleted)
        }
    }
}

/// Drops the access entries and data-hiding rules of `topic` whose last write
/// is ordered before `boundary` - the instant its incarnation ended (the
/// topic's Delete) or the instant a newer incarnation began (its creation,
/// when this node replaces one incarnation's row with the next without ever
/// applying the delete in between). The deleting node already replicates one
/// Delete per row it held; this covers rows only THIS node had, which no
/// peer's Delete names - left behind they would apply to the next topic
/// created under the name.
///
/// Neither table is keyed by incarnation, so HLC is the only order they have
/// against the topic: a row whose last write is ordered after `boundary` was
/// written by a node that had already seen it - a rule of a newer incarnation
/// - and is kept. A row with no recorded version predates versioning and
/// belongs to the incarnation that ended.
fn drop_topic_rules_written_before(
    tx: &rusqlite::Transaction<'_>,
    topic: &crate::db::repository::DbBusTopic,
    boundary: &HybridLogicalTimestamp,
) -> LedgerResult<()> {
    let policy_type = crate::sync::core_registry::descriptor_for_kind(
        CoreSyncResourceKind::BusFieldPolicy,
    )
    .resource_type;
    let policies: Vec<(String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT subject_type, subject_id, direction FROM bus_field_policies \
                 WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(
                rusqlite::params![topic.instance_id, topic.org_id, topic.name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        rows
    };
    for (subject_type, subject_id, direction) in policies {
        let id = crate::sync::resource_id::composite_resource_id(&[
            &topic.instance_id,
            &topic.org_id,
            &topic.name,
            &subject_type,
            &subject_id,
            &direction,
        ]);
        if !incoming_hlc_wins(tx, policy_type, &id, boundary)? {
            continue;
        }
        tx.execute(
            "DELETE FROM bus_field_policies WHERE instance_id = ?1 AND org_id = ?2 \
             AND topic = ?3 AND subject_type = ?4 AND subject_id = ?5 AND direction = ?6",
            rusqlite::params![
                topic.instance_id,
                topic.org_id,
                topic.name,
                subject_type,
                subject_id,
                direction
            ],
        )
        .map_err(sql_error)?;
    }

    let acl_type = crate::sync::core_registry::descriptor_for_kind(
        CoreSyncResourceKind::ResourcePermission,
    )
    .resource_type;
    let acl_resource_id = crate::services::bus_authorizer::topic_acl_resource_id(
        &topic.instance_id,
        &topic.org_id,
        &topic.name,
    );
    let entries: Vec<(String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT subject_type, subject_id, action FROM resource_permissions \
                 WHERE resource_type = 'topic' AND resource_id = ?1",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(rusqlite::params![acl_resource_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(sql_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_error)?;
        rows
    };
    for (subject_type, subject_id, action) in entries {
        let id = if action == "*" {
            crate::sync::resource_id::composite_resource_id(&[
                "topic",
                &acl_resource_id,
                &subject_type,
                &subject_id,
            ])
        } else {
            crate::sync::resource_id::composite_resource_id(&[
                "topic",
                &acl_resource_id,
                &subject_type,
                &subject_id,
                &action,
            ])
        };
        if !incoming_hlc_wins(tx, acl_type, &id, boundary)? {
            continue;
        }
        tx.execute(
            "DELETE FROM resource_permissions WHERE resource_type = 'topic' AND resource_id = ?1 \
             AND subject_type = ?2 AND subject_id = ?3 AND action = ?4",
            rusqlite::params![acl_resource_id, subject_type, subject_id, action],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

/// Whether a replicated dead-letter topic `dlq` may be written here: only
/// beside the source incarnation it was created for. A DLQ is created on a
/// node that holds its source (`topics::create_internal_topic`), so its
/// generation is later than that source's creation:
/// - the source is here and not newer than the DLQ: write it;
/// - the source here is a newer incarnation: the DLQ is the old one's - drop;
/// - the source was deleted here: a DLQ created before that delete is the
///   deleted topic's (drop); a later one belongs to a re-creation whose own
///   op is still in flight (defer), as is a DLQ whose source has not arrived.
///   A deferral is retried like any out-of-order op; one whose source never
///   comes (a DLQ created concurrently with its source's delete, stamped
///   after it) ends as a terminal conflict after the inbox's retry limit
///   (`sync::runtime::MAX_INBOX_DEFER_ATTEMPTS`) and is never written.
///
/// Without this a node that had not yet applied the source's delete could
/// create the DLQ of a topic that is gone, and every other node would keep it.
fn dead_letter_topic_has_its_source(
    tx: &rusqlite::Transaction<'_>,
    dlq: &crate::db::repository::DbBusTopic,
    source: &str,
) -> LedgerResult<bool> {
    let defer = || {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "bus dead-letter topic before its source: {}/{}/{} (generation {})",
            dlq.instance_id, dlq.org_id, dlq.name, dlq.generation
        )))
    };
    match topic_incarnation(tx, &dlq.instance_id, &dlq.org_id, source)? {
        TopicIncarnation::Current(g) => Ok(g == 0 || dlq.generation == 0 || dlq.generation >= g),
        TopicIncarnation::Deleted(_) => {
            let ended = topic_ended_at(tx, &dlq.instance_id, &dlq.org_id, source)?;
            if dlq.generation < ended {
                Ok(false)
            } else {
                defer()
            }
        }
        TopicIncarnation::Unknown => defer(),
    }
}

/// Removes `source`'s dead-letter topic from this node when `source` is
/// deleted (`below = None`) or replaced by the incarnation `below` (only a
/// DLQ older than it goes), with its tombstone and placements - the same
/// removal the deleting node replicates, for a DLQ this node may have created
/// itself before the delete reached it.
fn drop_dead_letter_topic(
    tx: &rusqlite::Transaction<'_>,
    source: &crate::db::repository::DbBusTopic,
    below: Option<u64>,
    deleted_at_ms: i64,
) -> LedgerResult<()> {
    if source.name.starts_with(crate::bus::dlq::DLQ_TOPIC_PREFIX) {
        return Ok(());
    }
    let name = crate::bus::dlq::dlq_topic_name(&source.name);
    let generation: Option<i64> = tx
        .query_row(
            "SELECT generation FROM bus_topics \
             WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
            rusqlite::params![source.instance_id, source.org_id, name],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    let Some(generation) = generation.map(|g| g as u64) else {
        return Ok(());
    };
    if below.is_some_and(|b| generation >= b) {
        return Ok(());
    }
    tx.execute(
        "DELETE FROM bus_topics WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
        rusqlite::params![source.instance_id, source.org_id, name],
    )
    .map_err(sql_error)?;
    record_bus_topic_tombstone(
        tx,
        &source.instance_id,
        &source.org_id,
        &name,
        generation,
        deleted_at_ms,
    )?;
    tx.execute(
        "DELETE FROM bus_partition_assignments \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3",
        rusqlite::params![source.instance_id, source.org_id, name],
    )
    .map_err(sql_error)?;
    Ok(())
}

/// The HLC instant a topic generation was packed from
/// (`repository::bus_topic_generation_at`), with no node: any write stamped
/// at that very instant counts as not before it.
fn generation_instant(generation: u64) -> HybridLogicalTimestamp {
    HybridLogicalTimestamp {
        wall_time_ms: (generation >> 16) as i64,
        logical: (generation & 0xFFFF) as u32,
        node_id: String::new(),
    }
}

/// Where a deleted topic's order ends, on the generation scale: the later of
/// the generation its delete removed and the instant of that delete (the
/// topic's slot in `core_resource_versions`, `0` when none is recorded).
fn topic_ended_at(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    org_id: &str,
    topic: &str,
) -> LedgerResult<u64> {
    let removed: Option<i64> = tx
        .query_row(
            "SELECT generation FROM bus_topic_tombstones \
             WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
            rusqlite::params![instance_id, org_id, topic],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    let descriptor =
        crate::sync::core_registry::descriptor_for_kind(CoreSyncResourceKind::BusTopic);
    let resource_id =
        crate::sync::resource_id::composite_resource_id(&[instance_id, org_id, topic]);
    let deleted_at: Option<(i64, i64)> = tx
        .query_row(
            "SELECT hlc_wall, hlc_logical FROM core_resource_versions \
             WHERE resource_type = ?1 AND resource_id = ?2",
            rusqlite::params![descriptor.resource_type, resource_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    let deleted_at = deleted_at.map_or(0, |(wall, logical)| {
        crate::db::repository::bus_topic_generation_at(&HybridLogicalTimestamp {
            wall_time_ms: wall,
            logical: logical as u32,
            node_id: String::new(),
        })
    });
    Ok((removed.unwrap_or(0).max(0) as u64).max(deleted_at))
}

/// Whether a write to one of a topic's rules (an access entry or a
/// data-hiding rule), stamped `hlc`, is older than the incarnation this node
/// holds for the topic - older than the current incarnation's creation, or
/// older than the Delete that removed the name. Such a write concerns a topic
/// that no longer exists, and applying it would hand its rule to whatever
/// topic holds the name now. `false` when nothing about the topic has reached
/// this node yet, and for a topic from before incarnations (generation `0`):
/// neither gives an order to judge by.
///
/// Judging against the CURRENT incarnation's creation is sound because a rule
/// is written only on a node that holds its topic (`acl_set_v1`,
/// `field_policies::set_policy`), and holding an incarnation means having
/// folded its creation into the clock - a rule of that incarnation is always
/// stamped after it. A rule stamped earlier is an older incarnation's, and the
/// node that creates a topic drops such rules too (`bus_topic_create`), so the
/// creator and every receiver end with the same rules whatever the order of
/// delivery (the insert side of the same order: `apply_bus_topic`).
fn topic_rule_write_is_stale(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    hlc: &HybridLogicalTimestamp,
) -> LedgerResult<bool> {
    let boundary = match topic_incarnation(tx, instance_id, org_id, topic)? {
        TopicIncarnation::Current(generation) => generation,
        TopicIncarnation::Deleted(_) => topic_ended_at(tx, instance_id, org_id, topic)?,
        TopicIncarnation::Unknown => 0,
    };
    Ok(crate::db::repository::bus_topic_generation_at(hlc) < boundary)
}

/// The order `core.bus_topic` ops are applied in: by topic incarnation
/// first, and by HLC only within one incarnation. Plain HLC order let a
/// concurrent edit of a deleted incarnation, stamped after the re-creation,
/// overwrite the new row's generation on the nodes that had the re-creation -
/// dropping its placements, after which the new incarnation's placements
/// were refused there for good - while the node that made the edit kept
/// serving the deleted one.
///
/// One total order for every op, the stored state included: the key is
/// (generation the op concerns, HLC). An insert or update concerns the
/// incarnation it writes, a delete the one it removed; what this node holds
/// is keyed the same way - the row's generation, or the generation its
/// tombstone removed (`TopicIncarnation`), with the HLC of the op that put
/// it there. An op wins iff its key is greater, so every delivery order ends
/// on the op with the greatest key. A row from a build before incarnations
/// (generation `0`) says nothing about which incarnation it concerns, and is
/// judged within the held one.
fn bus_topic_op_wins(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<bool> {
    let row_json = field_string(operation, "row_json")?;
    let row: crate::db::repository::DbBusTopic = serde_json::from_str(&row_json)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid bus_topic payload: {e}")))?;
    let held = match topic_incarnation(tx, &row.instance_id, &row.org_id, &row.name)? {
        TopicIncarnation::Current(generation) | TopicIncarnation::Deleted(generation) => generation,
        TopicIncarnation::Unknown => return Ok(true),
    };
    let incoming = if row.generation == 0 {
        held
    } else {
        row.generation
    };
    match incoming.cmp(&held) {
        std::cmp::Ordering::Greater => Ok(true),
        std::cmp::Ordering::Less => Ok(false),
        std::cmp::Ordering::Equal => incoming_hlc_wins(
            tx,
            &operation.body.resource_type,
            &operation.body.resource_id,
            &operation.body.hlc_timestamp,
        ),
    }
}

/// Up to which incarnation this node recorded the delete of the topic `name`;
/// `None` when it recorded none. Only the record counts for a decision to remove
/// data: the place of the name in the write order (`topic_incarnation`) is there
/// for every topic that was ever written, deleted or not.
pub(crate) fn topic_deleted_through(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    name: &str,
) -> LedgerResult<Option<u64>> {
    let conn = pool
        .read()
        .map_err(|e| SyncLedgerError::Runtime(format!("database lock: {e}")))?;
    let removed: Option<i64> = conn
        .query_row(
            "SELECT generation FROM bus_topic_tombstones \
             WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
            rusqlite::params![instance_id, org_id, name],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    Ok(removed.map(|generation| generation as u64))
}

/// Which generation a delete removed - the stored half of
/// `bus_topic_op_wins`'s order key for a deleted name - and the mark that this
/// node still has to remove the data of it (`bus::erasure`). Every way a topic
/// row goes passes here, so none leaves data nobody removes.
/// Never lowered: once a generation is known removed, an older delete
/// arriving later does not bring its incarnation back into the order.
pub(crate) fn record_bus_topic_tombstone(
    tx: &rusqlite::Connection,
    instance_id: &str,
    org_id: &str,
    name: &str,
    removed_generation: u64,
    deleted_at_ms: i64,
) -> LedgerResult<()> {
    tx.execute(
        "INSERT INTO bus_topic_tombstones (instance_id, org_id, name, generation) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(instance_id, org_id, name) \
         DO UPDATE SET generation = MAX(generation, excluded.generation)",
        rusqlite::params![instance_id, org_id, name, removed_generation as i64],
    )
    .map_err(sql_error)?;
    crate::db::repository::erasures::topic_erasure_mark_tx(
        tx,
        instance_id,
        org_id,
        name,
        removed_generation,
        deleted_at_ms,
    )
    .map_err(sql_error)
}

fn drop_placements_of_other_incarnations(
    tx: &rusqlite::Transaction<'_>,
    row: &crate::db::repository::DbBusTopic,
) -> LedgerResult<()> {
    tx.execute(
        "DELETE FROM bus_partition_assignments \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND topic_generation <> ?4",
        rusqlite::params![row.instance_id, row.org_id, row.name, row.generation as i64],
    )
    .map_err(sql_error)?;
    Ok(())
}

/// Which incarnation of a topic name this node currently holds, as the
/// ledger has ordered it here.
enum TopicIncarnation {
    /// The row exists: its `generation`.
    Current(u64),
    /// No row, but the name has a place in the order - the op that put it
    /// there removed the row: the generation that op removed
    /// (`bus_topic_tombstones`). A delete recorded before that table existed
    /// removed a topic from before incarnations: generation `0`.
    Deleted(u64),
    /// Neither: nothing about the name has reached this node yet.
    Unknown,
}

fn topic_incarnation(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    org_id: &str,
    name: &str,
) -> LedgerResult<TopicIncarnation> {
    let generation: Option<i64> = tx
        .query_row(
            "SELECT generation FROM bus_topics \
             WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
            rusqlite::params![instance_id, org_id, name],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if let Some(generation) = generation {
        return Ok(TopicIncarnation::Current(generation as u64));
    }
    let removed: Option<i64> = tx
        .query_row(
            "SELECT generation FROM bus_topic_tombstones \
             WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
            rusqlite::params![instance_id, org_id, name],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if let Some(removed) = removed {
        return Ok(TopicIncarnation::Deleted(removed as u64));
    }
    let descriptor = crate::sync::core_registry::descriptor_for_kind(
        crate::sync::core_registry::CoreSyncResourceKind::BusTopic,
    );
    let resource_id = crate::sync::resource_id::composite_resource_id(&[instance_id, org_id, name]);
    let version: Option<(i64, i64)> = tx
        .query_row(
            "SELECT hlc_wall, hlc_logical FROM core_resource_versions \
             WHERE resource_type = ?1 AND resource_id = ?2",
            rusqlite::params![descriptor.resource_type, resource_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    Ok(match version {
        Some(_) => TopicIncarnation::Deleted(0),
        None => TopicIncarnation::Unknown,
    })
}

/// Materializes a replicated `core.bus_field_policy` op into
/// `bus_field_policies` (migration v145, SUM/tentabus/POLITYKI-POL.md).
/// Same whole-row-JSON shape and defensive `expected_id` check as
/// `apply_bus_topic` - see that function's doc for the full rationale.
fn apply_bus_field_policy(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let row_json = field_string(operation, "row_json")?;
    let row: crate::db::repository::DbBusFieldPolicy = serde_json::from_str(&row_json)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid bus_field_policy payload: {e}")))?;
    if !bus_row_belongs_here(tx, operation, &row.instance_id, &row.org_id)? {
        return Ok(0);
    }
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &row.instance_id,
        &row.org_id,
        &row.topic,
        &row.subject_type,
        &row.subject_id,
        &row.direction,
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "bus_field_policy composite id mismatch: body={}, payload={}",
            operation.body.resource_id, expected_id
        )));
    }
    if operation.body.action != ActionType::Delete {
        // Every list of a rule is a JSON array of names. A row that stores
        // anything else would make each read of its topic fail (`decode`), so
        // it is refused here, like any other malformed payload.
        for (column, json) in [
            ("fields_json", Some(&row.fields_json)),
            ("required_fields_json", row.required_fields_json.as_ref()),
            ("masked_fields_json", row.masked_fields_json.as_ref()),
            ("hashed_fields_json", row.hashed_fields_json.as_ref()),
        ] {
            if let Some(json) = json {
                if serde_json::from_str::<Vec<String>>(json).is_err() {
                    return Err(SyncLedgerError::Runtime(format!(
                        "invalid bus_field_policy payload: {column} is not a JSON array of names"
                    )));
                }
            }
        }
    }
    if operation.body.action != ActionType::Delete
        && topic_rule_write_is_stale(
            tx,
            &row.instance_id,
            &row.org_id,
            &row.topic,
            &operation.body.hlc_timestamp,
        )?
    {
        return Ok(0);
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO bus_field_policies \
                 (instance_id, org_id, topic, subject_type, subject_id, direction, fields_json, \
                  required_fields_json, created_at_ms, updated_at_ms, masked_fields_json, \
                  hashed_fields_json) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) \
                 ON CONFLICT(instance_id, org_id, topic, subject_type, subject_id, direction) \
                 DO UPDATE SET \
                 fields_json = excluded.fields_json, \
                 required_fields_json = excluded.required_fields_json, \
                 masked_fields_json = excluded.masked_fields_json, \
                 hashed_fields_json = excluded.hashed_fields_json, \
                 updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    row.instance_id,
                    row.org_id,
                    row.topic,
                    row.subject_type,
                    row.subject_id,
                    row.direction,
                    row.fields_json,
                    row.required_fields_json,
                    row.created_at_ms,
                    row.updated_at_ms,
                    row.masked_fields_json,
                    row.hashed_fields_json,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM bus_field_policies WHERE instance_id = ?1 AND org_id = ?2 \
                 AND topic = ?3 AND subject_type = ?4 AND subject_id = ?5 AND direction = ?6",
                rusqlite::params![
                    row.instance_id,
                    row.org_id,
                    row.topic,
                    row.subject_type,
                    row.subject_id,
                    row.direction
                ],
            )
            .map_err(sql_error),
    }
}

/// Materializes a replicated `core.bus_bridge` op into `bus_bridges`
/// (migration v216, SUM/tentabus/PLAN-M5-MOSTKI.md section 13). Whole row as
/// one JSON field, like `core.bus_field_policy`. A node that does not host the
/// instance drops it, so the configuration of a bridge never lands there.
/// The row has no secret field, a payload carrying a secret-like key is
/// refused, `key_uid`, `name`, `kind` and the creation stamp are never
/// overwritten, and a delete takes the bridge's local secrets with it.
fn apply_bus_bridge(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    use crate::db::repository::bus_bridges::DbBusBridge;
    let row_json = field_string(operation, "row_json")?;
    let row: DbBusBridge = serde_json::from_str(&row_json)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid bus_bridge payload: {e}")))?;
    if !bus_row_belongs_here(tx, operation, &row.instance_id, &row.org_id)? {
        return Ok(0);
    }
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &row.instance_id,
        &row.org_id,
        &row.bridge_id,
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "bus_bridge composite id mismatch: body={}, payload={}",
            operation.body.resource_id, expected_id
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            crate::bus::bridge::model::validate_row(&row)
                .map_err(|e| SyncLedgerError::Runtime(format!("invalid bus_bridge payload: {e}")))?;
            let stored_key: Option<String> = tx
                .query_row(
                    "SELECT key_uid FROM bus_bridges \
                     WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
                    rusqlite::params![row.instance_id, row.org_id, row.bridge_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            if stored_key.is_some_and(|key| key != row.key_uid) {
                return Err(SyncLedgerError::Runtime(
                    "bus_bridge payload names another key than the stored bridge".to_string(),
                ));
            }
            tx.execute(
                "INSERT INTO bus_bridges \
                 (instance_id, org_id, bridge_id, name, kind, enabled, environment, \
                  endpoint_json, tls_json, auth_json, limits_json, routes_json, key_uid, \
                  created_by, created_at_ms, updated_at_ms, generation) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17) \
                 ON CONFLICT(instance_id, org_id, bridge_id) DO UPDATE SET \
                 enabled = excluded.enabled, environment = excluded.environment, \
                 endpoint_json = excluded.endpoint_json, tls_json = excluded.tls_json, \
                 auth_json = excluded.auth_json, limits_json = excluded.limits_json, \
                 routes_json = excluded.routes_json, updated_at_ms = excluded.updated_at_ms, \
                 generation = excluded.generation",
                rusqlite::params![
                    row.instance_id,
                    row.org_id,
                    row.bridge_id,
                    row.name,
                    row.kind,
                    row.enabled as i64,
                    row.environment,
                    row.endpoint_json,
                    row.tls_json,
                    row.auth_json,
                    row.limits_json,
                    row.routes_json,
                    row.key_uid,
                    row.created_by,
                    row.created_at_ms,
                    row.updated_at_ms,
                    row.generation,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => {
            tx.execute(
                "DELETE FROM bus_bridge_secrets \
                 WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
                rusqlite::params![row.instance_id, row.org_id, row.bridge_id],
            )
            .map_err(sql_error)?;
            tx.execute(
                "DELETE FROM bus_bridges \
                 WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
                rusqlite::params![row.instance_id, row.org_id, row.bridge_id],
            )
            .map_err(sql_error)
        }
    }
}

/// Materializes a replicated `core.external_service` op. A row of a kind this
/// version does not know is kept as it came and cannot be called.
fn apply_external_service(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    use crate::db::repository::external_services::{remove_tx, upsert_tx, ServiceWithFiles};
    let given: ServiceWithFiles = serde_json::from_str(&field_string(operation, "row_json")?)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid external_service payload: {e}")))?;
    let row = &given.service;
    if row.service_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime("external_service id mismatch".to_string()));
    }
    if operation.body.action != ActionType::Delete
        && crate::db::repository::erasures::org_is_deleted_tx(tx, &row.org_id).map_err(sql_error)?
    {
        return Ok(0);
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => upsert_tx(tx, &given),
        ActionType::Delete => remove_tx(tx, &row.service_id),
    }
    .map(|()| 1)
    .map_err(|e| store_error("external_service apply", e))
}

/// Materializes a replicated `core.scheduled_job` op. A kind of action this
/// version does not know is kept as it came; its runs fail here.
fn apply_scheduled_job(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    use crate::scheduler::store::{apply_tx, remove_tx, ScheduledJob};
    let job: ScheduledJob = serde_json::from_str(&field_string(operation, "row_json")?)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid scheduled_job payload: {e}")))?;
    if job.id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime("scheduled_job id mismatch".to_string()));
    }
    if operation.body.action != ActionType::Delete
        && crate::db::repository::erasures::org_is_deleted_tx(tx, job.org_id()).map_err(sql_error)?
    {
        return Ok(0);
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => apply_tx(tx, &job),
        ActionType::Delete => remove_tx(tx, &job.id),
    }
    .map(|()| 1)
    .map_err(|e| store_error("scheduled_job apply", e))
}

/// Whether this node keeps the rows of S3 instance `instance_id`: the
/// operation is its own, or the instance is installed here, or has not
/// arrived yet. A row that overtook its instance is shown with it (review
/// S3-8-1 R-2); one of an instance that was removed is dropped.
fn s3_instance_is_local(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
    instance_id: &str,
) -> LedgerResult<bool> {
    if crate::sync::runtime::local_node_id().as_deref()
        == Some(operation.body.actor_node_id.as_str())
    {
        return Ok(true);
    }
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2) \
             OR NOT EXISTS(SELECT 1 FROM core_resource_versions \
                           WHERE resource_type = 'core.addon_instance' AND resource_id = ?2)",
        rusqlite::params![crate::db::repository::s3::S3_PACKAGE_ID, instance_id],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn s3_bucket_row(operation: &SyncOperation) -> LedgerResult<crate::db::repository::s3::DbS3Bucket> {
    serde_json::from_str(&field_string(operation, "row_json")?)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid s3_bucket payload: {e}")))
}

/// The policy this node has of the bucket `operation` is about. `None` also
/// when it has no such bucket.
fn s3_bucket_policy(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<Option<String>> {
    let bucket_id = s3_bucket_row(operation)?.bucket_id;
    tx.query_row(
        "SELECT policy_json FROM s3_buckets WHERE bucket_id = ?1",
        [bucket_id],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(sql_error)
}

/// Materializes a replicated `core.s3_bucket` op: one registration of a
/// bucket name, whole row as one JSON field (`s3_bucket_apply_tx` settles two
/// registrations of one name). The id, owner and creation stamp are never
/// overwritten. A delete removes only the registration: its grants replicate
/// as their own `core.resource_permission` tombstones.
///
/// Only the node that keeps a bucket writes about it: what another one holds
/// may be out of date. `None` = such an entry. It is not applied and takes no
/// place in the last-writer order, so it never outranks the home node's own.
fn apply_s3_bucket(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<Option<usize>> {
    use crate::db::repository::s3::{
        bucket_resource_id, s3_bucket_apply_tx, s3_bucket_unregister_tx,
    };
    let row = s3_bucket_row(operation)?;
    let claimed = &operation.body.resource_id;
    if bucket_resource_id(&row.instance_id, &row.bucket, &row.bucket_id) != *claimed {
        // Before S3-8 the id was the name alone; the bucket's home writes
        // such a row again under the present id.
        if crate::sync::resource_id::decode_segments(claimed).is_some_and(|s| s.len() == 2) {
            return Ok(Some(0));
        }
        return Err(SyncLedgerError::Runtime(
            "s3_bucket composite id mismatch".to_string(),
        ));
    }
    if row.home_node != operation.body.actor_node_id {
        tracing::debug!(bucket = %row.bucket, author = %operation.body.actor_node_id,
            home = %row.home_node, "s3: entry about a bucket another node keeps, skipped");
        return Ok(None);
    }
    if !s3_instance_is_local(tx, operation, &row.instance_id)? {
        return Ok(Some(0));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => s3_bucket_apply_tx(tx, &row),
        ActionType::Delete => s3_bucket_unregister_tx(tx, &row),
    }
    .map(Some)
    .map_err(|e| store_error("s3_bucket apply", e))
}

/// Materializes a replicated `core.s3_access_key` op into `s3_access_keys`
/// (migration v222). The row has no secret field and a payload carrying a
/// secret-like key is refused. What is here of the key and what arrives are
/// merged, and a delete is final (`s3_key_apply_tx`); `newest` = the ledger
/// has said nothing later about the key here.
fn apply_s3_access_key(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
    newest: bool,
) -> LedgerResult<usize> {
    use crate::db::repository::s3::{key_resource_id, s3_key_apply_tx, DbS3AccessKey};
    let row_json = field_string(operation, "row_json")?;
    let raw: serde_json::Value = serde_json::from_str(&row_json)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid s3_access_key payload: {e}")))?;
    if raw
        .as_object()
        .is_some_and(|o| o.keys().any(|k| k.contains("secret")))
    {
        return Err(SyncLedgerError::Runtime(
            "s3_access_key payload carries a secret field".to_string(),
        ));
    }
    let row: DbS3AccessKey = serde_json::from_value(raw)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid s3_access_key payload: {e}")))?;
    if !s3_instance_is_local(tx, operation, &row.instance_id)? {
        return Ok(0);
    }
    if key_resource_id(&row.instance_id, &row.access_key_id) != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(
            "s3_access_key composite id mismatch".to_string(),
        ));
    }
    let delete = operation.body.action == ActionType::Delete;
    s3_key_apply_tx(tx, &row, delete, newest).map_err(|e| store_error("s3_access_key apply", e))
}

/// Materializes a replicated `core.bus_schema_subject` op into
/// `bus_schema_subjects` (migration v146, PLAN-F3 §2/§7). Same whole-row-JSON
/// shape and defensive `expected_id` check as `apply_bus_field_policy` - a
/// subject is a small, always-replace-wholesale row, LWW-gated by the outer
/// `is_lww_tracked` check in `apply_core_operation`.
fn apply_bus_schema_subject(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let Some((mut row, incoming)) = decode_bus_schema_subject(tx, operation)? else {
        return Ok(0);
    };
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let held = held_schema_subject(tx, &row)?;
            let relation = held
                .as_ref()
                .map(|h| subject_relation(h.generation, row.generation));
            let deprecations = match (held, relation) {
                // Within one incarnation the deprecations merge and the
                // subject's own deprecation and authorship stay.
                (Some(held), Some(SubjectRelation::Same)) => {
                    row.deprecated_at_ms = held.deprecated_at_ms.or(row.deprecated_at_ms);
                    row.created_by = held.created_by.or(row.created_by);
                    row.created_at_ms = held.created_at_ms;
                    merge_deprecated_versions(held.deprecations, incoming)
                }
                // A peer from before incarnations cannot say which one it
                // writes about: its other fields go by LWW, but nothing it
                // says deprecated reaches the incarnation held here - it may
                // be about the deleted one.
                (Some(held), Some(SubjectRelation::Unknown)) => {
                    row.generation = held.generation;
                    row.deprecated_at_ms = held.deprecated_at_ms;
                    row.created_by = held.created_by;
                    row.created_at_ms = held.created_at_ms;
                    held.deprecations
                }
                // A newer incarnation - the name deleted and registered
                // again - replaces the held one whole, its versions
                // included: nothing said about the deleted subject applies.
                (Some(_), _) => {
                    drop_schema_versions_of_other_incarnations(tx, &row)?;
                    incoming
                }
                (None, _) => incoming,
            };
            if row.generation != 0 {
                crate::db::repository::clear_bus_schema_subject_tombstone(
                    tx,
                    &row.instance_id,
                    &row.org_id,
                    &row.subject,
                    row.generation,
                )
                .map_err(|e| store_error("bus_schema_subject tombstone", e))?;
            }
            tx.execute(
                "INSERT INTO bus_schema_subjects \
                 (instance_id, org_id, subject, schema_type, compatibility, deprecated_at_ms, \
                  created_by, created_at_ms, updated_at_ms, deprecated_versions_json, generation) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
                 ON CONFLICT(instance_id, org_id, subject) DO UPDATE SET \
                 schema_type = excluded.schema_type, \
                 compatibility = excluded.compatibility, \
                 deprecated_at_ms = excluded.deprecated_at_ms, \
                 created_by = excluded.created_by, \
                 created_at_ms = excluded.created_at_ms, \
                 updated_at_ms = excluded.updated_at_ms, \
                 deprecated_versions_json = excluded.deprecated_versions_json, \
                 generation = excluded.generation",
                rusqlite::params![
                    row.instance_id,
                    row.org_id,
                    row.subject,
                    row.schema_type,
                    row.compatibility,
                    row.deprecated_at_ms,
                    row.created_by,
                    row.created_at_ms,
                    row.updated_at_ms,
                    encode_deprecated_versions(deprecations),
                    row.generation as i64,
                ],
            )
            .map_err(sql_error)
        }
        // `ON DELETE CASCADE` on `bus_schema_versions.(instance_id, org_id,
        // subject)` removes this subject's versions on every replica the
        // same way it does locally
        // (`db::repository::bus_schema_subject_delete`'s doc) - no separate
        // version-delete op is ever minted for a cascaded row. The removed
        // incarnation is recorded, so a later op about it cannot bring it
        // back.
        ActionType::Delete => {
            let removed = held_schema_subject(tx, &row)?
                .map_or(row.generation, |held| held.generation);
            crate::db::repository::record_bus_schema_subject_tombstone(
                tx,
                &row.instance_id,
                &row.org_id,
                &row.subject,
                removed,
            )
            .map_err(|e| store_error("bus_schema_subject tombstone", e))?;
            tx.execute(
                "DELETE FROM bus_schema_subjects WHERE instance_id = ?1 AND org_id = ?2 \
                 AND subject = ?3",
                rusqlite::params![row.instance_id, row.org_id, row.subject],
            )
            .map_err(sql_error)
        }
    }
}

/// How an op's subject row relates to the one held here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubjectRelation {
    /// The same incarnation, or both from before incarnations.
    Same,
    /// The op is from a build before incarnations (`0`) while the held row
    /// names one: it cannot tell which incarnation it concerns.
    Unknown,
    /// Another incarnation - one that won the order, i.e. a newer one, or a
    /// stamped one over a held row from before incarnations.
    Other,
}

fn subject_relation(held: u64, incoming: u64) -> SubjectRelation {
    match (held, incoming) {
        (h, i) if h == i => SubjectRelation::Same,
        (_, 0) => SubjectRelation::Unknown,
        _ => SubjectRelation::Other,
    }
}

/// When an incarnation replaces the held one, the versions registered under
/// any other go first: `resolve_effective` must never validate with them,
/// and a new version would collide with their numbers. A version from
/// before incarnations (`subject_generation = 0`) goes too - it was
/// registered under the subject held so far, never under a stamped
/// incarnation that is only arriving now. This runs only when a stamped
/// incarnation replaces the held one; a subject from before incarnations
/// never replaces anything (`SubjectRelation::Unknown`), so its versions
/// are never dropped here.
fn drop_schema_versions_of_other_incarnations(
    tx: &rusqlite::Transaction<'_>,
    row: &crate::db::repository::DbBusSchemaSubject,
) -> LedgerResult<()> {
    tx.execute(
        "DELETE FROM bus_schema_versions WHERE instance_id = ?1 AND org_id = ?2 \
         AND subject = ?3 AND subject_generation <> ?4",
        rusqlite::params![row.instance_id, row.org_id, row.subject, row.generation as i64],
    )
    .map_err(sql_error)?;
    Ok(())
}

use crate::bus::schema_registry::registry::{
    encode_deprecated_versions, merge_deprecated_versions, parse_deprecated_versions,
    DeprecatedVersion,
};

/// What this node holds for a subject name, as the merge needs it.
struct HeldSchemaSubject {
    generation: u64,
    deprecated_at_ms: Option<i64>,
    created_by: Option<String>,
    created_at_ms: i64,
    deprecations: Vec<DeprecatedVersion>,
}

fn held_schema_subject(
    tx: &rusqlite::Transaction<'_>,
    row: &crate::db::repository::DbBusSchemaSubject,
) -> LedgerResult<Option<HeldSchemaSubject>> {
    let held = tx
        .query_row(
            "SELECT generation, deprecated_at_ms, created_by, created_at_ms, \
             deprecated_versions_json FROM bus_schema_subjects \
             WHERE instance_id = ?1 AND org_id = ?2 AND subject = ?3",
            rusqlite::params![row.instance_id, row.org_id, row.subject],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    Ok(held.map(
        |(generation, deprecated_at_ms, created_by, created_at_ms, json)| HeldSchemaSubject {
            generation,
            deprecated_at_ms,
            created_by,
            created_at_ms,
            // A stored value this build cannot read is replaced rather than
            // kept failing every later op for the subject.
            deprecations: parse_deprecated_versions(&row.subject, Some(&json)).unwrap_or_default(),
        },
    ))
}

/// The payload of a `core.bus_schema_subject` op with its decoded
/// deprecations, after the instance and composite-id checks; `None` for an
/// instance this node does not host.
fn decode_bus_schema_subject(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<Option<(crate::db::repository::DbBusSchemaSubject, Vec<DeprecatedVersion>)>> {
    let invalid =
        |e: String| SyncLedgerError::Runtime(format!("invalid bus_schema_subject payload: {e}"));
    let row_json = field_string(operation, "row_json")?;
    let row: crate::db::repository::DbBusSchemaSubject =
        serde_json::from_str(&row_json).map_err(|e| invalid(e.to_string()))?;
    let incoming = parse_deprecated_versions(&row.subject, row.deprecated_versions_json.as_deref())
        .map_err(|e| invalid(e.to_string()))?;
    if !bus_row_belongs_here(tx, operation, &row.instance_id, &row.org_id)? {
        return Ok(None);
    }
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &row.instance_id,
        &row.org_id,
        &row.subject,
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "bus_schema_subject composite id mismatch: body={}, payload={}",
            operation.body.resource_id, expected_id
        )));
    }
    Ok(Some((row, incoming)))
}

/// The order `core.bus_schema_subject` ops are applied in: by the subject's
/// incarnation first (`DbBusSchemaSubject::generation`), and by HLC only
/// within one. A subject deleted and registered again is a new incarnation;
/// an edit of the deleted one - even one stamped later, from a node that had
/// not seen the delete - must not overwrite it, and a deleted incarnation
/// (`bus_schema_subject_tombstones`) never comes back. Where either side is
/// from a build before incarnations (`0`) nothing says which incarnation it
/// concerns, and the HLC alone decides, as for any other LWW resource.
fn bus_schema_subject_op_wins(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<bool> {
    let row_json = field_string(operation, "row_json")?;
    let row: crate::db::repository::DbBusSchemaSubject = serde_json::from_str(&row_json)
        .map_err(|e| SyncLedgerError::Runtime(format!("invalid bus_schema_subject payload: {e}")))?;
    let hlc_wins = || {
        incoming_hlc_wins(
            tx,
            &operation.body.resource_type,
            &operation.body.resource_id,
            &operation.body.hlc_timestamp,
        )
    };
    let held: Option<i64> = tx
        .query_row(
            "SELECT generation FROM bus_schema_subjects \
             WHERE instance_id = ?1 AND org_id = ?2 AND subject = ?3",
            rusqlite::params![row.instance_id, row.org_id, row.subject],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    let incoming = row.generation;
    if let Some(held) = held.map(|g| g as u64) {
        if held == 0 || incoming == 0 {
            return hlc_wins();
        }
        return match incoming.cmp(&held) {
            std::cmp::Ordering::Greater => Ok(true),
            std::cmp::Ordering::Less => Ok(false),
            std::cmp::Ordering::Equal => hlc_wins(),
        };
    }
    let deleted = crate::db::repository::bus_schema_subject_tombstone(
        tx,
        &row.instance_id,
        &row.org_id,
        &row.subject,
    )
    .map_err(|e| store_error("bus_schema_subject tombstone", e))?;
    match deleted {
        Some(deleted) if deleted != 0 && incoming != 0 => Ok(incoming > deleted),
        _ => hlc_wins(),
    }
}

/// A `core.bus_schema_subject` op that lost the LWW order to a later write
/// of the SAME incarnation still carries deprecations the winner may not
/// know of: they are merged into the stored row (and the subject's own
/// deprecation, once made, is kept) while every other field stays the
/// winner's. An op about another incarnation - a deleted subject whose name
/// was registered again - or one that cannot say which (a peer from before
/// incarnations over a stamped row) changes nothing. Returns the rows
/// changed.
fn merge_losing_bus_schema_subject(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    if operation.body.action == ActionType::Delete {
        return Ok(0);
    }
    let Some((row, incoming)) = decode_bus_schema_subject(tx, operation)? else {
        return Ok(0);
    };
    let Some(held) = held_schema_subject(tx, &row)? else {
        return Ok(0);
    };
    if subject_relation(held.generation, row.generation) != SubjectRelation::Same {
        return Ok(0);
    }
    let merged = encode_deprecated_versions(merge_deprecated_versions(held.deprecations, incoming));
    tx.execute(
        "UPDATE bus_schema_subjects SET deprecated_versions_json = ?4, \
         deprecated_at_ms = COALESCE(deprecated_at_ms, ?5) \
         WHERE instance_id = ?1 AND org_id = ?2 AND subject = ?3 \
         AND (deprecated_versions_json IS NOT ?4 OR deprecated_at_ms IS NOT COALESCE(deprecated_at_ms, ?5))",
        rusqlite::params![row.instance_id, row.org_id, row.subject, merged, row.deprecated_at_ms],
    )
    .map_err(sql_error)
}

/// Materializes a replicated `core.bus_schema_version` op into
/// `bus_schema_versions` (migration v146, PLAN-F3 §2/§7). Deliberately NOT
/// HLC-LWW (`is_lww_tracked` excludes `BusSchemaVersion`, mirroring
/// `FlowVersion`): a version row is immutable once inserted, so applying it
/// is insert-if-absent rather than last-writer-wins.
///
/// PLAN-F3 §2.1's "collision within one org fails loudly" is `schema_ref_id`
/// specifically (enforced by `bus_schema_versions`' `UNIQUE(org_id,
/// schema_ref_id)`, surfaced locally as `BusSchemaVersionInsertError::
/// SchemaRefIdCollision`). A `(org_id, subject, version)` collision arriving
/// from the mesh is a narrower, EXPECTED case instead of an error: two nodes
/// independently registering the SAME content converge on a no-op (the
/// content_hash matches); two nodes registering DIFFERENT content that
/// happened to land on the same version number is a documented divergence
/// (PLAN-F3 §11 risk register) this function logs and skips rather than
/// silently picking a winner - the row already on disk keeps stamping
/// records until an operator intervenes (re-register under the next version).
fn apply_bus_schema_version(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let row_json = field_string(operation, "row_json")?;
    let row: crate::db::repository::DbBusSchemaVersion =
        serde_json::from_str(&row_json).map_err(|e| {
            SyncLedgerError::Runtime(format!("invalid bus_schema_version payload: {e}"))
        })?;
    if !bus_row_belongs_here(tx, operation, &row.instance_id, &row.org_id)? {
        return Ok(0);
    }
    let version_str = row.version.to_string();
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &row.instance_id,
        &row.org_id,
        &row.subject,
        &version_str,
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "bus_schema_version composite id mismatch: body={}, payload={}",
            operation.body.resource_id, expected_id
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let held: Option<i64> = tx
                .query_row(
                    "SELECT generation FROM bus_schema_subjects \
                     WHERE instance_id = ?1 AND org_id = ?2 AND subject = ?3",
                    rusqlite::params![row.instance_id, row.org_id, row.subject],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            let deferred = || {
                SyncLedgerError::DeferredOrdering(format!(
                    "bus_schema_versions target subject not found: {}/{}/{} (incarnation {})",
                    row.instance_id, row.org_id, row.subject, row.subject_generation
                ))
            };
            let incoming = row.subject_generation;
            match held.map(|g| g as u64) {
                // Same "arrived out of order" tolerance as
                // `apply_flow_version`'s missing-flow check - the two bus
                // schema-registry resources share one partition suffix
                // precisely so this stays rare, not impossible. A version
                // of an incarnation already deleted here waits for nothing.
                None => {
                    let deleted = crate::db::repository::bus_schema_subject_tombstone(
                        tx,
                        &row.instance_id,
                        &row.org_id,
                        &row.subject,
                    )
                    .map_err(|e| store_error("bus_schema_subject tombstone", e))?;
                    if matches!(deleted, Some(d) if d != 0 && incoming != 0 && incoming <= d) {
                        return Ok(0);
                    }
                    return Err(deferred());
                }
                // A version of an incarnation newer than the held subject:
                // its subject op has not arrived yet, and it must not land
                // under the old one (whose replacement would then drop it).
                Some(held) if held != 0 && incoming > held => return Err(deferred()),
                // A version of an older, deleted incarnation: never valid here.
                Some(held) if held != 0 && incoming != 0 && incoming < held => return Ok(0),
                // Same incarnation, or either side from before incarnations
                // (nothing to tell them apart by).
                Some(_) => {}
            }
            let existing_hash: Option<String> = tx
                .query_row(
                    "SELECT content_hash FROM bus_schema_versions \
                     WHERE instance_id = ?1 AND org_id = ?2 AND subject = ?3 AND version = ?4",
                    rusqlite::params![row.instance_id, row.org_id, row.subject, row.version],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            match existing_hash {
                None => tx
                    .execute(
                        "INSERT INTO bus_schema_versions \
                         (instance_id, org_id, subject, version, schema_text, content_hash, \
                          schema_ref_id, created_by, created_at_ms, subject_generation) \
                         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                        rusqlite::params![
                            row.instance_id,
                            row.org_id,
                            row.subject,
                            row.version,
                            row.schema_text,
                            row.content_hash,
                            row.schema_ref_id,
                            row.created_by,
                            row.created_at_ms,
                            row.subject_generation as i64,
                        ],
                    )
                    .map_err(sql_error),
                Some(hash) if hash == row.content_hash => {
                    // Already materialized (redelivery, or two nodes
                    // independently registering identical content) - an
                    // expected no-op, not an error.
                    Ok(0)
                }
                Some(local_hash) => {
                    tracing::error!(
                        org_id = %row.org_id,
                        subject = %row.subject,
                        version = row.version,
                        local_content_hash = %local_hash,
                        incoming_content_hash = %row.content_hash,
                        "bus_schema_versions: divergent content_hash for the same \
                         (org_id, subject, version); keeping the local row"
                    );
                    Ok(0)
                }
            }
        }
        ActionType::Delete => {
            // `db::repository::bus_schema_version_delete` DOES emit a
            // standalone version Delete (`registry::delete`'s `Some(v)`
            // arm, PLAN-F3 §6.1 `SchemaDeleteRequest { version: Some(_),
            // .. }`) - this arm is reached in normal operation, not just
            // defensively. Deleting a whole SUBJECT still cascades its
            // versions via FK instead (`apply_bus_schema_subject`'s doc);
            // no separate version-delete op is ever minted for THAT case.
            // Delete-if-present by composite key: a version already
            // missing locally (redelivery, or this op racing ahead of one
            // that removed it a different way) is a silent no-op, same as
            // every other delete-if-present arm in this file.
            tx.execute(
                "DELETE FROM bus_schema_versions \
                 WHERE instance_id = ?1 AND org_id = ?2 AND subject = ?3 AND version = ?4",
                rusqlite::params![row.instance_id, row.org_id, row.subject, row.version],
            )
            .map_err(sql_error)
        }
    }
}

/// What `apply_bus_partition_assignment` did with one op.
#[derive(Debug)]
struct AssignmentApplied {
    rows: usize,
    /// `false` for a placement of a deleted topic incarnation: it must not
    /// take the partition's slot in the HLC-LWW order, or a stale op minted
    /// by a node that had not seen the delete - with a clock ahead of the
    /// new incarnation's author - would make every later placement of the
    /// new incarnation look older than it and be dropped.
    orders_the_resource: bool,
}

/// Materializes a replicated `core.bus_partition_assignment` op into
/// `bus_partition_assignments` (migration v144). Payload shape mirrors
/// `apply_bus_topic`: the whole `PartitionAssignment` (the ledger's own
/// domain type, `bus::replication::assignment`) travels as ONE JSON field,
/// `changed_fields["assignment_json"]`.
///
/// K-M2-2/K-M2-3/K-M2-4 (`SUM/tentabus/PLAN-M2.md` §0, §1c): on top of the
/// OUTER HLC-LWW gate (`is_lww_tracked`, `apply_core_operation`), this
/// resource needs a SECOND, epoch-based gate - HLC alone would let a stale
/// ex-leader's op (minted at an OLDER epoch but observed with a NEWER
/// wall-clock HLC, e.g. through clock skew) clobber a legitimately
/// promoted leader's row. The gate: admit when
/// `incoming.leader_epoch > stored.leader_epoch`, or on a tie,
/// `incoming.leader_node_id < stored.leader_node_id` (lowest node id wins
/// the tie - the same rule `election.rs`, wave 1 agent EL, uses to pick a
/// candidate when `LeoQuery` also ties), and on the same epoch AND leader
/// - two replica-set changes minted from one row, e.g. two evictions made
/// on different nodes at once - the later HLC: the outer gate already let
/// only an op newer than the stored row's through. No stored row yet:
/// always admitted.
///
/// A rejected (stale-epoch) op returns `Ok(0)` - "applied but no-op", the
/// same convention the outer HLC gate itself uses for a stale op - NOT an
/// error, and it does not take the resource's slot in the HLC-LWW order
/// (`AssignmentApplied::orders_the_resource`). So the order's watermark is
/// always the HLC of the row actually stored, which is what makes "the later
/// HLC wins" above the same verdict on every node whatever order the two ops
/// arrive in: a stale op that arrived in between cannot raise the watermark
/// past the later of the two and have it refused on one node only. What the
/// outer gate still decides alone: an op of a higher epoch whose HLC is older
/// than the stored row's (clock skew larger than an election takes) is
/// refused there - accepted, as elections take far longer than realistic
/// skew.
///
/// An incoming row without epoch slots (written by a node that predates
/// them) keeps the slots stored for the same topic incarnation: re-deriving
/// them from its replica set would hand a departed member's reserved slot
/// to someone else.
fn apply_bus_partition_assignment(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<AssignmentApplied> {
    let payload = field_string(operation, "assignment_json")?;
    let incoming: crate::bus::replication::assignment::PartitionAssignment =
        serde_json::from_str(&payload).map_err(|e| {
            SyncLedgerError::Runtime(format!("invalid bus_partition_assignment payload: {e}"))
        })?;
    if !bus_row_belongs_here(tx, operation, &incoming.instance_id, &incoming.org_id)? {
        // Skip BEFORE the `bus_topics` lookup below: for a non-local
        // instance that topic row is never materialized either (this same
        // guard in `apply_bus_topic`), so reaching that lookup would read
        // "topic not yet materialized" and retry this op forever instead of
        // recognizing it as permanently not-ours.
        return Ok(AssignmentApplied {
            rows: 0,
            orders_the_resource: true,
        });
    }
    let expected_id = crate::sync::resource_id::composite_resource_id(&[
        &incoming.instance_id,
        &incoming.org_id,
        &incoming.topic,
        &incoming.partition.to_string(),
    ]);
    if expected_id != operation.body.resource_id {
        return Err(SyncLedgerError::Runtime(format!(
            "bus_partition_assignment composite id mismatch: body={}, payload={}",
            operation.body.resource_id, expected_id
        )));
    }

    // Incarnation first, epochs second: a topic deleted and re-created under
    // the same name restarts at epoch 1, so its placements cannot be ordered
    // against the deleted incarnation's by epoch. The reference is the topic
    // row as the ledger has ordered it here - never a side table of its own,
    // which could settle differently from the row on different nodes:
    //   - the row names another incarnation: an older placement is of an
    //     incarnation already replaced here (dropped for good), a newer one
    //     belongs to a row that has not arrived yet (deferred);
    //   - the row was deleted: a placement created before that delete is of
    //     the deleted incarnation (dropped), a later one is a re-creation
    //     still in flight (deferred);
    //   - nothing about the name yet: the topic's own op is in flight.
    let drop_stale = |reference: u64| {
        tracing::debug!(
            org_id = %incoming.org_id, topic = %incoming.topic, partition = incoming.partition,
            incoming_generation = incoming.topic_generation, reference,
            "core sync: dropping a placement of a replaced or deleted topic incarnation"
        );
        Ok(AssignmentApplied {
            rows: 0,
            orders_the_resource: false,
        })
    };
    let defer = |why: &str| {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "bus topic {why}: {}/{}/{} (placement generation {})",
            incoming.instance_id, incoming.org_id, incoming.topic, incoming.topic_generation
        )))
    };
    match topic_incarnation(tx, &incoming.instance_id, &incoming.org_id, &incoming.topic)? {
        TopicIncarnation::Current(current) if incoming.topic_generation == current => {}
        TopicIncarnation::Current(current) if incoming.topic_generation < current => {
            return drop_stale(current);
        }
        TopicIncarnation::Current(_) => return defer("incarnation not yet materialized"),
        TopicIncarnation::Deleted(removed) if incoming.topic_generation <= removed => {
            return drop_stale(removed);
        }
        TopicIncarnation::Deleted(_) | TopicIncarnation::Unknown => {
            return defer("not yet materialized")
        }
    }

    let rows = match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let stored: Option<(u32, String)> = tx
                .query_row(
                    "SELECT leader_epoch, leader_node_id FROM bus_partition_assignments \
                     WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND partition = ?4",
                    rusqlite::params![
                        incoming.instance_id,
                        incoming.org_id,
                        incoming.topic,
                        incoming.partition
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(sql_error)?;
            let admit = crate::bus::replication::assignment::claim_admitted(
                stored
                    .as_ref()
                    .map(|(epoch, leader)| (*epoch, leader.as_str())),
                (incoming.leader_epoch, &incoming.leader_node_id),
            );
            if !admit {
                return Ok(AssignmentApplied {
                    rows: 0,
                    orders_the_resource: false,
                });
            }
            // The parent topic's row carries `environment`
            // (`PartitionAssignment` itself deliberately does not - see that
            // type's doc). Both resources share the "bus" ledger partition,
            // which orders a topic's own op before any of its assignments'
            // ops (`core_registry.rs`'s descriptor table comment), so the
            // topic row is expected to already be materialized here. Its
            // absence is a genuine ordering gap (the topic's own op is
            // still in flight), not a data error, so this defers rather
            // than drops or errors outright.
            let environment: Option<String> = tx
                .query_row(
                    "SELECT environment FROM bus_topics \
                     WHERE instance_id = ?1 AND org_id = ?2 AND name = ?3",
                    rusqlite::params![incoming.instance_id, incoming.org_id, incoming.topic],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            let Some(environment) = environment else {
                return Err(SyncLedgerError::DeferredOrdering(format!(
                    "bus topic not yet materialized: {}/{}/{}",
                    incoming.instance_id, incoming.org_id, incoming.topic
                )));
            };
            let replicas_json = serde_json::to_string(&incoming.replicas)
                .map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
            let isr_json = serde_json::to_string(&incoming.isr)
                .map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
            let slots_json = serde_json::to_string(&incoming.epoch_slots)
                .map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
            tx.execute(
                "INSERT INTO bus_partition_assignments \
                 (instance_id, org_id, topic, partition, leader_node_id, replicas, isr, \
                  leader_epoch, environment, updated_at_ms, topic_generation, epoch_slots) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) \
                 ON CONFLICT(instance_id, org_id, topic, partition) DO UPDATE SET \
                 leader_node_id = excluded.leader_node_id, replicas = excluded.replicas, \
                 isr = excluded.isr, leader_epoch = excluded.leader_epoch, \
                 environment = excluded.environment, updated_at_ms = excluded.updated_at_ms, \
                 epoch_slots = CASE \
                   WHEN excluded.epoch_slots = '{}' \
                    AND topic_generation = excluded.topic_generation \
                   THEN epoch_slots ELSE excluded.epoch_slots END, \
                 topic_generation = excluded.topic_generation",
                rusqlite::params![
                    incoming.instance_id,
                    incoming.org_id,
                    incoming.topic,
                    incoming.partition,
                    incoming.leader_node_id,
                    replicas_json,
                    isr_json,
                    incoming.leader_epoch,
                    environment,
                    incoming.updated_at_ms,
                    incoming.topic_generation as i64,
                    slots_json,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM bus_partition_assignments \
                 WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND partition = ?4",
                rusqlite::params![
                    incoming.instance_id,
                    incoming.org_id,
                    incoming.topic,
                    incoming.partition
                ],
            )
            .map_err(sql_error),
    }?;
    Ok(AssignmentApplied {
        rows,
        orders_the_resource: true,
    })
}

/// UPDATE matched no row: the INSERT that creates this resource has not been
/// materialized yet (causal-ordering gap), not a data conflict. Surface it as a
/// deferred-ordering error so the inbox keeps the entry retryable until the
/// prerequisite INSERT lands via push or repair.
fn require_existing(operation: &SyncOperation) -> impl FnOnce(usize) -> LedgerResult<usize> + '_ {
    |rows| {
        if rows == 0 {
            Err(SyncLedgerError::DeferredOrdering(format!(
                "core sync target row not found: {}/{}",
                operation.body.resource_type, operation.body.resource_id
            )))
        } else {
            Ok(rows)
        }
    }
}

/// [`require_existing`] for the update of a grant. One that `revokes` it does not
/// wait for the row: its version alone refuses the older insert, while waiting
/// would let that insert take effect once the update ran out of tries.
fn require_existing_unless(
    revokes: bool,
    operation: &SyncOperation,
) -> impl FnOnce(usize) -> LedgerResult<usize> + '_ {
    move |rows| {
        if revokes {
            Ok(rows)
        } else {
            require_existing(operation)(rows)
        }
    }
}

/// Applies a replicated cluster definition. The whole row travels on every
/// mutation, so the receiver upserts it wholesale - there is no field-level
/// merge to get wrong, and the HLC-LWW gate above decides which write wins.
fn apply_cluster(tx: &rusqlite::Transaction<'_>, operation: &SyncOperation) -> LedgerResult<usize> {
    let cluster_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO clusters \
                 (cluster_id, name, description, strategy, total_vram_mb, total_ram_mb, \
                  total_cpu_cores, bottleneck_speed_mbps, interconnect_type, failover_enabled, \
                  failover_target, health_check_interval_ms, timeout_ms, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, datetime('now')) \
                 ON CONFLICT(cluster_id) DO UPDATE SET \
                    name = excluded.name, \
                    description = excluded.description, \
                    strategy = excluded.strategy, \
                    total_vram_mb = excluded.total_vram_mb, \
                    total_ram_mb = excluded.total_ram_mb, \
                    total_cpu_cores = excluded.total_cpu_cores, \
                    bottleneck_speed_mbps = excluded.bottleneck_speed_mbps, \
                    interconnect_type = excluded.interconnect_type, \
                    failover_enabled = excluded.failover_enabled, \
                    failover_target = excluded.failover_target, \
                    health_check_interval_ms = excluded.health_check_interval_ms, \
                    timeout_ms = excluded.timeout_ms, \
                    updated_at = datetime('now')",
                rusqlite::params![
                    cluster_id,
                    field_string(operation, "name")?,
                    field_string_or(operation, "description", "")?,
                    field_string_or(operation, "strategy", "distributed")?,
                    field_i64_or(operation, "total_vram_mb", 0)?,
                    field_i64_or(operation, "total_ram_mb", 0)?,
                    field_i64_or(operation, "total_cpu_cores", 0)?,
                    field_i64_or(operation, "bottleneck_speed_mbps", 0)?,
                    field_string_or(operation, "interconnect_type", "")?,
                    field_bool_or(operation, "failover_enabled", false)?,
                    field_optional_string(operation, "failover_target")?,
                    field_i64_or(operation, "health_check_interval_ms", 5000)?,
                    field_i64_or(operation, "timeout_ms", 10000)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM clusters WHERE cluster_id = ?1",
                rusqlite::params![cluster_id],
            )
            .map_err(sql_error),
    }
}

/// Applies a replicated cluster membership. An insert whose cluster has not
/// arrived yet is skipped rather than failed: `cluster_members` has an FK to
/// `clusters`, the two resources are independent operations, and the ledger
/// redelivers - failing here would poison the inbox over ordering alone.
fn apply_cluster_member(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let cluster_id = field_string(operation, "cluster_id")?;
    let node_id = field_string(operation, "node_id")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let cluster_exists: bool = tx
                .query_row(
                    "SELECT 1 FROM clusters WHERE cluster_id = ?1",
                    rusqlite::params![cluster_id],
                    |_| Ok(true),
                )
                .optional()
                .map_err(sql_error)?
                .unwrap_or(false);
            if !cluster_exists {
                tracing::warn!(
                    "core sync: skipping member '{}' of unknown cluster '{}' from node '{}'",
                    node_id,
                    cluster_id,
                    operation.body.actor_node_id
                );
                return Ok(0);
            }
            tx.execute(
                "INSERT INTO cluster_members \
                 (cluster_id, node_id, role, interface_name, interface_ip, \
                  interface_speed_mbps, interface_type, rdma_devices, rdma_ip, \
                  rdma_socket_ifname, rdma_gid_index) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
                 ON CONFLICT(cluster_id, node_id) DO UPDATE SET \
                    role = excluded.role, \
                    interface_name = excluded.interface_name, \
                    interface_ip = excluded.interface_ip, \
                    interface_speed_mbps = excluded.interface_speed_mbps, \
                    interface_type = excluded.interface_type, \
                    rdma_devices = excluded.rdma_devices, \
                    rdma_ip = excluded.rdma_ip, \
                    rdma_socket_ifname = excluded.rdma_socket_ifname, \
                    rdma_gid_index = excluded.rdma_gid_index",
                rusqlite::params![
                    cluster_id,
                    node_id,
                    field_string_or(operation, "role", "worker")?,
                    field_string_or(operation, "interface_name", "")?,
                    field_string_or(operation, "interface_ip", "")?,
                    field_i64_or(operation, "interface_speed_mbps", 0)?,
                    field_string_or(operation, "interface_type", "")?,
                    field_string_or(operation, "rdma_devices", "")?,
                    field_string_or(operation, "rdma_ip", "")?,
                    field_string_or(operation, "rdma_socket_ifname", "")?,
                    field_i64_or(operation, "rdma_gid_index", 3)?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM cluster_members WHERE cluster_id = ?1 AND node_id = ?2",
                rusqlite::params![cluster_id, node_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated provider account. Every local write is captured as a
/// full-row Insert, so the Insert arm is the whole path.
///
/// `provider_subject` is IMMUTABLE once non-NULL: an operation carrying a
/// different one is refused and logged, because a different provider identity
/// under the same account id is a mistake and never a rename - taking the newer
/// one would leave every grant, session and agent pointing at somebody else's
/// subscription. A NULL in the operation does not erase a stored one either:
/// the account learned it at a login this node may not have seen.
fn apply_provider_account(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let account_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let incoming_subject = field_optional_string(operation, "provider_subject")?;
            let stored_subject: Option<String> = tx
                .query_row(
                    "SELECT provider_subject FROM provider_accounts WHERE account_id = ?1",
                    rusqlite::params![account_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(sql_error)?
                .flatten();
            if let (Some(stored), Some(incoming)) = (&stored_subject, &incoming_subject) {
                if stored != incoming {
                    tracing::warn!(
                        account_id = %account_id,
                        "refused a replicated provider account whose provider identity differs \
                         from the stored one"
                    );
                    return Ok(0);
                }
            }
            let subject = incoming_subject.or(stored_subject);
            tx.execute(
                "INSERT INTO provider_accounts \
                   (account_id, org_id, engine_id, display_name, scope, owner_user_id, \
                    credential_kind, provider_subject, plan_label, home_node_id, \
                    home_lost_node_id, status, created_by, created_at, \
                    credential_revoked_revision, max_sessions, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                    strftime('%Y-%m-%dT%H:%M:%SZ','now')) \
                 ON CONFLICT(account_id) DO UPDATE SET \
                    org_id = excluded.org_id, engine_id = excluded.engine_id, \
                    display_name = excluded.display_name, scope = excluded.scope, \
                    owner_user_id = excluded.owner_user_id, \
                    credential_kind = excluded.credential_kind, \
                    provider_subject = excluded.provider_subject, \
                    plan_label = excluded.plan_label, home_node_id = excluded.home_node_id, \
                    home_lost_node_id = excluded.home_lost_node_id, \
                    status = excluded.status, \
                    credential_revoked_revision = MAX(\
                        provider_accounts.credential_revoked_revision, \
                        excluded.credential_revoked_revision), \
                    max_sessions = excluded.max_sessions, \
                    updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')",
                rusqlite::params![
                    account_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "engine_id")?,
                    field_string(operation, "display_name")?,
                    field_string(operation, "scope")?,
                    field_optional_string(operation, "owner_user_id")?,
                    field_string(operation, "credential_kind")?,
                    subject,
                    field_optional_string(operation, "plan_label")?,
                    field_optional_string(operation, "home_node_id")?,
                    // The node whose deletion left the account homed nowhere,
                    // restated with the home it belongs to: the two only ever
                    // travel together, because one transaction writes both. An
                    // operation minted before the column existed says nothing
                    // about it, which is the same thing as the NULL home it
                    // necessarily carries.
                    field_optional_string(operation, "home_lost_node_id")?,
                    field_string(operation, "status")?,
                    field_string(operation, "created_by")?,
                    field_string(operation, "created_at")?,
                    // Absent in an operation minted before the mark existed,
                    // which means exactly what 0 means: nothing revoked. The
                    // upsert takes the HIGHER of stored and incoming, because
                    // HLC-LWW decides which EDIT is newer and a revocation must
                    // survive an older row that took the long way round.
                    field_i64_or(operation, "credential_revoked_revision", 0)?,
                    // Absent in an operation minted before the limit existed,
                    // which means exactly what 0 means: no limit. Unlike the
                    // revocation mark there is no high-water rule here - raising
                    // a limit is an ordinary edit, and HLC-LWW already says
                    // which edit is the newer one.
                    field_i64_or(operation, "max_sessions", 0)?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM provider_accounts WHERE account_id = ?1",
                rusqlite::params![account_id],
            )
            .map_err(sql_error),
    }
}

/// Apply a replicated grant. Identity is (account_id, subject_type,
/// subject_id); `granted_by` travels so the Dostęp tab can say who gave access
/// on whichever node it is read from.
fn apply_provider_account_grant(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let account_id = field_string(operation, "account_id")?;
    let subject_type = field_string(operation, "subject_type")?;
    let subject_id = field_string(operation, "subject_id")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            require_provider_account(tx, &account_id)?;
            tx.execute(
                "INSERT INTO provider_account_grants \
                   (account_id, subject_type, subject_id, granted_by, granted_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(account_id, subject_type, subject_id) DO UPDATE SET \
                    granted_by = excluded.granted_by, granted_at = excluded.granted_at",
                rusqlite::params![
                    account_id,
                    subject_type,
                    subject_id,
                    field_string(operation, "granted_by")?,
                    field_string(operation, "granted_at")?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM provider_account_grants \
                 WHERE account_id = ?1 AND subject_type = ?2 AND subject_id = ?3",
                rusqlite::params![account_id, subject_type, subject_id],
            )
            .map_err(sql_error),
    }
}

/// A place the organization manages. Nothing here names a node or a user
/// account, so the row applies wherever it lands.
fn apply_map_site(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let site_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO map_sites \
                   (site_id, org_id, name, description, address, lat, lon, alt, \
                    created_by, created_at_ms, updated_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
                 ON CONFLICT(site_id) DO UPDATE SET \
                    org_id = excluded.org_id, name = excluded.name, \
                    description = excluded.description, address = excluded.address, \
                    lat = excluded.lat, lon = excluded.lon, alt = excluded.alt, \
                    updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    site_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "name")?,
                    field_string_or(operation, "description", "")?,
                    field_string_or(operation, "address", "")?,
                    field_optional_f64(operation, "lat")?,
                    field_optional_f64(operation, "lon")?,
                    field_optional_f64(operation, "alt")?,
                    field_string_or(operation, "created_by", "")?,
                    field_i64_or(operation, "created_at_ms", 0)?,
                    field_i64_or(operation, "updated_at_ms", 0)?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM map_sites WHERE site_id = ?1",
                rusqlite::params![site_id],
            )
            .map_err(sql_error),
    }
}

/// One reconstruction. `voxel_res_m` is NOT updated on conflict: the resolution
/// is chosen once and every chunk on disk is written at it, so a replicated
/// change would reinterpret geometry that is already there.
fn apply_map_scene(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let scene_id = &operation.body.resource_id;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            let site_id = field_string(operation, "site_id")?;
            require_map_site(tx, &site_id)?;
            tx.execute(
                "INSERT INTO map_scenes \
                   (scene_id, site_id, org_id, name, voxel_res_m, owner_node_id, owner_epoch, \
                    geo_lat, geo_lon, geo_alt, geo_heading, max_voxels, tfmc_version, \
                    created_by, created_at_ms, updated_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
                 ON CONFLICT(scene_id) DO UPDATE SET \
                    site_id = excluded.site_id, org_id = excluded.org_id, \
                    name = excluded.name, owner_node_id = excluded.owner_node_id, \
                    owner_epoch = MAX(map_scenes.owner_epoch, excluded.owner_epoch), \
                    geo_lat = excluded.geo_lat, geo_lon = excluded.geo_lon, \
                    geo_alt = excluded.geo_alt, geo_heading = excluded.geo_heading, \
                    max_voxels = excluded.max_voxels, \
                    tfmc_version = excluded.tfmc_version, \
                    updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    scene_id,
                    site_id,
                    field_string(operation, "org_id")?,
                    field_string(operation, "name")?,
                    field_f64_or(operation, "voxel_res_m", 0.05)?,
                    field_string(operation, "owner_node_id")?,
                    field_i64_or(operation, "owner_epoch", 1)?,
                    field_optional_f64(operation, "geo_lat")?,
                    field_optional_f64(operation, "geo_lon")?,
                    field_optional_f64(operation, "geo_alt")?,
                    field_optional_f64(operation, "geo_heading")?,
                    field_i64_or(operation, "max_voxels", 50_000_000)?,
                    field_i64_or(operation, "tfmc_version", 1)?,
                    field_string_or(operation, "created_by", "")?,
                    field_i64_or(operation, "created_at_ms", 0)?,
                    field_i64_or(operation, "updated_at_ms", 0)?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM map_scenes WHERE scene_id = ?1",
                rusqlite::params![scene_id],
            )
            .map_err(sql_error),
    }
}

/// Where a device's odometry frame sits in a scene. Written by the scene's
/// owner; a node that has not materialized the scene yet defers rather than
/// dropping the placement, because the scene is on its way in the same stream.
fn apply_map_device_placement(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let scene_id = field_string(operation, "scene_id")?;
    let node_id = field_string(operation, "node_id")?;
    let device_id = field_string(operation, "device_id")?;
    let session_epoch = field_i64_or(operation, "session_epoch", 1)?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            require_map_scene(tx, &scene_id)?;
            tx.execute(
                "INSERT INTO map_device_placements \
                   (scene_id, node_id, device_id, session_epoch, tx, ty, tz, qx, qy, qz, qw, \
                    method, locked, confidence, set_by, set_at_ms, updated_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
                         ?16, ?17) \
                 ON CONFLICT(scene_id, node_id, device_id, session_epoch) DO UPDATE SET \
                    tx = excluded.tx, ty = excluded.ty, tz = excluded.tz, \
                    qx = excluded.qx, qy = excluded.qy, qz = excluded.qz, qw = excluded.qw, \
                    method = excluded.method, locked = excluded.locked, \
                    confidence = excluded.confidence, set_by = excluded.set_by, \
                    set_at_ms = excluded.set_at_ms, updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    scene_id,
                    node_id,
                    device_id,
                    session_epoch,
                    field_f64_or(operation, "tx", 0.0)?,
                    field_f64_or(operation, "ty", 0.0)?,
                    field_f64_or(operation, "tz", 0.0)?,
                    field_f64_or(operation, "qx", 0.0)?,
                    field_f64_or(operation, "qy", 0.0)?,
                    field_f64_or(operation, "qz", 0.0)?,
                    field_f64_or(operation, "qw", 1.0)?,
                    field_string_or(operation, "method", "manual")?,
                    field_i64_or(operation, "locked", 0)?,
                    field_f64_or(operation, "confidence", 0.0)?,
                    field_string_or(operation, "set_by", "")?,
                    field_i64_or(operation, "set_at_ms", 0)?,
                    field_i64_or(operation, "updated_at_ms", 0)?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM map_device_placements \
                 WHERE scene_id = ?1 AND node_id = ?2 AND device_id = ?3 AND session_epoch = ?4",
                rusqlite::params![scene_id, node_id, device_id, session_epoch],
            )
            .map_err(sql_error),
    }
}

fn require_map_site(tx: &rusqlite::Transaction<'_>, site_id: &str) -> LedgerResult<()> {
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM map_sites WHERE site_id = ?1",
            rusqlite::params![site_id],
            |_| Ok(true),
        )
        .optional()
        .map_err(sql_error)?
        .unwrap_or(false);
    if exists {
        Ok(())
    } else {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "map site not found: {site_id}"
        )))
    }
}

fn require_map_scene(tx: &rusqlite::Transaction<'_>, scene_id: &str) -> LedgerResult<()> {
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM map_scenes WHERE scene_id = ?1",
            rusqlite::params![scene_id],
            |_| Ok(true),
        )
        .optional()
        .map_err(sql_error)?
        .unwrap_or(false);
    if exists {
        Ok(())
    } else {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "map scene not found: {scene_id}"
        )))
    }
}

fn require_provider_account(tx: &rusqlite::Transaction<'_>, account_id: &str) -> LedgerResult<()> {
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM provider_accounts WHERE account_id = ?1",
            rusqlite::params![account_id],
            |_| Ok(true),
        )
        .optional()
        .map_err(sql_error)?
        .unwrap_or(false);
    if exists {
        Ok(())
    } else {
        Err(SyncLedgerError::DeferredOrdering(format!(
            "provider account not found: {account_id}"
        )))
    }
}

/// Apply the "this node receives account credentials" flag. The row is created
/// on arrival: a node is in this table because an administrator decided
/// something about it, and that decision must reach every node that renders the
/// N01 matrix.
fn apply_agent_runtime_node(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let node_id = field_string(operation, "node_id")?;
    match operation.body.action {
        ActionType::Insert | ActionType::Update => tx
            .execute(
                "INSERT INTO agent_runtime_nodes (node_id, receives_accounts, updated_by, updated_at) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(node_id) DO UPDATE SET \
                    receives_accounts = excluded.receives_accounts, \
                    updated_by = excluded.updated_by, updated_at = excluded.updated_at",
                rusqlite::params![
                    node_id,
                    i64::from(field_bool_or(operation, "receives_accounts", false)?),
                    field_optional_string(operation, "updated_by")?,
                    field_string(operation, "updated_at")?,
                ],
            )
            .map_err(sql_error),
        ActionType::Delete => tx
            .execute(
                "DELETE FROM agent_runtime_nodes WHERE node_id = ?1",
                rusqlite::params![node_id],
            )
            .map_err(sql_error),
    }
}

/// Apply one cell of the node matrix. The runtime-node row is created if it is
/// missing rather than deferred: the engine row's FK needs it, and a node that
/// reports an installed CLI IS an agent-runtime node - with the flag at its
/// default 0, so arriving here never grants anybody a credential.
fn apply_agent_runtime_engine(
    tx: &rusqlite::Transaction<'_>,
    operation: &SyncOperation,
) -> LedgerResult<usize> {
    let node_id = field_string(operation, "node_id")?;
    let engine_id = field_string(operation, "engine_id")?;
    // An engine row is a MEASUREMENT of one node's own filesystem, so only that
    // node may assert it. Without this, any trusted peer could tell us that our
    // own `claude-code` is installed, and the matrix would show an install this
    // machine never made - the operator would then route work to a node with no
    // binary. Terminal, not deferred: no later state makes this operation legal.
    if local_node_id(tx).map_err(sql_error)?.as_deref() == Some(node_id.as_str())
        && operation.body.actor_node_id != node_id
    {
        return Err(SyncLedgerError::Runtime(format!(
            "node {} may not assert the agent runtime of this node",
            if operation.body.actor_node_id.is_empty() {
                "unknown"
            } else {
                operation.body.actor_node_id.as_str()
            }
        )));
    }
    match operation.body.action {
        ActionType::Insert | ActionType::Update => {
            tx.execute(
                "INSERT OR IGNORE INTO agent_runtime_nodes (node_id) VALUES (?1)",
                rusqlite::params![node_id],
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO agent_runtime_engines \
                   (node_id, engine_id, install_state, version, installed_at, last_error) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(node_id, engine_id) DO UPDATE SET \
                    install_state = excluded.install_state, version = excluded.version, \
                    installed_at = excluded.installed_at, last_error = excluded.last_error",
                rusqlite::params![
                    node_id,
                    engine_id,
                    field_string(operation, "install_state")?,
                    field_optional_string(operation, "version")?,
                    field_optional_string(operation, "installed_at")?,
                    field_optional_string(operation, "last_error")?,
                ],
            )
            .map_err(sql_error)
        }
        ActionType::Delete => tx
            .execute(
                "DELETE FROM agent_runtime_engines WHERE node_id = ?1 AND engine_id = ?2",
                rusqlite::params![node_id, engine_id],
            )
            .map_err(sql_error),
    }
}

pub(crate) fn field_string(operation: &SyncOperation, key: &str) -> LedgerResult<String> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::String(value)) => Ok(value.clone()),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation missing string field: {key}"
        ))),
    }
}

fn field_string_or(operation: &SyncOperation, key: &str, default: &str) -> LedgerResult<String> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::String(value)) => Ok(value.clone()),
        Some(FieldValue::Null) | None => Ok(default.to_string()),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid string type: {key}"
        ))),
    }
}

fn field_optional_string(operation: &SyncOperation, key: &str) -> LedgerResult<Option<String>> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::String(value)) => Ok(Some(value.clone())),
        Some(FieldValue::Null) | None => Ok(None),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid optional string type: {key}"
        ))),
    }
}

pub(crate) fn optional_present_string(
    operation: &SyncOperation,
    key: &str,
) -> LedgerResult<Option<String>> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::String(value)) => Ok(Some(value.clone())),
        Some(FieldValue::Null) | None => Ok(None),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid string type: {key}"
        ))),
    }
}

fn nullable_update_string(
    operation: &SyncOperation,
    key: &str,
) -> LedgerResult<(bool, Option<String>)> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::String(value)) => Ok((true, Some(value.clone()))),
        Some(FieldValue::Null) => Ok((true, None)),
        None => Ok((false, None)),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid nullable string type: {key}"
        ))),
    }
}

fn nullable_update_i64(operation: &SyncOperation, key: &str) -> LedgerResult<(bool, Option<i64>)> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::I64(value)) => Ok((true, Some(*value))),
        Some(FieldValue::U64(value)) => i64::try_from(*value)
            .map(|value| (true, Some(value)))
            .map_err(|e| SyncLedgerError::Runtime(format!("invalid i64 field {key}: {e}"))),
        Some(FieldValue::Null) => Ok((true, None)),
        None => Ok((false, None)),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid nullable i64 type: {key}"
        ))),
    }
}

fn field_i64_or(operation: &SyncOperation, key: &str, default: i64) -> LedgerResult<i64> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::I64(value)) => Ok(*value),
        Some(FieldValue::U64(value)) => i64::try_from(*value)
            .map_err(|e| SyncLedgerError::Runtime(format!("invalid i64 field {key}: {e}"))),
        Some(FieldValue::Null) | None => Ok(default),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid i64 type: {key}"
        ))),
    }
}

/// Decode a real (f64) field. Reals ride the wire as `FieldValue::Decimal` (an
/// exact decimal string), so parse it back; integer-typed inputs are accepted as
/// a convenience. A missing/null field yields `default`.
fn field_f64_or(operation: &SyncOperation, key: &str, default: f64) -> LedgerResult<f64> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::Decimal(value)) => value
            .parse::<f64>()
            .map_err(|e| SyncLedgerError::Runtime(format!("invalid f64 field {key}: {e}"))),
        Some(FieldValue::I64(value)) => Ok(*value as f64),
        Some(FieldValue::U64(value)) => Ok(*value as f64),
        Some(FieldValue::Null) | None => Ok(default),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid f64 type: {key}"
        ))),
    }
}

/// A real that may legitimately be absent (a georeference nobody set yet).
/// `None` and "0.0" must stay distinguishable: 0° is a real coordinate.
fn field_optional_f64(operation: &SyncOperation, key: &str) -> LedgerResult<Option<f64>> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::Decimal(value)) => value
            .parse::<f64>()
            .map(Some)
            .map_err(|e| SyncLedgerError::Runtime(format!("invalid f64 field {key}: {e}"))),
        Some(FieldValue::I64(value)) => Ok(Some(*value as f64)),
        Some(FieldValue::U64(value)) => Ok(Some(*value as f64)),
        Some(FieldValue::Null) | None => Ok(None),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid optional f64 type: {key}"
        ))),
    }
}

pub(crate) fn optional_present_i64(
    operation: &SyncOperation,
    key: &str,
) -> LedgerResult<Option<i64>> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::I64(value)) => Ok(Some(*value)),
        Some(FieldValue::U64(value)) => i64::try_from(*value)
            .map(Some)
            .map_err(|e| SyncLedgerError::Runtime(format!("invalid i64 field {key}: {e}"))),
        Some(FieldValue::Null) | None => Ok(None),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid i64 type: {key}"
        ))),
    }
}

fn field_bool_or(operation: &SyncOperation, key: &str, default: bool) -> LedgerResult<bool> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::Bool(value)) => Ok(*value),
        Some(FieldValue::Null) | None => Ok(default),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid bool type: {key}"
        ))),
    }
}

fn optional_present_bool(operation: &SyncOperation, key: &str) -> LedgerResult<Option<bool>> {
    match operation.body.changed_fields.get(key) {
        Some(FieldValue::Bool(value)) => Ok(Some(*value)),
        Some(FieldValue::Null) | None => Ok(None),
        _ => Err(SyncLedgerError::Runtime(format!(
            "core operation field has invalid bool type: {key}"
        ))),
    }
}

/// One column of a table as the database itself describes it. Read from
/// `PRAGMA table_info`, never from a list somebody has to remember to update:
/// the arms that build SQL from an operation's fields use this both as the
/// allow-list of writable identifiers and as the answer to "may this column be
/// left unstated on a new row".
#[derive(Debug, Clone)]
pub(crate) struct ColumnInfo {
    pub name: String,
    pub not_null: bool,
    pub has_default: bool,
}

/// The columns of `table_name`, in schema order.
///
/// `table_name` always comes from a `CoreSyncDescriptor`, so it is a compiled-in
/// identifier and never wire input - the wire only ever names FIELDS, which are
/// then checked against what this returns.
pub(crate) fn table_columns(
    tx: &rusqlite::Transaction<'_>,
    table_name: &str,
) -> LedgerResult<Vec<ColumnInfo>> {
    let mut stmt = tx
        .prepare(&format!("PRAGMA table_info({table_name})"))
        .map_err(sql_error)?;
    let columns = stmt
        .query_map([], |row| {
            Ok(ColumnInfo {
                name: row.get::<_, String>(1)?,
                not_null: row.get::<_, i64>(3)? != 0,
                has_default: row.get::<_, Option<String>>(4)?.is_some(),
            })
        })
        .map_err(sql_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_error)?;
    if columns.is_empty() {
        return Err(SyncLedgerError::Runtime(format!(
            "core sync table has no columns: {table_name}"
        )));
    }
    Ok(columns)
}

/// True when every column this operation states already holds the value it asks
/// for - including the case where it states nothing but the key.
///
/// An operation that changes nothing exercises no authority, so it needs none,
/// and every arm that has an origin rule uses this to say so. It is not a
/// convenience: `reseed_core_state_from_current_rows` restates every row this
/// node holds after a baseline reset, most of them written by somebody else and
/// already agreed on by the receiver. Refusing those would turn one reset into a
/// terminal conflict per row, on rows nobody was changing.
///
/// Only columns that exist are compared. The ledger envelope adds `capture_id`
/// to every operation's fields, and a peer on a newer schema states columns this
/// node does not have yet; neither says anything about this row's contents.
pub(crate) fn operation_changes_nothing(
    tx: &rusqlite::Transaction<'_>,
    table_name: &str,
    key_columns: &[&str],
    key_values: &[String],
    operation: &SyncOperation,
) -> LedgerResult<bool> {
    if matches!(operation.body.action, ActionType::Delete) {
        return Ok(false);
    }
    let stated: Vec<String> = table_columns(tx, table_name)?
        .into_iter()
        .map(|column| column.name)
        .filter(|name| {
            !key_columns.contains(&name.as_str())
                && operation.body.changed_fields.contains_key(name)
        })
        .collect();
    let where_clause = key_columns
        .iter()
        .enumerate()
        .map(|(index, key)| format!("\"{key}\" = ?{}", index + 1))
        .collect::<Vec<_>>()
        .join(" AND ");
    let selection = if stated.is_empty() {
        "1".to_string()
    } else {
        stated
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let sql = format!("SELECT {selection} FROM {table_name} WHERE {where_clause}");
    let held: Option<Vec<rusqlite::types::Value>> = tx
        .query_row(&sql, rusqlite::params_from_iter(key_values), |row| {
            (0..stated.len())
                .map(|index| row.get::<_, rusqlite::types::Value>(index))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .optional()
        .map_err(sql_error)?;
    // A row that is not here cannot already agree with anything.
    let Some(held) = held else {
        return Ok(false);
    };
    for (name, value) in stated.iter().zip(held.iter()) {
        let incoming = operation
            .body
            .changed_fields
            .get(name)
            .expect("column was selected because the operation states it");
        if !field_equals_stored(incoming, value) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Does a wire field state exactly the value the column holds? A boolean and the
/// 0/1 SQLite stores for it are the same statement; anything whose types do not
/// line up is a change by definition.
fn field_equals_stored(incoming: &FieldValue, held: &rusqlite::types::Value) -> bool {
    use rusqlite::types::Value;
    match (incoming, held) {
        (FieldValue::Null, Value::Null) => true,
        (FieldValue::Bool(incoming), Value::Integer(held)) => i64::from(*incoming) == *held,
        (FieldValue::I64(incoming), Value::Integer(held)) => incoming == held,
        (FieldValue::U64(incoming), Value::Integer(held)) => i64::try_from(*incoming)
            .map(|value| value == *held)
            .unwrap_or(false),
        (FieldValue::String(incoming), Value::Text(held)) => incoming == held,
        (FieldValue::Decimal(incoming), Value::Text(held)) => incoming == held,
        (FieldValue::Decimal(incoming), Value::Real(held)) => incoming == &held.to_string(),
        _ => false,
    }
}

pub(crate) fn sql_error(error: rusqlite::Error) -> SyncLedgerError {
    // A foreign-key miss means the parent row (user, group, flow) has not
    // arrived yet; it is an ordering gap, not a data conflict.
    if matches!(
        &error,
        rusqlite::Error::SqliteFailure(code, _)
            if code.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY
    ) {
        return SyncLedgerError::DeferredOrdering(error.to_string());
    }
    ledger_error(store_outage(&error), error.to_string())
}

/// [`sql_error`] for a storage helper that answers with `anyhow`: the SQLite
/// error is found in its chain.
pub(crate) fn store_error(step: &str, error: anyhow::Error) -> SyncLedgerError {
    let outage = error
        .chain()
        .find_map(|cause| store_outage(cause.downcast_ref::<rusqlite::Error>()?));
    ledger_error(outage, format!("{step}: {error:#}"))
}

fn ledger_error(outage: Option<StoreOutage>, message: String) -> SyncLedgerError {
    match outage {
        Some(StoreOutage::Busy) => SyncLedgerError::StoreBusy(message),
        Some(StoreOutage::Failing) => SyncLedgerError::StoreFailing(message),
        None => SyncLedgerError::Runtime(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::{
        ModelMetricsCounters, ModelMetricsDims, ModelMetricsPerfSamples, ModelMetricsTimes,
        ModelMetricsTokens,
    };
    use crate::db::repository;
    use crate::services::org::DEFAULT_ORG_ID;
    use crate::sync::ledger::{BaselineEpoch, OperationId, PartitionId, SyncOperationBody};
    use std::collections::BTreeMap;

    fn rollup_operation(resource_id: &str, fields: BTreeMap<String, FieldValue>) -> SyncOperation {
        SyncOperation {
            op_id: OperationId::from_hash([7; 32]),
            operation_hash: [7; 32],
            body: SyncOperationBody {
                org_id: DEFAULT_ORG_ID.to_string(),
                partition_id: PartitionId::new("core/org/default/model_metrics").unwrap(),
                node_seq: 1,
                addon_id: CORE_SYNC_ADDON_ID.to_string(),
                resource_type: "core.model_metrics_rollup".to_string(),
                resource_id: resource_id.to_string(),
                table_name: "model_metrics_rollup".to_string(),
                primary_key: "id".to_string(),
                action: ActionType::Insert,
                changed_fields: fields,
                before_hash: None,
                after_hash: None,
                actor_user_id: String::new(),
                actor_device_id: "peer".to_string(),
                actor_node_id: "peer".to_string(),
                hlc_timestamp: HybridLogicalTimestamp {
                    wall_time_ms: 1,
                    logical: 0,
                    node_id: "peer".to_string(),
                },
                epoch: BaselineEpoch::default(),
                environment: crate::sync::ledger::NodeEnvironment::default(),
                prev_node_hash: None,
                payload_hash: [0; 32],
                acl_snapshot_hash: [0; 32],
                policy_epoch: 0,
                encryption_info: None,
            },
            signature: Vec::new(),
        }
    }

    /// Builds a core-sync operation for one of the app-permission matrix kinds,
    /// with the composite resource_id computed the way the capture site does.
    fn matrix_operation(
        resource_type: &str,
        table_name: &str,
        primary_key: &str,
        id_parts: &[&str],
        action: ActionType,
        fields: BTreeMap<String, FieldValue>,
    ) -> SyncOperation {
        let mut op = rollup_operation(
            &crate::sync::resource_id::composite_resource_id(id_parts),
            fields,
        );
        op.body.partition_id = PartitionId::new("core/org/default/addons").unwrap();
        op.body.resource_type = resource_type.to_string();
        op.body.table_name = table_name.to_string();
        op.body.primary_key = primary_key.to_string();
        op.body.action = action;
        op
    }

    /// A core-sync operation about one node's registry row, authored by
    /// `actor`. `resource_id == actor` is a node describing itself.
    fn node_operation(
        resource_id: &str,
        actor: &str,
        action: ActionType,
        fields: BTreeMap<String, FieldValue>,
    ) -> SyncOperation {
        let mut op = rollup_operation(resource_id, fields);
        op.body.partition_id = PartitionId::new("core/org/default/identity").unwrap();
        op.body.resource_type = "core.sync_node".to_string();
        op.body.table_name = "sync_nodes".to_string();
        op.body.primary_key = "node_id".to_string();
        op.body.action = action;
        op.body.actor_node_id = actor.to_string();
        op.body.hlc_timestamp.node_id = actor.to_string();
        op
    }

    fn seed_node(tx: &rusqlite::Transaction<'_>, node_id: &str, operator: bool) {
        tx.execute(
            "INSERT INTO sync_nodes (node_id, public_key, display_name, node_kind, trust_status, operator) \
             VALUES (?1, 'pk', '', 'unknown', 'untrusted', ?2)",
            rusqlite::params![node_id, operator],
        )
        .unwrap();
    }

    /// A node this installation has paired with. Creating a REGISTRY row for a
    /// node requires it (`require_known_node`), so a test about anything else
    /// that introduces a new node has to say the node exists first.
    fn seed_trusted_node(tx: &rusqlite::Transaction<'_>, node_id: &str) {
        tx.execute(
            "INSERT INTO trusted_nodes (node_id, public_key, is_active) VALUES (?1, 'pk', 1)",
            rusqlite::params![node_id],
        )
        .unwrap();
    }

    fn node_exists(tx: &rusqlite::Transaction<'_>, node_id: &str) -> bool {
        tx.query_row(
            "SELECT 1 FROM sync_nodes WHERE node_id = ?1",
            rusqlite::params![node_id],
            |_| Ok(true),
        )
        .optional()
        .unwrap()
        .unwrap_or(false)
    }

    fn node_row(tx: &rusqlite::Transaction<'_>, node_id: &str) -> (String, bool, String) {
        tx.query_row(
            "SELECT node_kind, operator, trust_status FROM sync_nodes WHERE node_id = ?1",
            rusqlite::params![node_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    /// The same operation, stamped with an explicit wall clock. The operator
    /// flag is ordered by its own slot, so two writes to one node's flag must
    /// carry distinct timestamps or the second is (correctly) dropped as stale.
    fn at_wall_time(mut op: SyncOperation, wall_time_ms: i64) -> SyncOperation {
        op.body.hlc_timestamp.wall_time_ms = wall_time_ms;
        op
    }

    fn field_map(pairs: &[(&str, FieldValue)]) -> BTreeMap<String, FieldValue> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn flow_version_operation(id: &str, flow_id: &str, version_num: i64) -> SyncOperation {
        let mut op = rollup_operation(
            id,
            field_map(&[
                ("flow_id", FieldValue::String(flow_id.into())),
                ("version_num", FieldValue::I64(version_num)),
                ("name", FieldValue::String("remote edit".into())),
                ("status", FieldValue::String("active".into())),
                ("flow_json", FieldValue::String("{}".into())),
            ]),
        );
        op.body.resource_type = "core.flow_version".to_string();
        op.body.table_name = "flow_versions".to_string();
        op
    }

    const COMPLIANCE_RIGHT: &str = "compliance.catalog.read";

    /// Whether the member of the default organization has the right, from the
    /// role or as one of their own.
    fn holds_compliance_right(db: &crate::db::DbPool, user: &str) -> bool {
        let role = crate::services::org::repo::get_user_role_in_org(db, user, DEFAULT_ORG_ID);
        let permissions = role.unwrap().expect("a member").permissions;
        permissions.iter().any(|p| p == COMPLIANCE_RIGHT)
    }

    /// A membership in a role with compliance rights that says nothing about the
    /// member's own ones, wherever and whenever it was written, does not give
    /// back what was withdrawn. An explicit null does, and so does joining again
    /// after a removal. Every order of arrival ends the same.
    #[test]
    fn a_membership_without_rights_gives_no_withdrawn_ones_back_in_any_order() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let write = |user: &str, action, at, node: &str, fields: &[(&str, FieldValue)]| {
            let mut op = rollup_operation(
                &crate::sync::resource_id::org_membership_resource_id(DEFAULT_ORG_ID, user),
                field_map(fields),
            );
            for (key, value) in [("org_id", DEFAULT_ORG_ID), ("user_id", user)] {
                let value = FieldValue::String(value.into());
                op.body.changed_fields.insert(key.into(), value);
            }
            op.body.resource_type = "core.org_membership".into();
            op.body.table_name = "org_memberships".into();
            op.body.primary_key = "org_id,user_id".into();
            op.body.action = action;
            op.body.hlc_timestamp.node_id = node.into();
            at_wall_time(op, at)
        };
        let role = || ("role_id", FieldValue::String("role-dpo".into()));
        let withdrawn = || (COMPLIANCE_PERMISSIONS, FieldValue::String("[]".into()));
        let as_the_role = || (COMPLIANCE_PERMISSIONS, FieldValue::Null);
        use ActionType::{Delete, Insert, Update};
        type Case<'a> = (&'a str, Box<dyn Fn(&str) -> Vec<SyncOperation> + 'a>, bool);
        let cases: [Case<'_>; 4] = [
            (
                "added again by a node that had not heard of the member",
                Box::new(|user: &str| {
                    vec![
                        write(user, Insert, 1, "a", &[role()]),
                        write(user, Insert, 2, "a", &[role(), withdrawn()]),
                        write(user, Insert, 3, "b", &[role()]),
                    ]
                }),
                false,
            ),
            (
                "removed and joined again",
                Box::new(|user: &str| {
                    vec![
                        write(user, Insert, 1, "a", &[role()]),
                        write(user, Insert, 2, "a", &[role(), withdrawn()]),
                        write(user, Delete, 3, "a", &[]),
                        write(user, Insert, 4, "b", &[role()]),
                    ]
                }),
                true,
            ),
            (
                "given back to the role",
                Box::new(|user: &str| {
                    vec![
                        write(user, Insert, 1, "a", &[role(), withdrawn()]),
                        write(user, Insert, 2, "a", &[role(), as_the_role()]),
                        write(user, Insert, 3, "b", &[role()]),
                    ]
                }),
                true,
            ),
            (
                "withdrawn elsewhere before a rebuilt ledger restated the row",
                Box::new(|user: &str| {
                    vec![
                        write(user, Insert, 4, "b", &[role()]),
                        write(user, Update, 2, "b", &[role(), as_the_role()]),
                        write(user, Insert, 3, "a", &[role(), withdrawn()]),
                    ]
                }),
                false,
            ),
        ];
        for (number, (name, about, expected)) in cases.iter().enumerate() {
            let count = about("").len();
            for order in orders(&(0..count).collect::<Vec<_>>()) {
                let user = format!("member-{number}-{order:?}");
                let ops = about(&user);
                for i in order.iter().copied() {
                    apply_core_operation(&db, &ops[i]).unwrap();
                }
                let holds = || holds_compliance_right(&db, &user);
                assert_eq!(holds(), *expected, "{name}: {order:?}");
                // Delivered once more, none of them is news.
                for op in &ops {
                    let rows = apply_core_operation(&db, op).unwrap();
                    assert_eq!(rows, 0, "{name}: {order:?}");
                }
                assert_eq!(holds(), *expected, "{name}: {order:?}");
            }
        }
    }

    /// The same with what the nodes really write: the local writers, a rebuilt
    /// ledger and a baseline keep the order of the rights apart from the row's.
    #[test]
    fn withdrawn_compliance_rights_survive_a_late_membership_a_reseed_and_an_adoption() {
        use crate::services::org::repo::{
            add_membership, remove_membership, set_compliance_permissions_tx,
        };
        let node = |name: &str| {
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            repository::set_setting(&db, repository::LOCAL_NODE_ID_SETTING, name).unwrap();
            let accounts = "INSERT INTO user_accounts (id, username, password_hash) \
                            VALUES ('u-member', 't-member', 'x'), ('u-admin', 't-admin', 'x')";
            db.write().unwrap().execute(accounts, []).unwrap();
            db
        };
        let sent = |db: &crate::db::DbPool, name: &str| -> Vec<SyncOperation> {
            let mut ops = s3_sent(db, name);
            ops.retain(|op| {
                op.body.resource_type == "core.org_membership"
                    && op.body.resource_id.ends_with(":u-member")
            });
            ops
        };
        let add = |db: &crate::db::DbPool| {
            assert!(add_membership(db, DEFAULT_ORG_ID, "u-member", "role-dpo", "u-admin").unwrap());
        };
        let set = |db: &crate::db::DbPool, rights: &[&str]| {
            let rights: Vec<String> = rights.iter().map(|r| r.to_string()).collect();
            let mut conn = db.write().unwrap();
            let tx = conn.transaction().unwrap();
            let changed = set_compliance_permissions_tx(
                &tx,
                DEFAULT_ORG_ID,
                "u-member",
                Some(&rights),
                "u-admin",
            );
            assert!(changed.unwrap());
            tx.commit().unwrap();
        };
        let (author, late, joiner) = (node("author"), node("late"), node("joiner"));
        add(&author);
        set(&author, &[COMPLIANCE_RIGHT]);
        let granted = sent(&author, "author");
        set(&author, &[]);
        let withdrawn = sent(&author, "author");

        // This node has not heard of the member and adds them itself, later.
        add(&late);
        let added = sent(&late, "late");
        assert!(holds_compliance_right(&late, "u-member"));
        deliver(added.clone(), &author);
        deliver([granted.clone(), withdrawn].concat(), &late);
        assert!(!holds_compliance_right(&author, "u-member"));
        assert!(!holds_compliance_right(&late, "u-member"));

        adopt((&author, "author"), (&joiner, "joiner"), 3);
        crate::sync::core_capture::clear_core_capture_journal(&late).unwrap();
        repository::reseed_core_state_from_current_rows(&late).unwrap();
        let restated = [sent(&late, "late"), sent(&joiner, "joiner")].concat();
        assert_eq!(restated.len(), 4, "the row and the rights, of each node");
        let newcomer = node("newcomer");
        for db in [&author, &late, &joiner, &newcomer] {
            let all = [restated.clone(), added.clone(), granted.clone()];
            deliver(all.concat(), db);
            assert!(!holds_compliance_right(db, "u-member"));
        }

        assert!(remove_membership(&author, DEFAULT_ORG_ID, "u-member", None).unwrap());
        add(&author);
        let joined_again = sent(&author, "author");
        assert!(holds_compliance_right(&author, "u-member"));
        for db in [&late, &joiner, &newcomer] {
            deliver(joined_again.clone(), db);
            assert!(holds_compliance_right(db, "u-member"));
        }
    }

    /// A node that wrote its ledger before an update still sends the list of
    /// permissions a role had then. It must not undo the migrations that have
    /// extended the role here.
    #[test]
    fn an_older_list_of_a_built_in_role_does_not_undo_its_migrations() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let list = |role: &str| -> String {
            let conn = db.read().unwrap();
            let sql = "SELECT permissions_json FROM roles WHERE role_id = ?1";
            conn.query_row(sql, [role], |r| r.get(0)).unwrap()
        };
        let built_in: Vec<String> = {
            let conn = db.read().unwrap();
            let mut stmt = conn.prepare("SELECT role_id FROM roles").unwrap();
            let ids = stmt.query_map([], |r| r.get(0)).unwrap();
            ids.collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(built_in.len(), BUILT_IN_ROLE_IDS.len());
        assert!(list("role-dpo").contains(COMPLIANCE_RIGHT));
        for (at, action) in [(1, ActionType::Insert), (2, ActionType::Update)] {
            for role in &built_in {
                let before = list(role);
                let old = FieldValue::String(r#"["org.read"]"#.into());
                let name = FieldValue::String(role.clone());
                let fields = field_map(&[("name", name), ("permissions_json", old)]);
                let mut op = rollup_operation(role, fields);
                op.body.resource_type = "core.role".into();
                op.body.table_name = "roles".into();
                op.body.primary_key = "role_id".into();
                op.body.action = action;
                apply_core_operation(&db, &at_wall_time(op, at)).unwrap();
                assert_eq!(list(role), before, "{role}");
            }
        }
    }

    /// Two nodes that edited one flow independently each numbered their own
    /// snapshot `MAX + 1`, so the peer's snapshot arrives under a number this
    /// node already used for a different one. It used to fail the UNIQUE
    /// (flow_id, version_num) constraint and was lost as a terminal conflict.
    #[test]
    fn a_flow_version_colliding_on_its_number_is_kept_under_the_next_one() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute(
            "INSERT INTO flows (id, name, flow_json, status) VALUES ('f-1', 'F', '{}', 'active')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO flow_versions (id, flow_id, version_num, flow_json, name) \
             VALUES ('v-local', 'f-1', 2, '{}', 'local edit')",
            [],
        )
        .unwrap();

        apply_flow_version(&tx, &flow_version_operation("v-remote", "f-1", 2)).unwrap();
        let number_of = |id: &str| -> i64 {
            tx.query_row(
                "SELECT version_num FROM flow_versions WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(number_of("v-local"), 2, "the local snapshot keeps its number");
        assert_eq!(number_of("v-remote"), 3, "the remote one takes the next free number");

        // A re-delivery of the same snapshot keeps the number it was given here.
        apply_flow_version(&tx, &flow_version_operation("v-remote", "f-1", 2)).unwrap();
        assert_eq!(number_of("v-remote"), 3);
    }

    #[test]
    fn migration_229_repairs_bundled_defaults_and_their_ledger_replay() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run_ladder_up_to(&conn, 228);
        conn.execute(
            "INSERT INTO addon_packages (package_id, version, name, source, manifest_json) \
             VALUES ('notes', '1', 'notes', 'bundled', ?1)",
            ["[addon]\nid = 'notes'\nname = 'Notatki'\nversion = '1'"],
        )
        .unwrap();
        let manifest = |id: &str, name: &str| {
            format!("[addon]\nid = \"{id}\"\nname = \"{name}\"\nversion = \"1\"\n# notes\n")
        };
        for (id, name) in [("notes-a", "notes"), ("notes-b", "Moje notatki")] {
            conn.execute(
                "INSERT INTO addons (addon_id, package_id, package_version, version, \
                 name, display_name, manifest_json) VALUES (?1, 'notes', '1', '1', ?2, ?2, ?3)",
                rusqlite::params![id, name, manifest(id, name)],
            )
            .unwrap();
        }
        crate::db::migrations::run_ladder_up_to(&conn, 229);
        let tx = conn.transaction().unwrap();
        let check = |id: &str, expected: &str| {
            let row: (String, String, String, String) = tx
                .query_row(
                    "SELECT p.name, a.name, a.display_name, a.manifest_json FROM addons a \
                     JOIN addon_packages p ON p.package_id = a.package_id AND p.version = a.package_version \
                     WHERE a.addon_id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(row.0, "Notatki");
            assert_eq!(row.1, expected);
            assert_eq!(row.2, expected);
            assert_eq!(row.3, manifest(id, expected));
        };
        check("notes-a", "Notatki");
        check("notes-b", "Moje notatki");

        let mut op = rollup_operation(
            "notes-a",
            field_map(&[
                ("package_id", FieldValue::String("notes".into())),
                ("package_version", FieldValue::String("1".into())),
                ("version", FieldValue::String("1".into())),
                ("name", FieldValue::String("notes".into())),
                ("display_name", FieldValue::String("notes".into())),
                (
                    "manifest_json",
                    FieldValue::String(manifest("notes-a", "notes")),
                ),
            ]),
        );
        op.body.resource_type = "core.addon_instance".into();
        op.body.table_name = "addons".into();
        op.body.primary_key = "addon_id".into();
        apply_addon_instance(&tx, &op).unwrap();
        check("notes-a", "Notatki");
        op.body
            .changed_fields
            .insert("explicit_display_name".into(), FieldValue::Bool(true));
        apply_addon_instance(&tx, &op).unwrap();
        check("notes-a", "notes");
    }

    /// An operation captured before its author ran migration v218 still names
    /// the knowledge tools and blocks the old way. Applied after the upgrade it
    /// must arrive under the new names, as v218 left the local rows - for an
    /// insert, an update, a flow version and an agent alike.
    #[test]
    fn operations_from_before_v218_arrive_under_the_knowledge_names() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        let old_flow = serde_json::json!({
            "agent_tool": {"target": "project", "name": "project_knowledge"},
            "nodes": [{
                "id": "k",
                "type": "project_knowledge",
                "config": {"project_id": "p-1", "model_meta_key": "project_model"}
            }]
        })
        .to_string();
        let flow_json_of = |tx: &rusqlite::Transaction<'_>, sql: &str| -> serde_json::Value {
            let raw: String = tx.query_row(sql, [], |row| row.get(0)).unwrap();
            serde_json::from_str(&raw).unwrap()
        };
        let assert_renamed = |flow: &serde_json::Value| {
            assert_eq!(flow["agent_tool"]["target"], "knowledge");
            assert_eq!(flow["agent_tool"]["name"], "knowledge_ask");
            assert_eq!(flow["nodes"][0]["type"], "knowledge_search");
            assert_eq!(flow["nodes"][0]["config"]["source"], "project:p-1");
            assert_eq!(flow["nodes"][0]["config"]["knowledge_model"], true);
            assert!(flow["nodes"][0]["config"].get("project_id").is_none());
        };

        let mut insert = rollup_operation(
            "f-old",
            field_map(&[
                ("name", FieldValue::String("Old".into())),
                ("flow_json", FieldValue::String(old_flow.clone())),
            ]),
        );
        insert.body.resource_type = "core.flow".to_string();
        insert.body.table_name = "flows".to_string();
        apply_flow(&tx, &insert).unwrap();
        assert_renamed(&flow_json_of(&tx, "SELECT flow_json FROM flows WHERE id = 'f-old'"));

        tx.execute("UPDATE flows SET flow_json = '{}' WHERE id = 'f-old'", []).unwrap();
        let mut update = insert.clone();
        update.body.action = ActionType::Update;
        update.body.changed_fields = field_map(&[("flow_json", FieldValue::String(old_flow.clone()))]);
        apply_flow(&tx, &update).unwrap();
        assert_renamed(&flow_json_of(&tx, "SELECT flow_json FROM flows WHERE id = 'f-old'"));

        let mut version = flow_version_operation("v-old", "f-old", 1);
        version
            .body
            .changed_fields
            .insert("flow_json".into(), FieldValue::String(old_flow));
        apply_flow_version(&tx, &version).unwrap();
        assert_renamed(&flow_json_of(&tx, "SELECT flow_json FROM flow_versions WHERE id = 'v-old'"));

        let mut agent = rollup_operation(
            "a-old",
            field_map(&[
                ("name", FieldValue::String("old-agent".into())),
                ("description", FieldValue::String("x".into())),
                (
                    "system_prompt",
                    FieldValue::String("Use core.project_search. Parametru project_id nie podawaj.".into()),
                ),
                (
                    "tools_json",
                    FieldValue::String(r#"["core.project_search","core.knowledge_search"]"#.into()),
                ),
                (
                    "params_json",
                    FieldValue::String(r#"{"answer_with_tool":"core.project_list"}"#.into()),
                ),
            ]),
        );
        agent.body.resource_type = "core.agent".to_string();
        agent.body.table_name = "agents".to_string();
        apply_agent(&tx, &agent).unwrap();
        let (prompt, tools, params): (String, String, String) = tx
            .query_row(
                "SELECT system_prompt, tools_json, params_json FROM agents WHERE id = 'a-old'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(prompt, "Use core.knowledge_search. Parametru source nie podawaj.");
        assert_eq!(tools, r#"["core.knowledge_search"]"#);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&params).unwrap()["answer_with_tool"],
            "core.knowledge_list"
        );

        // A flow already under the new names is stored byte for byte.
        let current = r#"{"nodes":[{"id":"k","type":"knowledge_search","config":{}}]}"#;
        let mut fresh = rollup_operation(
            "f-new",
            field_map(&[
                ("name", FieldValue::String("New".into())),
                ("flow_json", FieldValue::String(current.into())),
            ]),
        );
        fresh.body.resource_type = "core.flow".to_string();
        fresh.body.table_name = "flows".to_string();
        apply_flow(&tx, &fresh).unwrap();
        let stored: String = tx
            .query_row("SELECT flow_json FROM flows WHERE id = 'f-new'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(stored, current);
    }

    /// An operation captured before its author ran migration v221 still holds
    /// the removed graph blocks or a search block without the TentaGraf
    /// setting. Applied after the upgrade it must arrive rewired, as v221 left
    /// the local rows, and a peer's prune never deletes a factory row.
    #[test]
    fn operations_from_before_v221_arrive_rewired_for_tentagraf() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        let ingest_id = crate::db::seed::RAG_INGEST_FLOW_ID;
        let search_id = crate::db::seed::RAG_AGENTIC_FLOW_ID;
        let old_ingest = r#"{"nodes":[{"id":"t","type":"trigger","config":{}},{"id":"store","type":"store","config":{"namespace":"passages"}},{"id":"o","type":"flow_result","config":{}},{"id":"g","type":"graph_extract","config":{}}],"edges":[{"from_node":"t","to_node":"store"},{"from_node":"store","to_node":"o"},{"from_node":"store","to_node":"g"}]}"#;
        let old_search = r#"{"nodes":[{"id":"retrieve","type":"vector","config":{"op":"search","namespace":"passages"}}],"edges":[]}"#;
        let flow_json_of = |tx: &rusqlite::Transaction<'_>, sql: &str, id: &str| -> serde_json::Value {
            let raw: String = tx.query_row(sql, [id], |row| row.get(0)).unwrap();
            serde_json::from_str(&raw).unwrap()
        };

        let mut update = rollup_operation(
            ingest_id,
            field_map(&[("flow_json", FieldValue::String(old_ingest.into()))]),
        );
        update.body.resource_type = "core.flow".to_string();
        update.body.table_name = "flows".to_string();
        update.body.action = ActionType::Update;
        apply_flow(&tx, &update).unwrap();
        let flow = flow_json_of(&tx, "SELECT flow_json FROM flows WHERE id = ?1", ingest_id);
        let types: Vec<&str> = flow["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["trigger", "store", "flow_result", "tentagraf_openie", "tentagraf_build"]);

        let mut version = flow_version_operation("search-old", search_id, 7);
        version
            .body
            .changed_fields
            .insert("flow_json".into(), FieldValue::String(old_search.into()));
        apply_flow_version(&tx, &version).unwrap();
        let flow = flow_json_of(&tx, "SELECT flow_json FROM flow_versions WHERE id = ?1", "search-old");
        assert_eq!(flow["nodes"][0]["config"]["tentagraf"], true);

        let factory_id = format!("{ingest_id}-factory");
        let mut prune = flow_version_operation(&factory_id, ingest_id, 1);
        prune.body.action = ActionType::Delete;
        let pruned = apply_flow_version(&tx, &prune).unwrap();
        assert!(!pruned.authorized, "a refused delete takes no place in the order of the row");
        let kept: i64 = tx
            .query_row("SELECT COUNT(*) FROM flow_versions WHERE id = ?1", [&factory_id], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1, "the seed's factory row is not a peer's to delete");
        let mut prune_history = flow_version_operation("search-old", search_id, 7);
        prune_history.body.action = ActionType::Delete;
        apply_flow_version(&tx, &prune_history).unwrap();
        let gone: i64 = tx
            .query_row("SELECT COUNT(*) FROM flow_versions WHERE id = 'search-old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(gone, 0, "an ordinary history row is still pruned");
    }

    /// A registry row for a node this installation has never paired with must
    /// not be creatable from the wire (U3 of the step 5 review). Without the
    /// rule an operator could seed the registry with an invented node carrying
    /// `operator = 1`: unreachable, unpairable, and counting towards the
    /// operator floor forever.
    #[test]
    fn no_registry_row_is_created_for_a_node_this_installation_never_paired_with() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_local_node_id(&tx, "node-me");
        seed_node(&tx, "node-op", true);

        let invent = node_operation(
            "node-ghost",
            "node-op",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("operator", FieldValue::Bool(true)),
            ]),
        );
        let refused = apply_sync_node(&tx, &invent).expect_err("an unknown node has no row");
        assert!(
            matches!(refused, SyncLedgerError::DeferredOrdering(_)),
            "pairing may still be behind the operation: {refused:?}"
        );
        assert!(
            !node_exists(&tx, "node-ghost"),
            "the invented node must not be in the registry"
        );

        // Once this node has actually paired with it, the same operation lands.
        seed_trusted_node(&tx, "node-ghost");
        assert_eq!(
            apply_sync_node(&tx, &at_wall_time(invent, 2_000)).unwrap(),
            1
        );
        assert!(node_exists(&tx, "node-ghost"));
    }

    /// `user_identity_keys` had NO origin rule at all: any trusted peer could
    /// publish or replace the identity key of any user, which is the key an
    /// administrator's decisions will be signed with (step 15). Publishing one
    /// for somebody else IS the attack - the verifier only asks whether an active
    /// key of that user signed, so adding a key is as good as replacing one.
    #[test]
    fn user_identity_keys_are_written_only_by_operator_nodes() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-op", true);
        seed_node(&tx, "node-plain", false);
        tx.execute(
            "INSERT INTO user_accounts (id, username, password_hash, display_name, role) \
             VALUES ('u-1', 'key-owner', 'x', 'Key Owner', 'admin')",
            [],
        )
        .unwrap();

        let key_op = |actor: &str, public_key: &str| {
            let mut op = rollup_operation(
                "key-1",
                field_map(&[
                    ("user_id", FieldValue::String("u-1".into())),
                    ("key_type", FieldValue::String("ed25519".into())),
                    ("public_key", FieldValue::String(public_key.into())),
                ]),
            );
            op.body.resource_type = "core.user_identity_key".to_string();
            op.body.table_name = "user_identity_keys".to_string();
            op.body.primary_key = "key_id".to_string();
            op.body.action = ActionType::Insert;
            op.body.actor_node_id = actor.to_string();
            op
        };

        let refused = apply_user_identity_key(&tx, &key_op("node-plain", "forged"))
            .expect_err("a peer may not publish somebody's identity key");
        assert!(
            matches!(refused, SyncLedgerError::DeferredOrdering(_)),
            "the author's promotion may still be behind it: {refused:?}"
        );

        assert_eq!(
            apply_user_identity_key(&tx, &key_op("node-op", "real"))
                .unwrap()
                .rows,
            1
        );
        let stored: String = tx
            .query_row(
                "SELECT public_key FROM user_identity_keys WHERE key_id = 'key-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, "real");

        // The overwrite is the whole point: with the key in place, a non-operator
        // peer restating it differently is still refused.
        let overwrite = apply_user_identity_key(&tx, &key_op("node-plain", "forged"))
            .expect_err("a peer may not replace an identity key either");
        assert!(matches!(overwrite, SyncLedgerError::DeferredOrdering(_)));
        let unchanged: String = tx
            .query_row(
                "SELECT public_key FROM user_identity_keys WHERE key_id = 'key-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unchanged, "real");

        // And a restatement of the key everybody agrees on is ignored, not
        // refused: the reseed replays this table from whichever node resets. It
        // takes no place in the order either, or its fresh timestamp would turn
        // an operator's slightly older revocation away.
        let restated = apply_user_identity_key(&tx, &key_op("node-plain", "real")).unwrap();
        assert_eq!((restated.rows, restated.authorized), (0, false));
    }

    /// The provenance rule of `apply_sync_node`, all four ways through it: a
    /// stranger writing someone else's row, a node describing itself inside and
    /// outside its own field set, and an operator writing anything.
    ///
    /// Before the rule existed, every one of these applied - `actor_node_id` was
    /// not read at all, which is why `node_kind` could not be believed and why
    /// any trusted peer could have marked itself `trusted` in the registry.
    #[test]
    fn sync_node_writes_are_bound_to_their_author() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-a", false);
        seed_node(&tx, "node-b", false);
        seed_node(&tx, "node-op", true);

        // 1. A stranger writing someone else's row: refused, and DEFERRABLE -
        //    the op that puts the author on the operator list may still be
        //    behind this one in the inbox.
        let stranger = node_operation(
            "node-b",
            "node-a",
            ActionType::Update,
            field_map(&[("node_kind", FieldValue::String("server".into()))]),
        );
        match apply_sync_node(&tx, &stranger) {
            Err(SyncLedgerError::DeferredOrdering(message)) => {
                assert!(message.contains("operator list"), "message: {message}")
            }
            other => panic!("a stranger must not write another node's row: {other:?}"),
        }
        assert_eq!(node_row(&tx, "node-b").0, "unknown");

        // 2. A node describing itself, inside its field set: applied.
        let self_kind = node_operation(
            "node-a",
            "node-a",
            ActionType::Update,
            field_map(&[("node_kind", FieldValue::String("laptop".into()))]),
        );
        assert_eq!(apply_sync_node(&tx, &self_kind).unwrap(), 1);
        assert_eq!(node_row(&tx, "node-a").0, "laptop");

        // 3. The same node reaching past that set: refused, and TERMINAL -
        //    no later arrival can make "I am an operator, signed me" valid.
        for forbidden in [
            ("operator", FieldValue::Bool(true)),
            ("trust_status", FieldValue::String("trusted".into())),
            ("public_key", FieldValue::String("attacker".into())),
            ("sync_profile", FieldValue::String("authority".into())),
            ("owner_user_id", FieldValue::String("u1".into())),
        ] {
            let op = node_operation(
                "node-a",
                "node-a",
                ActionType::Update,
                field_map(&[forbidden.clone()]),
            );
            match apply_sync_node(&tx, &op) {
                Err(SyncLedgerError::Runtime(message)) => assert!(
                    message.contains(forbidden.0),
                    "message must name the field: {message}"
                ),
                other => panic!("self-assertion of '{}' must fail: {other:?}", forbidden.0),
            }
        }
        let (kind, operator, trust) = node_row(&tx, "node-a");
        assert_eq!(
            (kind.as_str(), operator, trust.as_str()),
            ("laptop", false, "untrusted")
        );

        // 4. And it may not claim a whole row through an insert either - the
        //    upsert would carry every column at once, field set or no field set.
        let self_insert = node_operation(
            "node-a",
            "node-a",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("node_kind", FieldValue::String("server".into())),
                ("trust_status", FieldValue::String("trusted".into())),
            ]),
        );
        assert!(matches!(
            apply_sync_node(&tx, &self_insert),
            Err(SyncLedgerError::Runtime(_))
        ));
        assert_eq!(node_row(&tx, "node-a").2, "untrusted");

        // 5. An operator node writes any row, the operator flag included - that
        //    is how an admin's decision reaches the rest of the organization.
        let promote = node_operation(
            "node-a",
            "node-op",
            ActionType::Update,
            field_map(&[
                ("operator", FieldValue::Bool(true)),
                ("node_kind", FieldValue::String("server".into())),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &promote).unwrap(), 1);
        let (kind, operator, _) = node_row(&tx, "node-a");
        assert_eq!((kind.as_str(), operator), ("server", true));

        // 6. …and the node it just promoted is an operator from the next
        //    operation onward, read inside the transaction.
        let chained = node_operation(
            "node-b",
            "node-a",
            ActionType::Update,
            field_map(&[("operator", FieldValue::Bool(true))]),
        );
        assert_eq!(apply_sync_node(&tx, &chained).unwrap(), 1);
        assert!(node_row(&tx, "node-b").1);
    }

    /// Seeds this installation's own node id the way `runtime::init` does, so a
    /// test can exercise the "is this my row?" rule that production reads from
    /// the same place.
    fn seed_local_node_id(tx: &rusqlite::Transaction<'_>, node_id: &str) {
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)",
            rusqlite::params![crate::db::repository::LOCAL_NODE_ID_SETTING, node_id],
        )
        .unwrap();
    }

    fn full_node_row(
        tx: &rusqlite::Transaction<'_>,
        node_id: &str,
    ) -> (String, String, String, bool, String) {
        tx.query_row(
            "SELECT public_key, trust_status, sync_profile, operator, node_kind \
             FROM sync_nodes WHERE node_id = ?1",
            rusqlite::params![node_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap()
    }

    /// Every column of `sync_nodes` is classified, and the classification is what
    /// decides whether the wire may state it about THIS node's row.
    ///
    /// Driven by the live schema (`PRAGMA table_info`) with the expected set
    /// spelled out here, so three things fail loudly instead of one: moving a
    /// column between the two sides, adding a column to `sync_nodes` without
    /// deciding which side it is on, and the guard disagreeing with the constant.
    #[test]
    fn every_registry_column_is_either_organizational_or_this_node_s_own() {
        const EXPECTED_ORGANIZATIONAL: &[&str] = &["operator", "node_kind", "display_name"];
        // The key and the columns SQLite maintains: never carried by an operation.
        const NOT_WRITABLE: &[&str] = &["node_id", "last_seen_at", "created_at", "updated_at"];

        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_local_node_id(&tx, "node-me");
        seed_node(&tx, "node-me", false);
        seed_node(&tx, "node-op", true);

        let columns: Vec<String> = {
            let mut stmt = tx.prepare("PRAGMA table_info(sync_nodes)").unwrap();
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            rows
        };
        assert!(
            columns.len() >= 9,
            "table_info returned nothing usable: {columns:?}"
        );

        let mut seen_organizational = Vec::new();
        for column in columns
            .iter()
            .filter(|c| !NOT_WRITABLE.contains(&c.as_str()))
        {
            let organizational = EXPECTED_ORGANIZATIONAL.contains(&column.as_str());
            assert_eq!(
                is_organizational_node_field(column),
                organizational,
                "column '{column}' is classified differently than this test expects"
            );
            if organizational {
                seen_organizational.push(column.clone());
            }
            // An operator's write of a single column against our own row: an
            // organizational column reaches the row, anything else is dropped.
            let value = if column == "operator" {
                FieldValue::Bool(true)
            } else {
                FieldValue::String("zzz-probe".to_string())
            };
            let op = node_operation(
                "node-me",
                "node-op",
                ActionType::Update,
                field_map(&[(column.as_str(), value)]),
            );
            let scope = authorize_sync_node_origin(&tx, &op, Some("node-me")).unwrap();
            assert_eq!(
                scope,
                NodeWriteScope::OrganizationalOnly,
                "our own row must never be writable in full"
            );
        }
        let mut expected = EXPECTED_ORGANIZATIONAL.to_vec();
        expected.sort_unstable();
        seen_organizational.sort();
        assert_eq!(
            seen_organizational, expected,
            "the schema no longer carries exactly the organizational columns this rule names"
        );
    }

    /// The measured attack from the review: an operator elsewhere switching this
    /// node's synchronization off through `sync_profile` (the second half of the
    /// clause `list_permission_filtered_sync_targets` selects on), and pointing
    /// this node at a user of their choosing through `owner_user_id`.
    ///
    /// Both are dropped rather than refused: a reseed states whole rows, and a
    /// terminal conflict on every peer is a worse answer than ignoring the half
    /// of the row the wire has no business stating.
    #[test]
    fn no_peer_rewrites_this_node_s_own_key_trust_profile_or_owner() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_local_node_id(&tx, "node-me");
        tx.execute(
            "INSERT INTO sync_nodes (node_id, public_key, node_kind, trust_status, sync_profile, operator) \
             VALUES ('node-me', 'mykey', 'server', 'trusted', 'authority', 1)",
            [],
        )
        .unwrap();
        seed_node(&tx, "node-op", true);
        tx.execute(
            "INSERT INTO user_accounts (id, username, email, password_hash, role) \
             VALUES ('u1', 'u1', 'u1@example.test', 'x', 'user')",
            [],
        )
        .unwrap();

        for (field, value) in [
            ("public_key", FieldValue::String("attacker".into())),
            ("public_key_type", FieldValue::String("secp256k1".into())),
            ("trust_status", FieldValue::String("revoked".into())),
            ("sync_profile", FieldValue::String("ephemeral".into())),
            ("owner_user_id", FieldValue::String("u1".into())),
        ] {
            let op = node_operation(
                "node-me",
                "node-op",
                ActionType::Update,
                field_map(&[(field, value)]),
            );
            apply_sync_node(&tx, &op).expect("a dropped field is not a conflict");
            let (key, trust, profile, _, _) = full_node_row(&tx, "node-me");
            assert_eq!(
                (key.as_str(), trust.as_str(), profile.as_str()),
                ("mykey", "trusted", "authority"),
                "'{field}' reached our own row"
            );
            let owner: Option<String> = tx
                .query_row(
                    "SELECT owner_user_id FROM sync_nodes WHERE node_id = 'node-me'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(owner, None, "'{field}' reached our own owner_user_id");
        }

        // Our own row cannot be deleted from the wire either.
        let delete = node_operation("node-me", "node-op", ActionType::Delete, BTreeMap::new());
        assert!(matches!(
            apply_sync_node(&tx, &delete),
            Err(SyncLedgerError::Runtime(_))
        ));

        // …while an organizational decision about this node still arrives.
        let demote = node_operation(
            "node-me",
            "node-op",
            ActionType::Update,
            field_map(&[
                ("operator", FieldValue::Bool(false)),
                ("node_kind", FieldValue::String("desktop".into())),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &demote).unwrap(), 1);
        let (_, _, _, operator, kind) = full_node_row(&tx, "node-me");
        assert_eq!((operator, kind.as_str()), (false, "desktop"));
    }

    /// The same rule read from the database, not from a process-global.
    ///
    /// `apply_sync_node` asks `settings` which node this installation is. Before
    /// that it asked `sync::runtime::local_node_id()`, which is `None` in every
    /// unit test - so the whole rule evaporated under test and no mutation of it
    /// could be caught. This test fails if the lookup stops finding the id.
    #[test]
    fn the_own_row_rule_reads_this_node_s_identity_from_the_database() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-me", false);
        seed_node(&tx, "node-op", true);

        let attack = || {
            node_operation(
                "node-me",
                "node-op",
                ActionType::Update,
                field_map(&[("trust_status", FieldValue::String("revoked".into()))]),
            )
        };

        // Without the setting this node has no idea which row is its own, so the
        // operation lands as an ordinary peer write - that is the state the rule
        // must not be tested in.
        assert_eq!(apply_sync_node(&tx, &attack()).unwrap(), 1);
        assert_eq!(full_node_row(&tx, "node-me").1, "revoked");

        tx.execute(
            "UPDATE sync_nodes SET trust_status = 'trusted' WHERE node_id = 'node-me'",
            [],
        )
        .unwrap();
        seed_local_node_id(&tx, "node-me");
        apply_sync_node(&tx, &attack()).expect("dropped, not refused");
        assert_eq!(
            full_node_row(&tx, "node-me").1,
            "trusted",
            "the rule must bite once this node knows which row is its own"
        );
    }

    /// A peer cannot pin its row against an administrator's decision by
    /// describing itself with a clock from the future.
    ///
    /// This is why `sync_nodes` is not whole-row last-writer-wins: `wall_time_ms`
    /// comes off the wire with no skew ceiling anywhere in the ledger, so a
    /// self-description at `i64::MAX` would set the row's version out of reach
    /// and every later demotion would be dropped as "stale" - silently, with the
    /// inbox entry marked applied.
    #[test]
    fn a_future_dated_self_description_cannot_pin_the_operator_flag() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-x", true);
        seed_node(&tx, "node-op", true);

        let freeze = at_wall_time(
            node_operation(
                "node-x",
                "node-x",
                ActionType::Update,
                field_map(&[("node_kind", FieldValue::String("laptop".into()))]),
            ),
            i64::MAX - 1,
        );
        assert_eq!(apply_sync_node(&tx, &freeze).unwrap(), 1);

        let demote = at_wall_time(
            node_operation(
                "node-x",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(false))]),
            ),
            1_800_000_000_000,
        );
        assert_eq!(apply_sync_node(&tx, &demote).unwrap(), 1);
        assert!(!full_node_row(&tx, "node-x").3, "the demotion must land");

        // The flag's own slot still orders operator writes, so a stale promotion
        // cannot resurrect the authority that was just taken away.
        let stale_promotion = at_wall_time(
            node_operation(
                "node-x",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(true))]),
            ),
            1_700_000_000_000,
        );
        assert_eq!(apply_sync_node(&tx, &stale_promotion).unwrap(), 0);
        assert!(
            !full_node_row(&tx, "node-x").3,
            "a stale promotion must lose"
        );
    }

    /// Values outside a column's CHECK arrive from peers. A device kind degrades
    /// to the column default; the fields that cannot be guessed are refused with
    /// our own message. Neither may reach SQLite and come back as a terminal
    /// conflict carrying raw SQL - the rule `skill_status_or_active` and
    /// `check_skill_source` already state for replicated skills.
    #[test]
    fn out_of_set_registry_values_never_reach_the_sql_check() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-x", false);
        seed_node(&tx, "node-op", true);

        let kind = node_operation(
            "node-x",
            "node-x",
            ActionType::Update,
            field_map(&[("node_kind", FieldValue::String("toaster".into()))]),
        );
        assert_eq!(apply_sync_node(&tx, &kind).unwrap(), 1);
        assert_eq!(full_node_row(&tx, "node-x").4, "unknown");

        for (field, value) in [
            ("trust_status", "sideways"),
            ("sync_profile", "gaseous"),
            ("public_key_type", "rot13"),
        ] {
            let op = node_operation(
                "node-x",
                "node-op",
                ActionType::Update,
                field_map(&[(field, FieldValue::String(value.into()))]),
            );
            match apply_sync_node(&tx, &op) {
                Err(SyncLedgerError::Runtime(message)) => {
                    assert!(message.contains(field), "message: {message}");
                    assert!(
                        !message.contains("CHECK constraint"),
                        "the conflict reason must be ours, not SQLite's: {message}"
                    );
                }
                other => panic!("'{field}' = '{value}' must be refused by name: {other:?}"),
            }
        }

        // An insert from an operator gets the same treatment.
        seed_trusted_node(&tx, "node-new");
        let insert = node_operation(
            "node-new",
            "node-op",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("node_kind", FieldValue::String("toaster".into())),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &insert).unwrap(), 1);
        assert_eq!(full_node_row(&tx, "node-new").4, "unknown");
    }

    /// `reseed_core_state_from_current_rows` replays a whole-row `Insert` for
    /// every node on every baseline reset, this node's own row included. An
    /// operation that asks for what the row already holds exercises no authority,
    /// so it needs none and must not leave a conflict behind - otherwise every
    /// reseed poisons every peer's inbox with rows nobody was changing.
    #[test]
    fn a_reseed_of_rows_everybody_agrees_on_is_a_no_op() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_local_node_id(&tx, "node-me");
        tx.execute(
            "INSERT INTO sync_nodes (node_id, public_key, public_key_type, display_name, \
             node_kind, trust_status, owner_user_id, sync_profile, operator) \
             VALUES ('node-me', 'mykey', 'ed25519', '', 'server', 'trusted', NULL, 'authority', 1)",
            [],
        )
        .unwrap();
        seed_node(&tx, "node-plain", false);

        let reseed_row =
            |node_id: &str, key: &str, kind: &str, trust: &str, profile: &str, operator: bool| {
                node_operation(
                    node_id,
                    "node-stranger",
                    ActionType::Insert,
                    field_map(&[
                        ("public_key", FieldValue::String(key.into())),
                        ("public_key_type", FieldValue::String("ed25519".into())),
                        ("display_name", FieldValue::String("".into())),
                        ("node_kind", FieldValue::String(kind.into())),
                        ("trust_status", FieldValue::String(trust.into())),
                        ("owner_user_id", FieldValue::Null),
                        ("sync_profile", FieldValue::String(profile.into())),
                        ("operator", FieldValue::Bool(operator)),
                    ]),
                )
            };

        // Our own row, restated exactly: no write, no conflict - even though the
        // author is a stranger who could not otherwise touch the registry.
        let own = reseed_row("node-me", "mykey", "server", "trusted", "authority", true);
        assert_eq!(apply_sync_node(&tx, &own).unwrap(), 0);

        // Somebody else's row, restated exactly: same answer.
        let other = reseed_row(
            "node-plain",
            "pk",
            "unknown",
            "untrusted",
            "standard",
            false,
        );
        assert_eq!(apply_sync_node(&tx, &other).unwrap(), 0);

        // A reseed that actually disagrees about our own row still cannot state
        // our key or our trust, and still is not a conflict. Authored by an
        // operator, because a stranger would not get past the provenance gate at
        // all and this assertion is about the field rule, not about the author.
        seed_node(&tx, "node-op", true);
        let mut disagreeing = reseed_row(
            "node-me",
            "theirkey",
            "laptop",
            "revoked",
            "ephemeral",
            true,
        );
        disagreeing.body.actor_node_id = "node-op".to_string();
        disagreeing.body.hlc_timestamp.node_id = "node-op".to_string();
        apply_sync_node(&tx, &disagreeing).expect("dropped, not refused");
        let (key, trust, profile, operator, kind) = full_node_row(&tx, "node-me");
        assert_eq!(
            (
                key.as_str(),
                trust.as_str(),
                profile.as_str(),
                operator,
                kind.as_str()
            ),
            ("mykey", "trusted", "authority", true, "laptop"),
            "only the organizational half of the reseed may land on our own row"
        );

        // A stranger still cannot change somebody else's row for real.
        let real_change = reseed_row("node-plain", "pk", "server", "trusted", "standard", true);
        assert!(matches!(
            apply_sync_node(&tx, &real_change),
            Err(SyncLedgerError::DeferredOrdering(_))
        ));
    }

    /// An `Insert` that does not name a column must not decide it.
    ///
    /// The arm is an upsert, and it used to substitute the column default for a
    /// field the operation omitted - so an `Insert` about a display name silently
    /// wrote `operator = 0`, `trust_status = 'untrusted'` and
    /// `sync_profile = 'standard'` over a row that said otherwise. Two further
    /// readings of the same field (the version slot and the floor) meanwhile
    /// agreed that such an operation says nothing about the flag, which is how
    /// one operation from the wire emptied the operator list without ever naming
    /// it.
    #[test]
    fn an_insert_decides_only_the_columns_it_names() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute(
            "INSERT INTO sync_nodes (node_id, public_key, public_key_type, display_name, \
             node_kind, trust_status, sync_profile, operator) \
             VALUES ('node-op', 'pk', 'ed25519', 'Op', 'server', 'trusted', 'authority', 1)",
            [],
        )
        .unwrap();
        assert_eq!(operator_count(&tx).unwrap(), 1);

        // The only legal author with one operator left is that operator itself.
        let partial = node_operation(
            "node-op",
            "node-op",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("display_name", FieldValue::String("Renamed".into())),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &partial).unwrap(), 1);
        let (key, trust, profile, operator, kind) = full_node_row(&tx, "node-op");
        assert_eq!(
            (
                key.as_str(),
                trust.as_str(),
                profile.as_str(),
                operator,
                kind.as_str()
            ),
            ("pk", "trusted", "authority", true, "server"),
            "an unnamed column must keep its value"
        );
        assert_eq!(
            operator_count(&tx).unwrap(),
            1,
            "an insert that never named the operator flag must not empty the list"
        );
        let renamed: String = tx
            .query_row(
                "SELECT display_name FROM sync_nodes WHERE node_id = 'node-op'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(renamed, "Renamed", "the column it DID name must land");

        // …and the same operation cannot walk past the version slot either: an
        // explicit promotion at 9000 stands against a later insert dated 100.
        // A second operator first, so the refusal below comes from the ORDER and
        // not from the floor - two rules, two tests.
        seed_node(&tx, "node-anchor", true);
        let promote = at_wall_time(
            node_operation(
                "node-op",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(true))]),
            ),
            9000,
        );
        apply_sync_node(&tx, &promote).unwrap();
        let stale = at_wall_time(
            node_operation(
                "node-op",
                "node-op",
                ActionType::Insert,
                field_map(&[
                    ("public_key", FieldValue::String("pk".into())),
                    ("operator", FieldValue::Bool(false)),
                ]),
            ),
            100,
        );
        assert_eq!(apply_sync_node(&tx, &stale).unwrap(), 0);
        assert!(
            full_node_row(&tx, "node-op").3,
            "a stale insert must lose the slot"
        );

        // A genuinely new row still gets the column defaults.
        seed_trusted_node(&tx, "node-new");
        let fresh = node_operation(
            "node-new",
            "node-anchor",
            ActionType::Insert,
            field_map(&[("public_key", FieldValue::String("pk2".into()))]),
        );
        assert_eq!(apply_sync_node(&tx, &fresh).unwrap(), 1);
        let (_, trust, profile, operator, kind) = full_node_row(&tx, "node-new");
        assert_eq!(
            (trust.as_str(), profile.as_str(), operator, kind.as_str()),
            ("untrusted", "standard", false, "unknown")
        );
    }

    /// `owner_user_id` is nullable, so "the operation did not name it" and "the
    /// operation named it as null" are two different statements - and only the
    /// second one clears it.
    ///
    /// The `Update` arm has always told them apart; the `Insert` arm collapsed
    /// both into `None` and wiped the column on every operation that happened not
    /// to mention it. `reseed_core_state_from_current_rows` sends whole-row
    /// inserts, so the day this column gets a consumer the loss would arrive
    /// without a sound.
    #[test]
    fn an_insert_tells_an_unnamed_owner_from_an_owner_named_as_null() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-op", true);
        tx.execute(
            "INSERT INTO user_accounts (id, username, email, password_hash, role) \
             VALUES ('u1', 'u1', 'u1@example.test', 'x', 'user')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO sync_nodes (node_id, public_key, owner_user_id) \
             VALUES ('node-x', 'pk', 'u1')",
            [],
        )
        .unwrap();

        let owner = |tx: &rusqlite::Transaction<'_>| -> Option<String> {
            tx.query_row(
                "SELECT owner_user_id FROM sync_nodes WHERE node_id = 'node-x'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };

        // Names public_key and display_name, says nothing about the owner.
        let silent = node_operation(
            "node-x",
            "node-op",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("display_name", FieldValue::String("Renamed".into())),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &silent).unwrap(), 1);
        assert_eq!(
            owner(&tx),
            Some("u1".to_string()),
            "an insert that never named the owner must not clear it"
        );

        // Names it as null: that IS a statement, and it clears the column.
        let explicit = node_operation(
            "node-x",
            "node-op",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("owner_user_id", FieldValue::Null),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &explicit).unwrap(), 1);
        assert_eq!(owner(&tx), None, "an owner named as null must be cleared");

        // …and naming a value sets it.
        let named = node_operation(
            "node-x",
            "node-op",
            ActionType::Insert,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("owner_user_id", FieldValue::String("u1".into())),
            ]),
        );
        assert_eq!(apply_sync_node(&tx, &named).unwrap(), 1);
        assert_eq!(owner(&tx), Some("u1".to_string()));
    }

    /// A statement about the operator flag takes its place in the order even when
    /// it restates the value already held.
    ///
    /// Without it the order has holes: a demotion that arrives at a moment when
    /// the row is already demoted is dropped without a trace, and a promotion
    /// older than that demotion then wins and resurrects the authority.
    #[test]
    fn a_restated_operator_value_still_advances_the_order() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-x", true);
        seed_node(&tx, "node-op", true);
        seed_node(&tx, "node-op2", true);

        let demote = |author: &str, wall: i64| {
            at_wall_time(
                node_operation(
                    "node-x",
                    author,
                    ActionType::Update,
                    field_map(&[("operator", FieldValue::Bool(false))]),
                ),
                wall,
            )
        };
        assert_eq!(apply_sync_node(&tx, &demote("node-op", 1000)).unwrap(), 1);
        assert!(!full_node_row(&tx, "node-x").3);

        // Restates `operator = false` - writes nothing, but it is a real author
        // speaking at a real time, so the order moves to 3000.
        assert_eq!(apply_sync_node(&tx, &demote("node-op2", 3000)).unwrap(), 0);

        let promote = at_wall_time(
            node_operation(
                "node-x",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(true))]),
            ),
            2000,
        );
        assert_eq!(
            apply_sync_node(&tx, &promote).unwrap(),
            0,
            "a promotion older than the last statement must not resurrect the flag"
        );
        assert!(!full_node_row(&tx, "node-x").3);

        // An UNAUTHORIZED no-op must not move the order - otherwise a stranger
        // pins it with a clock from the future while "changing nothing".
        seed_node(&tx, "node-stranger", false);
        let stranger = demote("node-stranger", i64::MAX - 1);
        assert_eq!(apply_sync_node(&tx, &stranger).unwrap(), 0);
        let after = at_wall_time(
            node_operation(
                "node-x",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(true))]),
            ),
            4000,
        );
        assert_eq!(
            apply_sync_node(&tx, &after).unwrap(),
            1,
            "a stranger's no-op must not have taken the slot"
        );
    }

    /// Every organizational field reaches this node's own row.
    ///
    /// The classification is one constant and `apply_own_node_row` writes the
    /// same three columns in SQL - two spellings of one list, which is the shape
    /// that produced the first critical finding of this step at a larger scale.
    /// Driven by the constant, so a fourth entry that never reaches the statement
    /// fails here instead of disappearing silently.
    #[test]
    fn every_organizational_field_reaches_this_node_s_own_row() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_local_node_id(&tx, "node-me");
        seed_node(&tx, "node-me", false);
        seed_node(&tx, "node-op", true);

        for (index, field) in ORGANIZATIONAL_NODE_FIELDS.iter().enumerate() {
            let (value, expected) = match *field {
                "operator" => (FieldValue::Bool(true), "1".to_string()),
                "node_kind" => (FieldValue::String("desktop".into()), "desktop".to_string()),
                other => (
                    FieldValue::String(format!("value-{other}")),
                    format!("value-{other}"),
                ),
            };
            let op = at_wall_time(
                node_operation(
                    "node-me",
                    "node-op",
                    ActionType::Update,
                    field_map(&[(field, value)]),
                ),
                1000 + index as i64,
            );
            assert_eq!(
                apply_sync_node(&tx, &op).unwrap(),
                1,
                "organizational field '{field}' did not reach our own row"
            );
            let held: String = tx
                .query_row(
                    &format!(
                        "SELECT CAST({field} AS TEXT) FROM sync_nodes WHERE node_id = 'node-me'"
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                held, expected,
                "organizational field '{field}' is in the constant but not in the statement"
            );
        }
    }

    /// Every writable column is compared before an operation is called a no-op.
    ///
    /// `sync_node_operation_changes_nothing` names its columns one by one, and a
    /// column it forgets makes an operation that changes only that column look
    /// like a no-op - a silently dropped write rather than a refusal. Driven by
    /// the live schema so a new column cannot slip past the comparison.
    #[test]
    fn a_change_to_any_writable_column_is_not_a_no_op() {
        const NOT_WRITABLE: &[&str] = &["node_id", "last_seen_at", "created_at", "updated_at"];
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute(
            "INSERT INTO sync_nodes (node_id, public_key, public_key_type, display_name, \
             node_kind, trust_status, sync_profile, operator) \
             VALUES ('node-x', 'pk', 'ed25519', 'Name', 'server', 'trusted', 'authority', 1)",
            [],
        )
        .unwrap();

        let columns: Vec<String> = {
            let mut stmt = tx.prepare("PRAGMA table_info(sync_nodes)").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap()
        };
        for column in columns
            .iter()
            .filter(|c| !NOT_WRITABLE.contains(&c.as_str()))
        {
            let different = match column.as_str() {
                "operator" => FieldValue::Bool(false),
                "public_key_type" => FieldValue::String("secp256k1".into()),
                "trust_status" => FieldValue::String("revoked".into()),
                "sync_profile" => FieldValue::String("limited".into()),
                "node_kind" => FieldValue::String("laptop".into()),
                "owner_user_id" => FieldValue::String("someone".into()),
                _ => FieldValue::String("something-else".into()),
            };
            let op = node_operation(
                "node-x",
                "node-op",
                ActionType::Update,
                field_map(&[(column.as_str(), different)]),
            );
            assert!(
                !sync_node_operation_changes_nothing(&tx, &op).unwrap(),
                "a change to '{column}' is not compared, so it would be dropped as a no-op"
            );
        }

        // …and restating the whole row IS a no-op, so the comparison is not
        // trivially answering "false" to everything.
        let same = node_operation(
            "node-x",
            "node-op",
            ActionType::Update,
            field_map(&[
                ("public_key", FieldValue::String("pk".into())),
                ("public_key_type", FieldValue::String("ed25519".into())),
                ("display_name", FieldValue::String("Name".into())),
                ("node_kind", FieldValue::String("server".into())),
                ("trust_status", FieldValue::String("trusted".into())),
                ("owner_user_id", FieldValue::Null),
                ("sync_profile", FieldValue::String("authority".into())),
                ("operator", FieldValue::Bool(true)),
            ]),
        );
        assert!(sync_node_operation_changes_nothing(&tx, &same).unwrap());
    }

    /// The wire may not empty the operator list. With zero operators no registry
    /// operation can ever be authorized again on any node, and the only way back
    /// is a person editing every node by hand.
    #[test]
    fn the_wire_may_not_remove_the_last_operator() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-op", true);
        seed_node(&tx, "node-other", true);

        // Two operators: one may go, by demotion or by deletion.
        let demote_other = at_wall_time(
            node_operation(
                "node-other",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(false))]),
            ),
            10,
        );
        assert_eq!(apply_sync_node(&tx, &demote_other).unwrap(), 1);
        assert_eq!(operator_count(&tx).unwrap(), 1);

        // One left: neither self-demotion nor deletion may take it.
        for op in [
            node_operation(
                "node-op",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(false))]),
            ),
            node_operation("node-op", "node-op", ActionType::Delete, BTreeMap::new()),
        ] {
            match apply_sync_node(&tx, &op) {
                Err(SyncLedgerError::DeferredOrdering(message)) => {
                    assert!(message.contains("last operator"), "message: {message}")
                }
                other => panic!("the last operator must not be removable: {other:?}"),
            }
        }
        assert_eq!(operator_count(&tx).unwrap(), 1);

        // A promotion arriving first makes the demotion legal again.
        let promote = at_wall_time(
            node_operation(
                "node-other",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(true))]),
            ),
            20,
        );
        assert_eq!(apply_sync_node(&tx, &promote).unwrap(), 1);
        let demote_self = at_wall_time(
            node_operation(
                "node-op",
                "node-op",
                ActionType::Update,
                field_map(&[("operator", FieldValue::Bool(false))]),
            ),
            30,
        );
        assert_eq!(apply_sync_node(&tx, &demote_self).unwrap(), 1);
        assert_eq!(operator_count(&tx).unwrap(), 1);
    }

    /// An assignment says which person a node acts for. Only operator nodes
    /// write it - including for themselves, which is the case a "the author is
    /// the subject" exception would have quietly allowed.
    #[test]
    fn node_user_assignments_are_written_only_by_operator_nodes() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-a", false);
        seed_node(&tx, "node-op", true);
        tx.execute(
            "INSERT INTO user_accounts (id, username, email, password_hash, role) \
             VALUES ('u1', 'u1', 'u1@example.test', 'x', 'user')",
            [],
        )
        .unwrap();

        let fields = field_map(&[
            ("node_id", FieldValue::String("node-a".into())),
            ("user_id", FieldValue::String("u1".into())),
            ("assignment_mode", FieldValue::String("primary".into())),
        ]);
        let mut from_self = rollup_operation("node-a|u1|primary", fields.clone());
        from_self.body.resource_type = "core.node_user_assignment".to_string();
        from_self.body.table_name = "node_user_assignments".to_string();
        from_self.body.actor_node_id = "node-a".to_string();
        assert!(matches!(
            apply_node_user_assignment(&tx, &from_self),
            Err(SyncLedgerError::DeferredOrdering(_))
        ));
        let count: i64 = tx
            .query_row("SELECT COUNT(*) FROM node_user_assignments", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "a non-operator author must write nothing");

        let mut from_operator = from_self.clone();
        from_operator.body.actor_node_id = "node-op".to_string();
        assert_eq!(apply_node_user_assignment(&tx, &from_operator).unwrap(), 1);
    }

    /// Replicated matrix rows (grant / default / visibility) must materialize as
    /// upserts, replay idempotently, honor the composite-id binding, and - for
    /// visibility - skip a row whose user_groups parent is gone instead of
    /// tripping the FK and poisoning the drain.
    #[test]
    fn addon_permission_matrix_ops_round_trip_through_materializer() {
        let target = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&target).unwrap();
        conn.execute(
            "INSERT INTO user_groups (id, name) VALUES ('g1', 'Team')",
            [],
        )
        .unwrap();
        let tx = conn.transaction().unwrap();

        // Per-subject grant: deny lands, replay overwrites (not doubles).
        let mut grant_fields = BTreeMap::new();
        grant_fields.insert("addon_id".to_string(), FieldValue::String("bench-1".into()));
        grant_fields.insert(
            "subject_type".to_string(),
            FieldValue::String("user".into()),
        );
        grant_fields.insert("subject_id".to_string(), FieldValue::String("u1".into()));
        grant_fields.insert(
            "permission_id".to_string(),
            FieldValue::String("benchmark.write".into()),
        );
        grant_fields.insert("grant_mode".to_string(), FieldValue::String("deny".into()));
        let grant_op = matrix_operation(
            "core.addon_permission",
            "addon_permissions",
            "addon_id,subject_type,subject_id,permission_id",
            &["bench-1", "user", "u1", "benchmark.write"],
            ActionType::Update,
            grant_fields.clone(),
        );
        assert_eq!(apply_addon_permission(&tx, &grant_op).unwrap(), 1);
        assert_eq!(apply_addon_permission(&tx, &grant_op).unwrap(), 1);
        let (granted, mode): (i64, String) = tx
            .query_row(
                "SELECT granted, grant_mode FROM addon_permissions \
                 WHERE addon_id = 'bench-1' AND subject_id = 'u1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((granted, mode.as_str()), (0, "deny"));

        // An op whose fields encode a different rule than its LWW slot is rejected.
        let mut forged = grant_op.clone();
        forged.body.resource_id = crate::sync::resource_id::composite_resource_id(&[
            "bench-1",
            "user",
            "u2",
            "benchmark.write",
        ]);
        assert!(apply_addon_permission(&tx, &forged).is_err());

        // Default flips manifest allow -> admin deny; Delete removes the row.
        let mut default_fields = BTreeMap::new();
        default_fields.insert("addon_id".to_string(), FieldValue::String("bench-1".into()));
        default_fields.insert(
            "permission_id".to_string(),
            FieldValue::String("benchmark.read".into()),
        );
        default_fields.insert("grant_mode".to_string(), FieldValue::String("deny".into()));
        let default_op = matrix_operation(
            "core.addon_permission_default",
            "addon_permission_defaults",
            "addon_id,permission_id",
            &["bench-1", "benchmark.read"],
            ActionType::Update,
            default_fields.clone(),
        );
        assert_eq!(apply_addon_permission_default(&tx, &default_op).unwrap(), 1);
        let default_delete = matrix_operation(
            "core.addon_permission_default",
            "addon_permission_defaults",
            "addon_id,permission_id",
            &["bench-1", "benchmark.read"],
            ActionType::Delete,
            default_fields,
        );
        assert_eq!(
            apply_addon_permission_default(&tx, &default_delete).unwrap(),
            1
        );

        // Visibility upserts for an existing group...
        let mut vis_fields = BTreeMap::new();
        vis_fields.insert("addon_id".to_string(), FieldValue::String("bench-1".into()));
        vis_fields.insert("group_id".to_string(), FieldValue::String("g1".into()));
        vis_fields.insert("visible".to_string(), FieldValue::Bool(false));
        let vis_op = matrix_operation(
            "core.addon_visibility",
            "addon_visibility",
            "addon_id,group_id",
            &["bench-1", "g1"],
            ActionType::Update,
            vis_fields,
        );
        assert_eq!(apply_addon_visibility(&tx, &vis_op).unwrap(), 1);
        let visible: i64 = tx
            .query_row(
                "SELECT visible FROM addon_visibility WHERE addon_id = 'bench-1' AND group_id = 'g1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(visible, 0);

        // ...and is a clean 0-row skip (not an FK error) for a missing group.
        let mut ghost_fields = BTreeMap::new();
        ghost_fields.insert("addon_id".to_string(), FieldValue::String("bench-1".into()));
        ghost_fields.insert("group_id".to_string(), FieldValue::String("ghost".into()));
        ghost_fields.insert("visible".to_string(), FieldValue::Bool(true));
        let ghost_op = matrix_operation(
            "core.addon_visibility",
            "addon_visibility",
            "addon_id,group_id",
            &["bench-1", "ghost"],
            ActionType::Update,
            ghost_fields,
        );
        assert_eq!(apply_addon_visibility(&tx, &ghost_op).unwrap(), 0);
        tx.commit().unwrap();
    }

    /// The rollup INSERT lists 56 columns by hand; a miscounted placeholder or
    /// param breaks EVERY replicated rollup at `prepare`. Round-trip a locally
    /// bumped row through `model_metrics_changed_fields` → `apply` on a second
    /// DB and compare column by column. The field map is dropped back to what a
    /// pre-account node sent, to prove that path lands in the no-account bucket
    /// instead of failing the whole operation.
    #[test]
    fn model_metrics_rollup_round_trips_through_materializer() {
        let source = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        repository::bump_model_metrics_rollup(
            &source,
            &ModelMetricsDims {
                node_id: "peer",
                org_id: DEFAULT_ORG_ID,
                user_id: "u1",
                model_id: "qwen",
                service_key: "vllm/qwen",
                backend: "vllm",
                modality: "chat",
                hour_bucket: "2026-08-20T10:00:00Z",
                account_id: "acc-alice",
                histogram_version: 1,
            },
            &ModelMetricsCounters {
                request_count: 3,
                success_count: 2,
                error_count: 1,
                usage_missing_count: 2,
            },
            &ModelMetricsTokens {
                prompt_tokens: 100,
                completion_tokens: 50,
                total_tokens: 150,
                embedding_tokens: 7,
                audio_ms: 0,
                images: 0,
            },
            &ModelMetricsTimes {
                e2e_latency_ms: 900,
                ..Default::default()
            },
            &ModelMetricsPerfSamples {
                ttft_ms: Some(120),
                decode_tps: Some(50.0),
                e2e_ms: Some(900),
            },
        )
        .unwrap();
        let original =
            repository::list_model_metrics_rollup(&source, DEFAULT_ORG_ID, &Default::default())
                .unwrap()
                .remove(0);

        let target = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        {
            let mut conn = repository::acquire_for_baseline(&target).unwrap();
            let tx = conn.transaction().unwrap();
            let operation = rollup_operation(
                &original.id,
                repository::model_metrics_changed_fields(&original),
            );
            assert_eq!(apply_model_metrics_rollup(&tx, &operation).unwrap(), 1);
            // Replaying the same operation must overwrite, not fail or double.
            assert_eq!(apply_model_metrics_rollup(&tx, &operation).unwrap(), 1);
            tx.commit().unwrap();
        }
        let rows =
            repository::list_model_metrics_rollup(&target, DEFAULT_ORG_ID, &Default::default())
                .unwrap();
        assert_eq!(rows.len(), 1);
        let got = &rows[0];
        assert_eq!(got.id, original.id);
        assert_eq!(got.node_id, "peer");
        assert_eq!(got.service_key, "vllm/qwen");
        assert_eq!(got.hour_bucket, "2026-08-20T10:00:00Z");
        assert_eq!(got.account_id, "acc-alice");
        assert_eq!(got.request_count, 3);
        assert_eq!(got.success_count, 2);
        assert_eq!(got.error_count, 1);
        assert_eq!(got.usage_missing_count, 2);
        assert_eq!(got.prompt_tokens, 100);
        assert_eq!(got.completion_tokens, 50);
        assert_eq!(got.total_tokens, 150);
        assert_eq!(got.embedding_tokens, 7);
        assert_eq!(got.e2e_latency_ms_sum, 900);
        assert_eq!(got.ttft_buckets, original.ttft_buckets);
        assert_eq!(got.ttft_sample_count, 1);
        assert_eq!(got.decode_tps_buckets, original.decode_tps_buckets);
        assert_eq!(got.decode_tps_sample_count, 1);
        assert_eq!(got.e2e_buckets, original.e2e_buckets);
        assert_eq!(got.e2e_sample_count, 1);

        // A node that predates the account dimension sends no `account_id` at
        // all. That operation must still materialize - into the no-account
        // bucket - because a row whose totals are right and whose account is
        // unknown is useful, while a refused operation is a hole in the fleet.
        let mut legacy = repository::model_metrics_changed_fields(&original);
        legacy.remove("account_id");
        let other = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        {
            let mut conn = repository::acquire_for_baseline(&other).unwrap();
            let tx = conn.transaction().unwrap();
            let operation = rollup_operation(&original.id, legacy);
            assert_eq!(apply_model_metrics_rollup(&tx, &operation).unwrap(), 1);
            tx.commit().unwrap();
        }
        let rows =
            repository::list_model_metrics_rollup(&other, DEFAULT_ORG_ID, &Default::default())
                .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].account_id, "");
        assert_eq!(rows[0].total_tokens, 150);
    }

    // -------------------------------------------------------------------
    // TentaBus M2 (SUM/tentabus/PLAN-M2.md §1c) - `apply_bus_topic` /
    // `apply_bus_partition_assignment`.
    // -------------------------------------------------------------------

    fn bus_db() -> crate::db::DbPool {
        let pool = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        repository::bus_test_support::create_bus_tables(&pool).unwrap();
        // `R4-9e-ledger-leak`: every `apply_bus_*` materializer now refuses
        // an instance this node has no `addons` row for. Every existing
        // fixture in this file materializes onto `"tentabus-00000001"`, so
        // that is the one instance seeded as "installed" by default -
        // isolation tests below seed a SECOND, deliberately un-hosted
        // instance id instead of touching this default.
        seed_bus_instance_installed(&pool, "tentabus-00000001");
        pool
    }

    /// Marks `instance_id` as installed on this node (`addons` row,
    /// `package_id = "tentabus"`) - the precondition `bus_row_belongs_here`
    /// checks. `is_enabled` is irrelevant to that check (see its own doc),
    /// so this always installs enabled; no test needs a disabled row.
    fn seed_bus_instance_installed(pool: &crate::db::DbPool, instance_id: &str) {
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, package_id, name, version, display_name) \
             VALUES (?1, 'tentabus', ?1, '0.0.0', ?1)",
            rusqlite::params![instance_id],
        )
        .unwrap();
    }

    fn bus_topic_row(org_id: &str, name: &str) -> repository::DbBusTopic {
        repository::DbBusTopic {
            instance_id: "tentabus-00000001".to_string(),
            org_id: org_id.to_string(),
            name: name.to_string(),
            partitions: 4,
            retention_ms: 1,
            retention_bytes: 1,
            cleanup_policy: "delete".to_string(),
            delivery: "at_least_once".to_string(),
            idempotency_key: None,
            dedup_window_ms: 1,
            max_delivery_attempts: 1,
            retry_backoff_ms: 1,
            schema_id: None,
            validation: "none".to_string(),
            content_type: "application/json".to_string(),
            replication_factor: 1,
            acks: "all".to_string(),
            durability: "fsync_batch".to_string(),
            max_inline_bytes: 1,
            compression: "lz4".to_string(),
            environment: "test".to_string(),
            created_at_ms: 1,
            updated_at_ms: 1,
            durability_class: None,
            generation: 0,
            description: Some(String::new()),
            created_by: None,
            ack_guarantee: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bus_operation(
        org_id: &str,
        resource_type: &str,
        resource_id: &str,
        table_name: &str,
        primary_key: &str,
        action: ActionType,
        fields: BTreeMap<String, FieldValue>,
    ) -> SyncOperation {
        SyncOperation {
            op_id: OperationId::from_hash([9; 32]),
            operation_hash: [9; 32],
            body: SyncOperationBody {
                org_id: org_id.to_string(),
                partition_id: PartitionId::new("core/org/default/bus").unwrap(),
                node_seq: 1,
                addon_id: CORE_SYNC_ADDON_ID.to_string(),
                resource_type: resource_type.to_string(),
                resource_id: resource_id.to_string(),
                table_name: table_name.to_string(),
                primary_key: primary_key.to_string(),
                action,
                changed_fields: fields,
                before_hash: None,
                after_hash: None,
                actor_user_id: String::new(),
                actor_device_id: "peer".to_string(),
                actor_node_id: "peer".to_string(),
                hlc_timestamp: HybridLogicalTimestamp {
                    wall_time_ms: 1,
                    logical: 0,
                    node_id: "peer".to_string(),
                },
                epoch: BaselineEpoch::default(),
                environment: crate::sync::ledger::NodeEnvironment::default(),
                prev_node_hash: None,
                payload_hash: [0; 32],
                acl_snapshot_hash: [0; 32],
                policy_epoch: 0,
                encryption_info: None,
            },
            signature: Vec::new(),
        }
    }

    /// Builds the inbound op exactly as the writer side mints it: the capture
    /// comes from `repository::bus_topic_write_capture` - the function the
    /// local `bus_topics` writers call - so this test suite cannot drift from
    /// the payload contract it is meant to be checking.
    fn bus_topic_op(row: &repository::DbBusTopic, action: ActionType) -> SyncOperation {
        let capture = repository::bus_topic_write_capture(
            row,
            match action {
                ActionType::Insert => crate::sync::runtime::SqlWriteAction::Insert,
                ActionType::Update => crate::sync::runtime::SqlWriteAction::Update,
                ActionType::Delete => crate::sync::runtime::SqlWriteAction::Delete,
            },
        )
        .expect("capture");
        bus_operation(
            &capture.org_id,
            &capture.resource_type.clone(),
            &capture.resource_id.clone(),
            &capture.table_name.clone(),
            &capture.primary_key.clone(),
            action,
            capture.changed_fields.clone(),
        )
    }

    fn test_assignment(
        org_id: &str,
        topic: &str,
        partition: u32,
        leader_node_id: &str,
        leader_epoch: u32,
    ) -> crate::bus::replication::assignment::PartitionAssignment {
        crate::bus::replication::assignment::PartitionAssignment {
            instance_id: "tentabus-00000001".to_string(),
            org_id: org_id.to_string(),
            topic: topic.to_string(),
            partition,
            leader_node_id: leader_node_id.to_string(),
            replicas: vec![leader_node_id.to_string(), "node-b".to_string()],
            isr: vec![leader_node_id.to_string(), "node-b".to_string()],
            leader_epoch,
            updated_at_ms: 1_000,
            topic_generation: 0,
            epoch_slots: Default::default(),
        }
    }

    fn bus_assignment_op(
        assignment: &crate::bus::replication::assignment::PartitionAssignment,
        action: ActionType,
    ) -> SyncOperation {
        let resource_id = crate::sync::resource_id::composite_resource_id(&[
            &assignment.instance_id,
            &assignment.org_id,
            &assignment.topic,
            &assignment.partition.to_string(),
        ]);
        let mut fields = BTreeMap::new();
        fields.insert(
            "assignment_json".to_string(),
            FieldValue::String(serde_json::to_string(assignment).unwrap()),
        );
        bus_operation(
            &assignment.org_id,
            "core.bus_partition_assignment",
            &resource_id,
            "bus_partition_assignments",
            "instance_id,org_id,topic,partition",
            action,
            fields,
        )
    }

    #[test]
    fn bus_topic_insert_then_update_then_delete_round_trips() {
        let db = bus_db();

        let row = bus_topic_row("org-1", "orders.created");
        let insert_op = bus_topic_op(&row, ActionType::Insert);
        assert_eq!(apply_core_operation(&db, &insert_op).unwrap(), 1);
        let fetched =
            repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders.created")
                .unwrap()
                .expect("topic materialized");
        assert_eq!(fetched.partitions, 4);
        assert_eq!(fetched.acks, "all");

        let mut updated_row = row.clone();
        updated_row.partitions = 8;
        updated_row.acks = "leader".to_string();
        let mut update_op = bus_operation(
            &updated_row.org_id,
            "core.bus_topic",
            &insert_op.body.resource_id,
            "bus_topics",
            "org_id,name",
            ActionType::Update,
            {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "row_json".to_string(),
                    FieldValue::String(serde_json::to_string(&updated_row).unwrap()),
                );
                fields
            },
        );
        // A strictly-later HLC is needed for the outer LWW gate to accept a
        // second op for the same resource_id.
        update_op.body.hlc_timestamp.wall_time_ms = 2;
        assert_eq!(apply_core_operation(&db, &update_op).unwrap(), 1);
        let fetched =
            repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders.created")
                .unwrap()
                .expect("topic still materialized");
        assert_eq!(fetched.partitions, 8);
        assert_eq!(fetched.acks, "leader");

        let mut delete_op = bus_topic_op(&updated_row, ActionType::Delete);
        delete_op.body.hlc_timestamp.wall_time_ms = 3;
        assert_eq!(apply_core_operation(&db, &delete_op).unwrap(), 1);
        assert!(
            repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders.created")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn bus_topic_resource_id_mismatch_is_rejected() {
        let db = bus_db();
        let row = bus_topic_row("org-1", "orders.created");
        let mut op = bus_topic_op(&row, ActionType::Insert);
        op.body.resource_id = "not-the-right-composite-id".to_string();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        let result = apply_bus_topic(&tx, &op);
        assert!(result.is_err(), "mismatched resource_id must be rejected");
    }

    /// plan-app-platform W3: `row_json.instance_id` disagreeing with the
    /// `resource_id` the op claims must be rejected - same `expected_id`
    /// guard as `bus_topic_resource_id_mismatch_is_rejected`, but exercised
    /// specifically on the `instance_id` component (org_id/name both stay
    /// correct) rather than an arbitrary garbled resource_id.
    #[test]
    fn bus_topic_op_with_mismatched_instance_id_is_rejected() {
        let db = bus_db();
        let row = bus_topic_row("org-1", "orders.created");
        let op = bus_topic_op(&row, ActionType::Insert);
        // `resource_id` was built from `row`'s own instance_id
        // (`"tentabus-00000001"`); claim a DIFFERENT one instead - org_id
        // and name are untouched, isolating the instance_id component.
        let mut forged = op.clone();
        forged.body.resource_id = crate::sync::resource_id::composite_resource_id(&[
            "tentabus-aaaaaaaa",
            "org-1",
            "orders.created",
        ]);
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        let result = apply_bus_topic(&tx, &forged);
        assert!(
            result.is_err(),
            "an op whose row_json.instance_id disagrees with resource_id must be rejected"
        );
    }

    /// SUM/tentabus/DECYZJE-2026-09-22.md, `R4-9e-ledger-leak`: a node that
    /// only hosts `"tentabus-00000001"` must not materialize a topic op for
    /// a SIBLING node's instance (`"tentabus-bbbbbbbb"`, deliberately never
    /// installed here) - the op is accepted (no error, cursor advances) but
    /// writes nothing.
    #[test]
    fn apply_bus_topic_skips_an_instance_this_node_does_not_host() {
        let db = bus_db();
        let mut row = bus_topic_row("org-1", "orders.created");
        row.instance_id = "tentabus-bbbbbbbb".to_string();
        let resource_id = crate::sync::resource_id::composite_resource_id(&[
            &row.instance_id,
            &row.org_id,
            &row.name,
        ]);
        let mut fields = BTreeMap::new();
        fields.insert(
            "row_json".to_string(),
            FieldValue::String(serde_json::to_string(&row).unwrap()),
        );
        let op = bus_operation(
            &row.org_id,
            "core.bus_topic",
            &resource_id,
            "bus_topics",
            "instance_id,org_id,name",
            ActionType::Insert,
            fields,
        );
        assert_eq!(
            apply_core_operation(&db, &op).unwrap(),
            0,
            "an unhosted instance's op must apply as a no-op, not an error"
        );
        assert!(
            repository::bus_topic_get(&db, "tentabus-bbbbbbbb", "org-1", "orders.created")
                .unwrap()
                .is_none(),
            "no row may be written for an instance this node never installed"
        );
    }

    /// The other half of the same rung: a node hosting BOTH instances
    /// materializes topics for both, independently - isolation is per
    /// instance, not "only ever the first one seeded".
    #[test]
    fn apply_bus_topic_materializes_every_hosted_instance() {
        let db = bus_db();
        seed_bus_instance_installed(&db, "tentabus-bbbbbbbb");

        let row_a = bus_topic_row("org-1", "orders.created");
        assert_eq!(
            apply_core_operation(&db, &bus_topic_op(&row_a, ActionType::Insert)).unwrap(),
            1
        );

        let mut row_b = bus_topic_row("org-1", "shipments.created");
        row_b.instance_id = "tentabus-bbbbbbbb".to_string();
        let resource_id_b = crate::sync::resource_id::composite_resource_id(&[
            &row_b.instance_id,
            &row_b.org_id,
            &row_b.name,
        ]);
        let mut fields_b = BTreeMap::new();
        fields_b.insert(
            "row_json".to_string(),
            FieldValue::String(serde_json::to_string(&row_b).unwrap()),
        );
        let op_b = bus_operation(
            &row_b.org_id,
            "core.bus_topic",
            &resource_id_b,
            "bus_topics",
            "instance_id,org_id,name",
            ActionType::Insert,
            fields_b,
        );
        assert_eq!(apply_core_operation(&db, &op_b).unwrap(), 1);

        assert!(
            repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders.created")
                .unwrap()
                .is_some()
        );
        assert!(
            repository::bus_topic_get(&db, "tentabus-bbbbbbbb", "org-1", "shipments.created")
                .unwrap()
                .is_some()
        );
    }

    /// A topic setting changed on another node must reach the configs this
    /// node's bus engines cache, and only an applied row may retire them.
    #[test]
    fn applied_bus_topic_retires_cached_topic_configs() {
        let db = bus_db();
        let mut row = bus_topic_row("org-1", "orders.retry");
        let before = crate::bus::topics::config_generation();
        assert_eq!(
            apply_core_operation(&db, &bus_topic_op(&row, ActionType::Insert)).unwrap(),
            1
        );
        let after_insert = crate::bus::topics::config_generation();
        assert!(after_insert > before, "an applied topic insert must move the generation");

        row.max_delivery_attempts = 3;
        row.updated_at_ms += 1;
        assert_eq!(
            apply_core_operation(&db, &at(bus_topic_op(&row, ActionType::Update), 2_000_000_000_000))
                .unwrap(),
            1
        );
        assert!(
            crate::bus::topics::config_generation() > after_insert,
            "an applied topic update must move the generation"
        );
    }

    /// Stamps `op` with HLC wall time `wall_ms` - the bus resources are
    /// HLC-LWW tracked, so a sequence of ops must carry increasing stamps.
    fn at(mut op: SyncOperation, wall_ms: i64) -> SyncOperation {
        op.body.hlc_timestamp.wall_time_ms = wall_ms;
        op
    }

    fn generation_at(wall_ms: i64) -> u64 {
        repository::bus_topic_generation_at(&HybridLogicalTimestamp {
            wall_time_ms: wall_ms,
            logical: 0,
            node_id: String::new(),
        })
    }

    fn incarnation(wall_ms: i64) -> repository::DbBusTopic {
        let mut row = bus_topic_row("org-1", "orders");
        row.generation = generation_at(wall_ms);
        row.created_at_ms = wall_ms;
        row
    }

    fn placement(
        generation: u64,
        leader: &str,
        epoch: u32,
    ) -> crate::bus::replication::assignment::PartitionAssignment {
        let mut a = test_assignment("org-1", "orders", 0, leader, epoch);
        a.topic_generation = generation;
        a
    }

    /// A topic deleted and created again under the same name restarts at
    /// epoch 1. Its placements must not be ordered against the deleted
    /// incarnation's by epoch: the delete takes the old rows with it, the old
    /// incarnation's late ops are dropped - before and after the re-creation
    /// lands - and the new incarnation's epoch-1 placement is admitted, where
    /// before it was refused as older than the dead epoch-3 row (and the dead
    /// partition kept electing leaders on every replica).
    #[test]
    fn a_recreated_topics_placement_is_not_ordered_against_the_deleted_incarnation() {
        const INSTANCE: &str = "tentabus-00000001";
        let db = bus_db();
        let first = incarnation(1_000);
        apply_core_operation(&db, &at(bus_topic_op(&first, ActionType::Insert), 1_000)).unwrap();
        let old = placement(first.generation, "node-a", 3);
        let old_op = at(bus_assignment_op(&old, ActionType::Insert), 1_100);
        assert_eq!(apply_core_operation(&db, &old_op).unwrap(), 1);

        apply_core_operation(&db, &at(bus_topic_op(&first, ActionType::Delete), 5_000)).unwrap();
        assert!(
            repository::bus_assignment_get(&db, INSTANCE, "org-1", "orders", 0)
                .unwrap()
                .is_none(),
            "the deleted incarnation's placement goes with the topic"
        );

        // A late op of the deleted incarnation - minted by a node that had
        // not seen the delete yet, so its stamp may even be later than the
        // new incarnation's - is dropped, not deferred until a topic of the
        // same name reappears, and does not take the partition's slot in
        // the LWW order: the new placement below still lands after it.
        let late = placement(first.generation, "node-a", 4);
        let late_op = at(bus_assignment_op(&late, ActionType::Insert), 9_000);
        assert_eq!(apply_core_operation(&db, &late_op).unwrap(), 0);

        let second = incarnation(5_500);
        apply_core_operation(&db, &at(bus_topic_op(&second, ActionType::Insert), 5_500)).unwrap();
        let fresh = placement(second.generation, "node-b", 1);
        let fresh_op = at(bus_assignment_op(&fresh, ActionType::Insert), 6_000);
        assert_eq!(apply_core_operation(&db, &fresh_op).unwrap(), 1);

        // Once the new row is here, the old incarnation is judged against it.
        let later = placement(first.generation, "node-a", 5);
        let later_op = at(bus_assignment_op(&later, ActionType::Insert), 9_500);
        assert_eq!(apply_core_operation(&db, &later_op).unwrap(), 0);
        let stored = repository::bus_assignment_get(&db, INSTANCE, "org-1", "orders", 0)
            .unwrap()
            .expect("the new incarnation's placement");
        assert_eq!(
            (
                stored.leader_node_id.as_str(),
                stored.leader_epoch,
                stored.topic_generation
            ),
            ("node-b", 1, second.generation)
        );

        // A placement of an incarnation whose row has not reached this node
        // waits for it.
        let ahead = placement(generation_at(7_500), "node-c", 1);
        let ahead_op = at(bus_assignment_op(&ahead, ActionType::Insert), 7_600);
        assert!(matches!(
            apply_core_operation(&db, &ahead_op),
            Err(SyncLedgerError::DeferredOrdering(_))
        ));
    }

    /// A copy writes a row it has from another copy to its ledger, and may do
    /// so when the organization is gone already.
    #[test]
    fn a_placement_of_a_deleted_organization_is_not_written() {
        let db = bus_db();
        let topic = incarnation(1_000);
        apply_core_operation(&db, &at(bus_topic_op(&topic, ActionType::Insert), 1_000)).unwrap();
        let held = placement(topic.generation, "node-a", 3);
        let held = at(bus_assignment_op(&held, ActionType::Insert), 1_100);
        assert_eq!(apply_core_operation(&db, &held).unwrap(), 1);

        db.write()
            .unwrap()
            .execute(
                "INSERT INTO organizations (org_id, name, slug, status, created_at) \
                 VALUES ('org-1', 'Szpital', 'szpital', 'deleted', datetime('now'))",
                [],
            )
            .unwrap();
        let learned = placement(topic.generation, "node-b", 4);
        let learned = at(bus_assignment_op(&learned, ActionType::Insert), 1_200);
        assert_eq!(apply_core_operation(&db, &learned).unwrap(), 0);
        let stored = repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders", 0)
            .unwrap()
            .expect("what the erasure has yet to remove");
        assert_eq!(stored.leader_epoch, 3);
    }

    /// Applies `ops` in the given order the way the inbox does: an op
    /// deferred for ordering is retried after the others, until a pass
    /// moves nothing.
    fn apply_like_the_inbox(db: &crate::db::DbPool, ops: &[SyncOperation]) {
        let mut pending: Vec<&SyncOperation> = ops.iter().collect();
        loop {
            let before = pending.len();
            pending.retain(|op| apply_core_operation(db, op).is_err());
            if pending.is_empty() || pending.len() == before {
                return;
            }
        }
    }

    fn topic_policy(subject: &str) -> repository::DbBusFieldPolicy {
        repository::DbBusFieldPolicy {
            instance_id: "tentabus-00000001".to_string(),
            org_id: "org-1".to_string(),
            topic: "orders".to_string(),
            subject_type: "user".to_string(),
            subject_id: subject.to_string(),
            direction: "read".to_string(),
            fields_json: r#"["pesel"]"#.to_string(),
            required_fields_json: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            masked_fields_json: None,
            hashed_fields_json: None,
        }
    }

    fn topic_policy_op(row: &repository::DbBusFieldPolicy, action: ActionType) -> SyncOperation {
        let capture = repository::bus_field_policy_write_capture(
            row,
            match action {
                ActionType::Delete => crate::sync::runtime::SqlWriteAction::Delete,
                _ => crate::sync::runtime::SqlWriteAction::Update,
            },
        )
        .expect("capture");
        bus_operation(
            &capture.org_id,
            &capture.resource_type.clone(),
            &capture.resource_id.clone(),
            &capture.table_name.clone(),
            &capture.primary_key.clone(),
            action,
            capture.changed_fields.clone(),
        )
    }

    // ---- M5: core.bus_bridge and the key of a bridge ------------------------

    fn bridge_row() -> repository::bus_bridges::DbBusBridge {
        repository::bus_bridges::DbBusBridge {
            instance_id: "tentabus-00000001".to_string(),
            org_id: "org-1".to_string(),
            bridge_id: "11111111-1111-4111-8111-111111111111".to_string(),
            name: "plant-mqtt".to_string(),
            kind: "mqtt".to_string(),
            enabled: false,
            environment: "dev".to_string(),
            endpoint_json: r#"{"hosts":["broker.example"]}"#.to_string(),
            tls_json: "{}".to_string(),
            auth_json: r#"{"mechanism":"plain","username":"svc"}"#.to_string(),
            limits_json: None,
            routes_json: "[]".to_string(),
            key_uid: "key-1".to_string(),
            created_by: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            generation: 1,
        }
    }

    fn bridge_op(row: &repository::bus_bridges::DbBusBridge, action: ActionType) -> SyncOperation {
        let capture = repository::bus_bridges::bus_bridge_write_capture(
            row,
            match action {
                ActionType::Delete => crate::sync::runtime::SqlWriteAction::Delete,
                _ => crate::sync::runtime::SqlWriteAction::Update,
            },
        )
        .expect("capture");
        bus_operation(
            &capture.org_id,
            &capture.resource_type.clone(),
            &capture.resource_id.clone(),
            &capture.table_name.clone(),
            &capture.primary_key.clone(),
            action,
            capture.changed_fields.clone(),
        )
    }

    fn stored_bridge(db: &crate::db::DbPool) -> Option<repository::bus_bridges::DbBusBridge> {
        repository::bus_bridges::bus_bridge_get(
            db,
            "tentabus-00000001",
            "org-1",
            "11111111-1111-4111-8111-111111111111",
        )
        .unwrap()
    }

    #[test]
    fn a_bridge_lands_on_a_hosting_node_and_not_on_another() {
        let db = bus_db();
        let op = at(bridge_op(&bridge_row(), ActionType::Update), 1_000);
        assert_eq!(apply_core_operation(&db, &op).unwrap(), 1);
        assert_eq!(stored_bridge(&db).unwrap().name, "plant-mqtt");

        let other = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        assert_eq!(apply_core_operation(&other, &op).unwrap(), 0);
        assert!(stored_bridge(&other).is_none(), "the configuration never lands there");
    }

    #[test]
    fn a_bridge_is_last_writer_wins_and_keeps_its_key_name_and_creation_stamp() {
        let db = bus_db();
        apply_core_operation(&db, &at(bridge_op(&bridge_row(), ActionType::Update), 1_000)).unwrap();
        let mut newer = bridge_row();
        newer.enabled = true;
        newer.updated_at_ms = 5;
        newer.generation = 2;
        newer.created_at_ms = 999;
        newer.name = "renamed".to_string();
        assert_eq!(
            apply_core_operation(&db, &at(bridge_op(&newer, ActionType::Update), 3_000)).unwrap(),
            1
        );
        let stored = stored_bridge(&db).unwrap();
        assert!(stored.enabled);
        assert_eq!(stored.generation, 2);
        assert_eq!(stored.name, "plant-mqtt", "name is immutable");
        assert_eq!(stored.created_at_ms, 1);

        let mut stale = bridge_row();
        stale.enabled = false;
        assert_eq!(
            apply_core_operation(&db, &at(bridge_op(&stale, ActionType::Update), 2_000)).unwrap(),
            0
        );
        assert!(stored_bridge(&db).unwrap().enabled);

        let mut other_key = newer.clone();
        other_key.key_uid = "key-2".to_string();
        assert!(apply_core_operation(&db, &at(bridge_op(&other_key, ActionType::Update), 4_000)).is_err());
        assert_eq!(stored_bridge(&db).unwrap().key_uid, "key-1");
    }

    #[test]
    fn a_bridge_payload_with_a_secret_like_key_or_a_bad_shape_is_refused() {
        let db = bus_db();
        let mut leaking = bridge_row();
        leaking.auth_json = r#"{"mechanism":"plain","password":"hunter2"}"#.to_string();
        assert!(apply_core_operation(&db, &at(bridge_op(&leaking, ActionType::Update), 1_000)).is_err());
        let mut bad = bridge_row();
        bad.routes_json = r#"{"not":"a list"}"#.to_string();
        assert!(apply_core_operation(&db, &at(bridge_op(&bad, ActionType::Update), 1_100)).is_err());
        assert!(stored_bridge(&db).is_none());
    }

    #[test]
    fn deleting_a_bridge_takes_its_secrets_with_it() {
        let db = bus_db();
        let row = bridge_row();
        apply_core_operation(&db, &at(bridge_op(&row, ActionType::Update), 1_000)).unwrap();
        assert_eq!(
            repository::bus_bridges::bus_bridge_secret_put(
                &db,
                &repository::bus_bridges::DbBusBridgeSecret {
                    instance_id: row.instance_id.clone(),
                    org_id: row.org_id.clone(),
                    bridge_id: row.bridge_id.clone(),
                    name: "password".to_string(),
                    place: "kafka-1:9092".to_string(),
                    encrypted_value: Some("ciphertext".to_string()),
                    hlc: HybridLogicalTimestamp { wall_time_ms: 5, logical: 0, node_id: "n".to_string() },
                    updated_by: None,
                },
            )
            .unwrap(),
            repository::bus_bridges::SecretPut::Written
        );
        apply_core_operation(&db, &at(bridge_op(&row, ActionType::Delete), 2_000)).unwrap();
        assert!(stored_bridge(&db).is_none());
        assert!(repository::bus_bridges::bus_bridge_secret_list_all(&db).unwrap().is_empty());
    }

    #[test]
    fn an_old_bridge_row_with_null_optionals_is_tolerated() {
        let db = bus_db();
        let mut json: serde_json::Value = serde_json::to_value(bridge_row()).unwrap();
        json.as_object_mut().unwrap().remove("limits_json");
        json.as_object_mut().unwrap().remove("created_by");
        let row: repository::bus_bridges::DbBusBridge = serde_json::from_value(json).unwrap();
        assert_eq!(
            apply_core_operation(&db, &at(bridge_op(&row, ActionType::Update), 1_000)).unwrap(),
            1
        );
    }

    fn api_key_update_op(uid: &str, verifier: &str) -> SyncOperation {
        let mut fields = BTreeMap::new();
        for (k, v) in [
            ("key_verifier", verifier),
            ("key_prefix", "sk-...x"),
            ("name", "Mostek: plant-mqtt"),
            ("key_type", "general"),
        ] {
            fields.insert(k.to_string(), FieldValue::String(v.to_string()));
        }
        fields.insert("subject_id".to_string(), FieldValue::Null);
        fields.insert("rate_limit_rps".to_string(), FieldValue::I64(60));
        fields.insert("is_active".to_string(), FieldValue::Bool(true));
        bus_operation("org-1", "core.api_key", uid, "api_keys", "uid", ActionType::Update, fields)
    }

    #[test]
    fn a_replicated_update_cannot_give_a_bridge_key_a_token_verifier() {
        let db = bus_db();
        let placeholder = format!("{}abc", repository::bus_bridges::NO_TOKEN_VERIFIER_PREFIX);
        assert_eq!(
            apply_core_operation(&db, &at(api_key_update_op("key-1", &placeholder), 1_000)).unwrap(),
            1
        );
        let real = "a".repeat(64);
        assert_eq!(
            apply_core_operation(&db, &at(api_key_update_op("key-1", &real), 2_000)).unwrap(),
            0
        );
        let stored = repository::get_api_key_by_uid(&db, "key-1").unwrap().unwrap();
        assert_eq!(stored.key_verifier, placeholder);
        // An ordinary key still rotates.
        apply_core_operation(&db, &at(api_key_update_op("key-2", &"b".repeat(64)), 3_000)).unwrap();
        assert_eq!(
            apply_core_operation(&db, &at(api_key_update_op("key-2", &real), 4_000)).unwrap(),
            1
        );
    }

    /// What an OLDER node does with what a newer one replicates: an op for a
    /// table it does not know, and a rule row its CHECK refuses, are both plain
    /// (terminal) errors - not ordering deferrals - so the runtime's inbox drain
    /// (`classify_inbox_failure`) records a conflict for that one op and moves
    /// on; the node's chain frontier advances at admission, never at apply, so
    /// replication of everything else does not stall.
    #[test]
    fn an_older_node_meets_a_bridge_op_and_an_api_key_rule_as_terminal_errors_not_deferrals() {
        let db = bus_db();
        let mut op = bridge_op(&bridge_row(), ActionType::Update);
        op.body.table_name = "bus_bridges_from_the_future".to_string();
        let err = apply_core_operation(&db, &op).unwrap_err();
        assert!(
            matches!(&err, SyncLedgerError::Runtime(m) if m.contains("unknown core sync table")),
            "{err:?}"
        );
        // A CHECK refusal (the rule table of a node below v216 has no 'api_key')
        // is not an ordering gap either.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (subject_type TEXT CHECK(subject_type IN ('user','group','addon','any')))",
        )
        .unwrap();
        let refused = conn.execute("INSERT INTO t VALUES ('api_key')", []).unwrap_err();
        assert!(matches!(sql_error(refused), SyncLedgerError::Runtime(_)));
    }

    /// The storage helpers of other modules answer with `anyhow`: an outage in
    /// their chain must not turn into the text of a terminal error.
    #[test]
    fn an_outage_behind_a_storage_helper_stays_an_outage() {
        let failed = |code| {
            let sqlite = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
            store_error("apply", anyhow::Error::from(sqlite).context("upsert"))
        };
        assert!(matches!(
            failed(rusqlite::ffi::SQLITE_BUSY),
            SyncLedgerError::StoreBusy(_)
        ));
        assert!(matches!(
            failed(rusqlite::ffi::SQLITE_FULL),
            SyncLedgerError::StoreFailing(_)
        ));
        assert!(matches!(
            failed(rusqlite::ffi::SQLITE_CONSTRAINT),
            SyncLedgerError::Runtime(_)
        ));

        // The helpers themselves: each used to hand over a text or nothing.
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = db.write().unwrap();
        conn.pragma_update(None, "query_only", true).unwrap();
        let tx = conn.transaction().unwrap();
        let refused = crate::provider_accounts::repository::forget_node_tx(&tx, "n").unwrap_err();
        assert!(matches!(
            store_error("removed node's accounts", refused),
            SyncLedgerError::StoreFailing(_)
        ));
        drop(tx);
        conn.pragma_update(None, "query_only", false).unwrap();
        conn.execute_batch("DROP TABLE vm_access_decisions; DROP TABLE vm_access_requests")
            .unwrap();
        assert!(crate::tentavm::access::load(&conn, "i", "o", "r").is_err());
        conn.execute_batch("DROP TABLE addon_visibility").unwrap();
        let tx = conn.transaction().unwrap();
        let uninstall = bus_operation(
            DEFAULT_ORG_ID,
            "core.addon_instance",
            "w11-addon",
            "addons",
            "addon_id",
            ActionType::Delete,
            BTreeMap::new(),
        );
        assert!(apply_addon_instance(&tx, &uninstall).is_err());
    }

    /// A key deleted on one node takes its own field-policy rules with it on
    /// every node, even where the rules' tombstones never arrive (an older node
    /// deletes the key without publishing them, or a publish failed). The rules
    /// of other keys and of people stay.
    #[test]
    fn a_replicated_key_delete_removes_the_keys_own_rules_on_every_node() {
        let (node_a, node_b) = (bus_db(), bus_db());
        let key_rule = |subject_type: &str, subject_id: &str| {
            let mut row = topic_policy(subject_id);
            row.subject_type = subject_type.to_string();
            row
        };
        let rules = [
            key_rule("api_key", "key-1"),
            key_rule("api_key", "key-2"),
            key_rule("user", "key-1"),
        ];
        for node in [&node_a, &node_b] {
            for (key, filler) in [("key-1", "c"), ("key-2", "d")] {
                apply_core_operation(node, &at(api_key_update_op(key, &filler.repeat(64)), 1_000)).unwrap();
            }
            for (i, rule) in rules.iter().enumerate() {
                apply_core_operation(node, &at(topic_policy_op(rule, ActionType::Update), 1_100 + i as i64))
                    .unwrap();
            }
        }
        // Node A deletes key-1 locally (rules removed in the same transaction);
        // only the key's tombstone is replicated to B.
        let (affected, _, removed) = repository::delete_api_key_with_policies(&node_a, "key-1").unwrap();
        assert_eq!((affected, removed), (1, 1));
        let tombstone = bus_operation(
            "org-1",
            "core.api_key",
            "key-1",
            "api_keys",
            "uid",
            ActionType::Delete,
            BTreeMap::new(),
        );
        apply_core_operation(&node_b, &at(tombstone, 2_000)).unwrap();
        for node in [&node_a, &node_b] {
            assert!(repository::get_api_key_by_uid(node, "key-1").unwrap().is_none());
            let left: Vec<(String, String)> = {
                let conn = node.read().unwrap();
                let mut stmt = conn
                    .prepare("SELECT subject_type, subject_id FROM bus_field_policies ORDER BY 1, 2")
                    .unwrap();
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap()
            };
            assert_eq!(
                left,
                vec![
                    ("api_key".to_string(), "key-2".to_string()),
                    ("user".to_string(), "key-1".to_string()),
                ]
            );
        }
    }

    /// One `resource_permissions` row of the topic "orders"' ACL, as
    /// `resource_permissions::set_with_action_tx` replicates it.
    fn topic_acl_op(subject_type: &str, subject_id: &str, action: &str) -> SyncOperation {
        let acl = crate::services::bus_authorizer::topic_acl_resource_id(
            "tentabus-00000001",
            "org-1",
            "orders",
        );
        let descriptor = crate::sync::core_registry::descriptor_for_kind(
            CoreSyncResourceKind::ResourcePermission,
        );
        let mut fields = BTreeMap::new();
        for (k, v) in [
            ("resource_type", "topic"),
            ("resource_id", acl.as_str()),
            ("subject_type", subject_type),
            ("subject_id", subject_id),
            ("action", action),
            ("access_level", "allow"),
        ] {
            fields.insert(k.to_string(), FieldValue::String(v.to_string()));
        }
        let id = crate::sync::resource_id::composite_resource_id(&[
            "topic",
            &acl,
            subject_type,
            subject_id,
            action,
        ]);
        bus_operation(
            "org-1",
            descriptor.resource_type,
            &id,
            descriptor.table_name,
            &id,
            ActionType::Update,
            fields,
        )
    }

    fn topic_rules(db: &crate::db::DbPool) -> (Vec<String>, Vec<String>) {
        let policies = repository::bus_field_policy_list_for_topic(
            db,
            "tentabus-00000001",
            "org-1",
            "orders",
        )
        .unwrap()
        .into_iter()
        .map(|p| p.subject_id)
        .collect();
        let acl = crate::services::bus_authorizer::topic_acl_resource_id(
            "tentabus-00000001",
            "org-1",
            "orders",
        );
        let entries = repository::resource_permissions::list_for_resource(db, "topic", &acl)
            .unwrap()
            .into_iter()
            .map(|r| r.subject_id)
            .collect();
        (policies, entries)
    }

    /// A delete that reaches this node from a peer takes the topic's
    /// data-hiding rules and access entries with it - also those written
    /// here, which the deleting peer never had and so never names - and no
    /// rule of the deleted topic reaches the topic re-created under its name,
    /// in any delivery order. The re-created topic's own rules, written after
    /// the delete, stay. Neither table is keyed by incarnation, so this holds
    /// by HLC order: every rule of the old topic is stamped before its delete.
    #[test]
    fn a_remote_delete_takes_the_topics_rules_and_a_recreation_inherits_none() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let old_policy = at(topic_policy_op(&topic_policy("anna"), ActionType::Update), 1_500);
        let old_entry = at(topic_acl_op("group", "ksiegowosc", "read"), 1_600);
        let mut delete = at(bus_topic_op(&first, ActionType::Delete), 2_000);
        delete.body.hlc_timestamp.node_id = "node-z".to_string();
        let second = incarnation(3_000);
        let recreate = at(bus_topic_op(&second, ActionType::Insert), 3_000);
        let new_policy = at(topic_policy_op(&topic_policy("bob"), ActionType::Update), 3_500);

        let check = |prefix: &[&SyncOperation],
                     concurrent: &[SyncOperation],
                     suffix: &[&SyncOperation]| {
            for order in permutations(concurrent) {
                let db = bus_db();
                let ops: Vec<SyncOperation> = prefix
                    .iter()
                    .map(|o| (*o).clone())
                    .chain(order)
                    .chain(suffix.iter().map(|o| (*o).clone()))
                    .collect();
                apply_like_the_inbox(&db, &ops);
                let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
                    .unwrap()
                    .map(|r| r.generation);
                assert_eq!(row, Some(second.generation));
                assert_eq!(
                    topic_rules(&db),
                    (vec!["bob".to_string()], Vec::<String>::new()),
                    "order: {:?}",
                    ops.iter()
                        .map(|o| (o.body.table_name.clone(), o.body.hlc_timestamp.wall_time_ms))
                        .collect::<Vec<_>>()
                );
            }
        };
        // The old topic's rules in every position around its delete and the
        // re-creation; the new topic's rule last.
        check(
            &[&create],
            &[old_policy.clone(), old_entry.clone(), delete.clone(), recreate.clone()],
            &[&new_policy],
        );
        // The new topic's rule reaching a node before the delete it follows.
        check(
            &[&create, &old_policy, &old_entry],
            &[delete, recreate, new_policy],
            &[],
        );
    }

    /// A node that never held the old incarnation (C) still ends without its
    /// rules. B wrote a rule on g1 that only B had, and dropped it when A's
    /// delete reached B - no op names that removal. C receives B's rule
    /// first (nothing about the topic yet: applied), then the re-creation g2,
    /// then g1's delete, which loses to g2. The rule must not be enforced on
    /// g2 - nor when it reaches C after the re-creation.
    #[test]
    fn a_node_that_never_held_the_old_topic_drops_its_rules_at_the_re_creation() {
        let first = incarnation(1_000);
        let b_rule = at(topic_policy_op(&topic_policy("anna"), ActionType::Update), 1_500);
        let b_entry = at(topic_acl_op("group", "ksiegowosc", "read"), 1_600);
        let delete = at(bus_topic_op(&first, ActionType::Delete), 2_000);
        let second = incarnation(3_000);
        let recreate = at(bus_topic_op(&second, ActionType::Insert), 3_000);

        for ops in [
            vec![b_rule.clone(), b_entry.clone(), recreate.clone(), delete.clone()],
            vec![recreate.clone(), b_rule.clone(), b_entry.clone(), delete.clone()],
        ] {
            let db = bus_db();
            apply_like_the_inbox(&db, &ops);
            let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
                .unwrap()
                .map(|r| r.generation);
            assert_eq!(row, Some(second.generation));
            assert_eq!(topic_rules(&db), (Vec::<String>::new(), Vec::<String>::new()));
        }
    }

    /// F4 B7: a replicated read rule lands with the fields it masks and hashes
    /// (the key never travels with it), and a row from a peer that predates
    /// them lands with neither.
    #[test]
    fn a_replicated_rule_lands_with_its_masked_and_hashed_fields() {
        let db = bus_db();
        let create = at(bus_topic_op(&incarnation(1_000), ActionType::Insert), 1_000);
        let mut rule = topic_policy("anna");
        rule.fields_json = r#"["id"]"#.to_string();
        rule.masked_fields_json = Some(r#"["pesel"]"#.to_string());
        rule.hashed_fields_json = Some(r#"["name"]"#.to_string());
        apply_like_the_inbox(
            &db,
            &[create, at(topic_policy_op(&rule, ActionType::Update), 1_500)],
        );
        let stored = repository::bus_field_policy_get(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
            "user",
            "anna",
            "read",
        )
        .unwrap()
        .expect("the rule landed");
        assert_eq!(stored.fields_json, r#"["id"]"#);
        assert_eq!(stored.masked_fields_json.as_deref(), Some(r#"["pesel"]"#));
        assert_eq!(stored.hashed_fields_json.as_deref(), Some(r#"["name"]"#));

        let older_peer = r#"{"instance_id":"tentabus-00000001","org_id":"org-1","topic":"orders","subject_type":"user","subject_id":"bob","direction":"read","fields_json":"[\"pesel\"]","required_fields_json":null,"created_at_ms":1,"updated_at_ms":1}"#;
        let decoded: repository::DbBusFieldPolicy = serde_json::from_str(older_peer).unwrap();
        assert!(decoded.masked_fields_json.is_none() && decoded.hashed_fields_json.is_none());
    }

    /// F4 B7 review R1 P3-10: a replicated rule whose lists are not JSON arrays
    /// of names would fail every read of its topic; it is refused and nothing
    /// is stored.
    #[test]
    fn a_replicated_rule_with_a_malformed_list_is_refused() {
        let create = at(bus_topic_op(&incarnation(1_000), ActionType::Insert), 1_000);
        for (column, bad) in [
            ("masked_fields_json", "not json"),
            ("hashed_fields_json", r#"{"a":1}"#),
            ("masked_fields_json", "[1,2]"),
            ("required_fields_json", "\"x\""),
            ("fields_json", "{"),
        ] {
            let db = bus_db();
            apply_like_the_inbox(&db, &[create.clone()]);
            let mut rule = topic_policy("anna");
            let bad = Some(bad.to_string());
            match column {
                "masked_fields_json" => rule.masked_fields_json = bad,
                "hashed_fields_json" => rule.hashed_fields_json = bad,
                "required_fields_json" => rule.required_fields_json = bad,
                _ => rule.fields_json = bad.unwrap(),
            }
            let op = at(topic_policy_op(&rule, ActionType::Update), 1_500);
            assert!(
                matches!(apply_core_operation(&db, &op), Err(SyncLedgerError::Runtime(_))),
                "{column}"
            );
            assert!(repository::bus_field_policy_get(
                &db,
                "tentabus-00000001",
                "org-1",
                "orders",
                "user",
                "anna",
                "read",
            )
            .unwrap()
            .is_none());
        }
    }

    /// Migration 177: a replicated `'addon'` entry of a topic's access list
    /// lands as an addon row - distinct from a `'user'` row with the same id,
    /// which lands beside it - while an addon entry on any other resource is
    /// refused (nothing would ever consult it).
    #[test]
    fn a_replicated_addon_topic_entry_lands_as_its_own_subject() {
        let db = bus_db();
        let create = at(bus_topic_op(&incarnation(1_000), ActionType::Insert), 1_000);
        let addon = at(topic_acl_op("addon", "asystent-lekarza", "read"), 1_500);
        let user = at(topic_acl_op("user", "asystent-lekarza", "read"), 1_600);
        apply_like_the_inbox(&db, &[create, addon, user]);
        let acl = crate::services::bus_authorizer::topic_acl_resource_id(
            "tentabus-00000001",
            "org-1",
            "orders",
        );
        let mut subjects: Vec<(String, String)> =
            repository::resource_permissions::list_for_resource(&db, "topic", &acl)
                .unwrap()
                .into_iter()
                .map(|r| (r.subject_type, r.subject_id))
                .collect();
        subjects.sort();
        assert_eq!(
            subjects,
            vec![
                ("addon".to_string(), "asystent-lekarza".to_string()),
                ("user".to_string(), "asystent-lekarza".to_string()),
            ]
        );

        let descriptor = crate::sync::core_registry::descriptor_for_kind(
            CoreSyncResourceKind::ResourcePermission,
        );
        let mut fields = BTreeMap::new();
        for (k, v) in [
            ("resource_type", "model"),
            ("resource_id", "gpt"),
            ("subject_type", "addon"),
            ("subject_id", "asystent-lekarza"),
            ("action", "*"),
            ("access_level", "deny"),
        ] {
            fields.insert(k.to_string(), FieldValue::String(v.to_string()));
        }
        let id = crate::sync::resource_id::composite_resource_id(&[
            "model",
            "gpt",
            "addon",
            "asystent-lekarza",
        ]);
        let model_entry = bus_operation(
            "org-1",
            descriptor.resource_type,
            &id,
            descriptor.table_name,
            &id,
            ActionType::Update,
            fields,
        );
        assert!(matches!(
            apply_core_operation(&db, &model_entry),
            Err(SyncLedgerError::Runtime(_))
        ));
        assert!(
            repository::resource_permissions::list_for_resource(&db, "model", "gpt")
                .unwrap()
                .is_empty()
        );
    }

    /// The HIGH case behind migration 177 keeping stand-in rows: a `'user'`
    /// deny with an addon's id written before the upgrade is still in the
    /// ledger and replays unchanged - to a node joining later, rebuilt, or
    /// installing the addon only afterwards. Replayed, it must still deny the
    /// addon (and only an `'addon'` row could allow it).
    #[test]
    fn a_replayed_user_deny_with_an_addon_id_still_denies_the_addon() {
        use crate::auth::actor::ActorKind;
        let db = bus_db();
        let create = at(bus_topic_op(&incarnation(1_000), ActionType::Insert), 1_000);
        let mut stand_in = at(topic_acl_op("user", "asystent-lekarza", "read"), 1_500);
        stand_in.body.changed_fields.insert(
            "access_level".to_string(),
            FieldValue::String("deny".to_string()),
        );
        apply_like_the_inbox(&db, &[create, stand_in]);
        // Installed only now, after the row arrived.
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, name, version) VALUES ('asystent-lekarza', 'A', '1')",
                [],
            )
            .unwrap();
        let acl = crate::services::bus_authorizer::topic_acl_resource_id(
            "tentabus-00000001",
            "org-1",
            "orders",
        );
        let check = |kind| {
            repository::resource_permissions::rule(
                &db.read().unwrap(),
                "topic",
                &acl,
                "read",
                kind,
                "asystent-lekarza",
            )
            .unwrap()
        };
        assert_eq!(check(ActorKind::Addon), Some(false));
        assert_eq!(check(ActorKind::User), Some(false));
    }

    fn dlq_row(wall_ms: i64) -> repository::DbBusTopic {
        let mut row = bus_topic_row("org-1", "__dlq.orders");
        row.generation = generation_at(wall_ms);
        row.created_at_ms = wall_ms;
        row
    }

    fn dlq_present(db: &crate::db::DbPool) -> bool {
        repository::bus_topic_get(db, "tentabus-00000001", "org-1", "__dlq.orders")
            .unwrap()
            .is_some()
    }

    /// A dead-letter topic lives only beside its source: the source's delete
    /// takes a DLQ this node created itself, and a DLQ created elsewhere for
    /// the deleted source (a node that had not applied the delete yet) is
    /// not written here. A DLQ of a re-created source waits for it.
    #[test]
    fn a_dead_letter_topic_does_not_outlive_its_deleted_source() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let dlq = at(bus_topic_op(&dlq_row(1_500), ActionType::Insert), 1_500);
        let delete = at(bus_topic_op(&first, ActionType::Delete), 2_000);

        // The DLQ was here before the delete: the delete takes it.
        let db = bus_db();
        apply_like_the_inbox(&db, &[create.clone(), dlq.clone()]);
        assert!(dlq_present(&db));
        apply_like_the_inbox(&db, &[delete.clone()]);
        assert!(!dlq_present(&db), "the source's delete takes its DLQ");

        // The DLQ arrives after the delete: it belongs to the deleted source.
        let db = bus_db();
        apply_like_the_inbox(&db, &[create.clone(), delete.clone(), dlq.clone()]);
        assert!(!dlq_present(&db), "a DLQ of a deleted source is not written");

        // A DLQ of the re-created source waits for the source, in any order.
        let second = incarnation(3_000);
        let recreate = at(bus_topic_op(&second, ActionType::Insert), 3_000);
        let new_dlq = at(bus_topic_op(&dlq_row(3_500), ActionType::Insert), 3_500);
        for ops in [
            vec![create.clone(), delete.clone(), new_dlq.clone(), recreate.clone()],
            vec![create.clone(), delete.clone(), recreate.clone(), new_dlq.clone()],
        ] {
            let db = bus_db();
            apply_like_the_inbox(&db, &ops);
            assert!(dlq_present(&db), "the re-created source's DLQ is written");
        }
    }

    /// A deny set on another node reaches a consumer already reading here:
    /// applying the replicated entry moves the ACL generation, so the open
    /// consumer re-checks its topic on its next fetch and is refused.
    #[test]
    fn a_replicated_deny_stops_a_consumer_already_reading_here() {
        use crate::bus::{
            BusCallContext, BusInitConfig, BusService, BusServiceError, ConsumerConfig,
            PublishBatch, PublishRecord,
        };
        let db = bus_db();
        let instance = crate::bus::instance::BusInstanceId::parse("tentabus-00000001").unwrap();
        let checker = std::sync::Arc::new(crate::addon::permissions::PermissionChecker::new(
            db.clone(),
        ));
        for perm in ["bus.read", "bus.write", "bus.admin"] {
            repository::upsert_permission(
                &db,
                instance.as_str(),
                "user",
                "anna",
                perm,
                "allow",
                None,
            )
            .unwrap();
        }
        checker.refresh_addon(instance.as_str());
        let local = rusqlite::Connection::open_in_memory().unwrap();
        crate::bus::db::migrate(&local).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let svc = BusService::new(BusInitConfig {
            instance_id: instance.clone(),
            local_db: std::sync::Arc::new(crate::db::Db::from_connection(local)),
            bus_dir: dir.path().join("bus"),
            db: db.clone(),
            authorizer: std::sync::Arc::new(
                crate::services::bus_authorizer::InstanceBusAuthorizer::new(
                    db.clone(),
                    instance.clone(),
                    checker,
                ),
            ),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: crate::bus::DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))),
        })
        .unwrap();
        let ctx = BusCallContext {
            instance_id: instance,
            org_id: "org-1".to_string(),
            actor: Some("anna".to_string()),
            actor_kind: crate::auth::actor::ActorKind::User,
            correlation_id: None,
            origin: "test".to_string(),
        };
        svc.create_topic(&ctx, "orders", crate::bus::topics::TopicOptions::default())
            .unwrap();
        svc.publish(
            &ctx,
            "orders",
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![PublishRecord {
                    key: None,
                    headers: vec![],
                    payload: bytes::Bytes::from_static(b"{}"),
                    timestamp_ms: 1,
                    schema_id: 0,
                    seq: None,
                }],
            },
        )
        .unwrap();
        let consumer = svc
            .open_consumer(
                &ctx,
                "lekarze",
                &["orders".to_string()],
                ConsumerConfig {
                    commit_mode: crate::bus::groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        consumer.fetch(1024, 20).expect("allowed before the deny");

        // Stamped after the topic's creation here: the deny is the current
        // topic's, as it would be on the node that set it.
        let mut deny = topic_acl_op("user", "anna", "read");
        deny.body
            .changed_fields
            .insert("access_level".to_string(), FieldValue::String("deny".to_string()));
        let deny = at(deny, crate::bus::now_ms() + 60_000);
        assert_eq!(apply_core_operation(&db, &deny).unwrap(), 1);
        assert!(matches!(
            consumer.fetch(1024, 20),
            Err(BusServiceError::PermissionDenied { .. })
        ));
    }

    /// Two deletes of one incarnation (one of them concurrent with and later
    /// delivered than a re-creation elsewhere) and the re-creation itself,
    /// delivered in different orders on different nodes. The incarnation a
    /// node settles on must follow the topic row's own LWW order, so every
    /// node ends up with the same row and the same placement - a marker kept
    /// outside that order let the nodes disagree for good.
    #[test]
    fn nodes_converge_on_one_incarnation_whatever_order_deletes_and_a_recreation_arrive_in() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let old_placement = at(
            bus_assignment_op(
                &placement(first.generation, "node-a", 2),
                ActionType::Insert,
            ),
            1_100,
        );
        let mut delete_z = at(bus_topic_op(&first, ActionType::Delete), 2_000);
        delete_z.body.hlc_timestamp.node_id = "node-z".to_string();
        let mut delete_x = at(bus_topic_op(&first, ActionType::Delete), 3_000);
        delete_x.body.hlc_timestamp.node_id = "node-x".to_string();
        let second = incarnation(4_000);
        let recreate = at(bus_topic_op(&second, ActionType::Insert), 4_000);
        let new_placement = at(
            bus_assignment_op(
                &placement(second.generation, "node-y", 1),
                ActionType::Insert,
            ),
            4_100,
        );

        let orders: [Vec<&SyncOperation>; 3] = [
            vec![
                &create,
                &old_placement,
                &delete_z,
                &delete_x,
                &recreate,
                &new_placement,
            ],
            vec![
                &create,
                &delete_x,
                &recreate,
                &new_placement,
                &old_placement,
                &delete_z,
            ],
            vec![
                &create,
                &recreate,
                &old_placement,
                &new_placement,
                &delete_x,
                &delete_z,
            ],
        ];
        let mut outcomes = Vec::new();
        for order in orders {
            let db = bus_db();
            let ops: Vec<SyncOperation> = order.into_iter().cloned().collect();
            apply_like_the_inbox(&db, &ops);
            let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
                .unwrap()
                .map(|r| r.generation);
            let placed =
                repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders", 0)
                    .unwrap()
                    .map(|a| (a.leader_node_id, a.leader_epoch, a.topic_generation));
            outcomes.push((row, placed));
        }
        let expected = (
            Some(second.generation),
            Some(("node-y".to_string(), 1, second.generation)),
        );
        for outcome in &outcomes {
            assert_eq!(outcome, &expected, "every delivery order: {outcomes:?}");
        }
    }

    /// B deletes the topic and re-creates it; A, not having seen either,
    /// edits the deleted incarnation with a LATER stamp than the
    /// re-creation. Under plain HLC order A's edit reverted B and C to the
    /// deleted incarnation and dropped the new placement - refused there for
    /// good afterwards - while A kept serving the deleted topic. Ordered by
    /// incarnation first, every delivery order settles on the re-creation.
    #[test]
    fn a_late_edit_of_a_deleted_incarnation_never_reverts_its_re_creation() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let delete = at(bus_topic_op(&first, ActionType::Delete), 2_000);
        let second = incarnation(3_000);
        let recreate = at(bus_topic_op(&second, ActionType::Insert), 3_000);
        let new_placement = at(
            bus_assignment_op(
                &placement(second.generation, "node-b", 1),
                ActionType::Insert,
            ),
            3_100,
        );
        let mut stale = first.clone();
        stale.retention_ms += 1;
        let mut stale_edit = at(bus_topic_op(&stale, ActionType::Update), 4_000);
        stale_edit.body.hlc_timestamp.node_id = "node-a".to_string();

        let orders: [Vec<&SyncOperation>; 3] = [
            // B and C: the edit arrives last.
            vec![&create, &delete, &recreate, &new_placement, &stale_edit],
            // A: its own edit first, B's delete and re-creation after it.
            vec![&create, &stale_edit, &delete, &recreate, &new_placement],
            vec![&create, &recreate, &stale_edit, &new_placement, &delete],
        ];
        for order in orders {
            let db = bus_db();
            let ops: Vec<SyncOperation> = order.into_iter().cloned().collect();
            apply_like_the_inbox(&db, &ops);
            let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
                .unwrap()
                .expect("the re-created topic");
            assert_eq!(
                (row.generation, row.retention_ms),
                (second.generation, second.retention_ms),
                "the re-creation, not the edit of the deleted incarnation"
            );
            let placed =
                repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders", 0)
                    .unwrap()
                    .map(|a| (a.leader_node_id, a.topic_generation));
            assert_eq!(placed, Some(("node-b".to_string(), second.generation)));
        }
    }

    /// Every ordering of `ops`.
    fn permutations(ops: &[SyncOperation]) -> Vec<Vec<SyncOperation>> {
        if ops.len() <= 1 {
            return vec![ops.to_vec()];
        }
        let mut all = Vec::new();
        for i in 0..ops.len() {
            let mut rest = ops.to_vec();
            let first = rest.remove(i);
            for mut tail in permutations(&rest) {
                tail.insert(0, first.clone());
                all.push(tail);
            }
        }
        all
    }

    /// What one node ended with: the topic row's (generation, retention)
    /// and the partition-0 placement's generation.
    type NodeOutcome = (Option<(u64, i64)>, Option<u64>);

    /// Applies `prefix`, then `concurrent` in every order, each on a fresh
    /// node, and returns what each node ended with.
    fn outcomes_of_every_order(
        prefix: &[SyncOperation],
        concurrent: &[SyncOperation],
    ) -> Vec<NodeOutcome> {
        permutations(concurrent)
            .into_iter()
            .map(|order| {
                let db = bus_db();
                let ops: Vec<SyncOperation> = prefix.iter().cloned().chain(order).collect();
                apply_like_the_inbox(&db, &ops);
                let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
                    .unwrap()
                    .map(|r| (r.generation, r.retention_ms));
                let placed =
                    repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders", 0)
                        .unwrap()
                        .map(|a| a.topic_generation);
                (row, placed)
            })
            .collect()
    }

    /// I2 case 1: a delete of incarnation `g` and a later-stamped edit of the
    /// same `g`, concurrent. One key orders both - (g, stamp) - so every
    /// node ends the same, whichever arrives first.
    #[test]
    fn a_delete_and_a_later_edit_of_one_incarnation_converge_in_every_order() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let mut delete = at(bus_topic_op(&first, ActionType::Delete), 2_000);
        delete.body.hlc_timestamp.node_id = "node-z".to_string();
        let mut edited = first.clone();
        edited.retention_ms += 1;
        let mut edit = at(bus_topic_op(&edited, ActionType::Update), 3_000);
        edit.body.hlc_timestamp.node_id = "node-a".to_string();

        let outcomes = outcomes_of_every_order(&[create], &[delete, edit]);
        for outcome in &outcomes {
            assert_eq!(
                outcome.0,
                Some((first.generation, edited.retention_ms)),
                "every delivery order: {outcomes:?}"
            );
        }
    }

    /// I2 case 2: D deletes `g` and re-creates `g'` (stamped 2000); A,
    /// concurrently, deletes `g` stamped 3000 - after the re-creation. A
    /// delete keyed by its own stamp outranked the re-creation where it
    /// arrived first, while D refused it: the nodes split for good. Keyed by
    /// the generation it removed, A's delete concerns `g` and loses to `g'`
    /// everywhere, and so does every placement of `g'`.
    #[test]
    fn a_concurrent_delete_of_the_old_incarnation_never_removes_its_re_creation() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let mut d_delete = at(bus_topic_op(&first, ActionType::Delete), 1_500);
        d_delete.body.hlc_timestamp.node_id = "node-d".to_string();
        let second = incarnation(2_000);
        let mut d_create = at(bus_topic_op(&second, ActionType::Insert), 2_000);
        d_create.body.hlc_timestamp.node_id = "node-d".to_string();
        let placed = at(
            bus_assignment_op(
                &placement(second.generation, "node-d", 1),
                ActionType::Insert,
            ),
            2_100,
        );
        let mut a_delete = at(bus_topic_op(&first, ActionType::Delete), 3_000);
        a_delete.body.hlc_timestamp.node_id = "node-a".to_string();

        let outcomes = outcomes_of_every_order(&[create], &[d_delete, d_create, placed, a_delete]);
        assert_eq!(outcomes.len(), 24);
        for outcome in &outcomes {
            assert_eq!(
                outcome,
                &(
                    Some((second.generation, second.retention_ms)),
                    Some(second.generation)
                ),
                "every delivery order: {outcomes:?}"
            );
        }
    }

    /// A holds G1, deletes it, re-creates G2; B deletes G2. A node still on
    /// G1 that receives B's delete first removes G1 - the tombstone must
    /// still close the order up to G2, or A's G2 insert arriving later
    /// resurrects G2 on that node alone. Every delivery order ends with no
    /// topic.
    #[test]
    fn a_delete_of_a_newer_incarnation_than_the_held_one_closes_the_order_up_to_it() {
        let first = incarnation(1_000);
        let create = at(bus_topic_op(&first, ActionType::Insert), 1_000);
        let mut del_first = at(bus_topic_op(&first, ActionType::Delete), 2_000);
        del_first.body.hlc_timestamp.node_id = "node-a".to_string();
        let second = incarnation(3_000);
        let mut create_second = at(bus_topic_op(&second, ActionType::Insert), 3_000);
        create_second.body.hlc_timestamp.node_id = "node-a".to_string();
        let mut del_second = at(bus_topic_op(&second, ActionType::Delete), 4_000);
        del_second.body.hlc_timestamp.node_id = "node-b".to_string();

        let outcomes =
            outcomes_of_every_order(&[create], &[del_first, create_second, del_second]);
        assert_eq!(outcomes.len(), 6);
        for outcome in &outcomes {
            assert_eq!(outcome.0, None, "every delivery order: {outcomes:?}");
        }
    }

    /// X5: a delete from a build before incarnations carries generation 0.
    /// The tombstone must name the generation actually removed here - named
    /// 0, a late placement of that removed incarnation looked like a
    /// re-creation still in flight and waited for good instead of being
    /// dropped.
    #[test]
    fn a_legacy_delete_tombstones_the_generation_it_actually_removed() {
        let db = bus_db();
        let row = incarnation(1_000);
        apply_core_operation(&db, &at(bus_topic_op(&row, ActionType::Insert), 1_000)).unwrap();
        let mut legacy = row.clone();
        legacy.generation = 0;
        apply_core_operation(&db, &at(bus_topic_op(&legacy, ActionType::Delete), 2_000)).unwrap();

        let late = placement(row.generation, "node-a", 1);
        let late_op = at(bus_assignment_op(&late, ActionType::Insert), 3_000);
        assert_eq!(
            apply_core_operation(&db, &late_op).unwrap(),
            0,
            "a placement of the removed incarnation is dropped, not deferred"
        );
    }

    /// A node told late of a delete has to know when it was: what the others
    /// counted under the name since is not the deleted topic's.
    #[test]
    fn a_late_delete_marks_the_instant_the_topic_was_deleted() {
        let row = incarnation(1_000);
        let mut told_late = at(bus_topic_op(&row, ActionType::Delete), 9_000);
        let old_build = told_late.clone();
        told_late.body.changed_fields.insert(
            repository::TOPIC_DELETED_AT_FIELD.to_string(),
            FieldValue::I64(2_000),
        );
        for (delete, deleted_at_ms) in [(told_late, 2_000), (old_build, 9_000)] {
            let db = bus_db();
            apply_core_operation(&db, &at(bus_topic_op(&row, ActionType::Insert), 1_000)).unwrap();
            apply_core_operation(&db, &delete).unwrap();
            let marks =
                repository::erasures::topic_erasures_due(&db, &row.instance_id, i64::MAX).unwrap();
            assert_eq!(marks.len(), 1);
            assert_eq!(marks[0].deleted_at_ms, deleted_at_ms);
        }
    }

    /// X5: the local delete, its row and its tombstone commit together. A
    /// tombstone that cannot be written leaves the topic in place and the
    /// caller told - never a delete nothing orders.
    #[test]
    fn a_local_delete_whose_tombstone_fails_deletes_nothing() {
        let db = bus_db();
        let row = incarnation(1_000);
        repository::bus_topic_create(&db, &row).unwrap();
        db.write()
            .unwrap()
            .execute("DROP TABLE bus_topic_tombstones", [])
            .unwrap();
        assert!(
            repository::bus_topic_delete(&db, &row.instance_id, &row.org_id, &row.name, None)
                .is_err()
        );
        assert!(
            repository::bus_topic_get(&db, &row.instance_id, &row.org_id, &row.name)
                .unwrap()
                .is_some(),
            "the delete must roll back with its tombstone"
        );
    }

    /// A topic row from a peer on a build before incarnations carries
    /// generation 0. It must not reset the incarnation this node holds, or
    /// every current placement would be dropped as another incarnation's.
    #[test]
    fn a_topic_update_without_an_incarnation_keeps_the_one_held() {
        let db = bus_db();
        let row = incarnation(1_000);
        apply_core_operation(&db, &at(bus_topic_op(&row, ActionType::Insert), 1_000)).unwrap();
        let placed = placement(row.generation, "node-a", 1);
        apply_core_operation(
            &db,
            &at(bus_assignment_op(&placed, ActionType::Insert), 1_100),
        )
        .unwrap();

        let mut legacy = row.clone();
        legacy.generation = 0;
        legacy.retention_ms += 1;
        apply_core_operation(&db, &at(bus_topic_op(&legacy, ActionType::Update), 2_000)).unwrap();

        let stored = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
            .unwrap()
            .expect("row");
        assert_eq!(stored.generation, row.generation);
        assert_eq!(stored.retention_ms, legacy.retention_ms);
        assert!(
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders", 0)
                .unwrap()
                .is_some()
        );
    }

    /// Same isolation, exercised on `apply_bus_partition_assignment` - the
    /// one materializer that ALSO reads `bus_topics` mid-apply (the parent
    /// topic's `environment`). An unhosted instance must be recognized and
    /// skipped BEFORE that lookup, or it would misread "topic not yet
    /// materialized" and retry forever instead of settling as a clean no-op.
    #[test]
    fn apply_bus_partition_assignment_skips_an_instance_this_node_does_not_host() {
        let db = bus_db();
        let mut assignment = test_assignment("org-1", "orders.created", 0, "node-1", 1);
        assignment.instance_id = "tentabus-bbbbbbbb".to_string();
        let op = bus_assignment_op(&assignment, ActionType::Insert);
        let result = apply_core_operation(&db, &op);
        assert_eq!(
            result.unwrap(),
            0,
            "an unhosted instance's assignment must apply as a no-op, not DeferredOrdering"
        );
    }

    /// C7: `create_topic`/`update_topic` refuse `delivery =
    /// 'fire_and_forget'` (the mode is not implemented - every topic is
    /// served at-least-once), so replication must not be the way around
    /// that check. The op still APPLIES - dropping a whole synced topic
    /// over a field that drives no runtime behaviour would cost more than
    /// storing the mode this node actually serves.
    #[test]
    fn bus_topic_fire_and_forget_is_coerced_to_at_least_once() {
        let db = bus_db();

        let mut row = bus_topic_row("org-1", "orders.legacy");
        row.delivery = "fire_and_forget".to_string();
        let op = bus_topic_op(&row, ActionType::Insert);
        assert_eq!(apply_core_operation(&db, &op).unwrap(), 1);

        let fetched = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders.legacy")
            .unwrap()
            .expect("topic materialized");
        assert_eq!(
            fetched.delivery, "at_least_once",
            "a replicated fire_and_forget must be stored as the mode this build serves"
        );
    }

    #[test]
    fn bus_partition_assignment_applies_when_no_stored_row_and_topic_exists() {
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();

        let assignment = test_assignment("org-1", "orders.created", 0, "node-a", 1);
        let op = bus_assignment_op(&assignment, ActionType::Insert);
        assert_eq!(apply_core_operation(&db, &op).unwrap(), 1);

        let stored =
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .expect("assignment materialized");
        assert_eq!(stored.leader_node_id, "node-a");
        assert_eq!(stored.leader_epoch, 1);
        assert_eq!(
            stored.environment, "test",
            "environment is inherited from the topic row"
        );
    }

    /// A materialized assignment row wakes the replication poll: it is how the
    /// node a partition was transferred to starts leading it within moments
    /// of the row arriving, not up to a poll interval later.
    #[test]
    fn a_materialized_bus_partition_assignment_wakes_the_replication_poll() {
        let _alone = crate::bus::replication::assignment::test_gate::exclusive();
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();
        let mut woken = crate::bus::replication::assignment::subscribe_rows_applied();
        woken.mark_unchanged();

        let assignment = test_assignment("org-1", "orders.created", 0, "node-a", 1);
        let op = bus_assignment_op(&assignment, ActionType::Insert);
        assert_eq!(apply_core_operation(&db, &op).unwrap(), 1);

        assert!(
            woken.has_changed().unwrap(),
            "the row was applied without waking the poll"
        );
    }

    /// A row this node minted itself and converged at mint time is not news:
    /// waking the poll for it would make the proposer act on its own proposal
    /// before the majority admitted it.
    #[test]
    fn a_bus_partition_assignment_this_node_minted_does_not_wake_the_replication_poll() {
        let _alone = crate::bus::replication::assignment::test_gate::exclusive();
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();
        let mut woken = crate::bus::replication::assignment::subscribe_rows_applied();
        woken.mark_unchanged();
        let mut any = crate::bus::replication::assignment::subscribe_any_row_applied();
        any.mark_unchanged();

        let own = bus_assignment_op(
            &test_assignment("org-1", "orders.created", 0, "node-a", 1),
            ActionType::Insert,
        );
        assert_eq!(apply_own_core_operation(&db, &own).unwrap(), 1);
        assert!(
            !woken.has_changed().unwrap(),
            "a row this node minted woke the poll"
        );
        assert!(
            any.has_changed().unwrap(),
            "a row this node minted did not wake the idle return loop, which is waiting for \
             the topics of a node that started alone"
        );

        let from_peer = bus_assignment_op(
            &test_assignment("org-1", "orders.created", 1, "node-b", 1),
            ActionType::Insert,
        );
        assert_eq!(apply_core_operation(&db, &from_peer).unwrap(), 1);
        assert!(
            woken.has_changed().unwrap(),
            "a row from a peer did not wake the poll (the own-row flag stuck?)"
        );
    }

    #[test]
    fn bus_partition_assignment_defers_when_topic_not_yet_materialized() {
        let db = bus_db();
        let assignment = test_assignment("org-1", "orders.created", 0, "node-a", 1);
        let op = bus_assignment_op(&assignment, ActionType::Insert);
        {
            let mut conn = repository::acquire_for_baseline(&db).unwrap();
            let tx = conn.transaction().unwrap();
            let result = apply_bus_partition_assignment(&tx, &op);
            assert!(
                matches!(result, Err(SyncLedgerError::DeferredOrdering(_))),
                "missing parent topic row must defer, not drop or hard-error: {result:?}"
            );
        }
        // The scope above is load-bearing, not decoration: `acquire_for_baseline`
        // hands out the process-wide writer mutex and `parking_lot` is NOT
        // reentrant, so any `repository::*` call that takes `pool` - including
        // the two reads below - self-deadlocks the thread that still holds the
        // guard. Dropping only the `Transaction` was not enough: it borrows
        // `conn`, so the guard lived to the end of the function.
        // The deferral must not have quietly manufactured the config it was
        // waiting for: `replication`'s `PartitionProvider` reads `bus_topics`,
        // so a fabricated row here would let this node serve a partition whose
        // retention/acks/durability policy nobody ever wrote down. Policy
        // arrives only through the topic's own `core.bus_topic` op.
        assert!(
            repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders.created")
                .unwrap()
                .is_none(),
            "a deferred assignment op must leave no topic row behind"
        );
        assert!(
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .is_none(),
            "a deferred assignment op must not materialize its own row either"
        );
    }

    #[test]
    fn bus_partition_assignment_stale_epoch_is_rejected_as_noop() {
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();

        let fresh = test_assignment("org-1", "orders.created", 0, "node-a", 5);
        let mut fresh_op = bus_assignment_op(&fresh, ActionType::Insert);
        fresh_op.body.hlc_timestamp.wall_time_ms = 10;
        assert_eq!(apply_core_operation(&db, &fresh_op).unwrap(), 1);

        // Same resource, LOWER leader_epoch, but a strictly NEWER HLC so the
        // OUTER LWW gate would admit it - only the epoch gate inside
        // `apply_bus_partition_assignment` must reject it.
        let stale = test_assignment("org-1", "orders.created", 0, "node-z", 4);
        let mut stale_op = bus_assignment_op(&stale, ActionType::Insert);
        stale_op.body.hlc_timestamp.wall_time_ms = 20;
        assert_eq!(
            apply_core_operation(&db, &stale_op).unwrap(),
            0,
            "a lower leader_epoch must be rejected as a no-op even with a newer HLC"
        );

        let stored =
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .expect("assignment still materialized from the fresh op");
        assert_eq!(stored.leader_node_id, "node-a");
        assert_eq!(stored.leader_epoch, 5);
    }

    #[test]
    fn bus_partition_assignment_equal_epoch_tiebreaks_by_lowest_node_id() {
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();

        let first = test_assignment("org-1", "orders.created", 0, "node-m", 7);
        let mut first_op = bus_assignment_op(&first, ActionType::Insert);
        first_op.body.hlc_timestamp.wall_time_ms = 10;
        assert_eq!(apply_core_operation(&db, &first_op).unwrap(), 1);

        // Same epoch, HIGHER node id: must lose the tie-break even though its
        // HLC is newer.
        let higher_node = test_assignment("org-1", "orders.created", 0, "node-z", 7);
        let mut higher_op = bus_assignment_op(&higher_node, ActionType::Insert);
        higher_op.body.hlc_timestamp.wall_time_ms = 20;
        assert_eq!(
            apply_core_operation(&db, &higher_op).unwrap(),
            0,
            "a higher node_id at the same epoch must lose the tie-break"
        );
        assert_eq!(
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .unwrap()
                .leader_node_id,
            "node-m"
        );

        // Same epoch, LOWER node id: must win the tie-break.
        let lower_node = test_assignment("org-1", "orders.created", 0, "node-a", 7);
        let mut lower_op = bus_assignment_op(&lower_node, ActionType::Insert);
        lower_op.body.hlc_timestamp.wall_time_ms = 30;
        assert_eq!(
            apply_core_operation(&db, &lower_op).unwrap(),
            1,
            "a lower node_id at the same epoch must win the tie-break"
        );
        assert_eq!(
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .unwrap()
                .leader_node_id,
            "node-a"
        );
    }

    /// Review round 6, F1: two replica-set changes minted from one row carry
    /// the same epoch and leader. Every node must keep the same one - the
    /// later HLC - whatever order they arrive in, even with a stale
    /// lower-epoch op of a still later HLC arriving in between (which used to
    /// raise the HLC watermark past the later change on one node only).
    #[test]
    fn two_changes_of_one_epoch_and_leader_settle_on_the_later_everywhere() {
        let mut first = test_assignment("org-1", "orders.created", 0, "node-l", 5);
        first.replicas = vec!["node-l".to_string(), "node-x".to_string()];
        let mut second = first.clone();
        second.replicas = vec!["node-l".to_string(), "node-y".to_string()];
        let stale = test_assignment("org-1", "orders.created", 0, "node-l", 4);
        let op = |a: &crate::bus::replication::assignment::PartitionAssignment, wall: i64| {
            let mut op = bus_assignment_op(a, ActionType::Insert);
            op.body.hlc_timestamp.wall_time_ms = wall;
            op
        };
        let (first_op, second_op, stale_op) = (op(&first, 10), op(&second, 20), op(&stale, 30));
        let settle = |order: [&SyncOperation; 3]| {
            let db = bus_db();
            let topic_op = bus_topic_op(
                &bus_topic_row("org-1", "orders.created"),
                ActionType::Insert,
            );
            apply_core_operation(&db, &topic_op).unwrap();
            for op in order {
                apply_core_operation(&db, op).unwrap();
            }
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .unwrap()
                .replicas
        };
        assert_eq!(settle([&first_op, &stale_op, &second_op]), second.replicas);
        assert_eq!(settle([&second_op, &stale_op, &first_op]), second.replicas);
        assert_eq!(settle([&second_op, &first_op, &stale_op]), second.replicas);
    }

    /// Review round 6, F3: a row an older node writes carries no epoch slots.
    /// The stored ones stay - re-derived from the new set they would hand a
    /// departed member's reserved slot to someone else - unless the row is
    /// of another topic incarnation.
    #[test]
    fn a_row_without_epoch_slots_keeps_the_stored_ones() {
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();
        let mut stamped = test_assignment("org-1", "orders.created", 0, "node-l", 5);
        stamped.epoch_slots = BTreeMap::from([
            ("node-l".to_string(), 0),
            ("node-b".to_string(), 1),
            ("node-gone".to_string(), 2),
        ]);
        let mut first = bus_assignment_op(&stamped, ActionType::Insert);
        first.body.hlc_timestamp.wall_time_ms = 10;
        apply_core_operation(&db, &first).unwrap();

        let mut older_build = test_assignment("org-1", "orders.created", 0, "node-l", 6);
        older_build.replicas = vec!["node-l".to_string(), "node-new".to_string()];
        let mut second = bus_assignment_op(&older_build, ActionType::Insert);
        second.body.hlc_timestamp.wall_time_ms = 20;
        assert_eq!(apply_core_operation(&db, &second).unwrap(), 1);
        let stored =
            repository::bus_assignment_get(&db, "tentabus-00000001", "org-1", "orders.created", 0)
                .unwrap()
                .unwrap();
        assert_eq!(stored.leader_epoch, 6);
        assert_eq!(stored.epoch_slots, stamped.epoch_slots);
    }

    #[test]
    fn bus_partition_assignment_delete_removes_row() {
        let db = bus_db();
        let topic_op = bus_topic_op(
            &bus_topic_row("org-1", "orders.created"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &topic_op).unwrap();

        let assignment = test_assignment("org-1", "orders.created", 0, "node-a", 1);
        let mut insert_op = bus_assignment_op(&assignment, ActionType::Insert);
        insert_op.body.hlc_timestamp.wall_time_ms = 10;
        assert_eq!(apply_core_operation(&db, &insert_op).unwrap(), 1);

        let mut delete_op = bus_assignment_op(&assignment, ActionType::Delete);
        delete_op.body.hlc_timestamp.wall_time_ms = 20;
        assert_eq!(apply_core_operation(&db, &delete_op).unwrap(), 1);
        assert!(repository::bus_assignment_get(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders.created",
            0
        )
        .unwrap()
        .is_none());
    }

    // -------------------------------------------------------------------
    // PLAN-F3 §7 (schema registry, 02.09.2026) - `apply_bus_schema_subject` /
    // `apply_bus_schema_version`.
    // -------------------------------------------------------------------

    fn schema_subject_row_for_test(org_id: &str, subject: &str) -> repository::DbBusSchemaSubject {
        repository::DbBusSchemaSubject {
            instance_id: "tentabus-00000001".to_string(),
            org_id: org_id.to_string(),
            subject: subject.to_string(),
            schema_type: "json_schema".to_string(),
            compatibility: "backward".to_string(),
            deprecated_at_ms: None,
            created_by: Some("admin-1".to_string()),
            created_at_ms: 1,
            updated_at_ms: 1,
            deprecated_versions_json: Some("[]".to_string()),
            generation: 0,
        }
    }

    fn schema_version_row_for_test(
        org_id: &str,
        subject: &str,
        version: u32,
        content_hash: &str,
        schema_ref_id: u32,
    ) -> repository::DbBusSchemaVersion {
        repository::DbBusSchemaVersion {
            instance_id: "tentabus-00000001".to_string(),
            org_id: org_id.to_string(),
            subject: subject.to_string(),
            version,
            schema_text: r#"{"type":"object"}"#.to_string(),
            content_hash: content_hash.to_string(),
            schema_ref_id,
            created_by: Some("admin-1".to_string()),
            created_at_ms: 1,
            subject_generation: 0,
        }
    }

    /// Same "build the op from the writer's own capture function" discipline
    /// as `bus_topic_op` - this test suite cannot drift from the payload
    /// contract `repository::bus_schema_subject_write_capture` produces.
    fn bus_schema_subject_op(
        row: &repository::DbBusSchemaSubject,
        action: ActionType,
    ) -> SyncOperation {
        let capture = repository::bus_schema_subject_write_capture(
            row,
            match action {
                ActionType::Insert => crate::sync::runtime::SqlWriteAction::Insert,
                ActionType::Update => crate::sync::runtime::SqlWriteAction::Update,
                ActionType::Delete => crate::sync::runtime::SqlWriteAction::Delete,
            },
        )
        .expect("capture");
        bus_operation(
            &capture.org_id,
            &capture.resource_type.clone(),
            &capture.resource_id.clone(),
            &capture.table_name.clone(),
            &capture.primary_key.clone(),
            action,
            capture.changed_fields.clone(),
        )
    }

    fn bus_schema_version_op(
        row: &repository::DbBusSchemaVersion,
        action: ActionType,
    ) -> SyncOperation {
        let capture = repository::bus_schema_version_write_capture(
            row,
            match action {
                ActionType::Insert => crate::sync::runtime::SqlWriteAction::Insert,
                ActionType::Update => crate::sync::runtime::SqlWriteAction::Update,
                ActionType::Delete => crate::sync::runtime::SqlWriteAction::Delete,
            },
        )
        .expect("capture");
        bus_operation(
            &capture.org_id,
            &capture.resource_type.clone(),
            &capture.resource_id.clone(),
            &capture.table_name.clone(),
            &capture.primary_key.clone(),
            action,
            capture.changed_fields.clone(),
        )
    }

    #[test]
    fn bus_schema_subject_insert_then_update_then_delete_cascades_versions() {
        let db = bus_db();

        let row = schema_subject_row_for_test("org-1", "orders.v1");
        let insert_op = bus_schema_subject_op(&row, ActionType::Insert);
        assert_eq!(apply_core_operation(&db, &insert_op).unwrap(), 1);
        let fetched =
            repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders.v1")
                .unwrap()
                .expect("subject materialized");
        assert_eq!(fetched.compatibility, "backward");
        assert_eq!(fetched.deprecated_at_ms, None);

        let mut updated_row = row.clone();
        updated_row.compatibility = "full".to_string();
        updated_row.deprecated_at_ms = Some(2);
        updated_row.updated_at_ms = 2;
        let mut update_op = bus_schema_subject_op(&updated_row, ActionType::Update);
        update_op.body.hlc_timestamp.wall_time_ms = 2;
        assert_eq!(apply_core_operation(&db, &update_op).unwrap(), 1);
        let fetched =
            repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders.v1")
                .unwrap()
                .expect("subject still materialized");
        assert_eq!(fetched.compatibility, "full");
        assert_eq!(fetched.deprecated_at_ms, Some(2));

        let mut version_op = bus_schema_version_op(
            &schema_version_row_for_test("org-1", "orders.v1", 1, "hash-a", 601),
            ActionType::Insert,
        );
        version_op.body.hlc_timestamp.wall_time_ms = 3;
        assert_eq!(apply_core_operation(&db, &version_op).unwrap(), 1);
        assert!(repository::bus_schema_version_get(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders.v1",
            1
        )
        .unwrap()
        .is_some());

        let mut delete_op = bus_schema_subject_op(&updated_row, ActionType::Delete);
        delete_op.body.hlc_timestamp.wall_time_ms = 4;
        assert_eq!(apply_core_operation(&db, &delete_op).unwrap(), 1);
        assert!(
            repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders.v1")
                .unwrap()
                .is_none()
        );
        assert!(
            repository::bus_schema_version_list(&db, "tentabus-00000001", "org-1", "orders.v1")
                .unwrap()
                .is_empty(),
            "deleting the subject must cascade its versions on the replica too"
        );
    }

    #[test]
    fn bus_schema_subject_of_the_widened_types_materializes() {
        let db = bus_db();
        for kind in ["xsd", "hl7v2_profile"] {
            let mut row = schema_subject_row_for_test("org-1", kind);
            row.schema_type = kind.to_string();
            let op = bus_schema_subject_op(&row, ActionType::Insert);
            assert_eq!(apply_core_operation(&db, &op).unwrap(), 1, "{kind}");
            let fetched =
                repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", kind)
                    .unwrap()
                    .unwrap_or_else(|| panic!("{kind} subject materialized"));
            assert_eq!(fetched.schema_type, kind);
        }
    }

    /// The path an old node (migration 179 not taken) hits for a widened
    /// type is the same as for any unknown one: the CHECK refuses the row,
    /// the op comes back as an error the inbox records as a conflict, and
    /// nothing is left half-applied.
    #[test]
    fn bus_schema_subject_of_an_unknown_type_is_refused_without_a_trace() {
        let db = bus_db();
        let mut row = schema_subject_row_for_test("org-1", "weird");
        row.schema_type = "yaml".to_string();
        let op = bus_schema_subject_op(&row, ActionType::Insert);
        assert!(apply_core_operation(&db, &op).is_err());
        assert!(
            repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "weird")
                .unwrap()
                .is_none()
        );
        // A version op for the refused subject defers (retryable, later a
        // conflict) instead of failing hard.
        let version_op = bus_schema_version_op(
            &schema_version_row_for_test("org-1", "weird", 1, "hash-w", 901),
            ActionType::Insert,
        );
        let err = apply_core_operation(&db, &version_op).unwrap_err();
        assert!(
            matches!(err, SyncLedgerError::DeferredOrdering(_)),
            "{err:?}"
        );
    }

    #[test]
    fn bus_schema_subject_resource_id_mismatch_is_rejected() {
        let db = bus_db();
        let row = schema_subject_row_for_test("org-1", "orders.v1");
        let mut op = bus_schema_subject_op(&row, ActionType::Insert);
        op.body.resource_id = "not-the-right-composite-id".to_string();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        let result = apply_bus_schema_subject(&tx, &op);
        assert!(result.is_err(), "mismatched resource_id must be rejected");
    }

    #[test]
    fn bus_schema_version_defers_when_subject_not_yet_materialized() {
        let db = bus_db();
        let op = bus_schema_version_op(
            &schema_version_row_for_test("org-1", "orders.v1", 1, "hash-a", 701),
            ActionType::Insert,
        );
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        let result = apply_bus_schema_version(&tx, &op);
        assert!(
            matches!(result, Err(SyncLedgerError::DeferredOrdering(_))),
            "a version arriving before its subject must defer, not drop or hard-error: {result:?}"
        );
    }

    #[test]
    fn bus_schema_version_replay_with_the_same_content_hash_is_a_noop() {
        let db = bus_db();
        let subject_op = bus_schema_subject_op(
            &schema_subject_row_for_test("org-1", "orders.v1"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &subject_op).unwrap();

        let version_row = schema_version_row_for_test("org-1", "orders.v1", 1, "hash-a", 801);
        let mut first_op = bus_schema_version_op(&version_row, ActionType::Insert);
        first_op.body.hlc_timestamp.wall_time_ms = 2;
        assert_eq!(apply_core_operation(&db, &first_op).unwrap(), 1);

        // Redelivery of the exact same op (or an independent op for the same
        // content from another node) must not error and must not double-insert.
        let mut replay_op = bus_schema_version_op(&version_row, ActionType::Insert);
        replay_op.body.hlc_timestamp.wall_time_ms = 3;
        assert_eq!(apply_core_operation(&db, &replay_op).unwrap(), 0);
        assert_eq!(
            repository::bus_schema_version_list(&db, "tentabus-00000001", "org-1", "orders.v1")
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn bus_schema_version_divergent_content_hash_keeps_the_local_row() {
        let db = bus_db();
        let subject_op = bus_schema_subject_op(
            &schema_subject_row_for_test("org-1", "orders.v1"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &subject_op).unwrap();

        let local_row = schema_version_row_for_test("org-1", "orders.v1", 1, "hash-local", 901);
        let mut local_op = bus_schema_version_op(&local_row, ActionType::Insert);
        local_op.body.hlc_timestamp.wall_time_ms = 2;
        assert_eq!(apply_core_operation(&db, &local_op).unwrap(), 1);

        // Same (org, subject, version) but a DIFFERENT content_hash/schema_ref_id
        // - a documented mesh divergence: must be skipped, never overwritten.
        let divergent_row =
            schema_version_row_for_test("org-1", "orders.v1", 1, "hash-divergent", 902);
        let mut divergent_op = bus_schema_version_op(&divergent_row, ActionType::Insert);
        divergent_op.body.hlc_timestamp.wall_time_ms = 3;
        assert_eq!(apply_core_operation(&db, &divergent_op).unwrap(), 0);

        let stored =
            repository::bus_schema_version_get(&db, "tentabus-00000001", "org-1", "orders.v1", 1)
                .unwrap()
                .expect("version still materialized");
        assert_eq!(
            stored.content_hash, "hash-local",
            "the local row must survive a divergent incoming content_hash unchanged"
        );
        assert_eq!(stored.schema_ref_id, 901);
    }

    #[test]
    fn bus_schema_generation_bumps_on_subject_and_version_apply() {
        let db = bus_db();

        let before = crate::bus::schema_registry::generation();
        let subject_op = bus_schema_subject_op(
            &schema_subject_row_for_test("org-1", "orders.v1"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &subject_op).unwrap();
        let after_subject = crate::bus::schema_registry::generation();
        assert!(
            after_subject > before,
            "applying a subject op must bump the validator-cache generation"
        );

        let mut version_op = bus_schema_version_op(
            &schema_version_row_for_test("org-1", "orders.v1", 1, "hash-a", 1001),
            ActionType::Insert,
        );
        version_op.body.hlc_timestamp.wall_time_ms = 2;
        apply_core_operation(&db, &version_op).unwrap();
        let after_version = crate::bus::schema_registry::generation();
        assert!(
            after_version > after_subject,
            "applying a version op must bump the validator-cache generation too"
        );
    }

    /// Review finding #12: `db::repository::bus_schema_version_delete`
    /// (`registry::delete`'s `Some(v)` arm) DOES mint a standalone version
    /// Delete op - this is not just a defensive/theoretical arm. Deleting
    /// ONE version out of several must remove exactly that row, by
    /// composite key, and leave the subject's other versions untouched.
    #[test]
    fn bus_schema_version_standalone_delete_removes_only_that_version() {
        let db = bus_db();

        let subject_op = bus_schema_subject_op(
            &schema_subject_row_for_test("org-1", "orders.v1"),
            ActionType::Insert,
        );
        apply_core_operation(&db, &subject_op).unwrap();

        let v1 = schema_version_row_for_test("org-1", "orders.v1", 1, "hash-a", 1101);
        let mut v1_op = bus_schema_version_op(&v1, ActionType::Insert);
        v1_op.body.hlc_timestamp.wall_time_ms = 2;
        assert_eq!(apply_core_operation(&db, &v1_op).unwrap(), 1);

        let v2 = schema_version_row_for_test("org-1", "orders.v1", 2, "hash-b", 1102);
        let mut v2_op = bus_schema_version_op(&v2, ActionType::Insert);
        v2_op.body.hlc_timestamp.wall_time_ms = 3;
        assert_eq!(apply_core_operation(&db, &v2_op).unwrap(), 1);

        let mut delete_v1_op = bus_schema_version_op(&v1, ActionType::Delete);
        delete_v1_op.body.hlc_timestamp.wall_time_ms = 4;
        assert_eq!(apply_core_operation(&db, &delete_v1_op).unwrap(), 1);

        assert!(
            repository::bus_schema_version_get(&db, "tentabus-00000001", "org-1", "orders.v1", 1)
                .unwrap()
                .is_none(),
            "v1 must be gone"
        );
        assert!(
            repository::bus_schema_version_get(&db, "tentabus-00000001", "org-1", "orders.v1", 2)
                .unwrap()
                .is_some(),
            "v2 must survive deleting v1"
        );

        // Delete-if-present: replaying the same delete (or one racing a
        // different removal path) against an ALREADY-absent version is a
        // silent no-op, not an error.
        let mut redelivered_delete_op = bus_schema_version_op(&v1, ActionType::Delete);
        redelivered_delete_op.body.hlc_timestamp.wall_time_ms = 5;
        assert_eq!(
            apply_core_operation(&db, &redelivered_delete_op).unwrap(),
            0
        );
    }

    /// The credential material never travels on the ledger, so the account row
    /// is the ONLY thing that can tell a node holding a copy to drop it. The
    /// mark therefore only ever moves up: a row restated from an older state -
    /// a re-seed, a peer that was offline through the clear - must not un-revoke
    /// a credential every node was told to stop using.
    #[test]
    fn a_credential_revocation_never_travels_backwards() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();

        let row = |revoked: i64| {
            field_map(&[
                ("org_id", FieldValue::String("default".into())),
                ("engine_id", FieldValue::String("codex".into())),
                ("display_name", FieldValue::String("Shared codex".into())),
                ("scope", FieldValue::String("global".into())),
                ("owner_user_id", FieldValue::Null),
                (
                    "credential_kind",
                    FieldValue::String("provider_login".into()),
                ),
                ("provider_subject", FieldValue::Null),
                ("plan_label", FieldValue::Null),
                ("home_node_id", FieldValue::String("node-home".into())),
                ("status", FieldValue::String("active".into())),
                ("created_by", FieldValue::String("admin".into())),
                (
                    "created_at",
                    FieldValue::String("2026-09-18T00:00:00Z".into()),
                ),
                ("credential_revoked_revision", FieldValue::I64(revoked)),
            ])
        };
        let operation = |revoked: i64| {
            matrix_operation(
                "core.provider_account",
                "provider_accounts",
                "account_id",
                &["acc-1"],
                ActionType::Insert,
                row(revoked),
            )
        };
        let account_id = operation(0).body.resource_id.clone();
        let stored_mark = |tx: &rusqlite::Transaction<'_>| -> i64 {
            tx.query_row(
                "SELECT credential_revoked_revision FROM provider_accounts WHERE account_id = ?1",
                rusqlite::params![account_id],
                |r| r.get(0),
            )
            .unwrap()
        };

        assert_eq!(apply_provider_account(&tx, &operation(0)).unwrap(), 1);
        assert_eq!(stored_mark(&tx), 0, "a fresh account revokes nothing");

        assert_eq!(apply_provider_account(&tx, &operation(3)).unwrap(), 1);
        assert_eq!(stored_mark(&tx), 3, "the clear reaches this node");

        assert_eq!(apply_provider_account(&tx, &operation(0)).unwrap(), 1);
        assert_eq!(
            stored_mark(&tx),
            3,
            "an older restatement of the row must not un-revoke the credential"
        );

        // An operation minted before the mark existed says nothing about it,
        // which is what the default answers - not "nothing is revoked".
        let mut without_mark = operation(0);
        without_mark
            .body
            .changed_fields
            .remove("credential_revoked_revision");
        assert_eq!(apply_provider_account(&tx, &without_mark).unwrap(), 1);
        assert_eq!(stored_mark(&tx), 3);
    }

    /// A lost home is account metadata and travels with the row, so the
    /// materializer has to carry it: the column is written by hand here, and one
    /// missing from this INSERT would be dropped silently - every peer would keep
    /// rendering a deleted home as an account that was never homed, which is the
    /// defect the marker exists to remove.
    #[test]
    fn the_record_of_a_lost_home_reaches_a_receiving_node() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();

        let row = |lost: FieldValue, home: FieldValue| {
            field_map(&[
                ("org_id", FieldValue::String("default".into())),
                ("engine_id", FieldValue::String("codex".into())),
                ("display_name", FieldValue::String("Shared codex".into())),
                ("scope", FieldValue::String("global".into())),
                ("owner_user_id", FieldValue::Null),
                (
                    "credential_kind",
                    FieldValue::String("provider_login".into()),
                ),
                ("provider_subject", FieldValue::Null),
                ("plan_label", FieldValue::Null),
                ("home_node_id", home),
                ("home_lost_node_id", lost),
                ("status", FieldValue::String("active".into())),
                ("created_by", FieldValue::String("admin".into())),
                (
                    "created_at",
                    FieldValue::String("2026-09-18T00:00:00Z".into()),
                ),
            ])
        };
        let operation = |lost: FieldValue, home: FieldValue| {
            matrix_operation(
                "core.provider_account",
                "provider_accounts",
                "account_id",
                &["acc-1"],
                ActionType::Insert,
                row(lost, home),
            )
        };
        let account_id = operation(FieldValue::Null, FieldValue::String("node-home".into()))
            .body
            .resource_id
            .clone();
        let stored = |tx: &rusqlite::Transaction<'_>| -> (Option<String>, Option<String>) {
            tx.query_row(
                "SELECT home_node_id, home_lost_node_id FROM provider_accounts WHERE account_id = ?1",
                rusqlite::params![account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };

        let deleted_home = operation(FieldValue::String("gone-node".into()), FieldValue::Null);
        assert_eq!(apply_provider_account(&tx, &deleted_home).unwrap(), 1);
        assert_eq!(
            stored(&tx),
            (None, Some("gone-node".to_string())),
            "the receiving node has to know WHICH node's deletion left the account homed nowhere"
        );

        // A later re-home on the peer clears the record through the same row,
        // which is why the field is written from `excluded` like the home is.
        let rehomed = operation(FieldValue::Null, FieldValue::String("node-home".into()));
        assert_eq!(apply_provider_account(&tx, &rehomed).unwrap(), 1);
        assert_eq!(
            stored(&tx),
            (Some("node-home".to_string()), None),
            "a claimed home must not travel next to the record of a lost one"
        );

        // An operation minted before the column existed carries neither, which is
        // exactly the state a row of that vintage was in.
        let mut without = rehomed;
        without.body.changed_fields.remove("home_lost_node_id");
        assert_eq!(apply_provider_account(&tx, &without).unwrap(), 1);
        assert_eq!(stored(&tx).1, None);
    }

    /// The LEDGER path that removes a peer's registry row has to clean up what
    /// the local removal cleans up. `sync_nodes` has no FK from
    /// `agent_runtime_nodes` or `provider_accounts` (migration 156), so a bare
    /// DELETE left an account whose `home_node_id` named a node that is gone
    /// from the registry - the card then rendered a home nobody could resolve
    /// and, because the lost-home marker is what the card words it from, no
    /// record that a home had been there at all. Which node applied the removal
    /// is not part of the state, so this is the store's own call and not a
    /// second implementation of it.
    ///
    /// Removing the REGISTRY row is not removing the secret: the credential the
    /// account still holds stays where it is, and this test pins that too.
    #[test]
    fn a_deleted_peer_registry_row_clears_its_homes_like_the_local_removal() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_node(&tx, "node-op", true);
        seed_node(&tx, "node-gone", false);
        tx.execute(
            "INSERT INTO provider_accounts (account_id, org_id, engine_id, display_name, scope, \
             credential_kind, home_node_id, status, created_by) \
             VALUES ('acc-1', 'default', 'codex', 'Shared codex', 'global', 'api_key', \
                     'node-gone', 'active', 'admin')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO provider_account_credentials (account_id, revision, material_enc, \
             material_sha256, refreshed_at, refreshed_by_node) \
             VALUES ('acc-1', 1, 'sealed', 'sha', '2026-09-18T00:00:00Z', 'node-gone')",
            [],
        )
        .unwrap();

        let delete = node_operation("node-gone", "node-op", ActionType::Delete, field_map(&[]));
        assert_eq!(apply_sync_node(&tx, &delete).unwrap(), 1);
        assert!(!node_exists(&tx, "node-gone"));

        let (home, lost): (Option<String>, Option<String>) = tx
            .query_row(
                "SELECT home_node_id, home_lost_node_id FROM provider_accounts WHERE account_id = 'acc-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            home, None,
            "the account still names a home the registry no longer has"
        );
        assert_eq!(
            lost.as_deref(),
            Some("node-gone"),
            "the loss of the home was not recorded, so nothing can word it"
        );
        let material: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM provider_account_credentials WHERE account_id = 'acc-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            material, 1,
            "the registry row was removed, not the credential the account still holds"
        );
    }

    /// An engine row is what ONE node measured on its own filesystem. A peer
    /// asserting the local node's runtime would put an install this machine
    /// never made into the matrix, and the operator would route work to a node
    /// with no binary. Terminal, because no later state makes it legal.
    #[test]
    fn a_peer_may_not_assert_the_agent_runtime_of_the_local_node() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut conn = repository::acquire_for_baseline(&db).unwrap();
        let tx = conn.transaction().unwrap();
        seed_local_node_id(&tx, "node-me");

        let fields = field_map(&[
            ("node_id", FieldValue::String("node-me".into())),
            ("engine_id", FieldValue::String("claude-code".into())),
            ("install_state", FieldValue::String("installed".into())),
        ]);
        let mut forged = matrix_operation(
            "core.agent_runtime_engine",
            "agent_runtime_engines",
            "node_id",
            &["node-me", "claude-code"],
            ActionType::Insert,
            fields.clone(),
        );
        forged.body.actor_node_id = "node-peer".to_string();
        let refused = apply_agent_runtime_engine(&tx, &forged)
            .expect_err("a peer cannot measure this node's filesystem");
        assert!(
            matches!(refused, SyncLedgerError::Runtime(_)),
            "an illegal assertion is terminal, not deferred: {refused:?}"
        );
        let rows: i64 = tx
            .query_row("SELECT COUNT(*) FROM agent_runtime_engines", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(rows, 0);

        // The node's own report lands, and so does a peer's report about ITSELF.
        let mut own = matrix_operation(
            "core.agent_runtime_engine",
            "agent_runtime_engines",
            "node_id",
            &["node-me", "claude-code"],
            ActionType::Insert,
            fields,
        );
        own.body.actor_node_id = "node-me".to_string();
        assert_eq!(apply_agent_runtime_engine(&tx, &own).unwrap(), 1);

        let peer_fields = field_map(&[
            ("node_id", FieldValue::String("node-peer".into())),
            ("engine_id", FieldValue::String("codex".into())),
            ("install_state", FieldValue::String("installed".into())),
        ]);
        let mut peer = matrix_operation(
            "core.agent_runtime_engine",
            "agent_runtime_engines",
            "node_id",
            &["node-peer", "codex"],
            ActionType::Insert,
            peer_fields,
        );
        peer.body.actor_node_id = "node-peer".to_string();
        assert_eq!(apply_agent_runtime_engine(&tx, &peer).unwrap(), 1);
    }

    // -------------------------------------------------------------------
    // Migration 176 - topic description/author and deprecated schema
    // versions ride inside the LWW rows; deprecations merge as a set.
    // -------------------------------------------------------------------

    fn topic_description_and_author(db: &crate::db::DbPool) -> (Option<String>, Option<String>) {
        let row = repository::bus_topic_get(db, "tentabus-00000001", "org-1", "orders")
            .unwrap()
            .expect("topic materialized");
        (row.description, row.created_by)
    }

    /// Two nodes receive two concurrent edits of one topic's description in
    /// opposite orders and end on the later one. The author is set once per
    /// incarnation: an edit that carries none keeps it, and a new
    /// incarnation brings its own.
    #[test]
    fn topic_description_converges_on_the_last_writer_and_the_author_stays() {
        let mut created = incarnation(1_000);
        created.created_by = Some("u-anna".to_string());
        let create = at(bus_topic_op(&created, ActionType::Insert), 1_000);
        let mut first = created.clone();
        first.description = Some("Wyniki RTG".to_string());
        let mut edit_a = at(bus_topic_op(&first, ActionType::Update), 2_000);
        edit_a.body.hlc_timestamp.node_id = "node-a".to_string();
        let mut second = created.clone();
        second.description = Some("Wyniki RTG i USG".to_string());
        second.created_by = None;
        let mut edit_b = at(bus_topic_op(&second, ActionType::Update), 3_000);
        edit_b.body.hlc_timestamp.node_id = "node-b".to_string();

        for order in [[&edit_a, &edit_b], [&edit_b, &edit_a]] {
            let db = bus_db();
            apply_core_operation(&db, &create).unwrap();
            for op in order {
                apply_core_operation(&db, op).unwrap();
            }
            assert_eq!(
                topic_description_and_author(&db),
                (Some("Wyniki RTG i USG".to_string()), Some("u-anna".to_string()))
            );

            let mut recreated = incarnation(5_000);
            recreated.created_by = Some("u-bob".to_string());
            apply_core_operation(&db, &at(bus_topic_op(&recreated, ActionType::Insert), 5_000))
                .unwrap();
            assert_eq!(
                topic_description_and_author(&db),
                (Some(String::new()), Some("u-bob".to_string()))
            );
        }
    }

    /// A peer on a build before migration 176 sends a topic row without the
    /// description: its later edit (here, retention) lands, and the stored
    /// description stays.
    #[test]
    fn a_topic_edit_without_a_description_keeps_the_stored_one() {
        let db = bus_db();
        let mut created = incarnation(1_000);
        created.description = Some("Wyniki RTG".to_string());
        apply_core_operation(&db, &at(bus_topic_op(&created, ActionType::Insert), 1_000)).unwrap();
        let mut older_build = created.clone();
        older_build.description = None;
        older_build.retention_ms += 1;
        apply_core_operation(&db, &at(bus_topic_op(&older_build, ActionType::Update), 2_000))
            .unwrap();
        let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
            .unwrap()
            .unwrap();
        assert_eq!(row.retention_ms, older_build.retention_ms);
        assert_eq!(row.description.as_deref(), Some("Wyniki RTG"));

        // A new topic from such a peer starts without a description.
        let mut fresh = bus_topic_row("org-1", "fresh");
        fresh.description = None;
        apply_core_operation(&db, &at(bus_topic_op(&fresh, ActionType::Insert), 3_000)).unwrap();
        let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "fresh")
            .unwrap()
            .unwrap();
        assert_eq!(row.description.as_deref(), Some(""));
    }

    /// R3: a peer on a build before migration 238 sends a topic row without
    /// the write guarantee: its edit lands and the stored guarantee stays. A
    /// guarantee this build does not know keeps the stored one too, an
    /// explicit change lands, and a new topic from an older build gets the
    /// default, `majority`.
    #[test]
    fn a_topic_edit_without_a_write_guarantee_keeps_the_stored_one() {
        let db = bus_db();
        let guarantee_of = |name: &str| {
            repository::bus_topic_get(&db, "tentabus-00000001", "org-1", name)
                .unwrap()
                .unwrap()
                .ack_guarantee
        };
        let mut created = incarnation(1_000);
        created.ack_guarantee = Some("available".to_string());
        apply_core_operation(&db, &at(bus_topic_op(&created, ActionType::Insert), 1_000)).unwrap();
        assert_eq!(guarantee_of("orders").as_deref(), Some("available"));

        let mut older_build = created.clone();
        older_build.ack_guarantee = None;
        older_build.retention_ms += 1;
        apply_core_operation(
            &db,
            &at(bus_topic_op(&older_build, ActionType::Update), 2_000),
        )
        .unwrap();
        let row = repository::bus_topic_get(&db, "tentabus-00000001", "org-1", "orders")
            .unwrap()
            .unwrap();
        assert_eq!(row.retention_ms, older_build.retention_ms);
        assert_eq!(row.ack_guarantee.as_deref(), Some("available"));

        let mut later_build = created.clone();
        later_build.ack_guarantee = Some("sometimes".to_string());
        later_build.retention_ms += 2;
        apply_core_operation(
            &db,
            &at(bus_topic_op(&later_build, ActionType::Update), 3_000),
        )
        .unwrap();
        assert_eq!(guarantee_of("orders").as_deref(), Some("available"));

        let mut changed = created.clone();
        changed.ack_guarantee = Some("majority".to_string());
        changed.retention_ms += 3;
        apply_core_operation(&db, &at(bus_topic_op(&changed, ActionType::Update), 4_000)).unwrap();
        assert_eq!(guarantee_of("orders").as_deref(), Some("majority"));

        let mut fresh = bus_topic_row("org-1", "fresh");
        fresh.ack_guarantee = None;
        apply_core_operation(&db, &at(bus_topic_op(&fresh, ActionType::Insert), 5_000)).unwrap();
        assert_eq!(guarantee_of("fresh").as_deref(), Some("majority"));
    }

    /// A description another build let through - too long, or carrying
    /// control characters - is stored in a shape this build's own update
    /// accepts, so a later local change of the topic is not refused over it.
    #[test]
    fn a_replicated_description_this_build_refuses_is_stored_cleaned() {
        let db = bus_db();
        let mut created = incarnation(1_000);
        // The fixture's placeholder values are no topic this build's update
        // accepts; give it a valid config, so only the description is at stake.
        {
            use crate::bus::topics::*;
            created.validation = "off".to_string();
            created.retention_ms = DEFAULT_RETENTION_MS;
            created.retention_bytes = DEFAULT_RETENTION_BYTES_PER_PARTITION;
            created.dedup_window_ms = DEFAULT_DEDUP_WINDOW_MS;
            created.max_delivery_attempts = DEFAULT_MAX_DELIVERY_ATTEMPTS;
            created.retry_backoff_ms = DEFAULT_RETRY_BACKOFF_MS;
            created.max_inline_bytes = DEFAULT_MAX_INLINE_BYTES as i64;
        }
        created.description = Some(format!("a\u{7}b\r{}", "x".repeat(600)));
        apply_core_operation(&db, &at(bus_topic_op(&created, ActionType::Insert), 1_000)).unwrap();
        let stored = topic_description_and_author(&db).0.unwrap();
        assert!(stored.starts_with("abx"));
        assert_eq!(stored.chars().count(), crate::bus::topics::MAX_DESCRIPTION_CHARS);
        let cfg = crate::bus::topics::update_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
            crate::bus::topics::TopicOptions {
                description: Some(stored.clone()),
                ..Default::default()
            },
            2_000,
        );
        assert!(cfg.is_ok(), "{cfg:?}");
    }

    fn deprecation(version: u32, at_ms: i64) -> String {
        format!(r#"{{"version":{version},"content_hash":"hash-{version}","deprecated_at":{at_ms}}}"#)
    }

    /// `orders` with versions 1–3 (content `hash-<n>`) on a fresh node.
    fn subject_with_three_versions() -> (repository::DbBusSchemaSubject, Vec<SyncOperation>) {
        let row = schema_subject_row_for_test("org-1", "orders");
        let mut setup = vec![at(bus_schema_subject_op(&row, ActionType::Insert), 1)];
        for v in 1..=3u32 {
            setup.push(at(
                bus_schema_version_op(
                    &schema_version_row_for_test("org-1", "orders", v, &format!("hash-{v}"), 700 + v),
                    ActionType::Insert,
                ),
                1,
            ));
        }
        (row, setup)
    }

    fn subject_update(
        row: &repository::DbBusSchemaSubject,
        list: Option<String>,
        wall_ms: i64,
        node: &str,
    ) -> SyncOperation {
        let mut edited = row.clone();
        edited.deprecated_versions_json = list;
        edited.updated_at_ms = wall_ms;
        let mut op = at(bus_schema_subject_op(&edited, ActionType::Update), wall_ms);
        op.body.hlc_timestamp.node_id = node.to_string();
        op
    }

    fn deprecated_versions_after(setup: &[SyncOperation], ops: &[&SyncOperation]) -> (Vec<u32>, u32) {
        let db = bus_db();
        for op in setup.iter().chain(ops.iter().copied()) {
            apply_core_operation(&db, op).unwrap();
        }
        let list = crate::bus::schema_registry::registry::list_versions(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
        )
        .unwrap()
        .into_iter()
        .filter(|v| v.deprecated_at_ms.is_some())
        .map(|v| v.version)
        .collect();
        let effective = crate::bus::schema_registry::registry::resolve_effective(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
        )
        .unwrap()
        .unwrap()
        .version;
        (list, effective)
    }

    /// Node A deprecates v3 and node B, concurrently, v2. Whole-row LWW kept
    /// only the later list on every node; merged, both deprecations survive
    /// in either delivery order, and validation lands on v1 everywhere.
    #[test]
    fn concurrent_deprecations_on_two_nodes_both_survive_in_either_order() {
        let (row, setup) = subject_with_three_versions();
        let on_a = subject_update(&row, Some(format!("[{}]", deprecation(3, 2))), 2, "node-a");
        let on_b = subject_update(&row, Some(format!("[{}]", deprecation(2, 3))), 3, "node-b");
        assert_eq!(deprecated_versions_after(&setup, &[&on_a, &on_b]), (vec![2, 3], 1));
        assert_eq!(deprecated_versions_after(&setup, &[&on_b, &on_a]), (vec![2, 3], 1));
    }

    /// A node that had not seen a deprecation yet writes the subject (a
    /// compatibility change, with its empty list) later than it - or a peer
    /// on a build before the column writes it with no list at all. Neither
    /// erases the deprecation, nor the subject's own.
    #[test]
    fn a_write_from_a_node_that_had_not_seen_a_deprecation_does_not_erase_it() {
        let (row, setup) = subject_with_three_versions();
        let mut deprecated_subject = row.clone();
        deprecated_subject.deprecated_versions_json = Some(format!("[{}]", deprecation(3, 2)));
        deprecated_subject.deprecated_at_ms = Some(2);
        deprecated_subject.updated_at_ms = 2;
        let mut on_a = at(bus_schema_subject_op(&deprecated_subject, ActionType::Update), 2);
        on_a.body.hlc_timestamp.node_id = "node-a".to_string();
        let mut stale = row.clone();
        stale.compatibility = "full".to_string();
        let stale_empty = subject_update(&stale, Some("[]".to_string()), 3, "node-b");
        let stale_absent = subject_update(&stale, None, 4, "node-c");
        for order in [
            [&on_a, &stale_empty, &stale_absent],
            [&stale_empty, &stale_absent, &on_a],
            [&stale_absent, &on_a, &stale_empty],
        ] {
            let db = bus_db();
            for op in setup.iter().chain(order) {
                apply_core_operation(&db, op).unwrap();
            }
            let subject =
                repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders")
                    .unwrap()
                    .unwrap();
            assert_eq!(subject.compatibility, "full", "the later write still wins its fields");
            assert_eq!(subject.deprecated_at_ms, Some(2));
            let list = crate::bus::schema_registry::registry::parse_deprecated_versions(
                "orders",
                subject.deprecated_versions_json.as_deref(),
            )
            .unwrap();
            assert_eq!(list.iter().map(|d| d.version).collect::<Vec<_>>(), vec![3]);
        }
    }

    fn removal(version: u32, hash: &str, at_ms: i64) -> String {
        format!(r#"{{"version":{version},"content_hash":"{hash}","removed_at":{at_ms}}}"#)
    }

    fn active_deprecations(db: &crate::db::DbPool) -> Vec<(u32, u32)> {
        crate::bus::schema_registry::registry::list_versions(
            db,
            "tentabus-00000001",
            "org-1",
            "orders",
        )
        .unwrap()
        .into_iter()
        .filter(|v| v.deprecated_at_ms.is_some())
        .map(|v| (v.version, v.schema_ref_id))
        .collect()
    }

    /// A hard delete travels as a tombstone in the subject's list. A
    /// deprecation of the deleted version from a node that had not seen the
    /// delete stays covered by it - also once the same content is registered
    /// again under the freed number, and once other content is - in either
    /// delivery order. A later deprecation of the re-registered version
    /// counts.
    #[test]
    fn a_deprecation_of_a_hard_deleted_version_never_comes_back() {
        let (row, mut setup) = subject_with_three_versions();
        for (v, hash, reference) in [(2, "hash-2", 702), (3, "hash-3", 703)] {
            let mut delete = bus_schema_version_op(
                &schema_version_row_for_test("org-1", "orders", v, hash, reference),
                ActionType::Delete,
            );
            delete.body.hlc_timestamp.wall_time_ms = 2;
            setup.push(delete);
        }
        // v3 again with the same content, v2 again with other content.
        setup.push(at(
            bus_schema_version_op(
                &schema_version_row_for_test("org-1", "orders", 3, "hash-3", 713),
                ActionType::Insert,
            ),
            3,
        ));
        setup.push(at(
            bus_schema_version_op(
                &schema_version_row_for_test("org-1", "orders", 2, "hash-2b", 712),
                ActionType::Insert,
            ),
            3,
        ));
        let tombstones = subject_update(
            &row,
            Some(format!("[{},{}]", removal(2, "hash-2", 2), removal(3, "hash-3", 2))),
            2,
            "node-a",
        );
        let stale = subject_update(
            &row,
            Some(format!("[{},{}]", deprecation(2, 1), deprecation(3, 1))),
            4,
            "node-b",
        );
        for order in [[&tombstones, &stale], [&stale, &tombstones]] {
            let db = bus_db();
            for op in setup.iter().chain(order) {
                apply_core_operation(&db, op).unwrap();
            }
            assert_eq!(active_deprecations(&db), Vec::<(u32, u32)>::new(), "{order:?}");
        }

        let db = bus_db();
        for op in setup.iter().chain([&tombstones, &stale]) {
            apply_core_operation(&db, op).unwrap();
        }
        let later = subject_update(&row, Some(format!("[{}]", deprecation(3, 5))), 5, "node-c");
        apply_core_operation(&db, &later).unwrap();
        assert_eq!(active_deprecations(&db), vec![(3, 713)]);
    }

    /// C deprecates `orders` and one of its versions, then is cut off; A
    /// deletes `orders` and registers it again - a new incarnation. C's op,
    /// arriving late on a node that holds the new incarnation, changes
    /// nothing there, whether its HLC is before or after the re-creation.
    #[test]
    fn a_late_op_about_a_deleted_subject_never_reaches_its_new_incarnation() {
        let mut first = schema_subject_row_for_test("org-1", "orders");
        first.generation = generation_at(1_000);
        let mut from_c = first.clone();
        from_c.deprecated_at_ms = Some(1_100);
        from_c.deprecated_versions_json = Some(format!("[{}]", deprecation(1, 1_100)));
        from_c.updated_at_ms = 1_100;
        let mut second = schema_subject_row_for_test("org-1", "orders");
        second.generation = generation_at(2_000);
        second.created_at_ms = 2_000;
        second.updated_at_ms = 2_000;
        for c_wall in [1_100, 3_000] {
            let db = bus_db();
            apply_core_operation(&db, &at(bus_schema_subject_op(&first, ActionType::Insert), 1_000))
                .unwrap();
            let mut delete = at(bus_schema_subject_op(&first, ActionType::Delete), 1_900);
            delete.body.hlc_timestamp.node_id = "node-a".to_string();
            apply_core_operation(&db, &delete).unwrap();
            let mut recreate = at(bus_schema_subject_op(&second, ActionType::Insert), 2_000);
            recreate.body.hlc_timestamp.node_id = "node-a".to_string();
            apply_core_operation(&db, &recreate).unwrap();
            apply_core_operation(
                &db,
                &at(
                    bus_schema_version_op(
                        &schema_version_row_for_test("org-1", "orders", 1, "hash-1", 701),
                        ActionType::Insert,
                    ),
                    2_000,
                ),
            )
            .unwrap();

            let mut late = at(bus_schema_subject_op(&from_c, ActionType::Update), c_wall);
            late.body.hlc_timestamp.node_id = "node-c".to_string();
            apply_core_operation(&db, &late).unwrap();

            let held =
                repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders")
                    .unwrap()
                    .unwrap();
            assert_eq!(held.generation, second.generation, "C at {c_wall}");
            assert_eq!(held.deprecated_at_ms, None, "C at {c_wall}");
            assert_eq!(active_deprecations(&db), Vec::<(u32, u32)>::new(), "C at {c_wall}");
        }

        // And the other way round: a node that still holds the deleted
        // incarnation, deprecated, takes the new one whole.
        let db = bus_db();
        apply_core_operation(&db, &at(bus_schema_subject_op(&from_c, ActionType::Insert), 1_100))
            .unwrap();
        apply_core_operation(&db, &at(bus_schema_subject_op(&second, ActionType::Insert), 1_050))
            .unwrap();
        let held = repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders")
            .unwrap()
            .unwrap();
        assert_eq!(
            (held.generation, held.deprecated_at_ms, held.created_at_ms),
            (second.generation, None, 2_000)
        );
        assert_eq!(held.deprecated_versions_json.as_deref(), Some("[]"));
    }

    #[test]
    fn a_subject_with_an_unreadable_deprecated_versions_list_is_refused() {
        let db = bus_db();
        let mut row = schema_subject_row_for_test("org-1", "orders");
        row.deprecated_versions_json = Some(r#"[{"version":"two"}]"#.to_string());
        assert!(apply_core_operation(&db, &bus_schema_subject_op(&row, ActionType::Insert)).is_err());
        assert!(
            repository::bus_schema_subject_get(&db, "tentabus-00000001", "org-1", "orders")
                .unwrap()
                .is_none()
        );
    }

    fn held_subject(db: &crate::db::DbPool) -> Option<repository::DbBusSchemaSubject> {
        repository::bus_schema_subject_get(db, "tentabus-00000001", "org-1", "orders").unwrap()
    }

    /// A peer from before incarnations (generation `0`) writing a subject
    /// held here as a stamped incarnation: its other fields land by LWW, but
    /// nothing it says deprecated reaches the held incarnation - it may be
    /// about a deleted one.
    #[test]
    fn an_op_from_before_incarnations_never_deprecates_a_stamped_subject() {
        let db = bus_db();
        let mut held = schema_subject_row_for_test("org-1", "orders");
        held.generation = generation_at(2_000);
        apply_core_operation(&db, &at(bus_schema_subject_op(&held, ActionType::Insert), 2_000))
            .unwrap();
        let mut legacy = schema_subject_row_for_test("org-1", "orders");
        legacy.compatibility = "full".to_string();
        legacy.deprecated_at_ms = Some(2_500);
        legacy.deprecated_versions_json = Some(format!("[{}]", deprecation(1, 2_500)));
        let mut op = at(bus_schema_subject_op(&legacy, ActionType::Update), 3_000);
        op.body.hlc_timestamp.node_id = "node-old".to_string();
        apply_core_operation(&db, &op).unwrap();
        let after = held_subject(&db).unwrap();
        assert_eq!(after.compatibility, "full", "the other fields go by LWW");
        assert_eq!(after.generation, held.generation);
        assert_eq!(after.deprecated_at_ms, None);
        assert_eq!(after.deprecated_versions_json.as_deref(), Some("[]"));
    }

    /// A held row from before incarnations against a stamped op: the HLC
    /// decides, not the stamp - an older stamped op does not win just by
    /// carrying one.
    #[test]
    fn a_stamped_op_over_a_row_from_before_incarnations_goes_by_hlc() {
        let db = bus_db();
        let legacy = schema_subject_row_for_test("org-1", "orders");
        apply_core_operation(&db, &at(bus_schema_subject_op(&legacy, ActionType::Insert), 3_000))
            .unwrap();
        let mut stamped = schema_subject_row_for_test("org-1", "orders");
        stamped.generation = generation_at(1_000);
        stamped.compatibility = "full".to_string();
        apply_core_operation(&db, &at(bus_schema_subject_op(&stamped, ActionType::Update), 2_000))
            .unwrap();
        let after = held_subject(&db).unwrap();
        assert_eq!((after.generation, after.compatibility.as_str()), (0, "backward"));
    }

    /// A deleted subject stays deleted: an op about its incarnation arriving
    /// later - stamped after the delete, from a node that missed it - does
    /// not bring it back, while a newer incarnation does come in.
    #[test]
    fn a_deleted_subject_is_not_brought_back_by_a_late_edit() {
        let db = bus_db();
        let mut first = schema_subject_row_for_test("org-1", "orders");
        first.generation = generation_at(1_000);
        apply_core_operation(&db, &at(bus_schema_subject_op(&first, ActionType::Insert), 1_000))
            .unwrap();
        apply_core_operation(&db, &at(bus_schema_subject_op(&first, ActionType::Delete), 2_000))
            .unwrap();
        let mut late = first.clone();
        late.compatibility = "full".to_string();
        let mut op = at(bus_schema_subject_op(&late, ActionType::Update), 3_000);
        op.body.hlc_timestamp.node_id = "node-c".to_string();
        apply_core_operation(&db, &op).unwrap();
        assert!(held_subject(&db).is_none(), "the deleted incarnation stays deleted");

        let mut second = schema_subject_row_for_test("org-1", "orders");
        second.generation = generation_at(2_500);
        apply_core_operation(&db, &at(bus_schema_subject_op(&second, ActionType::Insert), 2_500))
            .unwrap();
        assert_eq!(held_subject(&db).unwrap().generation, second.generation);
    }

    /// The same, when the delete was made on this node: the local delete
    /// leaves the tombstone the order consults.
    #[test]
    fn a_locally_deleted_subject_is_not_brought_back_by_a_late_edit() {
        let db = bus_db();
        crate::bus::schema_registry::registry::register(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
            crate::bus::schema_registry::SchemaType::JsonSchema,
            r#"{"type":"object"}"#,
            None,
            None,
        )
        .unwrap();
        let before = held_subject(&db).unwrap();
        crate::bus::schema_registry::registry::delete(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
            None,
            false,
        )
        .unwrap();
        let mut late = before.clone();
        late.compatibility = "full".to_string();
        // Later than the local delete on the ledger's clock without moving
        // the process-wide clock ahead of the wall - other tests stamp
        // relative to it.
        let mut op = bus_schema_subject_op(&late, ActionType::Update);
        let mut stamp = crate::sync::runtime::core_hlc_now();
        stamp.logical += 1;
        stamp.node_id = "node-c".to_string();
        op.body.hlc_timestamp = stamp;
        op.body.actor_node_id = "node-c".to_string();
        apply_core_operation(&db, &op).unwrap();
        assert!(held_subject(&db).is_none());
    }

    /// `orders` held here as incarnation G1 with its v1, and incarnation G2
    /// (the name deleted and registered again elsewhere) with its own v1 -
    /// stamped on a node whose clock ran behind, so the version is older
    /// than the subject by wall clock.
    fn two_incarnations() -> (
        crate::db::DbPool,
        repository::DbBusSchemaSubject,
        repository::DbBusSchemaVersion,
    ) {
        let db = bus_db();
        let mut first = schema_subject_row_for_test("org-1", "orders");
        first.generation = generation_at(1_000);
        first.created_at_ms = 1_000;
        apply_core_operation(&db, &at(bus_schema_subject_op(&first, ActionType::Insert), 1_000))
            .unwrap();
        let mut old_v1 = schema_version_row_for_test("org-1", "orders", 1, "hash-old", 801);
        old_v1.subject_generation = first.generation;
        apply_core_operation(&db, &at(bus_schema_version_op(&old_v1, ActionType::Insert), 1_000))
            .unwrap();
        let mut second = schema_subject_row_for_test("org-1", "orders");
        second.generation = generation_at(2_000);
        second.created_at_ms = 2_000;
        let mut new_v1 = schema_version_row_for_test("org-1", "orders", 1, "hash-new", 802);
        new_v1.subject_generation = second.generation;
        new_v1.created_at_ms = 1_500;
        (db, second, new_v1)
    }

    fn effective_ref(db: &crate::db::DbPool) -> Option<u32> {
        crate::bus::schema_registry::registry::resolve_effective(
            db,
            "tentabus-00000001",
            "org-1",
            "orders",
        )
        .unwrap()
        .map(|e| e.schema_ref_id)
    }

    /// A newer incarnation replacing the held one takes the deleted one's
    /// versions with it, and its own versions - whichever order they arrive
    /// in, whatever the clocks say - are the ones validation resolves to.
    #[test]
    fn a_new_incarnation_replaces_the_versions_of_the_one_it_replaces_in_either_order() {
        let (db, second, new_v1) = two_incarnations();
        let subject_op = at(bus_schema_subject_op(&second, ActionType::Insert), 2_000);
        let version_op = at(bus_schema_version_op(&new_v1, ActionType::Insert), 2_000);
        apply_like_the_inbox(&db, &[subject_op.clone(), version_op.clone()]);
        assert_eq!(effective_ref(&db), Some(802), "subject first, then its version");

        let (db, _, _) = two_incarnations();
        assert!(
            matches!(
                apply_core_operation(&db, &version_op),
                Err(SyncLedgerError::DeferredOrdering(_))
            ),
            "a version of an incarnation not held yet waits for it"
        );
        assert_eq!(effective_ref(&db), Some(801), "nothing landed under the old incarnation");
        apply_like_the_inbox(&db, &[version_op, subject_op]);
        assert_eq!(effective_ref(&db), Some(802), "version first, then its subject");
    }

    /// A version of an incarnation this node has already replaced, or
    /// deleted, is dropped rather than landed or kept waiting.
    #[test]
    fn a_version_of_a_replaced_or_deleted_incarnation_is_dropped() {
        let (db, second, new_v1) = two_incarnations();
        apply_core_operation(&db, &at(bus_schema_subject_op(&second, ActionType::Insert), 2_000))
            .unwrap();
        apply_core_operation(&db, &at(bus_schema_version_op(&new_v1, ActionType::Insert), 2_000))
            .unwrap();
        let mut stale_v2 = schema_version_row_for_test("org-1", "orders", 2, "hash-stale", 803);
        stale_v2.subject_generation = generation_at(1_000);
        let stale = at(bus_schema_version_op(&stale_v2, ActionType::Insert), 2_100);
        assert_eq!(apply_core_operation(&db, &stale).unwrap(), 0);
        assert_eq!(effective_ref(&db), Some(802));

        apply_core_operation(&db, &at(bus_schema_subject_op(&second, ActionType::Delete), 3_000))
            .unwrap();
        let mut late_v2 = schema_version_row_for_test("org-1", "orders", 2, "hash-late", 804);
        late_v2.subject_generation = second.generation;
        let late = at(bus_schema_version_op(&late_v2, ActionType::Insert), 3_100);
        assert_eq!(
            apply_core_operation(&db, &late).unwrap(),
            0,
            "a version of a deleted incarnation does not wait for it"
        );
    }

    /// A registration stamps its version with the subject's incarnation.
    #[test]
    fn a_registered_version_carries_its_subjects_incarnation() {
        let db = bus_db();
        crate::bus::schema_registry::registry::register(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
            crate::bus::schema_registry::SchemaType::JsonSchema,
            r#"{"type":"object"}"#,
            None,
            None,
        )
        .unwrap();
        let subject = held_subject(&db).unwrap();
        let version =
            repository::bus_schema_version_get(&db, "tentabus-00000001", "org-1", "orders", 1)
                .unwrap()
                .unwrap();
        assert_ne!(subject.generation, 0);
        assert_eq!(version.subject_generation, subject.generation);
    }

    fn addon_config_op(addon_id: &str, key: &str, value: &str, actor: &str) -> SyncOperation {
        let mut op = matrix_operation(
            "core.addon_config",
            "addon_config",
            "addon_id,key",
            &[addon_id, key],
            ActionType::Insert,
            field_map(&[
                ("addon_id", FieldValue::String(addon_id.into())),
                ("key", FieldValue::String(key.into())),
                ("value", FieldValue::String(value.into())),
            ]),
        );
        op.body.resource_id = format!("{addon_id}:{key}");
        op.body.actor_node_id = actor.to_string();
        op.body.hlc_timestamp.node_id = actor.to_string();
        op
    }

    fn config_value(db: &crate::db::DbPool, addon_id: &str, key: &str) -> Option<String> {
        db.read()
            .unwrap()
            .query_row(
                "SELECT value FROM addon_config WHERE addon_id = ?1 AND key = ?2",
                rusqlite::params![addon_id, key],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
    }

    /// Audit S3-6-2 N10, W8: the session thresholds of an S3 instance merge
    /// by maximum, whatever the order and the timestamps of the operations
    /// that carry them; any other setting stays last-writer-wins.
    #[test]
    fn s3_session_thresholds_never_move_back_in_sync() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let instance = "s3-aaaaaaaa";
        for key in ["__s3_sts_not_before", "__s3_sts_revoked/TFKEY"] {
            apply_core_operation(
                &db,
                &at_wall_time(addon_config_op(instance, key, "2000", "a"), 10),
            )
            .unwrap();
            // Later by the clock, lower by value: the threshold stays.
            apply_core_operation(
                &db,
                &at_wall_time(addon_config_op(instance, key, "1000", "b"), 20),
            )
            .unwrap();
            assert_eq!(
                config_value(&db, instance, key).as_deref(),
                Some("2000"),
                "{key}"
            );
            // Earlier by the clock, higher by value: it still moves forward.
            apply_core_operation(
                &db,
                &at_wall_time(addon_config_op(instance, key, "3000", "c"), 5),
            )
            .unwrap();
            assert_eq!(
                config_value(&db, instance, key).as_deref(),
                Some("3000"),
                "{key}"
            );
        }
        let other = "__s3_security";
        apply_core_operation(
            &db,
            &at_wall_time(addon_config_op(instance, other, "{\"b\":2}", "a"), 10),
        )
        .unwrap();
        apply_core_operation(
            &db,
            &at_wall_time(addon_config_op(instance, other, "{\"b\":1}", "b"), 5),
        )
        .unwrap();
        assert_eq!(
            config_value(&db, instance, other).as_deref(),
            Some("{\"b\":2}")
        );
    }

    /// Audit S3-6-3 N26: a session threshold far ahead of this node's clock
    /// arrives clamped to the most a session stamp may lead it by, so one
    /// node with a wrong clock cannot stop STS everywhere; a value that is
    /// no number is refused and does not break reading the others. Both
    /// are audited.
    #[test]
    fn s3_session_thresholds_from_peers_are_bounded_by_the_clock() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let instance = "s3-aaaaaaaa";
        let year_ahead = chrono::Utc::now().timestamp_millis() + 365 * 86_400_000;
        for key in ["__s3_sts_not_before", "__s3_sts_revoked/TFKEY"] {
            apply_core_operation(
                &db,
                &at_wall_time(
                    addon_config_op(instance, key, &year_ahead.to_string(), "a"),
                    10,
                ),
            )
            .unwrap();
            let stored: i64 = config_value(&db, instance, key).unwrap().parse().unwrap();
            let bound = chrono::Utc::now().timestamp_millis()
                + crate::s3::security::MAX_THRESHOLD_LEAD_MS;
            assert!(stored <= bound, "{key}: {stored} > {bound}");
            assert!(stored > bound - 60_000, "{key}: {stored}");
        }
        apply_core_operation(
            &db,
            &at_wall_time(
                addon_config_op(instance, "__s3_sts_revoked/OTHER", "soon", "a"),
                10,
            ),
        )
        .unwrap();
        assert_eq!(config_value(&db, instance, "__s3_sts_revoked/OTHER"), None);
        let revoked = crate::s3::security::session_revocations(&db, instance).unwrap();
        assert!(revoked.contains_key("TFKEY"));
        let audited = |action: &str| -> i64 {
            db.read()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM audit_log WHERE action = ?1",
                    [action],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(audited("s3.sts.threshold_clamped"), 2);
        assert_eq!(audited("s3.sts.threshold_refused"), 1);
    }

    /// Owner decisions P16, P17 (audit S3-6-3 N27): the organization of an
    /// S3 instance is recorded once and a later operation never moves it;
    /// a removal applied from the ledger records that organization, not
    /// the one the sending node put on the operation, as trusted.
    #[test]
    fn a_removed_s3_instance_keeps_the_organization_it_was_installed_in() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let instance = "s3-aaaaaaaa";
        apply_core_operation(
            &db,
            &at_wall_time(addon_config_op(instance, "__s3_org", "org-lab", "a"), 10),
        )
        .unwrap();
        apply_core_operation(
            &db,
            &at_wall_time(addon_config_op(instance, "__s3_org", "org-evil", "b"), 20),
        )
        .unwrap();
        assert_eq!(
            config_value(&db, instance, "__s3_org").as_deref(),
            Some("org-lab")
        );
        // The refused one does not go unnoticed (audit S3-6-4 N39).
        let conflict: String = db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 's3.instance.org_conflict'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            conflict.contains("org-lab") && conflict.contains("org-evil"),
            "{conflict}"
        );
        let cipher = crate::crypto::SettingsCipher::new(&[4u8; 32]);
        crate::s3::security::create_first(&db, &cipher, instance, "kek").unwrap();
        let mut delete = matrix_operation(
            "core.addon_instance",
            "addons",
            "addon_id",
            &[instance],
            ActionType::Delete,
            BTreeMap::new(),
        );
        delete.body.resource_id = instance.to_string();
        delete.body.org_id = "org-evil".to_string();
        apply_core_operation(&db, &at_wall_time(delete, 30)).unwrap();
        let removed = repository::s3::s3_removed_instance_list(&db).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].org_id.as_deref(), Some("org-lab"));
        assert!(removed[0].org_trusted);
        assert_eq!(config_value(&db, instance, "__s3_org"), None);
    }

    /// Audit S3-6-2 N4: the first time a node announces itself as a host of
    /// an S3 instance it is recorded and audited, once; later settings of
    /// the same node are not news.
    #[test]
    fn a_new_s3_host_is_recorded_and_audited_once() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let instance = "s3-aaaaaaaa";
        for (wall, settings) in [(10, r#"{"bind":":9000"}"#), (20, r#"{"bind":":9001"}"#)] {
            apply_core_operation(
                &db,
                &at_wall_time(
                    addon_config_op(instance, "__s3_node/node-c", settings, "node-c"),
                    wall,
                ),
            )
            .unwrap();
        }
        let hosts = repository::s3::s3_instance_nodes(&db, instance).unwrap();
        assert_eq!(hosts, ["node-c".to_string()].into());
        let audited: Vec<String> = db
            .read()
            .unwrap()
            .prepare("SELECT details FROM audit_log WHERE action = 's3.instance.host_added'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(audited.len(), 1, "{audited:?}");
        assert!(audited[0].contains("node-c"));
    }

    const S3: &str = "s3-aaaaaaaa";

    fn s3_row(
        bucket: &str,
        id: &str,
        home: &str,
        registered_at: i64,
    ) -> repository::s3::DbS3Bucket {
        repository::s3::DbS3Bucket {
            instance_id: S3.into(),
            bucket: bucket.into(),
            bucket_id: id.into(),
            org_id: "org-lab".into(),
            owner_kind: "user".into(),
            owner_id: format!("u-{home}"),
            project_id: None,
            created_at: registered_at,
            versioning: "off".into(),
            object_lock_enabled: false,
            default_retention_json: None,
            lifecycle_json: None,
            policy_json: None,
            cors_json: None,
            sse_default: "sse-s3".into(),
            quota_bytes: None,
            quota_objects: None,
            tags_json: None,
            home_node: home.into(),
            replica_node: None,
            generation: 1,
            updated_at: registered_at,
            compliance_archive: false,
            registered_at,
        }
    }

    /// What `actor` writes to the ledger about the bucket of `row`.
    fn s3_op(
        row: &repository::s3::DbS3Bucket,
        actor: &str,
        action: ActionType,
        wall: i64,
    ) -> SyncOperation {
        let mut op = matrix_operation(
            "core.s3_bucket",
            "s3_buckets",
            "bucket",
            &[S3],
            action,
            field_map(&[(
                "row_json",
                FieldValue::String(serde_json::to_string(row).unwrap()),
            )]),
        );
        op.body.resource_id =
            repository::s3::bucket_resource_id(&row.instance_id, &row.bucket, &row.bucket_id);
        op.body.org_id = row.org_id.clone();
        op.body.actor_node_id = actor.into();
        op.body.hlc_timestamp.node_id = actor.into();
        at_wall_time(op, wall)
    }

    /// A node with the instance installed, hosted by `hosts`.
    fn s3_node(hosts: &[&str]) -> crate::db::DbPool {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        s3_install(&db);
        for node in hosts {
            db.write()
                .unwrap()
                .execute(
                    "INSERT INTO addon_config (addon_id, key, value, is_secret) \
                     VALUES (?1, '__s3_node/' || ?2, '{}', 0)",
                    rusqlite::params![S3, node],
                )
                .unwrap();
        }
        send_first_rows(&db);
        db
    }

    /// The groups and rights a database is born with have already been sent.
    fn send_first_rows(db: &crate::db::DbPool) {
        crate::sync::core_capture::drain_pending_core_captures_with(db, usize::MAX, |_| {
            Ok(Some(OperationId::from_hash([7; 32])))
        })
        .unwrap();
    }

    fn s3_install(db: &crate::db::DbPool) {
        let conn = db.write().unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, package_id) VALUES (?1, 'S3', '1', ?2)",
            rusqlite::params![S3, repository::s3::S3_PACKAGE_ID],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
             VALUES ('org-lab', 'org-lab', 'org-lab', datetime('now'))",
            [],
        )
        .unwrap();
    }

    fn s3_names(db: &crate::db::DbPool) -> Vec<repository::s3::DbS3Bucket> {
        repository::s3::s3_bucket_list(db, S3).unwrap()
    }

    /// The registration of a bucket is written by the node that keeps it. A
    /// row another node still holds from before (it rewrote the ledger from
    /// its own database) changes nothing, however late it is written, and does
    /// not outrank what the home node wrote.
    #[test]
    fn a_stale_row_of_another_node_never_replaces_the_home_nodes_own() {
        let db = s3_node(&["node-a", "node-b"]);
        let apply = |op: SyncOperation| {
            apply_core_operation(&db, &op).unwrap();
        };
        let stale = s3_row("results", "id-results", "node-a", 100);
        let mut own = stale.clone();
        own.versioning = "enabled".into();
        apply(s3_op(&stale, "node-a", ActionType::Insert, 10));
        apply(s3_op(&own, "node-a", ActionType::Update, 20));
        for action in [ActionType::Insert, ActionType::Update, ActionType::Delete] {
            apply(s3_op(&stale, "node-b", action, 100));
            assert_eq!(s3_names(&db), std::slice::from_ref(&own));
        }
        // Written before the stale one, delivered after it.
        own.object_lock_enabled = true;
        apply(s3_op(&own, "node-a", ActionType::Update, 30));
        assert_eq!(s3_names(&db), std::slice::from_ref(&own));
        apply(s3_op(&own, "node-a", ActionType::Delete, 40));
        assert!(s3_names(&db).is_empty());
    }

    /// Review S3-8-1 R-6: a delete that arrives frees the name this node
    /// keeps for exactly that bucket, and only when the delete counts.
    #[test]
    fn a_delete_that_arrives_frees_the_name_kept_for_that_bucket() {
        use crate::s3::cluster::{claim_here, forget_claim};
        let db = s3_node(&["node-a", "node-b"]);
        let apply = |op: SyncOperation| {
            apply_core_operation(&db, &op).unwrap();
        };
        let name = "kept-name-r6";
        let first = s3_row(name, "id-first", "node-a", 100);
        assert!(claim_here(S3, name, "node-a", "id-first"));
        apply(s3_op(&first, "node-a", ActionType::Insert, 10));
        apply(s3_op(&first, "node-b", ActionType::Delete, 20));
        assert!(
            !claim_here(S3, name, "node-b", "id-second"),
            "a delete that did not count freed the name"
        );
        apply(s3_op(&first, "node-a", ActionType::Delete, 30));
        assert!(
            claim_here(S3, name, "node-b", "id-second"),
            "the name of a deleted bucket is still kept"
        );
        // The delete of the first bucket says nothing about the second.
        apply(s3_op(&first, "node-a", ActionType::Delete, 40));
        assert!(
            !claim_here(S3, name, "node-a", "id-third"),
            "an old delete freed the name of another bucket"
        );
        forget_claim(S3, name, "id-second");
    }

    /// A node that writes the ledger anew from its rows writes only its own
    /// buckets and host settings: what it holds about the others may be out
    /// of date. A node whose entry somebody else wrote says it again itself.
    #[test]
    fn a_rebuilt_ledger_names_every_bucket_by_its_own_node() {
        use repository::s3::{bucket_resource_id, s3_publish_home_rows};
        let here = crate::s3::local_node_id();
        let db = s3_node(&[&here, "node-b"]);
        let rows = [
            s3_row("mine", "id-mine", &here, 10),
            s3_row("theirs", "id-theirs", "node-b", 20),
            // Waits for the name `theirs`.
            s3_row("theirs", "id-waits", &here, 30),
        ];
        for (i, row) in rows.iter().enumerate() {
            let op = s3_op(row, &row.home_node, ActionType::Insert, 10 + i as i64);
            apply_core_operation(&db, &op).unwrap();
        }
        let written = |kind: &str| -> Vec<String> {
            let conn = db.read().unwrap();
            let mut st = conn
                .prepare(
                    "SELECT resource_id FROM __tentaflow_core_sync_captures \
                     WHERE resource_type = ?1 ORDER BY resource_id",
                )
                .unwrap();
            let ids = st
                .query_map([kind], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            ids
        };
        {
            let conn = db.write().unwrap();
            // Only an installed package's settings replicate.
            conn.execute(
                "INSERT INTO addon_packages (package_id, version, manifest_json) \
                 VALUES (?1, '1', '{}')",
                [repository::s3::S3_PACKAGE_ID],
            )
            .unwrap();
            conn.execute("UPDATE addons SET package_version = '1'", [])
                .unwrap();
        }
        repository::reseed_core_state_from_current_rows(&db).unwrap();
        let id = |r: &repository::s3::DbS3Bucket| bucket_resource_id(S3, &r.bucket, &r.bucket_id);
        let mut own = vec![id(&rows[0]), id(&rows[2])];
        own.sort();
        let buckets = written("core.s3_bucket");
        let hosts: Vec<String> = written("core.addon_config")
            .into_iter()
            .filter(|k| k.contains("__s3_node/"))
            .collect();
        assert_eq!(buckets, own);
        assert_eq!(hosts, [format!("{S3}:__s3_node/{here}")]);
        // The others' rows are still here.
        assert_eq!(s3_names(&db).len(), 2);

        // An older build wrote this node's entries in its own name.
        let clear = |sql: &str| {
            db.write().unwrap().execute(sql, []).unwrap();
        };
        clear("DELETE FROM __tentaflow_core_sync_captures");
        clear("UPDATE core_resource_versions SET hlc_node = 'node-b'");
        s3_publish_home_rows(&db, S3, &here).unwrap();
        assert_eq!(written("core.s3_bucket"), own, "not written again");
        clear("DELETE FROM __tentaflow_core_sync_captures");
        s3_publish_home_rows(&db, S3, &here).unwrap();
        assert!(written("core.s3_bucket").is_empty(), "written twice");
    }

    /// Review S3-8-1 R-2: a bucket that arrives before the instance is
    /// installed here appears once it is; one deleted meanwhile does not. A
    /// key's secret that overtakes the key is kept for it; that of a key
    /// deleted before is not.
    #[test]
    fn what_arrives_before_the_instance_appears_with_it() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let apply = |op: &SyncOperation| {
            apply_core_operation(&db, op).unwrap();
        };
        let kept = s3_row("kept", "id-kept", "node-a", 10);
        let gone = s3_row("gone", "id-gone", "node-a", 11);
        apply(&s3_op(&kept, "node-a", ActionType::Insert, 10));
        apply(&s3_op(&gone, "node-a", ActionType::Insert, 11));
        apply(&s3_op(&gone, "node-a", ActionType::Delete, 12));
        let mut install = matrix_operation(
            "core.addon_instance",
            "addons",
            "addon_id",
            &[S3],
            ActionType::Insert,
            field_map(&[
                ("name", FieldValue::String("S3".into())),
                ("version", FieldValue::String("1".into())),
                (
                    "package_id",
                    FieldValue::String(repository::s3::S3_PACKAGE_ID.into()),
                ),
                ("manifest_json", FieldValue::String("{}".into())),
            ]),
        );
        install.body.resource_id = S3.into();
        apply(&at_wall_time(install, 20));
        assert_eq!(s3_names(&db), std::slice::from_ref(&kept));
        let secret = |key: &str| {
            let secret = repository::s3::DbS3KeySecret {
                access_key_id: key.into(),
                instance_id: S3.into(),
                org_id: "org-lab".into(),
                encrypted_secret: "sealed".into(),
                set_at_ms: 5,
            };
            repository::s3::s3_secret_adopt(&db, &secret).unwrap()
        };
        assert!(secret("AKNEW"));
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO core_resource_versions \
                 VALUES ('core.s3_access_key', ?1, 10, 0, 'node-a')",
                [repository::s3::key_resource_id(S3, "AKGONE")],
            )
            .unwrap();
        assert!(!secret("AKGONE"));
        // What arrives after the instance was removed stays away.
        let mut remove = matrix_operation(
            "core.addon_instance",
            "addons",
            "addon_id",
            &[S3],
            ActionType::Delete,
            field_map(&[]),
        );
        remove.body.resource_id = S3.into();
        apply(&at_wall_time(remove, 30));
        assert!(s3_names(&db).is_empty());
        let late = s3_row("late", "id-late", "node-a", 12);
        apply(&s3_op(&late, "node-a", ActionType::Insert, 13));
        assert!(s3_names(&db).is_empty());
    }

    /// What `actor` writes to the ledger about an access key. The fields are
    /// given as JSON, so a row of another build can be written too.
    fn s3_key_op(
        row: &serde_json::Value,
        actor: &str,
        action: ActionType,
        wall: i64,
    ) -> SyncOperation {
        let mut op = matrix_operation(
            "core.s3_access_key",
            "s3_access_keys",
            "access_key_id",
            &[S3, row["access_key_id"].as_str().unwrap()],
            action,
            field_map(&[("row_json", FieldValue::String(row.to_string()))]),
        );
        op.body.org_id = "org-lab".into();
        op.body.actor_node_id = actor.into();
        op.body.hlc_timestamp.node_id = actor.into();
        at_wall_time(op, wall)
    }

    fn s3_key_row(id: &str, changed: &[(&str, serde_json::Value)]) -> serde_json::Value {
        let mut row = serde_json::json!({
            "access_key_id": id, "instance_id": S3, "org_id": "org-lab", "kind": "user",
            "user_id": "u-1", "project_id": null, "api_key_uid": null, "name": "k",
            "scope_json": "{}", "status": "active", "created_at": 10, "created_by": "u-1",
            "expires_at": null, "updated_at": 10, "status_version": "",
        });
        for (field, value) in changed {
            row[*field] = value.clone();
        }
        row
    }

    fn s3_key_secret(db: &crate::db::DbPool, id: &str) -> bool {
        let secret = repository::s3::DbS3KeySecret {
            access_key_id: id.into(),
            instance_id: S3.into(),
            org_id: "org-lab".into(),
            encrypted_secret: "sealed".into(),
            set_at_ms: 5,
        };
        repository::s3::s3_secret_adopt(db, &secret).unwrap()
    }

    /// The entries `db` would send now, as written by `node`; the journal is
    /// empty afterwards.
    fn s3_sent(db: &crate::db::DbPool, node: &str) -> Vec<SyncOperation> {
        let mut out = Vec::new();
        crate::sync::core_capture::drain_pending_core_captures_with(db, usize::MAX, |c| {
            let mut op = rollup_operation(&c.resource_id, c.changed_fields);
            op.body.org_id = c.org_id;
            op.body.resource_type = c.resource_type;
            op.body.table_name = c.table_name;
            op.body.primary_key = c.primary_key;
            op.body.action = match c.action {
                crate::sync::runtime::SqlWriteAction::Insert => ActionType::Insert,
                crate::sync::runtime::SqlWriteAction::Update => ActionType::Update,
                crate::sync::runtime::SqlWriteAction::Delete => ActionType::Delete,
            };
            op.body.actor_node_id = node.into();
            op.body.hlc_timestamp = c.hlc;
            op.body.hlc_timestamp.node_id = node.into();
            out.push(op);
            Ok(Some(OperationId::from_hash([7; 32])))
        })
        .unwrap();
        out
    }

    /// Every order of the given items.
    fn orders(left: &[usize]) -> Vec<Vec<usize>> {
        if left.is_empty() {
            return vec![Vec::new()];
        }
        let first = |&i: &usize| {
            let rest: Vec<usize> = left.iter().copied().filter(|&o| o != i).collect();
            orders(&rest)
                .into_iter()
                .map(move |o| [vec![i], o].concat())
        };
        left.iter().flat_map(first).collect()
    }

    /// Applies the entries `about` a key in every order, each order to a key of
    /// its own, and gives `check` the key. Its id ends with the order.
    fn s3_key_in_every_order(
        about: impl Fn(&str) -> [SyncOperation; 4],
        check: impl Fn(&crate::db::DbPool, &str),
    ) {
        let db = s3_node(&["node-a", "node-b"]);
        for order in orders(&[0, 1, 2, 3]) {
            let id = format!("AK{}{}{}{}", order[0], order[1], order[2], order[3]);
            let ops = about(&id);
            for i in order {
                apply_core_operation(&db, &ops[i]).unwrap();
            }
            check(&db, &id);
        }
    }

    /// Review S3-8-1 B1, B4: a key switched off on one node while another one
    /// shortens it (a rotation that began before), and whose first row a
    /// third node writes anew much later, is off and ends early on every
    /// node, whatever the order. An enable later than the disable counts.
    #[test]
    fn a_key_switched_off_stays_off_whatever_the_order() {
        let about = |id: &str| {
            let made = s3_key_row(id, &[]);
            let off = s3_key_row(
                id,
                &[
                    ("status", "inactive".into()),
                    ("status_version", "00000000000000000020.0000000000.b".into()),
                ],
            );
            let rotated = s3_key_row(id, &[("expires_at", 500.into())]);
            [
                s3_key_op(&made, "node-a", ActionType::Insert, 10),
                s3_key_op(&off, "node-b", ActionType::Update, 20),
                s3_key_op(&rotated, "node-a", ActionType::Update, 30),
                s3_key_op(&made, "node-c", ActionType::Insert, 1000),
            ]
        };
        s3_key_in_every_order(about, |db, id| {
            let held = || repository::s3::s3_key_get(db, id).unwrap().unwrap();
            assert_eq!(held().status, "inactive", "{id} came back");
            assert_eq!(held().expires_at, Some(500), "{id}");
            let on = s3_key_row(
                id,
                &[("status_version", "00000000000000000040.0000000000.b".into())],
            );
            apply_core_operation(db, &s3_key_op(&on, "node-b", ActionType::Update, 40)).unwrap();
            assert_eq!(held().status, "active", "a later enable of {id} was lost");
        });
    }

    /// Review S3-8-1 B4, audit A5: a deleted key is deleted on every node,
    /// whatever is written about it later and whatever the clocks say, and its
    /// secret does not come back either.
    #[test]
    fn a_deleted_key_never_comes_back_whatever_the_order() {
        let about = |id: &str| {
            let made = s3_key_row(id, &[]);
            let rotated = s3_key_row(id, &[("expires_at", 500.into())]);
            [
                s3_key_op(&made, "node-a", ActionType::Insert, 10),
                s3_key_op(&made, "node-b", ActionType::Delete, 20),
                s3_key_op(&rotated, "node-a", ActionType::Update, 30),
                s3_key_op(&made, "node-c", ActionType::Insert, 1000),
            ]
        };
        s3_key_in_every_order(about, |db, id| {
            let held = repository::s3::s3_key_get(db, id).unwrap();
            assert!(held.is_none(), "{id} came back");
            assert!(!s3_key_secret(db, id), "the secret of {id} came back");
        });
    }

    /// Review S3-8-1 B1: node A, which has not heard of what node B did to two
    /// keys, writes its ledger anew from its rows. Both keys stay as B left
    /// them. What A itself deleted before the rebuild, and had not sent yet,
    /// reaches B with it.
    #[test]
    fn a_rebuilt_ledger_brings_no_revoked_key_back() {
        let (a, b) = (
            s3_node(&["node-a", "node-b"]),
            s3_node(&["node-a", "node-b"]),
        );
        for id in ["AKOFF", "AKDEL", "AKMINE"] {
            let row: repository::s3::DbS3AccessKey =
                serde_json::from_value(s3_key_row(id, &[])).unwrap();
            repository::s3::s3_key_insert(&a, row, "sealed", None, "t", "", &[], None, None)
                .unwrap();
        }
        let deliver = |ops: Vec<SyncOperation>, to: &crate::db::DbPool| {
            for op in ops
                .iter()
                .filter(|op| op.body.resource_type == "core.s3_access_key")
            {
                apply_core_operation(to, op).unwrap();
            }
        };
        deliver(s3_sent(&a, "node-a"), &b);
        for id in ["AKOFF", "AKDEL", "AKMINE"] {
            assert!(s3_key_secret(&b, id), "{id}");
        }
        let off = s3_key_row(
            "AKOFF",
            &[
                ("status", "inactive".into()),
                ("status_version", format!("{:020}", i64::MAX).into()),
            ],
        );
        let now = crate::sync::runtime::core_hlc_now().wall_time_ms + 1;
        apply_core_operation(&b, &s3_key_op(&off, "node-b", ActionType::Update, now)).unwrap();
        repository::s3::s3_key_delete(&b, "AKDEL", None, None).unwrap();
        repository::s3::s3_key_delete(&a, "AKMINE", None, None).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(5));
        crate::sync::core_capture::clear_core_capture_journal(&a).unwrap();
        repository::reseed_core_state_from_current_rows(&a).unwrap();
        deliver(s3_sent(&a, "node-a"), &b);
        let held = |id: &str| repository::s3::s3_key_get(&b, id).unwrap();
        assert_eq!(
            held("AKOFF").unwrap().status,
            "inactive",
            "switched on again"
        );
        assert!(held("AKDEL").is_none(), "a deleted key came back");
        assert!(!s3_key_secret(&b, "AKDEL"), "its secret came back");
        assert!(held("AKMINE").is_none(), "a delete was lost in the rebuild");
        assert!(!s3_key_secret(&b, "AKMINE"));
    }

    /// Review S3-8-1 B1, for every kind of row: a rebuilt ledger states a row
    /// at the time of its last real change. A node that has not heard of a
    /// grant taken back elsewhere does not give it back to the others.
    #[test]
    fn a_rebuilt_ledger_states_rows_at_the_time_they_changed() {
        use repository::resource_permissions::set_with_action;
        let (a, b) = (s3_node(&["node-a"]), s3_node(&["node-a"]));
        let kind = repository::s3::S3_BUCKET_ACL_TYPE;
        let bucket = repository::s3::acl_resource_id(S3, "id-1");
        let set = |db: &crate::db::DbPool, level: &str| {
            set_with_action(db, kind, &bucket, "user", "u-1", "read", level).unwrap()
        };
        // A rebuild states the rights of the ready roles as well.
        let grants = |ops: Vec<SyncOperation>| -> Vec<SyncOperation> {
            ops.into_iter()
                .filter(|op| op.body.resource_type == "core.resource_permission")
                .filter(|op| op.body.resource_id.contains(&bucket))
                .collect()
        };
        let level = |db: &crate::db::DbPool| -> String {
            db.read()
                .unwrap()
                .query_row(
                    "SELECT access_level FROM resource_permissions WHERE resource_id = ?1",
                    [&bucket],
                    |r| r.get(0),
                )
                .unwrap()
        };
        set(&a, "allow");
        let first = grants(s3_sent(&a, "node-a"));
        assert_eq!(first.len(), 1);
        apply_core_operation(&b, &first[0]).unwrap();
        set(&b, "deny");
        assert_eq!(level(&b), "deny");

        crate::sync::core_capture::clear_core_capture_journal(&a).unwrap();
        repository::reseed_core_state_from_current_rows(&a).unwrap();
        let again = grants(s3_sent(&a, "node-a"));
        assert_eq!(again.len(), 1);
        assert_eq!(
            again[0].body.hlc_timestamp, first[0].body.hlc_timestamp,
            "the rebuild changed the time of the row"
        );
        apply_core_operation(&b, &again[0]).unwrap();
        assert_eq!(level(&b), "deny", "the rebuild gave a withdrawn grant back");
        // A change after the rebuild is later than both.
        set(&a, "allow");
        let third = grants(s3_sent(&a, "node-a"));
        apply_core_operation(&b, &third[0]).unwrap();
        assert_eq!(level(&b), "allow");
    }

    /// The pages open on this node are told of a right to S3 files changed on
    /// another one: by an entry of the bucket's list, or by its policy.
    #[test]
    fn a_change_of_s3_access_made_on_another_node_is_told_here() {
        use repository::resource_permissions::{clear_with_action, set_with_action};
        let (a, b) = (s3_node(&["node-a"]), s3_node(&["node-a"]));
        let mut row = s3_row("results", "id-results", "node-a", 100);
        apply_core_operation(&b, &s3_op(&row, "node-a", ActionType::Insert, 10)).unwrap();
        let mut files = repository::s3::s3_access_changes();
        let mut told = |op: &SyncOperation, what: &str| {
            files.mark_unchanged();
            apply_core_operation(&b, op).unwrap();
            assert!(files.has_changed().unwrap(), "{what}");
        };
        row.policy_json = Some(r#"{"Version":"2012-10-17","Statement":[]}"#.into());
        told(&s3_op(&row, "node-a", ActionType::Update, 20), "policy");

        let kind = repository::s3::S3_BUCKET_ACL_TYPE;
        let bucket = repository::s3::acl_resource_id(S3, "id-results");
        let mut told_of_entry = |what: &str| {
            let mut sent = s3_sent(&a, "node-a");
            sent.retain(|op| op.body.resource_type == "core.resource_permission");
            assert_eq!(sent.len(), 1);
            told(&sent[0], what);
        };
        set_with_action(&a, kind, &bucket, "user", "u-1", "read", "allow").unwrap();
        told_of_entry("an entry given");
        clear_with_action(&a, kind, &bucket, "user", "u-1", "read").unwrap();
        told_of_entry("an entry taken away");
    }

    /// The activities the system prepares are drafts on a node set up now and in
    /// force in an older database. The joining node states its own rows, and the
    /// rules that name an entry in force must not lose it.
    #[test]
    fn a_joining_node_withdraws_no_activity_held_in_force() {
        let node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (older, joiner) = (node(), node());
        let in_force = |db: &crate::db::DbPool| -> i64 {
            db.read()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM compliance_processing_activities \
                     WHERE status = 'active'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(in_force(&older), 0, "an entry nobody completed is a draft");
        let held = older
            .write()
            .unwrap()
            .execute(
                "UPDATE compliance_processing_activities SET status = 'active'",
                [],
            )
            .unwrap() as i64;
        assert!(held > 0);
        repository::reseed_core_state_from_current_rows(&joiner).unwrap();
        let mut stated = 0;
        for op in s3_sent(&joiner, "node-joiner")
            .iter()
            .filter(|op| op.body.resource_type == "core.compliance_processing_activity")
        {
            stated += apply_core_operation(&older, op).unwrap() as i64;
        }
        assert_eq!((stated, in_force(&older)), (held, held));
    }

    /// SYNC-FINDINGS 4 and 8: a node that takes over the baseline of another
    /// one states the rows again. What the donor removes or changes while the
    /// import runs, or had removed before, stays so, and what the donor sends
    /// afterwards still counts on the node that joined.
    #[test]
    fn a_joining_node_brings_back_nothing_the_donor_removed() {
        use crate::sync::core_baseline::{capture_baseline_snapshot, import_baseline};
        use repository as db;
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (donor, joiner) = (new_node(), new_node());
        let params = flow_with_description;
        let flow = db::create_flow(&donor, &params("0")).unwrap();
        let before = db::create_flow_model_binding(&donor, &flow, "gone-before", 1).unwrap();
        let during = db::create_flow_model_binding(&donor, &flow, "gone-during", 1).unwrap();
        let user = db::create_user_account(&donor, "member", "hash", "m", "").unwrap();
        let group = db::create_group(&donor, "first", "").unwrap();
        db::add_user_to_group(&donor, &group, &user).unwrap();
        let old_group = db::create_group(&donor, "old", "").unwrap();
        let edit = |times: std::ops::RangeInclusive<i64>| {
            for version in times {
                db::update_flow_with_snapshot(&donor, &flow, version, &params("n"), None).unwrap();
            }
        };
        edit(1..=1);
        let history = |node: &crate::db::DbPool| -> Vec<String> {
            // All of it: the list the console shows ends with the newest few.
            let all = "SELECT id FROM flow_versions WHERE flow_id = ?1 ORDER BY version_num DESC";
            let conn = node.read().unwrap();
            let mut stmt = conn.prepare(all).unwrap();
            let ids = stmt.query_map([&flow], |r| r.get(0)).unwrap();
            ids.map(|id| id.unwrap()).collect()
        };
        let pruned = history(&donor).pop().unwrap();
        deliver(s3_sent(&donor, "donor"), &joiner);
        assert_eq!(history(&joiner), std::slice::from_ref(&pruned));

        // The joiner does not hear of these.
        db::delete_flow_model_binding(&donor, &before).unwrap();
        db::delete_group(&donor, &old_group).unwrap();
        edit(2..=1 + db::FLOW_VERSIONS_KEEP);
        assert!(!history(&donor).contains(&pruned));
        s3_sent(&donor, "donor");
        // Both databases stamp with the clock of this process, so the node the
        // donor's writes come from has to be named.
        let own = "UPDATE core_resource_versions SET hlc_node = 'donor'";
        donor.write().unwrap().execute(own, []).unwrap();
        let epoch = crate::sync::ledger::BaselineEpoch {
            counter: 3,
            origin_node: "donor".into(),
        };
        let snapshot = capture_baseline_snapshot(&donor, epoch).unwrap();
        db::delete_flow_model_binding(&donor, &during).unwrap();
        db::remove_user_from_group(&donor, &group, &user).unwrap();
        db::update_group(&donor, &group, "second", "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));

        import_baseline(&joiner, &snapshot, "donor", "zz-joiner").unwrap();
        let removed = db::get_flow_model_binding(&joiner, &before).unwrap();
        assert!(removed.is_none());
        crate::sync::core_capture::clear_core_capture_journal(&joiner).unwrap();
        db::reseed_core_state_from_current_rows(&joiner).unwrap();
        let has_old_group = |node: &crate::db::DbPool| -> bool {
            let row = "SELECT EXISTS(SELECT 1 FROM user_groups WHERE id = ?1)";
            let conn = node.read().unwrap();
            conn.query_row(row, [&old_group], |r| r.get(0)).unwrap()
        };
        assert!(!has_old_group(&joiner));
        let state = |node: &crate::db::DbPool| -> (Vec<String>, i64, String) {
            let bindings = db::list_flow_model_bindings(node).unwrap();
            let conn = node.read().unwrap();
            let members = "SELECT COUNT(*) FROM group_members WHERE group_id = ?1";
            let name = "SELECT name FROM user_groups WHERE id = ?1";
            (
                bindings
                    .into_iter()
                    .map(|b| b.id)
                    .filter(|id| [&before, &during].contains(&id))
                    .collect(),
                conn.query_row(members, [&group], |r| r.get(0)).unwrap(),
                conn.query_row(name, [&group], |r| r.get(0)).unwrap(),
            )
        };
        let kept = history(&donor);
        let since = s3_sent(&donor, "donor");
        deliver(s3_sent(&joiner, "zz-joiner"), &donor);
        let want = (Vec::new(), 0, "second".to_string());
        assert_eq!(state(&donor), want, "the joining node brought a row back");
        assert_eq!(history(&donor), kept);
        assert!(!has_old_group(&donor));
        deliver(since, &joiner);
        assert_eq!(state(&joiner), want, "a change of the donor's was refused");
    }

    #[test]
    fn replicated_policy_and_acl_invalidate_outstanding_writes_only_in_their_org() {
        let source = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let target = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        for db in [&source, &target] {
            let mut conn = db.write().unwrap();
            let tx = conn.transaction().unwrap();
            seed_node(&tx, "main", false);
            seed_node(&tx, "new", false);
            seed_node(&tx, "peer", true);
            tx.commit().unwrap();
        }
        let org = DEFAULT_ORG_ID;
        let epoch = |id| repository::get_sync_permission_epoch(&target, id).unwrap();
        let other = crate::services::org::repo::create_organization(
            &target, "Other", "other", None, None, None, None,
        )
        .unwrap()
        .org_id;
        let unrelated = epoch(&other);
        let apply = |op: &SyncOperation| {
            let before = epoch(org);
            assert_eq!(apply_core_operation(&target, op).unwrap(), 1);
            let after = epoch(org);
            assert!(after > before);
            assert_eq!(epoch(&other), unrelated);
            assert_eq!(apply_core_operation(&target, op).unwrap(), 0);
            assert_eq!(epoch(org), after);
        };
        repository::upsert_sync_policy(
            &source,
            "place",
            org,
            "notes",
            Some("notes"),
            None,
            "authority_write",
            Some("main"),
            None,
            true,
        )
        .unwrap();
        assert!(!repository::has_sync_row_rules(&source, org, "notes", "notes").unwrap());
        repository::upsert_sync_resource_acl(
            &source, org, "notes", "notes", "doc", None, None, None, None, "own",
        )
        .unwrap();
        let mut ops = s3_sent(&source, "peer");
        ops.retain(|op| {
            matches!(
                op.body.table_name.as_str(),
                "sync_policies" | "sync_resource_acl"
            ) && field_string(op, "addon_id").is_ok_and(|id| id == "notes")
        });
        assert_eq!(ops.len(), 2);
        for op in &ops {
            apply(op);
        }
        assert!(repository::has_sync_row_rules(&target, org, "notes", "notes").unwrap());
        assert!(!repository::has_sync_row_rules(&target, org, "notes", "folders").unwrap());
        let mut policy = ops
            .into_iter()
            .find(|op| op.body.table_name == "sync_policies")
            .unwrap();
        policy.body.action = ActionType::Update;
        policy.body.changed_fields =
            BTreeMap::from([("authority_node_id".into(), FieldValue::String("new".into()))]);
        policy.body.hlc_timestamp.wall_time_ms += 1;
        apply(&policy);
        policy.body.action = ActionType::Delete;
        policy.body.changed_fields.clear();
        policy.body.hlc_timestamp.wall_time_ms += 1;
        apply(&policy);
    }

    /// Delivers the operations one after another. What has to wait for another
    /// row is tried again, as the inbox does.
    fn deliver(mut ops: Vec<SyncOperation>, to: &crate::db::DbPool) {
        for _ in 0..3 {
            ops.retain(|op| {
                let applied = apply_core_operation(to, op);
                matches!(applied, Err(SyncLedgerError::DeferredOrdering(_)))
            });
        }
    }

    /// What `node` wrote since the last time, as `name` sends it. All databases
    /// here stamp with the clock of one process, which knows none of them, so
    /// the versions these writes left get the name of their node as well.
    fn sent_by(node: &crate::db::DbPool, name: &str) -> Vec<SyncOperation> {
        let ops = s3_sent(node, name);
        let conn = node.write().unwrap();
        for op in &ops {
            let hlc = &op.body.hlc_timestamp;
            conn.execute(
                "UPDATE core_resource_versions SET hlc_node = ?1 WHERE resource_type = ?2 \
                 AND resource_id = ?3 AND hlc_wall = ?4 AND hlc_logical = ?5",
                rusqlite::params![
                    name,
                    op.body.resource_type,
                    op.body.resource_id,
                    hlc.wall_time_ms,
                    hlc.logical
                ],
            )
            .unwrap();
        }
        drop(conn);
        ops
    }

    fn flow_with_description(description: &'static str) -> crate::db::models::FlowParams<'static> {
        crate::db::models::FlowParams {
            name: "flow",
            description: Some(description),
            is_default: false,
            service_type: None,
            flow_json: "{}",
            status: "active",
            published_model_name: None,
            actor_user_id: None,
        }
    }

    /// A node that knows its own id.
    fn node_named(name: &str) -> crate::db::DbPool {
        let node = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let id = "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)";
        let key = repository::LOCAL_NODE_ID_SETTING;
        node.write().unwrap().execute(id, [key, name]).unwrap();
        send_first_rows(&node);
        node
    }

    fn members_of(node: &crate::db::DbPool, group: &str) -> Vec<String> {
        let members = repository::list_group_members(node, group).unwrap();
        members
            .into_iter()
            .map(|account| account.username)
            .collect()
    }

    /// `to` takes the baseline `from` gives: the import, and the ledger written
    /// anew after it.
    fn adopt(from: (&crate::db::DbPool, &str), to: (&crate::db::DbPool, &str), counter: u64) {
        use crate::sync::core_baseline::{capture_baseline_snapshot, import_baseline};
        let epoch = BaselineEpoch {
            counter,
            origin_node: from.1.into(),
        };
        let snapshot = capture_baseline_snapshot(from.0, epoch).unwrap();
        import_baseline(to.0, &snapshot, from.1, to.1).unwrap();
        crate::sync::core_capture::clear_core_capture_journal(to.0).unwrap();
        repository::reseed_core_state_from_current_rows(to.0).unwrap();
    }

    /// One row of each kind a baseline deletes by, the history of the flow and
    /// the member of the group.
    struct DeletedByBaseline {
        flow: String,
        binding: String,
        group: String,
        member: String,
    }

    impl DeletedByBaseline {
        const ACL: [&'static str; 4] = [DEFAULT_ORG_ID, "addon-x", "record", "r-1"];

        /// Makes the rows on `node`.
        fn create(node: &crate::db::DbPool) -> Self {
            use repository as db;
            let flow = db::create_flow(node, &flow_with_description("first")).unwrap();
            let second = flow_with_description("second");
            db::update_flow_with_snapshot(node, &flow, 1, &second, None).unwrap();
            let rows = Self {
                binding: db::create_flow_model_binding(node, &flow, "model-x", 1).unwrap(),
                group: db::create_group(node, "group", "first").unwrap(),
                member: db::create_user_account(node, "member", "hash", "Member", "m@x.io")
                    .unwrap(),
                flow,
            };
            db::add_user_to_group(node, &rows.group, &rows.member).unwrap();
            Self::write_acl(node, "own");
            rows
        }

        fn write_acl(node: &crate::db::DbPool, scope: &str) {
            let [org, addon, kind, id] = Self::ACL;
            repository::upsert_sync_resource_acl(
                node, org, addon, kind, id, None, None, None, None, scope,
            )
            .unwrap();
        }

        /// The binding goes with its flow.
        fn delete(&self, node: &crate::db::DbPool) {
            let [org, addon, kind, id] = Self::ACL;
            repository::delete_flow(node, &self.flow).unwrap();
            repository::delete_group(node, &self.group).unwrap();
            repository::delete_sync_resource_acl(node, org, addon, kind, id).unwrap();
        }

        /// Changes every row but the binding.
        fn change(&self, node: &crate::db::DbPool) {
            let params = flow_with_description("changed");
            repository::update_flow_with_snapshot(node, &self.flow, 2, &params, None).unwrap();
            repository::update_group(node, &self.group, "group", "changed").unwrap();
            Self::write_acl(node, "all");
        }

        /// What `node` has of each row, `None` for one it does not have: the
        /// description of the flow, of the group, the scope of the access entry,
        /// the binding, the member of the group, and how many versions of the
        /// flow there are.
        fn on(&self, node: &crate::db::DbPool) -> ([Option<String>; 5], i64) {
            let conn = node.read().unwrap();
            let [org, addon, kind, id] = Self::ACL;
            let one = |sql: &str, key: &[&str]| -> Option<String> {
                let key = rusqlite::params_from_iter(key);
                conn.query_row(sql, key, |r| r.get(0)).optional().unwrap()
            };
            let rows = [
                one("SELECT description FROM flows WHERE id = ?1", &[&self.flow]),
                one(
                    "SELECT description FROM user_groups WHERE id = ?1",
                    &[&self.group],
                ),
                one(
                    "SELECT visibility_scope FROM sync_resource_acl WHERE org_id = ?1 \
                     AND addon_id = ?2 AND resource_type = ?3 AND resource_id = ?4",
                    &[org, addon, kind, id],
                ),
                one(
                    "SELECT model_pattern FROM flow_model_bindings WHERE id = ?1",
                    &[&self.binding],
                ),
                one(
                    "SELECT u.username FROM group_members m \
                     JOIN user_accounts u ON u.id = m.user_id \
                     WHERE m.group_id = ?1 AND m.user_id = ?2",
                    &[&self.group, &self.member],
                ),
            ];
            let history = "SELECT COUNT(*) FROM flow_versions WHERE flow_id = ?1";
            (
                rows,
                conn.query_row(history, [&self.flow], |r| r.get(0)).unwrap(),
            )
        }

        fn rows(of: [&str; 5], history: i64) -> ([Option<String>; 5], i64) {
            (of.map(|row| Some(row.to_string())), history)
        }
        const NONE: ([Option<String>; 5], i64) = ([None, None, None, None, None], 0);
    }

    /// Review S3-8-1-3 N3: what the donor deleted goes with its baseline from
    /// the node that still had it, so the next baseline, given by that node,
    /// does not bring it to a third one. The deletion is known there as well: a
    /// late copy of the old rows is refused.
    #[test]
    fn what_a_donor_deleted_does_not_travel_on_with_the_next_baseline() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b, c) = (new_node(), new_node(), new_node());
        let shared = DeletedByBaseline::create(&a);
        let old = sent_by(&a, "node-a");
        deliver(old.clone(), &b);
        let all = DeletedByBaseline::rows(["second", "first", "own", "model-x", "member"], 1);
        assert_eq!(shared.on(&b), all);

        shared.delete(&a);
        adopt((&a, "node-a"), (&b, "node-b"), 3);
        assert_eq!(
            shared.on(&b),
            DeletedByBaseline::NONE,
            "kept by the second node"
        );
        adopt((&b, "node-b"), (&c, "node-c"), 4);
        assert_eq!(
            shared.on(&c),
            DeletedByBaseline::NONE,
            "brought to the third node"
        );
        deliver(old, &c);
        assert_eq!(
            shared.on(&c),
            DeletedByBaseline::NONE,
            "a late copy was taken"
        );
    }

    /// Review S3-8-1-3 N3: the last change wins against a deletion that comes
    /// with a baseline like against one that comes alone. A row changed after
    /// the donor deleted it stays as it is, with the version of its change, and
    /// the donor takes it back. Review of N3, U2: with what went only with it
    /// there, the binding and the history of the flow. The member of the group
    /// is a right, which does not come back by itself, so neither node has it.
    #[test]
    fn a_row_changed_after_the_donor_deleted_it_outlives_the_baseline() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let shared = DeletedByBaseline::create(&a);
        deliver(sent_by(&a, "node-a"), &b);
        shared.delete(&a);
        shared.change(&b);
        sent_by(&a, "node-a");

        adopt((&a, "node-a"), (&b, "node-b"), 3);
        let changed = ["changed", "changed", "all", "model-x", "member"];
        let mut changed = DeletedByBaseline::rows(changed, 2);
        changed.0[4] = None;
        assert_eq!(shared.on(&b), changed);
        deliver(sent_by(&b, "node-b"), &a);
        assert_eq!(
            shared.on(&a),
            changed,
            "the change lost to an older deletion"
        );
    }

    /// Control of the U1-U3 fixes: a group deleted by the donor and changed on
    /// the node that joins comes back without members, and all three nodes agree
    /// on that, whatever each of them did to the member meanwhile, whoever heard
    /// of it, and whatever reaches the third node first. One of the members the
    /// joining node never heard of. A member put in after that is one everywhere.
    #[test]
    fn a_group_that_outlived_its_deletion_comes_back_empty_on_every_node() {
        /// What happened to the member after the donor deleted the group, and
        /// before the other node joined it.
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Meanwhile {
            Nothing,
            /// On the third node, whose clock was behind: the removal has the very
            /// next step after the version of the membership.
            RemovedOnC,
            /// On the third node, and the joining one heard of it.
            GrantedAgainOnC,
            GrantedAgainOnB,
            /// On the joining node, and the third one heard of it.
            GrantedAgainOnBKnownToC,
        }
        use Meanwhile::*;
        let cases = [
            Nothing,
            RemovedOnC,
            GrantedAgainOnC,
            GrantedAgainOnB,
            GrantedAgainOnBKnownToC,
        ];
        // The joining node has the lower id than the donor, or the higher one.
        for (case, joiner, joiner_first) in cases.into_iter().flat_map(|case| {
            [
                (case, "node-b", false),
                (case, "node-b", true),
                (case, "node-z", false),
                (case, "node-z", true),
            ]
        }) {
            let what = format!("{case:?}, {joiner}, the joiner heard first: {joiner_first}");
            let (a, b, c) = (
                node_named("node-m"),
                node_named(joiner),
                node_named("node-a"),
            );
            let shared = DeletedByBaseline::create(&a);
            let (group, member) = (&shared.group, &shared.member);
            let old = sent_by(&a, "node-m");
            deliver(old.clone(), &b);
            deliver(old, &c);
            let late =
                repository::create_user_account(&a, "late", "hash", "Late", "l@x.io").unwrap();
            repository::add_user_to_group(&a, group, &late).unwrap();
            deliver(sent_by(&a, "node-m"), &c);

            shared.delete(&a);
            let deletions = sent_by(&a, "node-m");
            shared.change(&b);
            let grant_again = |node: &crate::db::DbPool| {
                repository::remove_user_from_group(node, group, member).unwrap();
                repository::add_user_to_group(node, group, member).unwrap();
            };
            let mut from_c = Vec::new();
            match case {
                Nothing => {}
                RemovedOnC => {
                    let id = repository::group_member_resource_id(group, member);
                    let granted = {
                        let conn = a.read().unwrap();
                        let version = stored_resource_version(&conn, "core.group_member", &id);
                        version.unwrap().unwrap()
                    };
                    repository::remove_user_from_group(&c, group, member).unwrap();
                    from_c = sent_by(&c, "node-a");
                    assert_eq!(from_c.len(), 1);
                    let at = HybridLogicalTimestamp {
                        logical: granted.logical + 1,
                        node_id: "node-a".into(),
                        ..granted
                    };
                    from_c[0].body.hlc_timestamp = at.clone();
                    let mut conn = repository::acquire_for_baseline(&c).unwrap();
                    let tx = conn.transaction().unwrap();
                    write_resource_version(&tx, "core.group_member", &id, &at).unwrap();
                    tx.commit().unwrap();
                }
                GrantedAgainOnC => {
                    grant_again(&c);
                    from_c = sent_by(&c, "node-a");
                    deliver(from_c.clone(), &b);
                }
                GrantedAgainOnB | GrantedAgainOnBKnownToC => {
                    sent_by(&b, joiner);
                    grant_again(&b);
                    let from_b = sent_by(&b, joiner);
                    if case == GrantedAgainOnBKnownToC {
                        deliver(from_b, &c);
                    }
                }
            }

            sent_by(&b, joiner);
            adopt((&a, "node-m"), (&b, joiner), 3);
            // Taken once more before anybody heard of it, it ends them again.
            adopt((&a, "node-m"), (&b, joiner), 4);
            let back = sent_by(&b, joiner);
            deliver(back.clone(), &a);
            let mut to_c = [deletions, back];
            if joiner_first {
                to_c.reverse();
            }
            for ops in to_c {
                deliver(ops, &c);
            }
            deliver(from_c.clone(), &a);
            deliver(from_c, &b);

            let nodes = [("a", &a), ("b", &b), ("c", &c)];
            for (name, node) in nodes {
                let row = shared.on(node).0[1].clone();
                assert_eq!(
                    row.as_deref(),
                    Some("changed"),
                    "the group on {name}, {what}"
                );
                let members = members_of(node, group);
                assert!(members.is_empty(), "a member on {name}, {what}");
            }
            repository::add_user_to_group(&a, group, member).unwrap();
            let given = sent_by(&a, "node-m");
            deliver(given.clone(), &b);
            deliver(given, &c);
            for (name, node) in nodes {
                assert_eq!(
                    members_of(node, group),
                    ["member"],
                    "given again on {name}, {what}"
                );
            }
        }
    }

    /// Control of the U1-U3 fixes: the joining node put a member into a group the
    /// donor had deleted, lost it again when that deletion arrived, and got the
    /// group back from a third node, which kept the member. What it knows of the
    /// member is then its own grant without the row, and not a removal: the import
    /// has to end it above the grant, or the third node would keep the member.
    #[test]
    fn a_grant_that_went_with_its_group_is_ended_above_itself() {
        for joiner in ["node-b", "node-z"] {
            let (a, b, c) = (
                node_named("node-m"),
                node_named(joiner),
                node_named("node-a"),
            );
            let group = repository::create_group(&a, "group", "first").unwrap();
            let member =
                repository::create_user_account(&a, "member", "hash", "Member", "m@x.io").unwrap();
            let old = sent_by(&a, "node-m");
            deliver(old.clone(), &b);
            deliver(old, &c);
            repository::delete_group(&a, &group).unwrap();
            let deletion = sent_by(&a, "node-m");

            repository::add_user_to_group(&b, &group, &member).unwrap();
            deliver(sent_by(&b, joiner), &c);
            deliver(deletion.clone(), &b);
            assert!(members_of(&b, &group).is_empty());
            repository::update_group(&c, &group, "group", "from c").unwrap();
            sent_by(&c, "node-a");
            deliver(deletion, &c);
            let restated_by_c = || {
                crate::sync::core_capture::clear_core_capture_journal(&c).unwrap();
                repository::reseed_core_state_from_current_rows(&c).unwrap();
                sent_by(&c, "node-a")
            };
            deliver(restated_by_c(), &b);
            repository::update_group(&b, &group, "group", "from b").unwrap();
            sent_by(&b, joiner);
            assert_eq!(members_of(&c, &group), ["member"], "{joiner}");
            assert!(members_of(&b, &group).is_empty(), "{joiner}");

            adopt((&a, "node-m"), (&b, joiner), 3);
            let back = sent_by(&b, joiner);
            deliver(back.clone(), &a);
            deliver(back, &c);
            let restated = restated_by_c();
            deliver(restated.clone(), &a);
            deliver(restated, &b);
            for (name, node) in [("a", &a), ("b", &b), ("c", &c)] {
                let groups = repository::list_groups(node).unwrap();
                let group_there = groups.iter().find(|known| known.id == group);
                let description = group_there.map(|known| known.description.as_str());
                assert_eq!(description, Some("from b"), "{name}, {joiner}");
                let members = members_of(node, &group);
                assert!(members.is_empty(), "a member on {name}, {joiner}");
            }
        }
    }

    /// Review of N3, U2: the donor changed the binding and took the member out
    /// of the group before it deleted both parents, and this node heard of
    /// neither. What it holds of them is older than what the donor wrote last,
    /// which may have been their removal, so they go here too. The parents
    /// changed here come back to the donor without them, and both nodes agree.
    #[test]
    fn what_the_donor_wrote_later_about_a_child_goes_with_the_outliving_parent() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let shared = DeletedByBaseline::create(&a);
        deliver(sent_by(&a, "node-a"), &b);
        repository::update_flow_model_binding(&a, &shared.binding, &shared.flow, "model-x", 2)
            .unwrap();
        repository::remove_user_from_group(&a, &shared.group, &shared.member).unwrap();
        shared.delete(&a);
        shared.change(&b);
        sent_by(&a, "node-a");

        adopt((&a, "node-a"), (&b, "node-b"), 3);
        let changed = |row: &str| Some(row.to_string());
        let want = (
            [
                changed("changed"),
                changed("changed"),
                changed("all"),
                None,
                None,
            ],
            2,
        );
        assert_eq!(shared.on(&b), want);
        deliver(sent_by(&b, "node-b"), &a);
        assert_eq!(shared.on(&a), want, "the nodes do not agree");
    }

    /// A flow that ran on this node has run history, which holds on to its row.
    /// The baseline is taken all the same, and the flow stays what it was: older
    /// than its deletion. It is not brought back to the donor, and the deletion
    /// takes it once the history is gone.
    #[test]
    fn a_flow_with_run_history_does_not_stop_a_baseline_that_deletes_it() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let shared = DeletedByBaseline::create(&a);
        deliver(sent_by(&a, "node-a"), &b);
        let run = "INSERT INTO flow_executions (flow_id, status) VALUES (?1, 'success')";
        b.write().unwrap().execute(run, [&shared.flow]).unwrap();
        shared.delete(&a);
        let deletions = sent_by(&a, "node-a");

        adopt((&a, "node-a"), (&b, "node-b"), 3);
        let (rows, history) = shared.on(&b);
        let want = [
            Some("second".into()),
            None,
            None,
            Some("model-x".into()),
            None,
        ];
        assert_eq!((rows, history), (want, 1));
        deliver(sent_by(&b, "node-b"), &a);
        assert_eq!(
            shared.on(&a),
            DeletedByBaseline::NONE,
            "brought back to the donor"
        );
        b.write()
            .unwrap()
            .execute("DELETE FROM flow_executions", [])
            .unwrap();
        deliver(deletions, &b);
        assert_eq!(
            shared.on(&b),
            DeletedByBaseline::NONE,
            "the deletion was refused"
        );
    }

    /// Review of N3, U3: a row that a seed wrote has no version, and one that
    /// another holds on to stays although the donor deleted it. It stays just
    /// below the deletion, not at it, so the deletion takes it once nothing
    /// holds on to it: a flow with run history and a group an SSO provider
    /// puts new accounts in.
    #[test]
    fn a_held_row_without_a_version_of_its_own_stays_below_its_deletion() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let shared = DeletedByBaseline::create(&a);
        deliver(sent_by(&a, "node-a"), &b);
        let held = [
            ("core.flow", &shared.flow),
            ("core.user_group", &shared.group),
        ];
        {
            let conn = b.write().unwrap();
            for (kind, id) in held {
                let unversioned =
                    "DELETE FROM core_resource_versions WHERE resource_type = ?1 AND resource_id = ?2";
                conn.execute(unversioned, [kind, id.as_str()]).unwrap();
            }
            let run = "INSERT INTO flow_executions (flow_id, status) VALUES (?1, 'success')";
            conn.execute(run, [&shared.flow]).unwrap();
            let sso = "INSERT INTO sso_providers (name, provider_type, client_id, \
                       client_secret_encrypted, discovery_url, default_group_id) \
                       VALUES ('sso', 'oidc', 'client', 'secret', 'https://sso.invalid', ?1)";
            conn.execute(sso, [&shared.group]).unwrap();
        }
        shared.delete(&a);
        let deletions = sent_by(&a, "node-a");

        adopt((&a, "node-a"), (&b, "node-b"), 3);
        let (rows, _) = shared.on(&b);
        let kept = [Some("second".to_string()), Some("first".to_string())];
        assert_eq!(rows[..2], kept);
        let version = |node: &crate::db::DbPool, kind: &str, id: &str| {
            let conn = node.read().unwrap();
            stored_resource_version(&conn, kind, id).unwrap().unwrap()
        };
        for (kind, id) in held {
            let (here, deleted) = (version(&b, kind, id), version(&a, kind, id));
            assert!(
                here < deleted,
                "{kind} stays at {here:?}, deleted at {deleted:?}"
            );
        }
        {
            let conn = b.write().unwrap();
            conn.execute("DELETE FROM flow_executions", []).unwrap();
            conn.execute("DELETE FROM sso_providers", []).unwrap();
        }
        deliver(deletions, &b);
        assert_eq!(
            shared.on(&b),
            DeletedByBaseline::NONE,
            "the deletion was refused"
        );
    }

    /// The account the tests of a deleted account work with, with its
    /// membership of the default organization.
    fn leaver(node: &crate::db::DbPool, password_hash: &str) -> String {
        let account = repository::NewUserAccount {
            username: "leaver",
            password_hash,
            display_name: "Leaver",
            email: "leaver@x.io",
            role: "user",
        };
        repository::create_user_account_with_rights(node, &account, &[]).unwrap()
    }

    /// The account of the administrator every new database starts with. A write
    /// names its author by the account, and the journal refuses one it does not
    /// have.
    fn first_administrator(node: &crate::db::DbPool) -> String {
        let account = repository::get_user_account_by_username(node, "admin").unwrap();
        account.expect("the first administrator").id
    }

    /// Every new database starts with an active administrator.
    fn switch_off_the_first_administrator(node: &crate::db::DbPool) {
        let off = "UPDATE user_accounts SET is_active = 0 WHERE username = 'admin'";
        assert_eq!(node.write().unwrap().execute(off, []).unwrap(), 1);
    }

    /// Whether `node` has the account `id`, and how many memberships it has.
    fn account_on(node: &crate::db::DbPool, id: &str) -> (bool, i64) {
        let conn = node.read().unwrap();
        let account = "SELECT EXISTS(SELECT 1 FROM user_accounts WHERE id = ?1)";
        let memberships = "SELECT COUNT(*) FROM org_memberships WHERE user_id = ?1";
        (
            conn.query_row(account, [id], |r| r.get(0)).unwrap(),
            conn.query_row(memberships, [id], |r| r.get(0)).unwrap(),
        )
    }

    /// A new password and a block end the sign-ins on every node, also on one
    /// that has changed the account since; another name ends none.
    #[test]
    fn what_an_account_loses_on_one_node_ends_its_sign_ins_on_another() {
        use crate::auth::sessions;
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let id = leaver(&a, "hash");
        deliver(sent_by(&a, "node-a"), &b);
        let sign_in = || {
            let account = repository::get_user_account_by_id(&b, &id).unwrap();
            sessions::open(&b, &account.unwrap(), "secret", 1).unwrap()
        };
        let stands = |token: &str| sessions::claims(&b, token, "secret").is_some();
        let edit = |node: &crate::db::DbPool, name: &str, active: bool| {
            repository::update_user_account(node, &id, name, "leaver@x.io", active).unwrap()
        };

        let first = sign_in();
        edit(&a, "Renamed", true);
        deliver(sent_by(&a, "node-a"), &b);
        assert!(stands(&first), "another name");

        repository::update_user_account_password(&a, &id, "new", None).unwrap();
        let new_password = sent_by(&a, "node-a");
        edit(&b, "Renamed later", true);
        sent_by(&b, "node-b");
        deliver(new_password, &b);
        assert!(!stands(&first), "a new password");

        let second = sign_in();
        assert!(stands(&second));
        edit(&a, "Leaver", false);
        deliver(sent_by(&a, "node-a"), &b);
        assert!(!stands(&second), "a block");
    }

    /// Review of N3, U1: an account the donor deleted goes with the baseline
    /// from the node that still had it, and with it its membership. The next
    /// baseline that node gives does not bring the account to a third node, so
    /// it cannot sign in there.
    #[test]
    fn an_account_the_donor_deleted_does_not_travel_on_with_the_next_baseline() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b, c) = (new_node(), new_node(), new_node());
        let password = crate::crypto::hash_password("secret").unwrap();
        let id = leaver(&a, &password);
        deliver(sent_by(&a, "node-a"), &b);
        // An account that came with an operation has no password here. One
        // that came with a baseline has it, and so does this one now.
        repository::update_user_account_password(&b, &id, &password, None).unwrap();
        let signs_in = |node: &crate::db::DbPool| {
            let signed = repository::verify_user_account_password(node, "leaver", "secret");
            signed.unwrap().is_some()
        };
        assert!(signs_in(&b));
        assert_eq!(account_on(&b, &id), (true, 1));

        repository::delete_user_account(&a, &id, None).unwrap();
        sent_by(&a, "node-a");
        adopt((&a, "node-a"), (&b, "node-b"), 3);
        assert_eq!(account_on(&b, &id), (false, 0), "kept by the second node");
        adopt((&b, "node-b"), (&c, "node-c"), 4);
        assert_eq!(account_on(&c, &id), (false, 0), "brought to the third node");
        assert!(!signs_in(&c), "it signs in on the third node");
    }

    /// Review of U1-U3: an import before the rule kept what the donor had deleted
    /// at the version of the deletion itself. The next import takes that for the
    /// deleted rows, not for a change made since, and they do not travel on.
    #[test]
    fn what_an_earlier_import_kept_at_the_version_of_its_deletion_goes() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b, c) = (new_node(), new_node(), new_node());
        let shared = DeletedByBaseline::create(&a);
        let id = leaver(&a, "hash");
        deliver(sent_by(&a, "node-a"), &b);
        shared.delete(&a);
        repository::delete_user_account(&a, &id, None).unwrap();
        sent_by(&a, "node-a");
        {
            let deleted = a.read().unwrap();
            let mut conn = repository::acquire_for_baseline(&b).unwrap();
            let tx = conn.transaction().unwrap();
            for (kind, id) in [
                ("core.user_account", &id),
                ("core.flow", &shared.flow),
                ("core.user_group", &shared.group),
            ] {
                let version = stored_resource_version(&deleted, kind, id).unwrap();
                write_resource_version(&tx, kind, id, &version.unwrap()).unwrap();
            }
            tx.commit().unwrap();
        }

        adopt((&a, "node-a"), (&b, "node-b"), 3);
        assert_eq!(account_on(&b, &id), (false, 0));
        assert_eq!(shared.on(&b), DeletedByBaseline::NONE);
        adopt((&b, "node-b"), (&c, "node-c"), 4);
        assert_eq!(account_on(&c, &id), (false, 0));
        assert_eq!(shared.on(&c), DeletedByBaseline::NONE);
    }

    /// Review of N3, U1: an account changed after the donor deleted it stays
    /// with the version of its change, like a row of the kinds a baseline
    /// deletes by, and the donor takes it back. Its membership may have been
    /// taken away on its own before that, so neither node gives it back.
    #[test]
    fn an_account_changed_after_the_donor_deleted_it_outlives_the_baseline() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let id = leaver(&a, "hash");
        deliver(sent_by(&a, "node-a"), &b);
        repository::delete_user_account(&a, &id, None).unwrap();
        sent_by(&a, "node-a");
        repository::update_user_account(&b, &id, "Changed", "leaver@x.io", true).unwrap();
        let version = |node: &crate::db::DbPool| {
            let conn = node.read().unwrap();
            stored_resource_version(&conn, "core.user_account", &id).unwrap()
        };
        let changed = version(&b);

        adopt((&a, "node-a"), (&b, "node-b"), 3);
        let name = |node: &crate::db::DbPool| -> Option<String> {
            let conn = node.read().unwrap();
            let sql = "SELECT display_name FROM user_accounts WHERE id = ?1";
            conn.query_row(sql, [&id], |r| r.get(0)).optional().unwrap()
        };
        assert_eq!(name(&b).as_deref(), Some("Changed"));
        assert_eq!(account_on(&b, &id), (true, 0));
        assert_eq!(version(&b), changed, "the account lost its own version");
        deliver(sent_by(&b, "node-b"), &a);
        assert_eq!(
            name(&a).as_deref(),
            Some("Changed"),
            "the change lost to an older deletion"
        );
        assert_eq!(account_on(&a, &id), (true, 0), "the nodes do not agree");
    }

    /// Control of the U1-U3 fixes: an account that outlived its deletion comes back
    /// without a right on every node, whatever reaches the third one first. That
    /// holds for a membership given to it after the donor deleted it too, which
    /// the third node heard of, and for a baseline taken twice. A membership given
    /// after that reaches every node, and starts from its role: a compliance right
    /// the member had before, which the other nodes hear of last, stays ended.
    #[test]
    fn an_account_that_outlived_its_deletion_comes_back_without_rights_on_every_node() {
        for joiner_first in [false, true] {
            let (a, b, c) = (
                node_named("node-a"),
                node_named("node-b"),
                node_named("node-c"),
            );
            let id = leaver(&a, "hash");
            let group = repository::create_group(&a, "group", "").unwrap();
            repository::add_user_to_group(&a, &group, &id).unwrap();
            let old = sent_by(&a, "node-a");
            deliver(old.clone(), &b);
            deliver(old, &c);
            repository::delete_user_account(&a, &id, None).unwrap();
            let deletions = sent_by(&a, "node-a");
            repository::update_user_account(&b, &id, "Changed", "leaver@x.io", true).unwrap();
            let (org, operator) = (DEFAULT_ORG_ID, "role-org-operator");
            use crate::services::org::repo::{add_membership, set_compliance_permissions_tx};
            use crate::services::org::set_membership_role;
            {
                let admin = first_administrator(&c);
                let mut conn = c.write().unwrap();
                let tx = conn.transaction().unwrap();
                let right = [COMPLIANCE_RIGHT.to_string()];
                let set = set_compliance_permissions_tx(&tx, org, &id, Some(&right), &admin);
                assert!(set.unwrap());
                tx.commit().unwrap();
            }
            let late = sent_by(&c, "node-c");
            let admin = first_administrator(&b);
            assert!(set_membership_role(&b, org, &id, operator, &admin).unwrap());
            deliver(sent_by(&b, "node-b"), &c);
            assert_eq!(account_on(&c, &id), (true, 1));
            assert!(holds_compliance_right(&c, &id), "the new role took it away");

            adopt((&a, "node-a"), (&b, "node-b"), 3);
            adopt((&a, "node-a"), (&b, "node-b"), 4);
            let back = sent_by(&b, "node-b");
            deliver(back.clone(), &a);
            let mut to_c = [deletions, back];
            if joiner_first {
                to_c.reverse();
            }
            for ops in to_c {
                deliver(ops, &c);
            }

            let nodes = [("a", &a), ("b", &b), ("c", &c)];
            for (name, node) in nodes {
                let what = format!("{name}, the joiner heard first: {joiner_first}");
                assert_eq!(account_on(node, &id), (true, 0), "{what}");
                assert!(members_of(node, &group).is_empty(), "{what}");
            }
            let admin = first_administrator(&c);
            assert!(add_membership(&c, org, &id, operator, &admin).unwrap());
            let given = sent_by(&c, "node-c");
            for node in [&a, &b] {
                deliver([given.clone(), late.clone()].concat(), node);
            }
            for (name, node) in nodes {
                assert_eq!(account_on(node, &id), (true, 1), "given again on {name}");
                assert!(!holds_compliance_right(node, &id), "the right on {name}");
            }
        }
    }

    /// Review of U1-U3: the only administrator of this node holds the right by a
    /// role, which the import replaces with an ordinary one, and the donor has no
    /// active administrator. The node must not lose its last one that way
    /// either.
    #[test]
    fn a_baseline_that_takes_the_last_administrator_role_is_refused() {
        use crate::sync::core_baseline::{capture_baseline_snapshot, import_baseline};
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let id = leaver(&b, "hash");
        for node in [&a, &b] {
            switch_off_the_first_administrator(node);
        }
        let role_of = |node: &crate::db::DbPool| -> String {
            let conn = node.read().unwrap();
            let sql = "SELECT role_id FROM org_memberships WHERE user_id = ?1";
            conn.query_row(sql, [&id], |r| r.get(0)).unwrap()
        };
        let admin = "SELECT role_id FROM roles WHERE name = 'org_admin'";
        let admin: String = {
            let conn = b.read().unwrap();
            conn.query_row(admin, [], |r| r.get(0)).unwrap()
        };
        assert!(crate::services::org::set_membership_role(
            &b,
            DEFAULT_ORG_ID,
            &id,
            &admin,
            "admin"
        )
        .unwrap());

        let epoch = BaselineEpoch {
            counter: 3,
            origin_node: "node-a".into(),
        };
        let snapshot = capture_baseline_snapshot(&a, epoch).unwrap();
        assert!(import_baseline(&b, &snapshot, "node-a", "node-b").is_err());
        assert_eq!(role_of(&b), admin, "the refused import was kept");
    }

    /// Review of N3, U1: the donor deleted the account that administers this
    /// node and brings no active administrator of its own. The baseline is
    /// refused rather than leave the node without one, and the node stays as
    /// it was.
    #[test]
    fn a_baseline_that_would_leave_the_node_without_an_administrator_is_refused() {
        use crate::sync::core_baseline::{capture_baseline_snapshot, import_baseline};
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        let account = repository::NewUserAccount {
            username: "leaver",
            password_hash: "hash",
            display_name: "Leaver",
            email: "leaver@x.io",
            role: "admin",
        };
        let id = repository::create_user_account_with_rights(&a, &account, &[]).unwrap();
        deliver(sent_by(&a, "node-a"), &b);
        assert_eq!(account_on(&b, &id), (true, 1));
        repository::delete_user_account(&a, &id, None).unwrap();
        sent_by(&a, "node-a");
        for node in [&a, &b] {
            switch_off_the_first_administrator(node);
        }

        let epoch = BaselineEpoch {
            counter: 3,
            origin_node: "node-a".into(),
        };
        let snapshot = capture_baseline_snapshot(&a, epoch).unwrap();
        let imported = import_baseline(&b, &snapshot, "node-a", "node-b");
        assert!(
            imported.is_err(),
            "the node was left without an administrator"
        );
        assert_eq!(
            account_on(&b, &id),
            (true, 1),
            "the refused import was kept"
        );
    }

    /// SYNC-FINDINGS 15: a node that writes its ledger anew states the
    /// operator flag at the time it was set. A node taken off the list
    /// meanwhile is not put back on it, and an older change of the flag that
    /// arrives late does not win here either.
    #[test]
    fn a_rebuilt_ledger_states_the_operator_flag_at_the_time_it_was_set() {
        let new_node = || crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (new_node(), new_node());
        for db in [&a, &b] {
            let mut conn = repository::acquire_for_baseline(db).unwrap();
            let tx = conn.transaction().unwrap();
            for node in ["node-a", "node-b"] {
                seed_node(&tx, node, true);
            }
            seed_node(&tx, "node-x", false);
            tx.commit().unwrap();
        }
        let flag = |value: bool, author: &str, wall: i64| {
            let fields = field_map(&[("operator", FieldValue::Bool(value))]);
            at_wall_time(
                node_operation("node-x", author, ActionType::Update, fields),
                wall,
            )
        };
        let on = |db: &crate::db::DbPool| {
            let mut conn = repository::acquire_for_baseline(db).unwrap();
            let tx = conn.transaction().unwrap();
            node_is_operator(&tx, "node-x").unwrap()
        };
        for db in [&a, &b] {
            apply_core_operation(db, &flag(true, "node-b", 1000)).unwrap();
        }
        apply_core_operation(&b, &flag(false, "node-b", 3000)).unwrap();

        repository::reseed_core_state_from_current_rows(&a).unwrap();
        for op in s3_sent(&a, "node-a") {
            if op.body.resource_type == "core.sync_node" {
                let _ = apply_core_operation(&b, &op);
            }
        }
        assert!(!on(&b), "the rebuild put a node back on the operator list");
        apply_core_operation(&a, &flag(false, "node-b", 900)).unwrap();
        assert!(on(&a), "an older change of the flag won");
        apply_core_operation(&a, &flag(false, "node-b", 3000)).unwrap();
        assert!(!on(&a), "the later change of the flag was refused");
    }

    /// Review S3-8-1-2 B2: a settings change of a bucket ends after an
    /// earlier bucket of another node took the name. It belongs to the bucket
    /// that was changed, which waits for its name now. Nothing is written
    /// about the other one, so the delete its own node sends still counts,
    /// and the waiting bucket has the name again, with the change.
    #[tokio::test]
    async fn settings_stay_with_their_bucket_when_another_one_takes_the_name() {
        use crate::s3::platform::{CorePlatform, MembershipFn};
        let db = s3_node(&["node-b"]);
        let membership: std::sync::Arc<MembershipFn> =
            std::sync::Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None));
        let platform = CorePlatform::new(
            db.clone(),
            S3.into(),
            "node-b".into(),
            Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
            std::sync::Arc::new(crate::addon::permissions::PermissionChecker::new(
                db.clone(),
            )),
            membership,
            [0u8; 32],
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let engine = tentaflow_s3::store::Engine::open(
            tentaflow_s3::store::EngineConfig::new(dir.path().canonicalize().unwrap()),
            std::sync::Arc::new(platform),
        )
        .unwrap();
        let owner = tentaflow_s3::Principal {
            owner_id: "user:u-1".into(),
            tenant: Some("org-lab".into()),
            ..Default::default()
        };
        let mine = engine.create_bucket("data", &owner, false).await.unwrap();
        let theirs = s3_row("data", "id-theirs", "node-a", 5);
        apply_core_operation(&db, &s3_op(&theirs, "node-a", ActionType::Insert, 10)).unwrap();
        assert_eq!(s3_names(&db), std::slice::from_ref(&theirs));

        // The request took the bucket's handle before the name went.
        engine
            .put_bucket_versioning("data", tentaflow_s3::store::lock::Versioning::Enabled, None)
            .await
            .unwrap();
        assert_eq!(
            s3_names(&db),
            std::slice::from_ref(&theirs),
            "the settings of one bucket were written into another"
        );
        let waits = repository::s3::s3_bucket_by_id(&db, S3, &mine.bucket_id);
        assert_eq!(waits.unwrap().unwrap().versioning, "enabled");

        apply_core_operation(&db, &s3_op(&theirs, "node-a", ActionType::Delete, 20)).unwrap();
        let names = s3_names(&db);
        assert_eq!(names.len(), 1, "{names:?}");
        assert_eq!(
            (names[0].bucket_id.as_str(), names[0].versioning.as_str()),
            (mine.bucket_id.as_str(), "enabled")
        );
        engine.close();
    }

    /// S3-8 K8.1: two buckets made under one name on two nodes that did not
    /// see each other. Whatever order the operations arrive in, the earlier
    /// registration holds the name and the other waits with its data; it gets
    /// the name when the holder is deleted. No other node changes a bucket.
    #[test]
    fn a_bucket_name_made_on_two_nodes_settles_the_same_way_everywhere() {
        use repository::s3::{bucket_resource_id, s3_bucket_list, DbS3Bucket, S3_PACKAGE_ID};
        let instance = "s3-aaaaaaaa";
        let row = |home: &str, registered_at: i64| DbS3Bucket {
            instance_id: instance.into(),
            bucket: "data".into(),
            bucket_id: format!("id-{home}"),
            org_id: "org-lab".into(),
            owner_kind: "user".into(),
            owner_id: format!("u-{home}"),
            project_id: None,
            created_at: registered_at,
            versioning: "off".into(),
            object_lock_enabled: false,
            default_retention_json: None,
            lifecycle_json: None,
            policy_json: None,
            cors_json: None,
            sse_default: "sse-s3".into(),
            quota_bytes: None,
            quota_objects: None,
            tags_json: None,
            home_node: home.into(),
            replica_node: None,
            generation: 1,
            updated_at: registered_at,
            compliance_archive: false,
            registered_at,
        };
        let op = |row: &DbS3Bucket, actor: &str, action: ActionType| {
            let mut op = matrix_operation(
                "core.s3_bucket",
                "s3_buckets",
                "bucket",
                &[instance],
                action,
                field_map(&[(
                    "row_json",
                    FieldValue::String(serde_json::to_string(row).unwrap()),
                )]),
            );
            op.body.resource_id = bucket_resource_id(instance, &row.bucket, &row.bucket_id);
            op.body.actor_node_id = actor.into();
            op
        };
        let (late, early) = (row("node-a", 20), row("node-b", 10));
        for order in [[&late, &early], [&early, &late]] {
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            let mut conn = db.write().unwrap();
            conn.execute(
                "INSERT INTO addons (addon_id, name, version, package_id) VALUES (?1, 'S3', '1', ?2)",
                rusqlite::params![instance, S3_PACKAGE_ID],
            )
            .unwrap();
            let mut apply = |op: &SyncOperation| {
                let tx = conn.transaction().unwrap();
                let n = apply_s3_bucket(&tx, op).unwrap().unwrap_or(0);
                tx.commit().unwrap();
                n
            };
            for row in order {
                apply(&op(row, &row.home_node, ActionType::Insert));
            }
            // Another node writes about node-b's bucket.
            let mut stale = early.clone();
            stale.policy_json = Some("{}".into());
            for action in [ActionType::Update, ActionType::Delete] {
                assert_eq!(apply(&op(&stale, "node-a", action)), 0);
            }
            drop(conn);
            let holds = || {
                let rows = s3_bucket_list(&db, instance).unwrap();
                assert_eq!(rows.len(), 1, "{rows:?}");
                rows[0].clone()
            };
            assert_eq!(holds(), early);
            // The holder's own node deletes it: the one that waited is next.
            let mut conn = db.write().unwrap();
            let tx = conn.transaction().unwrap();
            apply_s3_bucket(&tx, &op(&early, "node-b", ActionType::Delete)).unwrap();
            tx.commit().unwrap();
            drop(conn);
            assert_eq!(holds(), late);
            let audited: i64 = db
                .read()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM audit_log WHERE action = 's3.bucket.name_conflict'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(audited, 1);
        }
    }
}

#[cfg(test)]
mod model_alias_tests {
    use super::*;
    use crate::db::repository;
    use crate::services::org::DEFAULT_ORG_ID;
    use crate::sync::core_capture::load_core_write_capture;
    use crate::sync::ledger::{BaselineEpoch, OperationId, PartitionId, SyncOperationBody};
    use crate::sync::runtime::SqlWriteAction;
    use std::collections::BTreeMap;

    fn fresh_db() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).unwrap()
    }

    fn alias_operation(
        alias: &str,
        action: ActionType,
        wall_time_ms: i64,
        fields: BTreeMap<String, FieldValue>,
    ) -> SyncOperation {
        SyncOperation {
            op_id: OperationId::from_hash([9; 32]),
            operation_hash: [9; 32],
            body: SyncOperationBody {
                org_id: DEFAULT_ORG_ID.to_string(),
                partition_id: PartitionId::new("core/org/default/model-aliases").unwrap(),
                node_seq: 1,
                addon_id: CORE_SYNC_ADDON_ID.to_string(),
                resource_type: "core.model_alias".to_string(),
                resource_id: alias.to_string(),
                table_name: "model_aliases".to_string(),
                primary_key: "alias".to_string(),
                action,
                changed_fields: fields,
                before_hash: None,
                after_hash: None,
                actor_user_id: String::new(),
                actor_device_id: "peer".to_string(),
                actor_node_id: "peer".to_string(),
                hlc_timestamp: HybridLogicalTimestamp {
                    wall_time_ms,
                    logical: 0,
                    node_id: "peer".to_string(),
                },
                epoch: BaselineEpoch::default(),
                environment: crate::sync::ledger::NodeEnvironment::default(),
                prev_node_hash: None,
                payload_hash: [0; 32],
                acl_snapshot_hash: [0; 32],
                policy_epoch: 0,
                encryption_info: None,
            },
            signature: Vec::new(),
        }
    }

    fn upsert_fields(alias: &str, target: &str, active: bool) -> BTreeMap<String, FieldValue> {
        BTreeMap::from([
            ("alias".to_string(), FieldValue::String(alias.to_string())),
            (
                "target_model".to_string(),
                FieldValue::String(target.to_string()),
            ),
            ("is_active".to_string(), FieldValue::Bool(active)),
            ("fallback_targets".to_string(), FieldValue::Null),
            (
                "strategy".to_string(),
                FieldValue::String("first_available".to_string()),
            ),
        ])
    }

    fn upsert(alias: &str, target: &str, wall_time_ms: i64) -> SyncOperation {
        alias_operation(
            alias,
            ActionType::Insert,
            wall_time_ms,
            upsert_fields(alias, target, true),
        )
    }

    fn delete(alias: &str, wall_time_ms: i64) -> SyncOperation {
        alias_operation(
            alias,
            ActionType::Delete,
            wall_time_ms,
            BTreeMap::from([("alias".to_string(), FieldValue::String(alias.to_string()))]),
        )
    }

    fn target_of(db: &DbPool, alias: &str) -> Option<String> {
        repository::list_model_aliases(db)
            .unwrap()
            .into_iter()
            .find(|row| row.alias == alias)
            .map(|row| row.target_model)
    }

    /// The captures a node's alias writes left behind, turned into the
    /// operations a peer would receive.
    fn captured_operations(db: &DbPool) -> Vec<SyncOperation> {
        let conn = repository::acquire_for_baseline(db).unwrap();
        let ids: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT capture_id FROM __tentaflow_core_sync_captures \
                     WHERE table_name = 'model_aliases' ORDER BY rowid",
                )
                .unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        ids.iter()
            .map(|id| {
                let capture = load_core_write_capture(&conn, id).unwrap().unwrap();
                let action = match capture.action {
                    SqlWriteAction::Insert => ActionType::Insert,
                    SqlWriteAction::Update => ActionType::Update,
                    SqlWriteAction::Delete => ActionType::Delete,
                };
                let mut op = alias_operation(
                    &capture.resource_id,
                    action,
                    capture.hlc.wall_time_ms,
                    capture.changed_fields,
                );
                op.body.hlc_timestamp = capture.hlc;
                op
            })
            .collect()
    }

    #[test]
    fn insert_update_and_delete_apply_by_name() {
        let db = fresh_db();
        assert_eq!(
            apply_core_operation(&db, &upsert("fleet-chat", "model-a", 10)).unwrap(),
            1
        );
        assert_eq!(target_of(&db, "fleet-chat").as_deref(), Some("model-a"));

        assert_eq!(
            apply_core_operation(&db, &upsert("fleet-chat", "model-b", 20)).unwrap(),
            1
        );
        assert_eq!(target_of(&db, "fleet-chat").as_deref(), Some("model-b"));

        assert_eq!(apply_core_operation(&db, &delete("fleet-chat", 30)).unwrap(), 1);
        assert_eq!(target_of(&db, "fleet-chat"), None);
    }

    #[test]
    fn an_update_keeps_the_local_row_id() {
        let db = fresh_db();
        let id = repository::create_model_alias_with_chain_check(&db, "keep-id", "m1", None, None)
            .unwrap();
        // The create stamped the row with the process-global HLC, which other
        // tests may have pushed far ahead, so the update must beat that stamp.
        let created_wall: i64 = repository::acquire_for_baseline(&db)
            .unwrap()
            .query_row(
                "SELECT hlc_wall FROM core_resource_versions \
                 WHERE resource_type = 'core.model_alias' AND resource_id = 'keep-id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        apply_core_operation(&db, &upsert("keep-id", "m2", created_wall + 1)).unwrap();
        let row = repository::get_model_alias(&db, id).unwrap().unwrap();
        assert_eq!(row.target_model, "m2");
    }

    #[test]
    fn an_older_write_loses_to_a_newer_one() {
        let db = fresh_db();
        apply_core_operation(&db, &upsert("lww-alias", "new", 200)).unwrap();
        assert_eq!(
            apply_core_operation(&db, &upsert("lww-alias", "old", 100)).unwrap(),
            0
        );
        assert_eq!(target_of(&db, "lww-alias").as_deref(), Some("new"));
    }

    #[test]
    fn a_delete_is_not_undone_by_an_older_insert() {
        let db = fresh_db();
        // The delete reaches a node that never saw the alias, then the insert
        // it removed arrives late.
        assert_eq!(apply_core_operation(&db, &delete("gone-alias", 500)).unwrap(), 0);
        assert_eq!(
            apply_core_operation(&db, &upsert("gone-alias", "m", 100)).unwrap(),
            0
        );
        assert_eq!(target_of(&db, "gone-alias"), None);

        // A write after the delete is a new alias and does apply.
        assert_eq!(
            apply_core_operation(&db, &upsert("gone-alias", "m2", 900)).unwrap(),
            1
        );
        assert_eq!(target_of(&db, "gone-alias").as_deref(), Some("m2"));
    }

    #[test]
    fn local_writes_converge_on_a_second_database() {
        let author = fresh_db();
        let id = repository::create_model_alias_with_chain_check(
            &author,
            "round-trip",
            "model-a",
            Some(r#"["model-fallback"]"#),
            Some("round_robin"),
        )
        .unwrap();
        repository::update_model_alias_with_chain_check(
            &author,
            id,
            "round-trip",
            "model-b",
            true,
            Some(r#"["model-fallback"]"#),
            Some("round_robin"),
        )
        .unwrap();
        repository::create_model_alias_with_chain_check(&author, "doomed", "model-c", None, None)
            .unwrap();
        let doomed = repository::list_model_aliases(&author)
            .unwrap()
            .into_iter()
            .find(|row| row.alias == "doomed")
            .unwrap();
        repository::delete_model_alias(&author, doomed.id).unwrap();

        let peer = fresh_db();
        for op in captured_operations(&author) {
            apply_core_operation(&peer, &op).unwrap();
        }

        let replicated = repository::list_model_aliases(&peer)
            .unwrap()
            .into_iter()
            .find(|row| row.alias == "round-trip")
            .expect("alias reached the peer");
        assert_eq!(replicated.target_model, "model-b");
        assert_eq!(
            replicated.fallback_targets.as_deref(),
            Some(r#"["model-fallback"]"#)
        );
        assert_eq!(replicated.strategy.as_deref(), Some("round_robin"));
        assert_eq!(target_of(&peer, "doomed"), None);
    }

    #[test]
    fn renaming_an_alias_removes_the_old_name_on_peers() {
        let author = fresh_db();
        let id = repository::create_model_alias_with_chain_check(&author, "old-name", "m", None, None)
            .unwrap();
        repository::update_model_alias_with_chain_check(
            &author, id, "new-name", "m", true, None, None,
        )
        .unwrap();

        let peer = fresh_db();
        for op in captured_operations(&author) {
            apply_core_operation(&peer, &op).unwrap();
        }
        assert_eq!(target_of(&peer, "old-name"), None);
        assert_eq!(target_of(&peer, "new-name").as_deref(), Some("m"));
    }

    #[test]
    fn an_addon_owned_alias_is_neither_captured_nor_overwritten() {
        let db = fresh_db();
        repository::create_or_reactivate_model_alias(
            &db,
            "addon-alias",
            "addon-model",
            "first_available",
            "addon",
            Some("some-addon"),
        )
        .unwrap();
        assert!(
            captured_operations(&db).is_empty(),
            "an addon alias is local to the node that installed the addon"
        );

        assert_eq!(
            apply_core_operation(&db, &upsert("addon-alias", "hijacked", 100)).unwrap(),
            0
        );
        assert_eq!(apply_core_operation(&db, &delete("addon-alias", 200)).unwrap(), 0);
        assert_eq!(target_of(&db, "addon-alias").as_deref(), Some("addon-model"));
        // A refused write must not claim the alias's slot in the LWW order.
        let stamped: i64 = repository::acquire_for_baseline(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM core_resource_versions \
                 WHERE resource_type = 'core.model_alias' AND resource_id = 'addon-alias'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stamped, 0);
    }

    #[test]
    fn a_platform_alias_replicates_its_binding_but_not_its_removal() {
        let db = fresh_db();
        let rag = repository::list_model_aliases(&db)
            .unwrap()
            .into_iter()
            .find(|row| row.alias == "rag-embeddings")
            .expect("seeded platform alias");
        // No further ahead than it takes: the clock every operation moves is
        // the one of the whole process, other tests included.
        let later = crate::sync::runtime::core_hlc_now().wall_time_ms + 1_000;

        assert_eq!(
            apply_core_operation(&db, &upsert("rag-embeddings", "embed-model", later)).unwrap(),
            1
        );
        assert_eq!(target_of(&db, "rag-embeddings").as_deref(), Some("embed-model"));

        assert_eq!(
            apply_core_operation(&db, &delete("rag-embeddings", later + 1)).unwrap(),
            0
        );
        assert!(target_of(&db, "rag-embeddings").is_some());

        let before = captured_operations(&db).len();
        repository::delete_model_alias(&db, rag.id).unwrap();
        assert_eq!(
            captured_operations(&db).len(),
            before,
            "the seed recreates a platform alias, so its removal stays local"
        );
    }

    #[test]
    fn the_backfill_captures_existing_aliases_once() {
        let db = fresh_db();
        {
            let conn = repository::acquire_for_baseline(&db).unwrap();
            conn.execute(
                "INSERT INTO model_aliases (alias, target_model, is_active) \
                 VALUES ('legacy-admin', 'legacy-model', 1)",
                [],
            )
            .unwrap();
        }
        repository::create_or_reactivate_model_alias(
            &db,
            "legacy-addon",
            "addon-model",
            "first_available",
            "addon",
            Some("some-addon"),
        )
        .unwrap();

        let captured = repository::backfill_model_alias_captures(&db).unwrap();
        let names: Vec<String> = captured_operations(&db)
            .into_iter()
            .map(|op| op.body.resource_id)
            .collect();
        assert_eq!(captured, names.len());
        assert!(names.contains(&"legacy-admin".to_string()));
        assert!(!names.contains(&"legacy-addon".to_string()));
        assert!(
            !names.contains(&"rag-embeddings".to_string())
                && !names.contains(&"tentavision-detect".to_string()),
            "untouched platform seeds say nothing an admin decided: {names:?}"
        );

        assert_eq!(repository::backfill_model_alias_captures(&db).unwrap(), 0);
    }
}

#[cfg(test)]
mod speech_rule_tests {
    use super::*;
    use crate::db::models::{SttCorrectionWrite, TtsCleaningRuleWrite};
    use crate::db::repository;
    use crate::services::org::DEFAULT_ORG_ID;
    use crate::sync::core_capture::load_core_write_capture;
    use crate::sync::ledger::{BaselineEpoch, OperationId, PartitionId, SyncOperationBody};
    use crate::sync::runtime::SqlWriteAction;

    const SPEECH: &str = "'stt_corrections', 'tts_cleaning_rules'";

    pub(super) fn fresh_db() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).unwrap()
    }

    /// Every write of `tables` (an SQL list) `db` captured, as the operations a peer receives.
    pub(super) fn captured_operations(db: &DbPool, tables: &str) -> Vec<SyncOperation> {
        let conn = repository::acquire_for_baseline(db).unwrap();
        let ids: Vec<String> = conn
            .prepare(&format!(
                "SELECT capture_id FROM __tentaflow_core_sync_captures \
                 WHERE table_name IN ({tables}) ORDER BY rowid",
            ))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        ids.iter()
            .map(|id| {
                let capture = load_core_write_capture(&conn, id).unwrap().unwrap();
                SyncOperation {
                    op_id: OperationId::from_hash([7; 32]),
                    operation_hash: [7; 32],
                    body: SyncOperationBody {
                        org_id: DEFAULT_ORG_ID.to_string(),
                        partition_id: PartitionId::new("core/org/default/speech").unwrap(),
                        node_seq: 1,
                        addon_id: CORE_SYNC_ADDON_ID.to_string(),
                        resource_type: capture.resource_type.clone(),
                        resource_id: capture.resource_id.clone(),
                        table_name: capture.table_name.clone(),
                        primary_key: capture.primary_key.clone(),
                        action: match capture.action {
                            SqlWriteAction::Insert => ActionType::Insert,
                            SqlWriteAction::Update => ActionType::Update,
                            SqlWriteAction::Delete => ActionType::Delete,
                        },
                        changed_fields: capture.changed_fields,
                        before_hash: None,
                        after_hash: None,
                        actor_user_id: String::new(),
                        actor_device_id: "peer".to_string(),
                        actor_node_id: "peer".to_string(),
                        hlc_timestamp: capture.hlc,
                        epoch: BaselineEpoch::default(),
                        environment: crate::sync::ledger::NodeEnvironment::default(),
                        prev_node_hash: None,
                        payload_hash: [0; 32],
                        acl_snapshot_hash: [0; 32],
                        policy_epoch: 0,
                        encryption_info: None,
                    },
                    signature: Vec::new(),
                }
            })
            .collect()
    }

    fn correction<'a>(replacement: &'a str) -> SttCorrectionWrite<'a> {
        SttCorrectionWrite {
            heard: "tenta flow",
            replacement,
            match_mode: "words",
            case_insensitive: true,
            language: "pl",
            description: None,
            priority: 0,
            is_active: true,
        }
    }

    #[test]
    fn speech_rules_replicate_and_keep_the_local_usage_counter() {
        let author = fresh_db();
        let peer = fresh_db();

        let id = repository::create_stt_correction(&author, &correction("TentaFlow")).unwrap();
        // Both nodes hold the factory rule under the same id; an edit of it
        // must land on the peer's own copy, not add a second row.
        let edited = TtsCleaningRuleWrite {
            rule_type: "abbreviation",
            pattern: "np.",
            replacement: "na przykład",
            match_mode: "words",
            case_insensitive: false,
            language: "pl",
            description: None,
            priority: 10,
            is_active: false,
        };
        assert_eq!(
            repository::update_tts_cleaning_rule(&author, "tts-abbreviation-np.", &edited).unwrap(),
            repository::RuleUpdate::Saved
        );
        for op in captured_operations(&author, SPEECH) {
            apply_core_operation(&peer, &op).unwrap();
        }
        let corrections = repository::list_stt_corrections(&peer).unwrap();
        assert_eq!(corrections.len(), 1);
        assert_eq!(corrections[0].replacement, "TentaFlow");
        let np: Vec<_> = repository::list_tts_cleaning_rules(&peer)
            .unwrap()
            .into_iter()
            .filter(|rule| rule.pattern == "np.")
            .collect();
        assert_eq!(np.len(), 1);
        assert!(!np[0].is_active);

        // The peer's usage counter is what the peer transcribed; a later edit
        // from the author leaves it alone.
        repository::record_stt_correction_hits(&peer, &[(id.clone(), 3)]).unwrap();
        let seen = captured_operations(&author, SPEECH).len();
        repository::update_stt_correction(&author, &id, &correction("TentaFlow AI")).unwrap();
        repository::delete_tts_cleaning_rule(&author, "tts-abbreviation-np.").unwrap();
        for op in captured_operations(&author, SPEECH).into_iter().skip(seen) {
            apply_core_operation(&peer, &op).unwrap();
        }
        let corrections = repository::list_stt_corrections(&peer).unwrap();
        assert_eq!(corrections[0].replacement, "TentaFlow AI");
        assert_eq!(corrections[0].use_count, 3);
        assert!(repository::list_tts_cleaning_rules(&peer)
            .unwrap()
            .iter()
            .all(|rule| rule.pattern != "np."));
    }
}

#[cfg(test)]
mod prompt_library_tests {
    use super::speech_rule_tests::{captured_operations, fresh_db};
    use super::*;
    use crate::prompts::store::{self, Author, Draft, Prompt};
    use crate::prompts::tests::{add_anna, publish_process};

    fn draft(content: &str) -> Draft<'_> {
        Draft {
            name: "Streszczenie",
            description: "",
            content,
            note: "zmiana",
        }
    }

    fn on(node_id: &str) -> Author<'_> {
        Author {
            user_id: Some("anna"),
            node_id,
        }
    }

    fn send(from: &DbPool, to: &DbPool) {
        for op in captured_operations(from, "'prompts', 'prompt_versions'") {
            apply_core_operation(to, &op).unwrap();
        }
    }

    fn held(db: &DbPool, id: &str) -> (Option<Prompt>, Vec<store::Version>) {
        let mut versions: Vec<store::Version> = store::versions(db, id)
            .unwrap()
            .into_iter()
            .map(|info| store::version(db, id, &info.id).unwrap().unwrap())
            .collect();
        // A text TentaFlow ships dates from the first start of each server.
        for shipped in versions.iter_mut().filter(|version| version.info.created_by.is_none()) {
            shipped.info.created_at.clear();
        }
        (store::get(db, id).unwrap(), versions)
    }

    #[test]
    fn a_prompt_reaches_a_paired_server_with_its_whole_history_once() {
        // The peer has no account of the author, and keeps the number all the same.
        let (author, peer) = (fresh_db(), fresh_db());
        add_anna(&author);
        let first = store::create(&author, draft("jeden"), on("a")).unwrap();
        store::update(&author, &first.id, &first.version_id, draft("dwa"), on("a")).unwrap();
        // The first edit of a text TentaFlow ships takes that text along.
        let shipped = store::find(&author, crate::prompts::MEETING_NOTES, "pl").unwrap().unwrap();
        store::update(&author, &shipped.id, &shipped.version_id, draft("nasze notatki"), on("a")).unwrap();

        send(&author, &peer);
        // The same operations once more change nothing.
        send(&author, &peer);
        for id in [&first.id, &shipped.id] {
            assert_eq!(held(&peer, id), held(&author, id));
            assert_eq!(held(&peer, id).1.len(), 2);
        }

        store::delete(&author, &first.id, None).unwrap();
        send(&author, &peer);
        assert_eq!(held(&peer, &first.id), (None, Vec::new()));
    }

    /// Processes do not travel, so the server that deletes cannot know of one.
    #[test]
    fn a_prompt_deleted_elsewhere_stays_while_a_process_of_this_server_needs_it() {
        let (author, peer) = (fresh_db(), fresh_db());
        add_anna(&author);
        let prompt = store::create(&author, draft("jeden"), on("a")).unwrap();
        send(&author, &peer);
        publish_process(&peer, &prompt);
        store::delete(&author, &prompt.id, None).unwrap();
        send(&author, &peer);
        assert_eq!(held(&author, &prompt.id).0, None);
        assert_eq!(held(&peer, &prompt.id).0, Some(prompt));
    }

    #[test]
    fn two_servers_that_save_at_the_same_time_keep_both_texts() {
        let (here, there) = (fresh_db(), fresh_db());
        add_anna(&here);
        add_anna(&there);
        let first = store::create(&here, draft("jeden"), on("a")).unwrap();
        send(&here, &there);
        store::update(&here, &first.id, &first.version_id, draft("stąd"), on("a")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        store::update(&there, &first.id, &first.version_id, draft("stamtąd"), on("b")).unwrap();
        send(&here, &there);
        send(&there, &here);

        let (prompt, versions) = held(&here, &first.id);
        assert_eq!(held(&there, &first.id), (prompt.clone(), versions.clone()));
        assert_eq!(prompt.unwrap().content, "stamtąd");
        let texts: std::collections::BTreeSet<_> =
            versions.iter().map(|v| (v.info.version, v.content.as_str())).collect();
        assert_eq!(texts, [(1, "jeden"), (2, "stamtąd"), (2, "stąd")].into());
    }
}

#[cfg(test)]
mod model_history_tests {
    use super::speech_rule_tests::{captured_operations, fresh_db};
    use super::*;
    use crate::model_history::{store, By, Details, Event, Model, Origin, Stage};
    use crate::services::org::DEFAULT_ORG_ID;

    fn event(id: &str, by: By, org_id: &str) -> Event {
        Event {
            id: id.into(),
            node_id: by.node_id,
            model: Model {
                org_id: org_id.into(),
                id: "czat".into(),
                name: "Czat".into(),
                origin: Origin::Service,
                version: "org/czat".into(),
            },
            stage: Stage::Deployment,
            place: format!("service/{id}"),
            at: format!("2026-12-23T10:00:0{}Z", id.len()),
            actor_id: by.actor_id,
            details: Details {
                service: "Czat".into(),
                ..Details::default()
            },
        }
    }

    fn write(db: &DbPool, event: &Event) {
        let mut conn = db.write().unwrap();
        let tx = conn.transaction().unwrap();
        store::record(&tx, event).unwrap();
        tx.commit().unwrap();
    }

    fn send(from: &DbPool, to: &DbPool) {
        for op in captured_operations(from, "'model_events'") {
            apply_core_operation(to, &op).unwrap();
        }
    }

    #[test]
    fn two_servers_end_up_with_one_history_and_no_event_twice() {
        let (here, there) = (fresh_db(), fresh_db());
        // One model of the whole server, one of an organization.
        write(&here, &event("a", By::person("here", Some("anna")), ""));
        write(&there, &event("bb", By::program("there"), DEFAULT_ORG_ID));
        for _ in 0..2 {
            send(&here, &there);
            send(&there, &here);
        }
        let all = |db: &DbPool| store::all(&db.read().unwrap(), DEFAULT_ORG_ID).unwrap();
        assert_eq!(all(&here), all(&there));
        let told: Vec<_> = all(&here)
            .into_iter()
            .map(|event| (event.node_id, event.actor_id))
            .collect();
        assert_eq!(
            told,
            [("here".into(), Some("anna".into())), ("there".into(), None)]
        );
    }
}
