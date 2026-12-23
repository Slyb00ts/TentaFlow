// =============================================================================
// Plik: sync/core_registry.rs
// Opis: Rejestr danych platformowych TentaFlow, ktore moga byc zapisywane do
//       Sync Ledgera jako zasoby core zamiast zasobow addonow.
// =============================================================================

use super::ledger::{LedgerResult, NodeEnvironment, PartitionId};

pub const CORE_SYNC_ADDON_ID: &str = "core";
/// Resource type of replicated `settings` rows. The name predates the rule that
/// secrets stay out of the ledger; it is a persisted format and cannot change.
pub const SHARED_SETTING_RESOURCE_TYPE: &str = "core.shared_setting_secret";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreSyncResourceKind {
    Organization,
    UserAccount,
    UserGroup,
    GroupMember,
    Role,
    OrgMembership,
    SyncNode,
    UserIdentityKey,
    NodeUserAssignment,
    SyncUserOrgProfile,
    Flow,
    FlowModelBinding,
    Skill,
    SkillFile,
    Agent,
    SyncPolicy,
    SyncResourceAcl,
    SyncExplicitShare,
    SharedSettingSecret,
    AddonInstance,
    AddonConfig,
    AddonPermission,
    AddonPermissionDefault,
    AddonVisibility,
    ApiKey,
    ResourcePermission,
    FlowVersion,
    Prompt,
    PromptVersion,
    ModelEvent,
    PiiRule,
    SttCorrection,
    TtsReadingRule,
    DocumentFile,
    DocumentBrandKit,
    DocumentPurpose,
    DocumentTemplate,
    ComplianceDataCategory,
    ComplianceProcessingActivity,
    ComplianceLegalBasis,
    ComplianceRetentionPolicy,
    ComplianceProcessor,
    TokenUsageDaily,
    TokenQuota,
    TokenLease,
    ModelMetricsRollup,
    ModelPricing,
    /// A model alias, keyed by its NAME. The local integer `id` is an
    /// autoincrement that differs per node and never leaves it. Aliases
    /// registered by an addon belong to that node's install and are not part
    /// of this resource (see `repository::model_alias_replicates`).
    ModelAlias,
    CameraCvPipeline,
    VisionModel,
    CodeWorkspace,
    CodeWorkspaceMember,
    CodeWorkspaceCreatorGrant,
    CodeWorkspaceProjectLink,
    CodeWorkspaceAllowlist,
    // TentaVM registry (plan §4.1). One partition for all of it, so a satellite
    // row is ordered after the machine and the host it belongs to.
    VmHost,
    VmConnector,
    VmConnectorSecretGrant,
    VmHostGpu,
    VmStoragePool,
    VmNetwork,
    VmImage,
    VmImageLocation,
    VmHostGrant,
    VmInstanceSetting,
    VmGuest,
    VmGuestMember,
    VmGuestDisk,
    VmGuestNic,
    VmGuestDevice,
    VmSnapshot,
    VmJob,
    VmTag,
    VmAccessRequest,
    VmAccessDecision,
    /// M2 (PLAN-M2 §1c, K-M2-4): a topic's own config as a mesh-wide sync
    /// resource - `create_topic` on any node must be visible everywhere,
    /// same as any other org-scoped config. Materialized into
    /// `bus_topics`; wave 1 (agent L) wires the real `apply_bus_topic`.
    BusTopic,
    BusFieldPolicy,
    /// PLAN-F3 §7 (schema registry, decided 02.09.2026): a subject's mutable
    /// config (type, compatibility mode, soft-delete). Materialized into
    /// `bus_schema_subjects`, LWW by `updated_at_ms` like `BusFieldPolicy`.
    BusSchemaSubject,
    /// PLAN-F3 §7: one immutable schema version row. Materialized into
    /// `bus_schema_versions` - insert-if-absent, never LWW-overwritten (see
    /// `core_materializer::apply_bus_schema_version`'s content-hash divergence
    /// guard).
    BusSchemaVersion,
    /// M5 (SUM/tentabus/PLAN-M5-MOSTKI.md section 13): a bridge to an external
    /// broker - connection, routes and the key that acts for it, never a
    /// secret. Materialized into `bus_bridges`, LWW by `updated_at_ms`.
    BusBridge,
    /// "Magazyn danych" (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md section 6.2):
    /// a bucket of an S3 instance, whole row as JSON, LWW by HLC. Kept only on
    /// nodes where the instance is installed.
    S3Bucket,
    /// An S3 access key without its secret (the secret travels sealed over
    /// `SharedSecretsSync`); `last_used_at` stays local.
    S3AccessKey,
    /// A foreign HTTP system the flows may call, whole row as JSON without its
    /// secret (the secret travels sealed over `SharedSecretsSync`).
    ExternalService,
    /// A schedule of the Scheduler screen, whole row as JSON. Every server shows
    /// it and the one it names starts it; its next start and its runs stay local.
    ScheduledJob,
    /// M2 (PLAN-M2 §1c, K-M2-4): `PartitionAssignment` (leader/replicas/
    /// ISR/epoch) as a mesh-wide sync resource, materialized into
    /// `bus_partition_assignments` - a MATERIALIZATION of the ledger
    /// resource, not a second source of truth (K-M2-4's whole point).
    /// `core_materializer::apply_bus_partition_assignment` (wave 1, agent
    /// L) adds the epoch/node_id tiebreak gate ON TOP of HLC-LWW that this
    /// one resource kind needs - see that function's doc once it exists.
    BusPartitionAssignment,
    /// A cluster definition (name, strategy, failover, measured aggregates).
    /// Clusters used to travel on the ad-hoc `MESH_MSG_ROUTING_SYNC` broadcast,
    /// which reached only the peers connected at the instant of the write and
    /// had no catch-up - a node paired later never learned the cluster existed.
    Cluster,
    /// One node's membership in a cluster, including the interface and RDMA
    /// wiring the deploy path needs. Removing a member is a revocation, so it
    /// is LWW-tracked: a stale add must never resurrect it.
    ClusterMember,
    /// An agent provider account (migration 156). The metadata only - WHICH
    /// accounts exist, whose they are and who may use them. The credential is
    /// a separate resource that does not exist yet: it needs per-node
    /// re-encryption and an ACL that keeps it off nodes without an agent
    /// runtime, and a half-registered secret would replicate to every trusted
    /// node in the mesh.
    ProviderAccount,
    /// Who may use a global account. Revocation-bearing, composite PK -
    /// the same shape as `CodeWorkspaceMember`.
    ProviderAccountGrant,
    /// Whether a node may hold account credentials. An administrator's
    /// fleet-wide decision taken from any node, which is why it travels; what
    /// a node MEASURED about its own copy (`provider_account_node_state`) does
    /// not, and neither do the sessions running on it.
    AgentRuntimeNode,
    /// One cell of the N01 matrix. `install_state` is per-node truth written
    /// only by the node it describes (enforced in the handler, where the
    /// node's identity is known); it replicates so N01 is a fleet view.
    AgentRuntimeEngine,
    /// A place the organization manages (migration 169). The building exists
    /// for everyone, so every node has to be able to name it - a site known to
    /// one node only would make the scene under it unaddressable elsewhere.
    MapSite,
    /// One reconstruction, including WHICH node owns its geometry. The owner
    /// is the single writer of chunks and placements, so every node needs the
    /// same answer to "who do I ask for this map".
    MapScene,
    /// Where a device's odometry frame sits inside a scene. Revocation-bearing
    /// (unassigning a device is a removal), composite PK, and written only by
    /// the scene's owner - which is what keeps LWW from ever deciding between
    /// a human's placement and a drift correction.
    MapDevicePlacement,
    /// Organization structure (migration 180). Every one of these is a fact
    /// about the organization itself, edited by an administrator on any node,
    /// so all nine travel; see `services::org_structure::replication` for the
    /// shared row shape.
    OrgUnitType,
    OrgUnit,
    OrgPosition,
    OrgUnitDeputyHead,
    OrgReportingLine,
    OrgExternalPerson,
    OrgAssignment,
    OrgStructureSettings,
    OrgChangeSet,
    /// Deputies and absences (migration 181).
    OrgDeputy,
    OrgAbsence,
    OrgPersonPhoto,
    /// A service SLA policy (migration 211, TB-03): limits and thresholds an
    /// administrator edits from any node. Replicated so every node enforces the
    /// same policy; the counters and breaches it produces stay node-local.
    SlaPolicy,
    /// Which policy governs which service. Revocation-bearing (unassigning
    /// lifts a limit), composite PK, so the Delete tombstone has to win over an
    /// older assignment that arrived the long way round.
    SlaAssignment,
    ComplianceChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreSyncScope {
    Organization,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreSyncRetention {
    Durable,
    LocalRuntimeOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreSyncDescriptor {
    pub kind: CoreSyncResourceKind,
    pub table_name: &'static str,
    pub resource_type: &'static str,
    pub primary_key_column: &'static str,
    pub scope: CoreSyncScope,
    pub retention: CoreSyncRetention,
    pub partition_suffix: &'static str,
}

impl CoreSyncDescriptor {
    /// `environment` MUST sit right after the `core/` prefix
    /// (`core/env/{env}/org/{org_id}/{suffix}`), never in front of it - a
    /// leading `env/{env}/core/...` segment would fall OUTSIDE
    /// `reset_partitions_with_prefix(CORE_PARTITION_PREFIX)` (`CORE_PARTITION_PREFIX
    /// = "core/"`), silently turning a core baseline reset into a no-op that
    /// leaves stale operations in the ledger (ZADANIA.md Z12 pitfall #5,
    /// coordinator decision after the Z12 delta review).
    pub fn partition_id(
        &self,
        org_id: &str,
        owner_user_id: Option<&str>,
        environment: NodeEnvironment,
    ) -> LedgerResult<PartitionId> {
        match self.scope {
            CoreSyncScope::Organization => PartitionId::new(format!(
                "core/env/{}/org/{org_id}/{}",
                environment.as_str(),
                self.partition_suffix
            )),
            CoreSyncScope::User => {
                let user_id = owner_user_id.unwrap_or("system");
                PartitionId::new(format!(
                    "core/env/{}/org/{org_id}/user/{user_id}/{}",
                    environment.as_str(),
                    self.partition_suffix
                ))
            }
        }
    }

    /// SUM/tentabus/DECYZJE-2026-09-22.md, `R4-9e-ledger-leak`: the
    /// instance-scoped variant of `partition_id`, for the five `Bus*` kinds
    /// only (`is_bus_instance_scoped`). Same `"core/env/{env}/org/{org}/
    /// {suffix}"` shape as the shared-partition case above, with the hosting
    /// TentaBus instance appended as its own trailing segment
    /// (`.../bus/instance/{instance_id}`) - so instance A's topics/schema/
    /// assignments live in a DIFFERENT ledger partition than instance B's,
    /// where a node's replication layer can subscribe to one without the
    /// other. This reverses the doc note above `BusTopic`'s own descriptor
    /// ("partition_suffix deliberately stays the single shared 'bus'
    /// string") - the owner decided the instance dimension is worth the
    /// signature change THIS method is, rather than widening `partition_id`
    /// itself for every resource kind that never needed it.
    ///
    /// Every non-bus resource keeps calling the 3-arg `partition_id` above,
    /// completely unchanged - this method exists purely alongside it.
    pub fn bus_instance_partition_id(
        &self,
        org_id: &str,
        environment: NodeEnvironment,
        instance_id: &str,
    ) -> LedgerResult<PartitionId> {
        PartitionId::new(format!(
            "core/env/{}/org/{org_id}/{}/instance/{instance_id}",
            environment.as_str(),
            self.partition_suffix
        ))
    }
}

/// Whether `kind` is one of the five bus resources that key their ledger
/// partition by TentaBus instance (`bus_instance_partition_id`) rather than
/// sharing one partition for the whole org (`R4-9e-ledger-leak`). Every one
/// of these kinds' `primary_key_column` leads with `instance_id` (this
/// file's own doc above the `BusTopic` descriptor), which is also what makes
/// `bus_instance_id_from_resource_id` below able to recover it losslessly
/// from `resource_id`'s own first composite segment.
pub fn is_bus_instance_scoped(kind: CoreSyncResourceKind) -> bool {
    matches!(
        kind,
        CoreSyncResourceKind::BusTopic
            | CoreSyncResourceKind::BusPartitionAssignment
            | CoreSyncResourceKind::BusFieldPolicy
            | CoreSyncResourceKind::BusSchemaSubject
            | CoreSyncResourceKind::BusSchemaVersion
            | CoreSyncResourceKind::BusBridge
            | CoreSyncResourceKind::S3Bucket
            | CoreSyncResourceKind::S3AccessKey
    )
}

/// Recovers the hosting TentaBus instance id from a bus resource's own
/// `resource_id`, for `kind`s `is_bus_instance_scoped` accepts - `None` for
/// every other kind (the caller falls back to the shared `partition_id`) and
/// `None` on a malformed composite id (`decode_first_segment`'s own doc: a
/// caller that gets `None` here must never guess a partition, only fall
/// through to code that errors loudly instead).
pub fn bus_instance_id_from_resource_id(
    kind: CoreSyncResourceKind,
    resource_id: &str,
) -> Option<&str> {
    if !is_bus_instance_scoped(kind) {
        return None;
    }
    crate::sync::resource_id::decode_first_segment(resource_id)
}

pub const CORE_SYNC_DESCRIPTORS: &[CoreSyncDescriptor] = &[
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Organization,
        table_name: "organizations",
        resource_type: "core.organization",
        primary_key_column: "org_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "organizations",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::UserAccount,
        table_name: "user_accounts",
        resource_type: "core.user_account",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "users",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::UserGroup,
        table_name: "user_groups",
        resource_type: "core.user_group",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "groups",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::GroupMember,
        table_name: "group_members",
        resource_type: "core.group_member",
        primary_key_column: "group_id,user_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "groups",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Role,
        table_name: "roles",
        resource_type: "core.role",
        primary_key_column: "role_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "roles",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgMembership,
        table_name: "org_memberships",
        resource_type: "core.org_membership",
        primary_key_column: "org_id,user_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "roles",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SyncNode,
        table_name: "sync_nodes",
        resource_type: "core.sync_node",
        primary_key_column: "node_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "identity",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::UserIdentityKey,
        table_name: "user_identity_keys",
        resource_type: "core.user_identity_key",
        primary_key_column: "key_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "identity",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::NodeUserAssignment,
        table_name: "node_user_assignments",
        resource_type: "core.node_user_assignment",
        primary_key_column: "node_id,user_id,assignment_mode",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "identity",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SyncUserOrgProfile,
        table_name: "sync_user_org_profiles",
        resource_type: "core.sync_user_org_profile",
        primary_key_column: "org_id,user_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "identity",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Flow,
        table_name: "flows",
        resource_type: "core.flow",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "flows",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::FlowModelBinding,
        table_name: "flow_model_bindings",
        resource_type: "core.flow_model_binding",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "flows",
    },
    // Skills registry (Harness §3.2) - replicates like flows. Node-local usage
    // stats (use_count, last_used_at) are intentionally NOT part of the synced
    // field set; see the capture builders in db/repository.rs.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Skill,
        table_name: "skills",
        resource_type: "core.skill",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "skills",
    },
    // Markdown/text reference files of a skill. Composite key (skill_id, path)
    // travels as a length-prefixed composite resource_id (per-file LWW), the
    // same scheme addon_config uses for (addon_id, key).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SkillFile,
        table_name: "skill_files",
        resource_type: "core.skill_file",
        primary_key_column: "skill_id,path",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "skills",
    },
    // Agents registry (Harness §3.3) - replicates like flows/skills. Runtime
    // `agent_runs` are deliberately absent: like `flow_executions`, they are
    // node-local execution state and never travel through sync.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Agent,
        table_name: "agents",
        resource_type: "core.agent",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "agents",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SyncPolicy,
        table_name: "sync_policies",
        resource_type: "core.sync_policy",
        primary_key_column: "policy_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "sync-control",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SyncResourceAcl,
        table_name: "sync_resource_acl",
        resource_type: "core.sync_resource_acl",
        primary_key_column: "org_id,addon_id,resource_type,resource_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "sync-control",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SyncExplicitShare,
        table_name: "sync_explicit_shares",
        resource_type: "core.sync_explicit_share",
        primary_key_column:
            "org_id,addon_id,resource_type,resource_id,subject_type,subject_id,action",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "sync-control",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SharedSettingSecret,
        table_name: "settings",
        resource_type: SHARED_SETTING_RESOURCE_TYPE,
        primary_key_column: "key",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "external-credentials",
    },
    // Installed addon instances (the `addons` row). Bundled-package instances
    // replicate fleet-wide; the receiver loads the wasm from its own (identical)
    // bundled package store via a post-apply runtime reconcile. Uploaded-package
    // instances are NOT captured until package-byte transport exists. Per-addon
    // config + secrets are separate (secrets stay node-local).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AddonInstance,
        table_name: "addons",
        resource_type: "core.addon_instance",
        primary_key_column: "addon_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "addons",
    },
    // Per-addon NON-secret config (`addon_config` rows with is_secret=0). Secret
    // rows (passwords, tokens) stay node-local by design. Same "addons" partition
    // as the instance so a row's config applies after its install. Per-key LWW.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AddonConfig,
        table_name: "addon_config",
        resource_type: "core.addon_config",
        primary_key_column: "addon_id,key",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "addons",
    },
    // Per-subject app permission matrix rows (allow/deny/inherit). Replicated so
    // an admin's grant made on any node applies fleet-wide - the executing node
    // re-validates the caller against ITS OWN matrix, so the matrix must be
    // global (T8). Same "addons" partition as the instance so grants apply after
    // the install row. `inherit` travels as an Update (it is a stored row), a
    // row removal travels as a Delete tombstone. Per-row LWW.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AddonPermission,
        table_name: "addon_permissions",
        resource_type: "core.addon_permission",
        primary_key_column: "addon_id,subject_type,subject_id,permission_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "addons",
    },
    // Admin-set per-permission default (allow|deny) that overrides the manifest
    // seed. The catalog itself (addon_permission_catalog) is NOT synced - every
    // node rebuilds it from the replicated manifest via sync_manifest_metadata.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AddonPermissionDefault,
        table_name: "addon_permission_defaults",
        resource_type: "core.addon_permission_default",
        primary_key_column: "addon_id,permission_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "addons",
    },
    // Per-group launcher visibility for an app/addon instance. Global for the
    // same reason as the matrix: what a user sees must not depend on which node
    // serves their dashboard.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AddonVisibility,
        table_name: "addon_visibility",
        resource_type: "core.addon_visibility",
        primary_key_column: "addon_id,group_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "addons",
    },
    // External-app API keys (Tier-2 /v1 surface). Replicated so a key issued on
    // one node verifies on every node - the verifier travels, NEVER the raw key.
    // Node-local `last_used_at` is deliberately excluded from the synced field
    // set (same scheme as skills usage stats); the materializer preserves it on
    // UPSERT so a synced edit cannot reset a node's local usage timestamp.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ApiKey,
        table_name: "api_keys",
        resource_type: "core.api_key",
        primary_key_column: "uid",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "security",
    },
    // Generic resource ACL (model/flow/addon allow|deny per subject). Composite
    // key (resource_type, resource_id, subject_type, subject_id) travels as a
    // length-prefixed composite resource_id; the materializer reads the four
    // components from the fields. `clear` replicates as a Delete tombstone so a
    // stale `allow` from another node cannot resurrect a cleared rule (LWW: the
    // newer clear wins over an older allow via core_resource_versions).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ResourcePermission,
        table_name: "resource_permissions",
        resource_type: "core.resource_permission",
        primary_key_column: "resource_type,resource_id,subject_type,subject_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "permissions",
    },
    // Append-only Flow Builder version history. Replicated so a flow's snapshot
    // trail survives on every node; the org is the flow's default org at the
    // write site. Not LWW: each row has a unique (flow_id, version_num) and is
    // never edited in place, so concurrent writers never collide on a row.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::FlowVersion,
        table_name: "flow_versions",
        resource_type: "core.flow_version",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "flows",
    },
    // The prompt library. In the partition of the flows, so a flow is ordered
    // after the prompt its author chose for it. A prompt is LWW; its versions are
    // only ever added, and leave together with their prompt.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Prompt,
        table_name: "prompts",
        resource_type: "core.prompt",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "flows",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::PromptVersion,
        table_name: "prompt_versions",
        resource_type: "core.prompt_version",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "flows",
    },
    // The history of models. Events are only ever added, each under an id of its own.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ModelEvent,
        table_name: "model_events",
        resource_type: "core.model_event",
        primary_key_column: "event_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "models",
    },
    // PII redaction rules (org-scoped after the UUID identity redesign). Admins
    // may edit the same rule on different nodes concurrently, so it is LWW.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::PiiRule,
        table_name: "pii_rules",
        resource_type: "core.pii_rule",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "pii",
    },
    // Speech text rules: STT corrections and TTS reading rules. One rule set
    // for the whole mesh, edited by admins on any node, so both are LWW. The
    // usage counter of a correction is node-local and is not a field here.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SttCorrection,
        table_name: "stt_corrections",
        resource_type: "core.stt_correction",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "speech",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::TtsReadingRule,
        table_name: "tts_cleaning_rules",
        resource_type: "core.tts_reading_rule",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "speech",
    },
    // Document generation: the brand kit, purposes, their DOCX/PPTX templates
    // and the files those point at (template, font and logo bytes travel as
    // `core.blob` chunks routed like the `document_files` row). Admin config
    // edited on any node, so LWW; generated documents stay node-local.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::DocumentFile,
        table_name: "document_files",
        resource_type: "core.document_file",
        primary_key_column: "sha256",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "documents",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::DocumentBrandKit,
        table_name: "document_brand_kits",
        resource_type: "core.document_brand_kit",
        primary_key_column: "org_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "documents",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::DocumentPurpose,
        table_name: "document_purposes",
        resource_type: "core.document_purpose",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "documents",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::DocumentTemplate,
        table_name: "document_templates",
        resource_type: "core.document_template",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "documents",
    },
    // Compliance config (GDPR/RODO catalog). Seeded per-org and editable by
    // org_admin/dpo on any node, so each table is LWW. Runtime AI-audit event
    // tables are deliberately NOT here - only the static config replicates.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ComplianceDataCategory,
        table_name: "compliance_data_categories",
        resource_type: "core.compliance_data_category",
        primary_key_column: "category_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "compliance",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ComplianceProcessingActivity,
        table_name: "compliance_processing_activities",
        resource_type: "core.compliance_processing_activity",
        primary_key_column: "activity_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "compliance",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ComplianceChange,
        table_name: "compliance_changes",
        resource_type: "core.compliance_change",
        primary_key_column: "change_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "compliance",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ComplianceLegalBasis,
        table_name: "compliance_legal_basis",
        resource_type: "core.compliance_legal_basis",
        primary_key_column: "legal_basis_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "compliance",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ComplianceRetentionPolicy,
        table_name: "compliance_retention_policies",
        resource_type: "core.compliance_retention_policy",
        primary_key_column: "retention_policy_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "compliance",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ComplianceProcessor,
        table_name: "compliance_processors",
        resource_type: "core.compliance_processor",
        primary_key_column: "processor_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "compliance",
    },
    // Token accounting. `token_usage_daily` is single-writer-per-row (only the
    // owning node mutates its rows) but still replicates so any node can sum the
    // mesh-wide usage; quotas and leases are admin/coordinator edited (LWW).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::TokenUsageDaily,
        table_name: "token_usage_daily",
        resource_type: "core.token_usage_daily",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tokens",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::TokenQuota,
        table_name: "token_quota",
        resource_type: "core.token_quota",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tokens",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::TokenLease,
        table_name: "token_lease",
        resource_type: "core.token_lease",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tokens",
    },
    // Model performance/usage metrics. `model_metrics_rollup` is
    // single-writer-per-row (each node accumulates only its own `id` rows; the
    // mesh-wide figure is the SUM across all node rows) but replicates so any node
    // can render fleet metrics; `model_pricing` is admin edited (LWW).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ModelMetricsRollup,
        table_name: "model_metrics_rollup",
        resource_type: "core.model_metrics_rollup",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "metrics",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ModelPricing,
        table_name: "model_pricing",
        resource_type: "core.model_pricing",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "metrics",
    },
    // Model aliases are admin edited on any node (LWW by name). Deleting one
    // is a tombstone, so a node that was offline during the delete cannot
    // bring the alias back with an older write.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ModelAlias,
        table_name: "model_aliases",
        resource_type: "core.model_alias",
        primary_key_column: "alias",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "model-aliases",
    },
    // Configurable camera CV pipelines. Admin-edited on any node (LWW) and
    // replicated fleet-wide like flows; the per-camera assignment
    // (`cameras.cv_pipeline_id`) stays node-local with the `cameras` table.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::CameraCvPipeline,
        table_name: "camera_cv_pipelines",
        resource_type: "core.camera_cv_pipeline",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "cameras",
    },
    // Vision model registry (dynamic camera-CV ONNX models). Row METADATA
    // replicates fleet-wide (LWW, admin edited) so pipelines referencing a
    // model alias validate on every node; the model FILE does not sync - a
    // node without the ONNX serves nothing locally and inference reaches the
    // owning node through the existing mesh camera_cv forward (alias
    // resolution picks the node whose catalog advertises the model).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VisionModel,
        table_name: "vision_models",
        resource_type: "core.vision_model",
        primary_key_column: "model_name",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "cameras",
    },
    // Code Studio registry (plan §5.1) - the catalog of WHAT exists and who may
    // touch it, org-scoped and replicated so a workspace created on the desktop
    // is visible on the phone. Only its `node_id` may RUN it; every other node
    // renders it and says whose it is (`is_local` is computed against the local
    // node id, never assumed).
    //
    // The whole satellite set shares ONE partition with the workspace row (the
    // same grouping `addon_config` keeps with its `addons` install). A satellite
    // that still arrives before its workspace is answered with
    // `DeferredOrdering`, so the inbox retries it instead of burning it as a
    // conflict.
    //
    // NEVER add here, and the omission is a security boundary, not an oversight:
    //   * `code_workspace_secrets` (§5.2) - key material encrypted with the
    //     PER-NODE SettingsCipher key. Replicated it would be undecryptable at
    //     the far end anyway, so shipping it would only widen the attack surface
    //     for no gain. Same decision as `addon_config`, which replicates
    //     `is_secret=0` rows only. Since migration 138 the vault is not even in
    //     this database: it lives in the Code Studio instance's content DB
    //     (`code_studio::db`), which the sync engine never opens.
    //   * `session_assertion_jti` (§12.1) - a replay guard is meaningful only on
    //     the node that verifies the assertion.
    //   * everything in `workspace.db` (sessions, events, operations, patch sets)
    //     - owner-node runtime; remote access is `RemoteProxy` over the mesh
    //     (§3, §12), not replication.
    //   * `code_workspace_saga_steps` - the provisioning run state of ONE node's
    //     saga. No other node can resume, retry or compensate it, and the durable
    //     outcome a remote UI needs (`status` + `status_detail`) already travels
    //     on the workspace row. Same class as `flow_executions` / `agent_runs`,
    //     and kept in the instance content DB next to the vault.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::CodeWorkspace,
        table_name: "code_workspaces",
        resource_type: "core.code_workspace",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "code-studio",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::CodeWorkspaceMember,
        table_name: "code_workspace_members",
        resource_type: "core.code_workspace_member",
        primary_key_column: "workspace_id,user_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "code-studio",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::CodeWorkspaceCreatorGrant,
        table_name: "code_workspace_creator_grants",
        resource_type: "core.code_workspace_creator_grant",
        primary_key_column: "org_id,user_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "code-studio",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::CodeWorkspaceProjectLink,
        table_name: "code_workspace_project_links",
        resource_type: "core.code_workspace_project_link",
        primary_key_column: "workspace_id,project_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "code-studio",
    },
    // Identity is the UNIQUE triple, NOT the table's `id INTEGER PRIMARY KEY
    // AUTOINCREMENT`: two nodes hand the same rowid to different rows, so a
    // rowid-keyed resource would make one node's `net_egress` grant overwrite
    // another's `git_push` grant. Nothing reads or writes an allowlist row by
    // `id` - every query in Code Studio already keys on the triple.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::CodeWorkspaceAllowlist,
        table_name: "code_workspace_allowlist",
        resource_type: "core.code_workspace_allowlist",
        primary_key_column: "workspace_id,capability,pattern",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "code-studio",
    },
    // ---------------------------------------------------------------------
    // TentaVM (plan §4.1, §6.1). Every one of these is `Organization`-scoped and
    // sits in ONE partition, `tentavm`: a disk cannot be ordered before its
    // machine, nor a machine before its host, and `DeferredOrdering` only works
    // as a retry hint while the prerequisite is on the same ordered stream.
    //
    // The environment (`instance_id`) is a COLUMN here, not a partition and not a
    // scope: hosts and their resources are organizational (no `instance_id` at
    // all) and are shared by every environment, so splitting the partition per
    // environment would put the two halves of one registry on different streams.
    //
    // `primary_key_column` is the replicated identity, and the arms in
    // `sync/tentavm_registry.rs` derive both the resource id and the WHERE clause
    // from it - `registry_primary_keys_match_the_schema` checks every one of them
    // against the PRIMARY KEY the migration actually created.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmHost,
        table_name: "vm_hosts",
        resource_type: "core.vm_host",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmConnector,
        table_name: "vm_connectors",
        resource_type: "core.vm_connector",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmConnectorSecretGrant,
        table_name: "vm_connector_secret_grants",
        resource_type: "core.vm_connector_secret_grant",
        primary_key_column: "connector_id,node_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmHostGpu,
        table_name: "vm_host_gpus",
        resource_type: "core.vm_host_gpu",
        primary_key_column: "host_id,pci_addr",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmStoragePool,
        table_name: "vm_storage_pools",
        resource_type: "core.vm_storage_pool",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmNetwork,
        table_name: "vm_networks",
        resource_type: "core.vm_network",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmImage,
        table_name: "vm_images",
        resource_type: "core.vm_image",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmImageLocation,
        table_name: "vm_image_locations",
        resource_type: "core.vm_image_location",
        primary_key_column: "image_id,host_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmHostGrant,
        table_name: "vm_host_grants",
        resource_type: "core.vm_host_grant",
        primary_key_column: "instance_id,host_id,subject_kind,subject_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmInstanceSetting,
        table_name: "vm_instance_settings",
        resource_type: "core.vm_instance_setting",
        primary_key_column: "instance_id,key",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmGuest,
        table_name: "vm_guests",
        resource_type: "core.vm_guest",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmGuestMember,
        table_name: "vm_guest_members",
        resource_type: "core.vm_guest_member",
        primary_key_column: "guest_id,subject_kind,subject_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmGuestDisk,
        table_name: "vm_guest_disks",
        resource_type: "core.vm_guest_disk",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmGuestNic,
        table_name: "vm_guest_nics",
        resource_type: "core.vm_guest_nic",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmGuestDevice,
        table_name: "vm_guest_devices",
        resource_type: "core.vm_guest_device",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmSnapshot,
        table_name: "vm_snapshots",
        resource_type: "core.vm_snapshot",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmJob,
        table_name: "vm_jobs",
        resource_type: "core.vm_job",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmTag,
        table_name: "vm_tags",
        resource_type: "core.vm_tag",
        primary_key_column: "instance_id,name",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmAccessRequest,
        table_name: "vm_access_requests",
        resource_type: "core.vm_access_request",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::VmAccessDecision,
        table_name: "vm_access_decisions",
        resource_type: "core.vm_access_decision",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "tentavm",
    },
    // M2 (PLAN-M2 §1c): both bus resources share the "bus" partition
    // suffix - a topic's assignments must always be ordered after the
    // topic's own config, which one shared partition guarantees the same
    // way `code-studio`'s satellite rows are ordered after their
    // workspace above.
    //
    // plan-app-platform §1.5/W3: `instance_id` leads every bus
    // `primary_key_column` below, matching the five core tables' PKs
    // (migrations 141-144) - TentaBus is a multi-instance native app, and
    // an instance-keyed row's identity is incomplete without it.
    // `partition_suffix` deliberately STAYS the single shared `"bus"` string
    // (no instance dimension): `CoreSyncDescriptor::partition_id` takes
    // `(org_id, owner_user_id, environment)` with no instance parameter, and
    // adding one would change a signature every core resource shares for a
    // benefit only TentaBus needs. Consequence, stated plainly: every
    // TentaBus instance's bus metadata for one org/environment shares ONE
    // ledger partition (`core/env/{env}/org/{org}/bus`) - a baseline reset
    // of that partition resets every instance's bus metadata together, and
    // the "assignments ordered after their topic" guarantee this shared
    // suffix exists for still holds across instances, because an
    // instance-keyed row from instance A never interleaves semantically
    // with instance B's rows (their composite ids never collide). Revisit
    // only if a fleet ever needs to reset one instance's bus metadata
    // without touching a sibling instance's.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::BusTopic,
        table_name: "bus_topics",
        resource_type: "core.bus_topic",
        primary_key_column: "instance_id,org_id,name",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "bus",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::BusPartitionAssignment,
        table_name: "bus_partition_assignments",
        resource_type: "core.bus_partition_assignment",
        primary_key_column: "instance_id,org_id,topic,partition",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "bus",
    },
    // SUM/tentabus/POLITYKI-POL.md (01.09.2026): same "bus" partition suffix
    // as the other two bus resources above, for the same reason -
    // ordering matters relative to a topic's own config existing locally.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::BusFieldPolicy,
        table_name: "bus_field_policies",
        resource_type: "core.bus_field_policy",
        primary_key_column: "instance_id,org_id,topic,subject_type,subject_id,direction",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "bus",
    },
    // PLAN-F3 §7 (schema registry): same "bus" partition suffix as the
    // other bus resources, so a version never applies on a replica before
    // its subject row does.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::BusSchemaSubject,
        table_name: "bus_schema_subjects",
        resource_type: "core.bus_schema_subject",
        primary_key_column: "instance_id,org_id,subject",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "bus",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::BusSchemaVersion,
        table_name: "bus_schema_versions",
        resource_type: "core.bus_schema_version",
        primary_key_column: "instance_id,org_id,subject,version",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "bus",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::BusBridge,
        table_name: "bus_bridges",
        resource_type: "core.bus_bridge",
        primary_key_column: "instance_id,org_id,bridge_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "bus",
    },
    // S3 rows lead with the instance id like the bus rows, so each instance
    // has its own ledger partition (`.../s3/instance/<id>`).
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::S3Bucket,
        table_name: "s3_buckets",
        resource_type: "core.s3_bucket",
        primary_key_column: "instance_id,bucket",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "s3",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::S3AccessKey,
        table_name: "s3_access_keys",
        resource_type: "core.s3_access_key",
        primary_key_column: "instance_id,access_key_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "s3",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ExternalService,
        table_name: "external_services",
        resource_type: "core.external_service",
        primary_key_column: "service_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "external_services",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ScheduledJob,
        table_name: "scheduled_jobs",
        resource_type: "core.scheduled_job",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "scheduled_jobs",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::Cluster,
        table_name: "clusters",
        resource_type: "core.cluster",
        primary_key_column: "cluster_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "clusters",
    },
    // Identity is the (cluster_id, node_id) pair the table's own UNIQUE
    // constraint uses, NOT the AUTOINCREMENT `id`: two nodes hand the same
    // rowid to different memberships, so a rowid-keyed resource would let one
    // node's membership overwrite another's.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ClusterMember,
        table_name: "cluster_members",
        resource_type: "core.cluster_member",
        primary_key_column: "cluster_id,node_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "clusters",
    },
    // ---------------------------------------------------------------------
    // Agent provider accounts (docs/agent-accounts-technical-design.md §C.1).
    // One partition for the whole set, for the same reason `code-studio` keeps
    // one: a grant cannot be ordered before the account it names, and
    // `DeferredOrdering` is only a useful retry hint while the prerequisite
    // travels on the same ordered stream.
    //
    // NEVER add here, and each omission is a decision:
    //   * `provider_account_credentials` - the material is sealed with the
    //     PER-NODE SettingsCipher key, so it can only travel decrypted with
    //     the receiver re-encrypting (the `SharedSettingSecret` model), and it
    //     must reach ONLY the nodes flagged `receives_accounts`. Both halves
    //     land together or not at all;
    //   * `provider_account_sessions` - runtime state, like `flow_executions`;
    //     a remote account's sessions are read from the node running them;
    //   * `provider_account_node_state` - what THIS node measured about its own
    //     copy of a credential. A replicated `applied_revision` would claim a
    //     materialization that never happened locally.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ProviderAccount,
        table_name: "provider_accounts",
        resource_type: "core.provider_account",
        primary_key_column: "account_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "agent-accounts",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::ProviderAccountGrant,
        table_name: "provider_account_grants",
        resource_type: "core.provider_account_grant",
        primary_key_column: "account_id,subject_type,subject_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "agent-accounts",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AgentRuntimeNode,
        table_name: "agent_runtime_nodes",
        resource_type: "core.agent_runtime_node",
        primary_key_column: "node_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "agent-accounts",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::AgentRuntimeEngine,
        table_name: "agent_runtime_engines",
        resource_type: "core.agent_runtime_engine",
        primary_key_column: "node_id,engine_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "agent-accounts",
    },
    // ---------------------------------------------------------------------
    // Shared map (docs/SHARED_MAP_PLAN.md §1.1, §6). One partition for the
    // three tables: a scene cannot be ordered before its site, nor a placement
    // before its scene, and `DeferredOrdering` only helps while the
    // prerequisite travels on the same ordered stream.
    //
    // NEVER add here, and each omission is a decision:
    //   * `map_chunks` - an INDEX of files on the owner's disk. The bytes are
    //     pulled on demand (§6.2); replicating the index alone would promise
    //     geometry the receiver cannot open;
    //   * `map_device_sessions` - node-local runtime state whose
    //     `clock_offset_us` is measured against THIS node's clock, like
    //     `flow_executions`.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::MapSite,
        table_name: "map_sites",
        resource_type: "core.map_site",
        primary_key_column: "site_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "maps",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::MapScene,
        table_name: "map_scenes",
        resource_type: "core.map_scene",
        primary_key_column: "scene_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "maps",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::MapDevicePlacement,
        table_name: "map_device_placements",
        resource_type: "core.map_device_placement",
        primary_key_column: "scene_id,node_id,device_id,session_epoch",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "maps",
    },
    // ---------------------------------------------------------------------
    // Organization structure (docs/ORG_STRUCTURE_PLAN.md §1). One partition:
    // a position cannot be ordered before its unit, nor an assignment before
    // its position, and the writes of one operation must stay on one stream.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgUnitType,
        table_name: "org_unit_types",
        resource_type: "core.org_unit_type",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgUnit,
        table_name: "org_units",
        resource_type: "core.org_unit",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgPosition,
        table_name: "org_positions",
        resource_type: "core.org_position",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgUnitDeputyHead,
        table_name: "org_unit_deputy_heads",
        resource_type: "core.org_unit_deputy_head",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgReportingLine,
        table_name: "org_reporting_lines",
        resource_type: "core.org_reporting_line",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgExternalPerson,
        table_name: "org_external_persons",
        resource_type: "core.org_external_person",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgAssignment,
        table_name: "org_assignments",
        resource_type: "core.org_assignment",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgStructureSettings,
        table_name: "org_structure_settings",
        resource_type: "core.org_structure_settings",
        primary_key_column: "org_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgChangeSet,
        table_name: "org_change_sets",
        resource_type: "core.org_change_set",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgDeputy,
        table_name: "org_deputies",
        resource_type: "core.org_deputy",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgAbsence,
        table_name: "org_absences",
        resource_type: "core.org_absence",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::OrgPersonPhoto,
        table_name: "org_person_photos",
        resource_type: "core.org_person_photo",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "org-structure",
    },
    // ---------------------------------------------------------------------
    // Service SLA policies (docs: SUM/tentabus/PLAN-TB03-LIMITY-SLA.md §3.1).
    // One partition, so an assignment is ordered after the policy it names.
    //
    // NEVER add here, and each omission is a decision:
    //   * `sla_breaches` - what THIS node measured against a policy; limits are
    //     counted per node, so a replicated breach would describe traffic the
    //     receiver never saw;
    //   * `sla_samples` - per-minute node-local measurements, like
    //     `bus_lag_samples`.
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SlaPolicy,
        table_name: "service_sla_policies",
        resource_type: "core.sla_policy",
        primary_key_column: "id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "sla",
    },
    CoreSyncDescriptor {
        kind: CoreSyncResourceKind::SlaAssignment,
        table_name: "service_sla_assignments",
        resource_type: "core.sla_assignment",
        primary_key_column: "target_kind,target_id",
        scope: CoreSyncScope::Organization,
        retention: CoreSyncRetention::Durable,
        partition_suffix: "sla",
    },
];

pub fn descriptor_for_kind(kind: CoreSyncResourceKind) -> &'static CoreSyncDescriptor {
    CORE_SYNC_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.kind == kind)
        .expect("core sync descriptor must exist for every resource kind")
}

pub fn descriptor_for_table(table_name: &str) -> Option<&'static CoreSyncDescriptor> {
    CORE_SYNC_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.table_name.eq_ignore_ascii_case(table_name))
}

pub fn descriptor_for_resource_type(resource_type: &str) -> Option<&'static CoreSyncDescriptor> {
    CORE_SYNC_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.resource_type == resource_type)
}

pub fn is_core_sync_table(table_name: &str) -> bool {
    descriptor_for_table(table_name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_flowbuilder_tables() {
        assert_eq!(
            descriptor_for_table("flows").map(|descriptor| descriptor.resource_type),
            Some("core.flow")
        );
        assert_eq!(
            descriptor_for_table("flow_model_bindings").map(|descriptor| descriptor.resource_type),
            Some("core.flow_model_binding")
        );
        // flow_versions snapshot history replicates fleet-wide as an append-only
        // core sync resource (its UUID id is the resource id).
        assert_eq!(
            descriptor_for_table("flow_versions").map(|descriptor| descriptor.resource_type),
            Some("core.flow_version")
        );
    }

    #[test]
    fn registry_contains_skills_tables() {
        assert_eq!(
            descriptor_for_table("skills").map(|descriptor| descriptor.resource_type),
            Some("core.skill")
        );
        assert_eq!(
            descriptor_for_table("skill_files").map(|descriptor| descriptor.resource_type),
            Some("core.skill_file")
        );
        let skill = descriptor_for_kind(CoreSyncResourceKind::Skill);
        assert_eq!(
            skill
                .partition_id("org-default", None, NodeEnvironment::Prod)
                .unwrap()
                .as_str(),
            "core/env/prod/org/org-default/skills"
        );
    }

    #[test]
    fn registry_contains_agents_table() {
        assert_eq!(
            descriptor_for_table("agents").map(|descriptor| descriptor.resource_type),
            Some("core.agent")
        );
        let agent = descriptor_for_kind(CoreSyncResourceKind::Agent);
        assert_eq!(
            agent
                .partition_id("org-default", None, NodeEnvironment::Prod)
                .unwrap()
                .as_str(),
            "core/env/prod/org/org-default/agents"
        );
        // agent_runs is runtime state and must never become a sync resource.
        assert!(descriptor_for_table("agent_runs").is_none());
    }

    #[test]
    fn registry_contains_identity_and_rbac_tables() {
        for table in [
            "organizations",
            "user_accounts",
            "user_groups",
            "group_members",
            "roles",
            "org_memberships",
        ] {
            assert!(is_core_sync_table(table), "missing descriptor for {table}");
        }
        // The legacy `users` table is no longer a sync resource.
        assert!(!is_core_sync_table("users"));
    }

    #[test]
    fn registry_contains_model_metrics_tables() {
        // Both metrics tables ARE core sync resources (mesh-wide replication):
        // rollup is single-writer-per-row, pricing is LWW.
        assert_eq!(
            descriptor_for_table("model_metrics_rollup").map(|descriptor| descriptor.resource_type),
            Some("core.model_metrics_rollup")
        );
        assert_eq!(
            descriptor_for_table("model_pricing").map(|descriptor| descriptor.resource_type),
            Some("core.model_pricing")
        );
        let rollup = descriptor_for_kind(CoreSyncResourceKind::ModelMetricsRollup);
        assert_eq!(
            rollup
                .partition_id("org-default", None, NodeEnvironment::Prod)
                .unwrap()
                .as_str(),
            "core/env/prod/org/org-default/metrics"
        );
    }

    #[test]
    fn registry_contains_code_studio_tables() {
        for (table, resource_type, primary_key) in [
            ("code_workspaces", "core.code_workspace", "id"),
            (
                "code_workspace_members",
                "core.code_workspace_member",
                "workspace_id,user_id",
            ),
            (
                "code_workspace_creator_grants",
                "core.code_workspace_creator_grant",
                "org_id,user_id",
            ),
            (
                "code_workspace_project_links",
                "core.code_workspace_project_link",
                "workspace_id,project_id",
            ),
            (
                "code_workspace_allowlist",
                "core.code_workspace_allowlist",
                "workspace_id,capability,pattern",
            ),
        ] {
            let descriptor =
                descriptor_for_table(table).unwrap_or_else(|| panic!("missing descriptor {table}"));
            assert_eq!(descriptor.resource_type, resource_type);
            assert_eq!(descriptor.primary_key_column, primary_key);
            assert_eq!(
                descriptor.scope,
                CoreSyncScope::Organization,
                "{table} is org-wide (plan §5.1)"
            );
            assert_eq!(descriptor.retention, CoreSyncRetention::Durable);
            // One partition for the whole set: a satellite row must be ordered
            // after the workspace it references.
            assert_eq!(
                descriptor
                    .partition_id("org-default", None, NodeEnvironment::Prod)
                    .unwrap()
                    .as_str(),
                "core/env/prod/org/org-default/code-studio"
            );
        }
    }

    #[test]
    fn code_studio_allowlist_is_not_keyed_by_its_autoincrement_id() {
        // Two nodes assign the same rowid to different rows, so `id` can never be
        // the replicated identity of an allowlist entry.
        let allowlist = descriptor_for_kind(CoreSyncResourceKind::CodeWorkspaceAllowlist);
        assert_ne!(allowlist.primary_key_column, "id");
        assert_eq!(
            allowlist.primary_key_column,
            "workspace_id,capability,pattern"
        );
    }

    /// The tables that must never replicate: the ones in the instance content
    /// DB and in `workspace.db` are out of the main database entirely, and the
    /// one that stays there (`session_assertion_jti`) is not a descriptor.
    #[test]
    fn code_studio_vault_and_runtime_tables_are_not_core_synced() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let in_main_db = |table: &str| -> bool {
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
                > 0
        };
        // §5.2 - key material encrypted with the per-node SettingsCipher key -
        // and the provisioning run state of one node's saga, both in the Code
        // Studio instance's content DB (`code_studio::db`).
        for table in ["code_workspace_secrets", "code_workspace_saga_steps"] {
            assert!(
                !is_core_sync_table(table),
                "{table} must stay out of core sync"
            );
            assert!(
                !in_main_db(table),
                "{table} belongs to the instance content DB, not the main database"
            );
        }
        // Replay protection is local by definition (§12.1) and stays in the
        // main database because assertion verification has no instance in hand.
        assert!(in_main_db("session_assertion_jti"));
        assert!(!is_core_sync_table("session_assertion_jti"));
        // §5.3 - owner-node runtime (`workspace.db`), reached over the mesh.
        for table in [
            "sessions",
            "events",
            "operations",
            "patch_sets",
            "approvals",
        ] {
            assert!(
                !is_core_sync_table(table),
                "{table} must stay out of core sync"
            );
        }
    }

    /// The TentaVM registry: eighteen tables, one partition, org scope.
    ///
    /// The partition matters more than it looks. A satellite cannot be ordered
    /// before its machine and a machine cannot be ordered before its host, and
    /// `DeferredOrdering` is only a useful retry hint while the prerequisite
    /// travels on the same ordered stream. Splitting these across partitions -
    /// per environment, say - would put the two halves of one registry on
    /// different streams and turn every out-of-order arrival into a race.
    #[test]
    fn registry_contains_the_tentavm_tables() {
        for (table, resource_type, primary_key) in [
            ("vm_hosts", "core.vm_host", "id"),
            ("vm_connectors", "core.vm_connector", "id"),
            (
                "vm_connector_secret_grants",
                "core.vm_connector_secret_grant",
                "connector_id,node_id",
            ),
            ("vm_host_gpus", "core.vm_host_gpu", "host_id,pci_addr"),
            ("vm_storage_pools", "core.vm_storage_pool", "id"),
            ("vm_networks", "core.vm_network", "id"),
            ("vm_images", "core.vm_image", "id"),
            (
                "vm_image_locations",
                "core.vm_image_location",
                "image_id,host_id",
            ),
            (
                "vm_host_grants",
                "core.vm_host_grant",
                "instance_id,host_id,subject_kind,subject_id",
            ),
            (
                "vm_instance_settings",
                "core.vm_instance_setting",
                "instance_id,key",
            ),
            ("vm_guests", "core.vm_guest", "id"),
            (
                "vm_guest_members",
                "core.vm_guest_member",
                "guest_id,subject_kind,subject_id",
            ),
            ("vm_guest_disks", "core.vm_guest_disk", "id"),
            ("vm_guest_nics", "core.vm_guest_nic", "id"),
            ("vm_guest_devices", "core.vm_guest_device", "id"),
            ("vm_snapshots", "core.vm_snapshot", "id"),
            ("vm_jobs", "core.vm_job", "id"),
            ("vm_tags", "core.vm_tag", "instance_id,name"),
        ] {
            let descriptor =
                descriptor_for_table(table).unwrap_or_else(|| panic!("missing descriptor {table}"));
            assert_eq!(descriptor.resource_type, resource_type);
            assert_eq!(descriptor.primary_key_column, primary_key);
            assert_eq!(descriptor.scope, CoreSyncScope::Organization);
            assert_eq!(descriptor.retention, CoreSyncRetention::Durable);
            assert_eq!(
                descriptor
                    .partition_id("org-default", None, NodeEnvironment::Prod)
                    .unwrap()
                    .as_str(),
                // main put the node environment in front of the org segment
                // while this branch was away; the suffix is still what this
                // test is about.
                "core/env/prod/org/org-default/tentavm"
            );
        }
        // The node-local half of plan §4.2 lives in `tentavm.db` and is not in
        // this database at all, so it can never acquire a descriptor by accident.
        for table in ["vm_connector_secrets", "vm_probe_cache", "vm_job_logs"] {
            assert!(!is_core_sync_table(table), "{table} must stay node-local");
        }
    }

    /// Plan §6.1: "baseline nie zawiera tabel aplikacji". A joining node gets the
    /// platform's identity and RBAC in the snapshot and the application registry
    /// through the permission-epoch backfill - putting an app's tables in the
    /// baseline would make every app's schema part of the join protocol.
    #[test]
    fn the_baseline_carries_no_application_tables() {
        for table in crate::sync::core_baseline::BASELINE_TABLE_NAMES {
            assert!(
                !table.starts_with("vm_"),
                "{table} is an application table and must not travel in the baseline"
            );
        }
    }

    /// The shared map: three metadata tables in one partition. The two that
    /// are NOT here are the point of the test - the chunk index (an index of
    /// files on the owner's disk) and the device sessions (node-local, with a
    /// clock offset measured against this node's clock).
    #[test]
    fn registry_contains_the_map_tables_but_not_the_geometry() {
        for (table, resource_type, primary_key) in [
            ("map_sites", "core.map_site", "site_id"),
            ("map_scenes", "core.map_scene", "scene_id"),
            (
                "map_device_placements",
                "core.map_device_placement",
                "scene_id,node_id,device_id,session_epoch",
            ),
        ] {
            let descriptor =
                descriptor_for_table(table).unwrap_or_else(|| panic!("missing descriptor {table}"));
            assert_eq!(descriptor.resource_type, resource_type);
            assert_eq!(descriptor.primary_key_column, primary_key);
            assert_eq!(descriptor.scope, CoreSyncScope::Organization);
            assert_eq!(descriptor.retention, CoreSyncRetention::Durable);
            assert_eq!(
                descriptor
                    .partition_id("org-default", None, NodeEnvironment::Prod)
                    .unwrap()
                    .as_str(),
                "core/env/prod/org/org-default/maps"
            );
        }
        for table in ["map_chunks", "map_device_sessions"] {
            assert!(!is_core_sync_table(table), "{table} must stay node-local");
        }
    }

    /// Service SLA: the policy and its assignments replicate in one partition;
    /// the breaches and samples a node produced stay on it.
    #[test]
    fn registry_contains_the_sla_policy_tables_but_not_the_evidence() {
        for (table, resource_type, primary_key) in [
            ("service_sla_policies", "core.sla_policy", "id"),
            (
                "service_sla_assignments",
                "core.sla_assignment",
                "target_kind,target_id",
            ),
        ] {
            let descriptor =
                descriptor_for_table(table).unwrap_or_else(|| panic!("missing descriptor {table}"));
            assert_eq!(descriptor.resource_type, resource_type);
            assert_eq!(descriptor.primary_key_column, primary_key);
            assert_eq!(descriptor.scope, CoreSyncScope::Organization);
            assert_eq!(descriptor.retention, CoreSyncRetention::Durable);
            assert_eq!(
                descriptor
                    .partition_id("org-default", None, NodeEnvironment::Prod)
                    .unwrap()
                    .as_str(),
                "core/env/prod/org/org-default/sla"
            );
        }
        for table in ["sla_breaches", "sla_samples"] {
            assert!(!is_core_sync_table(table), "{table} must stay node-local");
        }
    }

    /// The provider-account registry: four metadata tables, one partition,
    /// org scope. The three tables that are NOT here are the point of the
    /// test - the secret, the sessions and the per-node state.
    #[test]
    fn registry_contains_the_provider_account_tables() {
        for (table, resource_type, primary_key) in [
            ("provider_accounts", "core.provider_account", "account_id"),
            (
                "provider_account_grants",
                "core.provider_account_grant",
                "account_id,subject_type,subject_id",
            ),
            ("agent_runtime_nodes", "core.agent_runtime_node", "node_id"),
            (
                "agent_runtime_engines",
                "core.agent_runtime_engine",
                "node_id,engine_id",
            ),
        ] {
            let descriptor =
                descriptor_for_table(table).unwrap_or_else(|| panic!("missing descriptor {table}"));
            assert_eq!(descriptor.resource_type, resource_type);
            assert_eq!(descriptor.primary_key_column, primary_key);
            assert_eq!(descriptor.scope, CoreSyncScope::Organization);
            assert_eq!(descriptor.retention, CoreSyncRetention::Durable);
            // One partition for the set: a grant must be ordered after the
            // account it names.
            assert_eq!(
                descriptor
                    .partition_id("org-default", None, NodeEnvironment::Prod)
                    .unwrap()
                    .as_str(),
                "core/env/prod/org/org-default/agent-accounts"
            );
        }
        for table in [
            // Sealed with the per-node key; it travels only once the
            // re-encrypting materializer and the runtime-node ACL land together.
            "provider_account_credentials",
            // Runtime state, read from the node that runs it.
            "provider_account_sessions",
            // What one node measured about its own copy.
            "provider_account_node_state",
        ] {
            assert!(
                !is_core_sync_table(table),
                "{table} must stay out of core sync"
            );
        }
    }

    #[test]
    fn runtime_tables_are_not_core_synced() {
        for table in [
            "flow_executions",
            "flow_invocations",
            "audit_log",
            "agent_runs",
        ] {
            assert!(
                !is_core_sync_table(table),
                "{table} must stay out of core sync"
            );
        }
    }

    #[test]
    fn organization_scoped_partitions_are_stable() {
        let flow = descriptor_for_kind(CoreSyncResourceKind::Flow);
        let role = descriptor_for_kind(CoreSyncResourceKind::Role);

        assert_eq!(
            flow.partition_id("org-default", None, NodeEnvironment::Prod)
                .unwrap()
                .as_str(),
            "core/env/prod/org/org-default/flows"
        );
        assert_eq!(
            role.partition_id("org-default", None, NodeEnvironment::Prod)
                .unwrap()
                .as_str(),
            "core/env/prod/org/org-default/roles"
        );
    }

    /// The environment segment sits AFTER the `core/` prefix (`core/env/{env}/
    /// org/...`), never before it - `reset_core_partitions` wipes by matching
    /// the `core/` prefix (`CORE_PARTITION_PREFIX`), so a leading `env/{env}/
    /// core/...` segment would silently escape the wipe (ZADANIA.md Z12
    /// pitfall #5, coordinator's binding decision after the delta review).
    #[test]
    fn partition_id_keys_by_environment_after_the_core_prefix() {
        let flow = descriptor_for_kind(CoreSyncResourceKind::Flow);
        assert_eq!(
            flow.partition_id("org-default", None, NodeEnvironment::Dev)
                .unwrap()
                .as_str(),
            "core/env/dev/org/org-default/flows"
        );
        assert_eq!(
            flow.partition_id("org-default", None, NodeEnvironment::Test)
                .unwrap()
                .as_str(),
            "core/env/test/org/org-default/flows"
        );
        // `CORE_PARTITION_PREFIX` itself ("core/") - asserted as a literal so
        // this test does not depend on importing it from `sync::ledger`.
        assert!(flow
            .partition_id("org-default", None, NodeEnvironment::Prod)
            .unwrap()
            .as_str()
            .starts_with("core/"));
    }

    /// PLAN-APP-PLATFORM W3: every bus descriptor's replicated identity leads
    /// with `instance_id`, so two TentaBus instances can never collide on the
    /// same org-scoped composite id even though they share one ledger
    /// partition (see the doc comment above `CORE_SYNC_DESCRIPTORS`'s bus
    /// entries).
    #[test]
    fn bus_descriptors_primary_key_starts_with_instance_id() {
        for kind in [
            CoreSyncResourceKind::BusTopic,
            CoreSyncResourceKind::BusPartitionAssignment,
            CoreSyncResourceKind::BusFieldPolicy,
            CoreSyncResourceKind::BusSchemaSubject,
            CoreSyncResourceKind::BusSchemaVersion,
            CoreSyncResourceKind::BusBridge,
            CoreSyncResourceKind::S3Bucket,
            CoreSyncResourceKind::S3AccessKey,
        ] {
            let descriptor = descriptor_for_kind(kind);
            assert!(
                descriptor.primary_key_column.starts_with("instance_id,"),
                "{:?} primary_key_column {:?} must lead with instance_id",
                kind,
                descriptor.primary_key_column
            );
        }
    }

    /// SUM/tentabus/DECYZJE-2026-09-22.md, `R4-9e-ledger-leak`: two
    /// TentaBus instances of the SAME org/environment must land in
    /// DIFFERENT ledger partitions, so a node's replication layer can
    /// subscribe to one without pulling the other's metadata at all.
    #[test]
    fn bus_instance_partition_id_differs_per_instance() {
        let topic = descriptor_for_kind(CoreSyncResourceKind::BusTopic);
        let a = topic
            .bus_instance_partition_id("org-1", NodeEnvironment::Prod, "tentabus-aaaaaaaa")
            .unwrap();
        let b = topic
            .bus_instance_partition_id("org-1", NodeEnvironment::Prod, "tentabus-bbbbbbbb")
            .unwrap();
        assert_ne!(a, b);
        assert_eq!(
            a.as_str(),
            "core/env/prod/org/org-1/bus/instance/tentabus-aaaaaaaa"
        );
        assert!(
            a.as_str().starts_with("core/"),
            "must stay under the reset prefix"
        );
    }

    /// Every `is_bus_instance_scoped` kind recovers the SAME instance id it
    /// was encoded with; a non-bus kind (whose `resource_id` never follows
    /// the bus composite-id convention) must never be misread as one, even
    /// when its `resource_id` happens to start with a decimal digit and a
    /// `US` separator by coincidence.
    #[test]
    fn bus_instance_id_from_resource_id_is_scoped_to_bus_kinds_only() {
        let resource_id = crate::sync::resource_id::composite_resource_id(&[
            "tentabus-cccccccc",
            "org-1",
            "orders.created",
        ]);
        for kind in [
            CoreSyncResourceKind::BusTopic,
            CoreSyncResourceKind::BusPartitionAssignment,
            CoreSyncResourceKind::BusFieldPolicy,
            CoreSyncResourceKind::BusSchemaSubject,
            CoreSyncResourceKind::BusSchemaVersion,
            CoreSyncResourceKind::BusBridge,
            CoreSyncResourceKind::S3Bucket,
            CoreSyncResourceKind::S3AccessKey,
        ] {
            assert_eq!(
                bus_instance_id_from_resource_id(kind, &resource_id),
                Some("tentabus-cccccccc"),
                "{kind:?} must recover its leading instance_id segment"
            );
        }
        // A coincidentally bus-shaped resource_id on a NON-bus kind must
        // still fall through to the shared partition - `is_bus_instance_
        // scoped` gates on `kind`, never on what the string looks like.
        assert_eq!(
            bus_instance_id_from_resource_id(CoreSyncResourceKind::Flow, &resource_id),
            None
        );
    }

    /// PLAN-F3 §7: both schema-registry resources share the "bus" partition
    /// suffix with `BusTopic`/`BusFieldPolicy`/`BusPartitionAssignment`, so a
    /// version never applies before its subject on a fresh replica.
    #[test]
    fn registry_contains_bus_schema_registry_tables() {
        assert_eq!(
            descriptor_for_table("bus_schema_subjects").map(|d| d.resource_type),
            Some("core.bus_schema_subject")
        );
        assert_eq!(
            descriptor_for_table("bus_schema_versions").map(|d| d.resource_type),
            Some("core.bus_schema_version")
        );
        let subject = descriptor_for_kind(CoreSyncResourceKind::BusSchemaSubject);
        assert_eq!(subject.partition_suffix, "bus");
        assert_eq!(subject.primary_key_column, "instance_id,org_id,subject");
        let version = descriptor_for_kind(CoreSyncResourceKind::BusSchemaVersion);
        assert_eq!(version.partition_suffix, "bus");
        assert_eq!(
            version.primary_key_column,
            "instance_id,org_id,subject,version"
        );
        assert_eq!(
            descriptor_for_resource_type("core.bus_schema_subject").map(|d| d.table_name),
            Some("bus_schema_subjects")
        );
        assert_eq!(
            descriptor_for_resource_type("core.bus_schema_version").map(|d| d.table_name),
            Some("bus_schema_versions")
        );
    }
}
