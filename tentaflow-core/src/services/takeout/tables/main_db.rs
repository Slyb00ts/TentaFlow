// ===== File: services/takeout/tables/main_db.rs - what the takeout does with every table of the main database =====

use super::{leave, private, take, Database, Group, Why};

/// Resources of the organization. What people attach to their own conversations
/// is in the catalog too, and its name is for them alone.
const SHARED_KINDS: &str =
    "IN ('s3_object','ml_dataset','bus_records','project_file','project_attachment','project_url')";
const OF_SHARED_KINDS: &str = "IN (SELECT asset_id FROM data_assets WHERE kind IN \
     ('s3_object','ml_dataset','bus_records','project_file','project_attachment','project_url'))";

pub(super) const MAIN: Database = Database {
    file: "tentaflow.db",
    taken: &[
        (
            Group::People,
            &[
                take("organizations", "Organizations").csv(),
                take("user_accounts", "Accounts, without passwords")
                    .csv()
                    .without(&["password_hash"]),
                take("user_groups", "Groups of accounts").csv(),
                take("group_members", "Who belongs to which group").csv(),
                take("roles", "Roles with their rights").csv(),
                take("role_catalog", "Dictionary of roles in the organization").csv(),
                take("org_memberships", "Role of an account in an organization").csv(),
                take("org_unit_types", "Kinds of departments").csv(),
                take("org_units", "Departments and the tree they form").csv(),
                take("org_positions", "Positions in departments").csv(),
                take("org_unit_deputy_heads", "Deputy heads of departments").csv(),
                take("org_reporting_lines", "Which position reports to which").csv(),
                take("org_assignments", "Who holds which position and when").csv(),
                take(
                    "org_external_persons",
                    "People from outside with a position",
                )
                .csv(),
                take("org_person_photos", "Photos of people in the structure"),
                take("org_absences", "Absences").csv(),
                take("org_deputies", "Who stands in for whom").csv(),
                take("org_structure_settings", "Time zone of an organization"),
                take("org_change_sets", "Planned changes of the structure"),
                take("org_structure_drafts", "Unfinished edits of the structure"),
                take("org_handovers", "Duties handed over when somebody leaves"),
                take("org_handover_items", "Single duties of a handover"),
                take("resource_permissions", "Rights to single things").csv(),
                take("addon_permissions", "Rights to modules").csv(),
                take("addon_permission_defaults", "Default rights to modules").csv(),
                take("addon_visibility", "Which group sees which module").csv(),
                take("sync_resource_acl", "Owners and readers of shared things"),
                take(
                    "sync_explicit_shares",
                    "Things shared with people and groups",
                ),
                take(
                    "sync_user_org_profiles",
                    "Department and manager of an account",
                )
                .csv(),
                take("node_user_assignments", "Accounts assigned to servers").csv(),
                take(
                    "user_oauth_accounts",
                    "Outside accounts people connected, without tokens",
                )
                .without(&["access_token_encrypted", "refresh_token_encrypted"]),
                take(
                    "api_keys",
                    "Access keys: name, owner and state, without the key",
                )
                .csv()
                .without(&["key_verifier"]),
                take(
                    "soap_logins",
                    "SOAP logins of access keys: user name and key, without the password",
                )
                .csv()
                .without(&["password_encrypted"]),
                take("sso_providers", "Sign-in providers, without their secret")
                    .without(&["client_secret_encrypted"]),
                take("pii_rules", "Dictionary: patterns of personal data").csv(),
                take(
                    "stt_corrections",
                    "Dictionary: corrections of recognized speech",
                )
                .csv(),
                take("tts_cleaning_rules", "Dictionary: how texts are read aloud").csv(),
                take(
                    "platform_locales",
                    "Dictionary: languages of an organization",
                )
                .csv(),
                take(
                    "compliance_data_categories",
                    "Data protection: kinds of data",
                )
                .csv(),
                take(
                    "compliance_activity_categories",
                    "Data protection: which kinds of data a processing activity uses",
                )
                .csv(),
                take("compliance_legal_basis", "Data protection: legal bases").csv(),
                take(
                    "compliance_retention_policies",
                    "Data protection: how long what is kept",
                )
                .csv(),
                take(
                    "compliance_processors",
                    "Data protection: companies that process data for the organization",
                )
                .csv(),
                take(
                    "compliance_data_policy",
                    "Data protection: where models may run",
                )
                .csv(),
                take(
                    "compliance_default_purposes",
                    "Data protection: purposes of what models do",
                )
                .csv(),
                take(
                    "compliance_model_versions",
                    "Data protection: versions of models an administrator confirmed",
                )
                .csv(),
                take(
                    "compliance_releases",
                    "Data protection: where data may go once people cannot be recognized in it",
                )
                .csv(),
                take("data_assets", "Data catalog: resources")
                    .csv()
                    .only("kind", SHARED_KINDS),
                take("data_versions", "Data catalog: versions of the resources")
                    .csv()
                    .only("asset_id", OF_SHARED_KINDS),
                take(
                    "data_assessments",
                    "Data catalog: whether a resource holds personal data, and who confirmed it",
                )
                .csv()
                .only("asset_id", OF_SHARED_KINDS),
            ],
        ),
        (
            Group::Setup,
            &[
                take("settings", "Settings of the program").keyed("key", "value"),
                take("services", "Running services and models"),
                take("service_aliases", "Other names of services"),
                take("service_sla_policies", "Limits and targets of services"),
                take("service_sla_assignments", "Which limits apply to what"),
                take(
                    "registries",
                    "Sources of container images, without passwords",
                )
                .without(&["password_encrypted"]),
                take(
                    "external_services",
                    "Connections to outside services, without passwords",
                ),
                take(
                    "external_service_files",
                    "The WSDL and XSD files of SOAP services. The column `files` is Base64 of raw DEFLATE \
                     (RFC 1951, no zlib or gzip header) of a JSON list of [address, text] pairs, first the file \
                     the description starts with. To open it without the program, in Python: \
                     json.loads(zlib.decompress(base64.b64decode(files), -15))",
                )
                .packed("files"),
                take("vm_hosts", "Virtual machines: hosts"),
                take("vm_host_gpus", "Virtual machines: graphics cards of hosts"),
                take("vm_host_grants", "Virtual machines: rights to hosts"),
                take("vm_connectors", "Virtual machines: connections to hosts"),
                take("vm_guests", "Virtual machines"),
                take("vm_guest_members", "Virtual machines: people with access"),
                take("vm_guest_disks", "Virtual machines: disks"),
                take("vm_guest_nics", "Virtual machines: network cards"),
                take("vm_guest_devices", "Virtual machines: devices"),
                take("vm_snapshots", "Virtual machines: snapshots"),
                take("vm_images", "Virtual machines: system images"),
                take("vm_image_locations", "Virtual machines: where images lie"),
                take("vm_networks", "Virtual machines: networks"),
                take("vm_storage_pools", "Virtual machines: storage"),
                take("vm_tags", "Virtual machines: labels"),
                take("vm_instance_settings", "Virtual machines: settings").keyed("key", "value"),
                take(
                    "vm_access_requests",
                    "Virtual machines: requests for access",
                ),
                take(
                    "vm_access_decisions",
                    "Virtual machines: decisions about access",
                ),
                take("vm_jobs", "Virtual machines: work done"),
            ],
        ),
        (
            Group::Flows,
            &[
                take("flows", "Flows, each with its whole definition"),
                take("flow_versions", "Earlier versions of flows"),
                take("flow_model_bindings", "Which model a flow answers for"),
                take("flow_executions", "Runs of flows")
                    .personal(&["execution_log", "result_metadata_json"]),
                take("data_watch_runs", "How much data the flows brought, and what was odd in it"),
                take("flow_invocations", "Runs of flows started by modules")
                    .personal(&["result_toml"]),
                take("agents", "Agents with their instructions"),
                take("agent_runs", "Runs of agents").personal(&["prompt", "result", "run_log"]),
                take("skills", "Skills of agents"),
                take("skill_files", "Files of skills"),
                take("prompts", "Prompts, the version in use"),
                take("prompt_versions", "All versions of prompts"),
                take("scheduled_jobs", "Work planned in time"),
                take("scheduled_runs", "Runs of planned work"),
                take(
                    "bpmn_definitions",
                    "Processes: drafts, each with its whole model",
                ),
                take("bpmn_versions", "Processes: published versions"),
                take("bpmn_instances", "Cases"),
                take("bpmn_scopes", "Cases: subprocesses"),
                take("bpmn_tokens", "Cases: where each one stands"),
                take("bpmn_events", "Cases: what happened, step by step"),
                take("bpmn_user_tasks", "Tasks of people"),
                take("bpmn_task_people", "Tasks: who decides, and the answers"),
                take("bpmn_task_work", "Tasks: deadlines"),
                take("bpmn_task_log", "Tasks: history"),
                take("bpmn_jobs", "Cases: automatic steps"),
                take("bpmn_service_invocations", "Cases: calls of services"),
                take("bpmn_agent_completions", "Cases: results of agents"),
                take("bpmn_verification_completions", "Cases: results of checks"),
                take(
                    "bpmn_activity_io_witnesses",
                    "Cases: data that went in and out of a step",
                ),
                take("bpmn_repetition_groups", "Cases: repeated steps"),
                take("bpmn_repetition_occurrences", "Cases: single repetitions"),
                take("bpmn_calls", "Cases started by other cases"),
                take(
                    "bpmn_call_pins",
                    "Processes called by a process, with their version",
                ),
                take("bpmn_incidents", "Cases: errors"),
                take("bpmn_messages", "Messages sent to cases"),
                take("bpmn_signal_emissions", "Signals sent by cases"),
                take("bpmn_signal_receipts", "Signals received by cases"),
                take("bpmn_event_subscriptions", "What cases wait for"),
                take("bpmn_event_races", "Cases: first of many events"),
                take("bpmn_timers", "Timers of processes and cases"),
                take(
                    "app_form_bindings",
                    "Forms of modules and the processes they start",
                ),
                take("app_form_records", "Filled forms"),
                take("app_form_comments", "Comments on forms"),
                take("app_form_files", "Files added to forms, listed by checksum"),
                take("app_form_log", "History of forms"),
            ],
        ),
        (
            Group::Log,
            &[
                take(
                    "audit_log",
                    "Audit log. Each row carries the hash of the row before it",
                )
                .csv(),
                take("alias_calls", "Calls of models by name").csv(),
                take("frame_pickup_log", "Who read which camera image").csv(),
                take("model_alias_changes", "Changes of model names"),
                take("model_visibility_changes", "Changes of who sees a model"),
                take("model_metrics_rollup", "Use of models by hour"),
                take("token_usage_daily", "Use of models by day and person").csv(),
                take(
                    "knowledge_extraction_usage",
                    "Use of the knowledge graph by day",
                )
                .csv(),
                take("sla_samples", "Load of services over time"),
                take("sla_breaches", "Exceeded limits of services").csv(),
                take("system_alerts", "What went wrong on this server, and when").csv(),
            ],
        ),
        (
            Group::Messages,
            &[
                take("bus_topics", "Topics").csv(),
                take("bus_schema_subjects", "Shapes of messages: names"),
                take("bus_schema_versions", "Shapes of messages: versions"),
                take(
                    "bus_field_policies",
                    "Who may read which field of a message",
                ),
                take(
                    "bus_bridges",
                    "Connections to other message systems, without passwords",
                ),
                take("bus_org_quotas", "Limits of an organization"),
            ],
        ),
        (
            Group::Projects,
            &[
                take("code_workspaces", "Code workspaces").without(&["secret_ref"]),
                take("code_workspace_members", "Code workspaces: people"),
                take(
                    "code_workspace_project_links",
                    "Code workspaces: linked projects",
                ),
                take(
                    "code_workspace_allowlist",
                    "Code workspaces: what is allowed",
                ),
                take(
                    "code_workspace_creator_grants",
                    "Who may create a code workspace",
                ),
            ],
        ),
        (
            Group::Documents,
            &[
                take("document_purposes", "Kinds of generated documents"),
                take("document_templates", "Templates of documents"),
                take("document_brand_kits", "Look of documents"),
                take("document_files", "Files of templates, listed by checksum"),
                take("generated_documents", "Generated documents").csv(),
                take("legal_documents", "Generated legal documents").without(&["signed_url_ref"]),
                take(
                    "addon_vector_namespaces",
                    "Search collections: size and measure",
                ),
            ],
        ),
        (
            Group::Media,
            &[
                take("cameras", "Cameras, without sign-in data")
                    .without(&["credentials_encrypted"]),
                take("camera_grants", "Which module sees which camera"),
                take("camera_cv_pipelines", "How camera images are recognized"),
                take("recordings", "Recordings and images from cameras"),
                take("meeting_sessions", "Meetings").without(&["bot_secret_key_hex"]),
                take("meeting_note_attendees", "Meetings: invited people"),
                take("meeting_transcripts", "Meetings: what was said"),
                take("meeting_summaries", "Meetings: summaries"),
                take("meeting_action_items", "Meetings: things to do"),
                take("meeting_settings", "Meetings: settings of people").keyed("key", "value"),
                take(
                    "teams_bot_wake_words",
                    "Meetings: words that call the assistant",
                ),
                take("map_sites", "Maps: places"),
                take("map_scenes", "Maps: scenes"),
                take("map_chunks", "Maps: parts of scenes, listed by checksum"),
                take("map_device_sessions", "Maps: passes of devices"),
                take("map_device_placements", "Maps: where devices stand"),
            ],
        ),
        (
            Group::Files,
            &[
                take("s3_buckets", "Buckets with their settings"),
                take(
                    "s3_access_keys",
                    "Access keys: name, owner and scope, without the key",
                ),
                take("tables_collections", "Collections of tables").csv(),
            ],
        ),
        (
            Group::Addons,
            &[
                take("addons", "Installed modules"),
                take("addon_config", "Settings of modules").keyed("key", "value"),
                take("addon_state", "What modules remember for an organization")
                    .keyed("state_key", "value"),
                take("addon_storage", "Small data kept by modules")
                    .keyed("storage_key", "storage_value"),
                take("addon_instances", "Copies of modules"),
                take("addon_service_orgs", "Organizations a module works for"),
                take("addon_resource_limits", "Limits of modules"),
                take("addon_network_config", "Network access of modules"),
                take("addon_network_rules", "Addresses modules may reach"),
                take("addon_oauth_providers", "Outside sign-ins used by modules"),
                take(
                    "addon_oauth_config",
                    "Settings of those sign-ins, without secrets",
                )
                .without(&["client_secret_encrypted"]),
                take("addon_uses_alias", "Models modules asked for, by name"),
                take("addon_uses_model", "Models modules asked for"),
                take("policy_claims", "Statements modules made about data"),
                take("policy_claim_signatures", "Who signed those statements"),
            ],
        ),
        (
            Group::Models,
            &[
                take("model_registry", "Models served").csv(),
                take(
                    "model_events",
                    "History of models: trained, tested, put to use",
                ),
                take("model_aliases", "Names under which models are called"),
                take("model_alias_owners", "Owners of those names"),
                take("model_alias_consumers", "Modules that may use those names"),
                take("model_alias_visibility", "Who sees those names"),
                take("model_consumers", "Modules that may use a model"),
                take("model_visibility", "Who sees a model"),
                take("model_pricing", "Prices of models").csv(),
                take("token_quota", "Limits of use").csv(),
                take("vision_models", "Models that recognize images"),
                take(
                    "provider_accounts",
                    "Accounts at model providers, without sign-in data",
                ),
                take("provider_account_grants", "Who may use those accounts"),
            ],
        ),
    ],
    private: &[
        private(
            "conversation_messages",
            Some("owner"),
            "Conversations with models",
        ),
        private(
            "conversation_turns",
            Some("owner"),
            "Conversations with models: turns",
        ),
        private(
            "tables_saved_queries",
            Some("user_id"),
            "Questions about tables that people saved",
        ),
        private("voice_profiles", None, "Voices of people"),
        private("voice_profile_samples", None, "Voices of people: samples"),
        private(
            "voice_temp_speakers",
            None,
            "Voices from meetings not matched to a person",
        ),
    ],
    left: &[
        leave(
            Why::Secret,
            &[
                "addon_secrets",
                "bus_bridge_secrets",
                "bus_field_hash_keys",
                "external_service_secrets",
                "provider_account_credentials",
                "s3_access_key_secrets",
                "s3_instance_keys",
                "user_identity_keys",
                "vm_connector_secret_grants",
            ],
        ),
        leave(
            Why::DataProtection,
            &[
                "compliance_activity_assets",
                "compliance_ai_events",
                "compliance_ai_payloads",
                "compliance_ai_policy_decisions",
                "compliance_ai_sources",
                "compliance_ai_tool_calls",
                "compliance_breach_assets",
                "compliance_breach_incidents",
                "compliance_changes",
                "compliance_consent_records",
                "compliance_data_subject_links",
                "compliance_data_subjects",
                "compliance_documents",
                "compliance_dpia_records",
                "compliance_dsar_exports",
                "compliance_dsar_requests",
                "compliance_export_log",
                "compliance_legal_holds",
                "compliance_processing_activities",
                "compliance_record_history",
                "data_indexed_chunks",
                "ml_forward_receipts",
                "ml_job_attempts",
                "ml_job_inputs",
                "ml_job_operations",
                "ml_job_privacy_history",
                "ml_jobs",
            ],
        ),
        leave(
            Why::Program,
            &[
                "addon_declared_permissions",
                "addon_packages",
                "addon_permission_catalog",
                "addon_tools",
                "addon_wasm",
                "flow_node_templates",
            ],
        ),
        leave(
            Why::Server,
            &[
                "agent_runtime_engines",
                "agent_runtime_nodes",
                "bus_partition_assignments",
                "cluster_deployment_members",
                "cluster_deployments",
                "cluster_members",
                "clusters",
                "deployments",
                "meeting_port_allocations",
                "mesh_topology",
                "peer_hints",
                "peer_persisted",
                "pending_pairings",
                "provider_account_node_state",
                "revoked_nodes",
                "s3_host_announcements",
                "sync_exclusions",
                "sync_nodes",
                "sync_policies",
                "trusted_nodes",
                "trusted_publishers",
            ],
        ),
        leave(
            Why::Working,
            &[
                "__tentaflow_blob_sync_captures",
                "__tentaflow_core_sync_captures",
                "__tentaflow_kv_sync_captures",
                "_migrations",
                "addon_idempotency",
                "addon_idempotency_floor",
                "addon_migrations_applied",
                "agent_mailbox",
                "app_form_outbox",
                "bpmn_call_dependencies",
                "bpmn_commands",
                "bpmn_gateway_receipts",
                "bpmn_incident_notices",
                "bpmn_result_recovery",
                "bpmn_task_notices",
                "bus_schema_subject_tombstones",
                "bus_topic_erasures",
                "bus_topic_tombstones",
                "core_resource_versions",
                "external_waits",
                "gate_check_cache",
                "login_sessions",
                "meeting_note_exports",
                "oauth_pending_states",
                "org_erasure_databases",
                "org_erasures",
                "provider_account_sessions",
                "s3_bucket_contenders",
                "s3_deleted_keys",
                "s3_outbox_audits",
                "s3_pending_key_purges",
                "s3_removed_instance_purges",
                "s3_removed_instances",
                "session_assertion_jti",
                "skill_curator_snapshot_rows",
                "skill_curator_snapshots",
                "soap_login_nonces",
                "mail_outbox",
                "mail_outbox_files",
                "system_alert_letters",
                "system_alert_watch",
                "token_lease",
            ],
        ),
    ],
};
