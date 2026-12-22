-- ============ File: schema.sql - Tenant-scoped register revisions, catalogue versions and AI execution evidence. ============
ALTER TABLE compliance_processing_activities ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE compliance_processing_activities ADD COLUMN custodian_node TEXT;
ALTER TABLE compliance_processing_activities ADD COLUMN details_json TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(details_json));
ALTER TABLE compliance_breach_incidents ADD COLUMN owner_user_id TEXT REFERENCES user_accounts(id) ON DELETE SET NULL;
ALTER TABLE compliance_breach_incidents ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE compliance_breach_incidents ADD COLUMN custodian_node TEXT;
ALTER TABLE compliance_breach_incidents ADD COLUMN details_json TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(details_json));
CREATE UNIQUE INDEX compliance_activity_key ON compliance_processing_activities(org_id,activity_id);
CREATE UNIQUE INDEX compliance_incident_key ON compliance_breach_incidents(org_id,breach_id);

CREATE TABLE data_assets (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    namespace_id TEXT NOT NULL,
    native_id TEXT NOT NULL,
    name TEXT NOT NULL,
    owner_id TEXT,
    current_version TEXT NOT NULL,
    removed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(org_id,asset_id),
    UNIQUE(org_id,kind,namespace_id,native_id)
);
CREATE INDEX data_assets_browse ON data_assets(org_id,updated_at DESC,asset_id);
CREATE TABLE data_versions (
    org_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    source_version TEXT NOT NULL,
    digest TEXT NOT NULL,
    manifest TEXT NOT NULL CHECK(json_valid(manifest)),
    created_at TEXT NOT NULL,
    PRIMARY KEY(org_id,asset_id,version_id),
    UNIQUE(org_id,asset_id,source_version,digest),
    FOREIGN KEY(org_id,asset_id) REFERENCES data_assets(org_id,asset_id) ON DELETE CASCADE
);
CREATE INDEX data_versions_list ON data_versions(org_id,asset_id,created_at DESC);
CREATE TABLE data_indexed_chunks (
    org_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal>=0),
    content_digest TEXT NOT NULL,
    PRIMARY KEY(org_id,asset_id,ordinal,content_digest),
    FOREIGN KEY(org_id,asset_id,version_id) REFERENCES data_versions(org_id,asset_id,version_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE data_assessments (
    org_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    assessment_id TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','unreadable','partial','uncertain','detected','not_detected','confirmed','excluded','failed')),
    categories TEXT NOT NULL CHECK(json_valid(categories)),
    reason TEXT NOT NULL,
    detector TEXT,
    task_id TEXT,
    actor_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(org_id,assessment_id),
    FOREIGN KEY(org_id,asset_id,version_id) REFERENCES data_versions(org_id,asset_id,version_id) ON DELETE CASCADE
);
CREATE INDEX data_assessment_latest ON data_assessments(org_id,asset_id,version_id,created_at DESC,assessment_id DESC);
CREATE TABLE compliance_activity_assets (
    org_id TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    PRIMARY KEY(org_id,entry_id,asset_id),
    FOREIGN KEY(org_id,entry_id) REFERENCES compliance_processing_activities(org_id,activity_id) ON DELETE CASCADE,
    FOREIGN KEY(org_id,asset_id) REFERENCES data_assets(org_id,asset_id)
);
CREATE INDEX compliance_activity_reverse ON compliance_activity_assets(org_id,asset_id,entry_id);
CREATE TABLE compliance_breach_assets (
    org_id TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    PRIMARY KEY(org_id,entry_id,asset_id),
    FOREIGN KEY(org_id,entry_id) REFERENCES compliance_breach_incidents(org_id,breach_id) ON DELETE CASCADE,
    FOREIGN KEY(org_id,asset_id) REFERENCES data_assets(org_id,asset_id)
);
CREATE INDEX compliance_breach_reverse ON compliance_breach_assets(org_id,asset_id,entry_id);
CREATE VIEW compliance_register AS
SELECT org_id,'activity' AS kind,activity_id AS entry_id,revision,
       COALESCE(json_extract(name_translations,'$.pl'),json_extract(name_translations,'$.en'),slug) AS title,
       COALESCE(json_extract(purpose_translations,'$.pl'),json_extract(purpose_translations,'$.en'),'') AS description,
       status,owner_user_id,details_json,created_at,updated_at,custodian_node
FROM compliance_processing_activities
UNION ALL
SELECT org_id,'breach',breach_id,revision,
       COALESCE(json_extract(title_translations,'$.pl'),json_extract(title_translations,'$.en'),breach_id),
       COALESCE(json_extract(summary_translations,'$.pl'),json_extract(summary_translations,'$.en'),''),
       status,owner_user_id,
       json_set(details_json,'$.detected_at',detected_at,'$.severity',severity,
                '$.dpa_notified_at',COALESCE(dpa_notified_at,''),'$.subjects_notified_at',COALESCE(subjects_notified_at,'')),
       created_at,updated_at,custodian_node
FROM compliance_breach_incidents;
CREATE TABLE compliance_record_history (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('activity','breach')),
    entry_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0),
    actor_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    changed_at TEXT NOT NULL,
    reason TEXT NOT NULL,
    before_json TEXT CHECK(before_json IS NULL OR json_valid(before_json)),
    after_json TEXT NOT NULL CHECK(json_valid(after_json)),
    PRIMARY KEY(org_id,kind,entry_id,revision)
);
CREATE TABLE ml_jobs (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    task_id TEXT NOT NULL,
    parent_task_id TEXT,
    conversation_id TEXT NOT NULL,
    question_id TEXT NOT NULL,
    run_id TEXT,
    origin TEXT NOT NULL,
    operation TEXT NOT NULL,
    actor_kind TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    node_id TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    status TEXT NOT NULL CHECK(status IN ('running','completed','failed','cancelled','unknown','rejected')),
    personal TEXT NOT NULL DEFAULT 'unknown' CHECK(personal IN ('yes','no','unknown')),
    personal_source TEXT NOT NULL DEFAULT 'unclassified',
    purpose_revision INTEGER,
    purpose TEXT NOT NULL DEFAULT '',
    activity_id TEXT,
    external_ref TEXT,
    revision INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(org_id,task_id),
    CHECK(activity_id IS NULL OR external_ref IS NULL),
    FOREIGN KEY(org_id,activity_id) REFERENCES compliance_processing_activities(org_id,activity_id)
);
CREATE INDEX ml_jobs_browse ON ml_jobs(org_id,started_at DESC,task_id);
CREATE INDEX ml_jobs_by_account ON ml_jobs(org_id,actor_id,started_at DESC);
CREATE INDEX ml_jobs_tree ON ml_jobs(org_id,conversation_id,question_id,started_at);
CREATE INDEX ml_jobs_run ON ml_jobs(org_id,run_id);
CREATE INDEX ml_jobs_pending ON ml_jobs(org_id,personal,started_at DESC);
CREATE TABLE ml_job_operations (
    org_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    parent_operation_id TEXT,
    step_id TEXT,
    kind TEXT NOT NULL,
    started_at TEXT NOT NULL,
    PRIMARY KEY(org_id,task_id,operation_id),
    FOREIGN KEY(org_id,task_id) REFERENCES ml_jobs(org_id,task_id) ON DELETE CASCADE
);
CREATE TABLE ml_job_attempts (
    org_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    model_version TEXT NOT NULL,
    version_source TEXT NOT NULL,
    model_role TEXT NOT NULL,
    personal TEXT NOT NULL CHECK(personal IN ('yes','no','unknown')),
    personal_source TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('prepared','running','completed','failed','cancelled','unknown','rejected')),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    input_count INTEGER NOT NULL CHECK(input_count>=0),
    PRIMARY KEY(org_id,task_id,attempt_id),
    UNIQUE(org_id,attempt_id),
    FOREIGN KEY(org_id,task_id,operation_id) REFERENCES ml_job_operations(org_id,task_id,operation_id) ON DELETE CASCADE
);
CREATE INDEX ml_attempt_model ON ml_job_attempts(org_id,model_version,model_id,started_at,task_id);
CREATE INDEX ml_attempt_operation ON ml_job_attempts(org_id,task_id,operation_id,started_at);
CREATE TABLE ml_job_inputs (
    org_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    assessment_id TEXT,
    selection TEXT NOT NULL,
    PRIMARY KEY(org_id,task_id,attempt_id,ordinal),
    FOREIGN KEY(org_id,task_id,attempt_id) REFERENCES ml_job_attempts(org_id,task_id,attempt_id) ON DELETE CASCADE,
    FOREIGN KEY(org_id,asset_id,version_id) REFERENCES data_versions(org_id,asset_id,version_id),
    FOREIGN KEY(org_id,assessment_id) REFERENCES data_assessments(org_id,assessment_id)
);
CREATE INDEX ml_job_dataset ON ml_job_inputs(org_id,asset_id,version_id,task_id,attempt_id);
CREATE TABLE ml_forward_receipts (
    sender_node TEXT NOT NULL,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    task_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    expires_ms INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('received','running','completed','failed','rejected','cancelled','unknown')),
    PRIMARY KEY (sender_node,attempt_id)
) WITHOUT ROWID;
CREATE INDEX ml_forward_expiry ON ml_forward_receipts(expires_ms);
CREATE TABLE ml_job_privacy_history (
    org_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    changed_at TEXT NOT NULL,
    reason TEXT NOT NULL,
    before_json TEXT NOT NULL CHECK(json_valid(before_json)),
    after_json TEXT NOT NULL CHECK(json_valid(after_json)),
    PRIMARY KEY(org_id,task_id,revision),
    FOREIGN KEY(org_id,task_id) REFERENCES ml_jobs(org_id,task_id) ON DELETE CASCADE
);
CREATE TABLE compliance_changes (
    change_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    body TEXT NOT NULL CHECK(json_valid(body)),
    applied INTEGER NOT NULL CHECK(applied IN (0,1))
);
CREATE INDEX compliance_changes_queue ON compliance_changes(org_id,applied,change_id);
CREATE TABLE compliance_data_policy (
    org_id TEXT PRIMARY KEY REFERENCES organizations(org_id) ON DELETE CASCADE,
    enforcement TEXT NOT NULL CHECK(enforcement IN ('local','protected','strict')),
    revision INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    changed_at TEXT NOT NULL
);
CREATE TABLE compliance_default_purposes (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    operation TEXT NOT NULL,
    purpose TEXT NOT NULL,
    activity_id TEXT,
    external_ref TEXT,
    revision INTEGER NOT NULL,
    PRIMARY KEY(org_id,origin,operation),
    CHECK((activity_id IS NULL) != (external_ref IS NULL)),
    FOREIGN KEY(org_id,activity_id) REFERENCES compliance_processing_activities(org_id,activity_id)
);
CREATE TABLE compliance_releases (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    destination TEXT NOT NULL CHECK(destination IN ('bus','training')),
    scope TEXT NOT NULL,
    target TEXT NOT NULL,
    profile TEXT NOT NULL CHECK(json_valid(profile)),
    revision INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(org_id,destination,scope,target)
);
CREATE TABLE compliance_model_versions (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    service_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    model_version TEXT NOT NULL,
    source TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(org_id,service_id,model_id)
);
CREATE TABLE compliance_export_log (
    export_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    scope_digest TEXT NOT NULL,
    entries INTEGER NOT NULL,
    rows INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    delivered_at TEXT
);
