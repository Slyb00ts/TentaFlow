// ===== File: services/takeout/tables/apps.rs - what the takeout does with every table of the databases beside the main one =====

use super::{leave, private, take, Database, Group, Why};

pub(super) const PROJECTS: Database = Database {
    file: "projects.db",
    taken: &[(
        Group::Projects,
        &[
            take("projects", "Projects").csv(),
            take("project_members", "People in projects").csv(),
            take("project_functions", "Roles in projects with their rights"),
            take(
                "project_member_functions",
                "Who has which role in a project",
            )
            .csv(),
            take(
                "project_lifecycle_events",
                "Opened, closed and reopened projects",
            ),
            take("project_creator_grants", "Who may create projects"),
            take(
                "project_ml_grants",
                "Access to model training through a project",
            ),
            take("task_key_aliases", "Earlier numbers of moved tasks"),
            take("task_link_aliases", "Links of moved tasks"),
            take("task_event_aliases", "History of moved tasks"),
            take(
                "task_relation_routes",
                "Links between tasks of different projects",
            ),
        ],
    )],
    private: &[
        private(
            "project_chats",
            Some("user_id"),
            "Conversations in projects",
        ),
        private("notifications", Some("user_id"), "Notifications of people"),
    ],
    left: &[
        leave(
            Why::Rebuilt,
            &[
                "service_clock_hints",
                "task_index",
                "task_index_cursor",
                "task_locations",
                "task_type_names",
            ],
        ),
        leave(
            Why::Working,
            &[
                "project_admissions",
                "project_import_journal",
                "project_import_reservations",
                "project_prefix_reservations",
                "project_schedule_hints",
                "project_studio_schema_version",
                "task_relation_admissions",
                "task_relation_deletions",
                "task_transfer_event_map",
                "task_transfer_fences",
                "task_transfer_journal",
                "task_type_catalogue_cursor",
            ],
        ),
    ],
};

/// One file for every project.
pub(super) const PROJECT: Database = Database {
    file: "project.db",
    taken: &[(
        Group::Projects,
        &[
            take("tasks", "Tasks").csv(),
            take("task_types", "Kinds of tasks").csv(),
            take("task_comments", "Comments on tasks").csv(),
            take("task_links", "Links between tasks").csv(),
            take("task_events", "History of tasks"),
            take("service_reports", "Service reports, with their deadlines").csv(),
            take(
                "service_report_entries",
                "Service reports: what was written",
            )
            .csv(),
            take(
                "service_report_marks",
                "Service reports: kept and missed deadlines",
            )
            .csv(),
            take(
                "service_settings_changes",
                "Service reports: changes of settings",
            ),
            take("settings", "Settings of the project").keyed("key", "value"),
            take("sources", "Sources of knowledge, without passwords").without(&["secret_enc"]),
            take("source_files", "Files of the sources, listed by checksum").csv(),
            take("file_summaries", "Summaries of files"),
            take("test_cases", "Test cases").csv(),
            take("test_case_versions", "Earlier versions of test cases"),
            take("test_suites", "Test suites").csv(),
            take("suite_cases", "Which case belongs to which suite").csv(),
            take("tags", "Labels").csv(),
            take("case_tags", "Labels of test cases").csv(),
            take("test_runs", "Test runs").csv(),
            take("test_run_items", "Results of test cases").csv(),
            take("test_run_steps", "Results of steps").csv(),
            take("run_artifacts", "Files made by test runs"),
            take("auto_run_meta", "Automatic test runs"),
            take("environments", "Test environments, without passwords").without(&["secret_enc"]),
            take("build_profiles", "How the code is built"),
            take("generation_runs", "Generated test cases: runs"),
            take(
                "generation_run_sources",
                "Generated test cases: from which text",
            ),
            take("schedules", "Test runs planned in time"),
            take("schedule_runs", "Test runs started by plan"),
            take("ml_links", "Linked model training"),
            take("activity_log", "What happened in the project").csv(),
            take("tg_documents", "Knowledge graph: documents"),
            take(
                "tg_passages",
                "Knowledge graph: parts of documents with their vectors",
            ),
            take("tg_entities", "Knowledge graph: names with their vectors"),
            take("tg_facts", "Knowledge graph: facts with their vectors"),
            take(
                "tg_fact_passages",
                "Knowledge graph: where a fact comes from",
            ),
            take(
                "tg_passage_entities",
                "Knowledge graph: names in a part of a document",
            ),
            take("tg_synonyms", "Knowledge graph: names that mean the same"),
        ],
    )],
    private: &[],
    left: &[leave(
        Why::Working,
        &[
            "ingest_jobs",
            "project_schema_version",
            "task_index_outbox",
            "task_type_catalogue_revision",
            "tg_meta",
            "tg_openie_cache",
        ],
    )],
};

pub(super) const EVENTS: Database = Database {
    file: "events.db",
    taken: &[(
        Group::Log,
        &[
            take("run_events", "Steps of every run of a flow or an agent")
                .personal(&["payload_json"]),
        ],
    )],
    private: &[],
    left: &[leave(
        Why::Working,
        &[
            "addon_audit_outbox",
            "audit_outbox",
            "events_schema_version",
        ],
    )],
};

pub(super) const ML_STUDIO: Database = Database {
    file: "ml_studio.db",
    taken: &[(
        Group::Models,
        &[
            take("projects", "Training projects").csv(),
            take("project_members", "People in training projects").csv(),
            take("resource_grants", "Rights to servers and models"),
            take("datasets", "Data sets"),
            take("dataset_releases", "Approvals of data sets"),
            take("annotations", "Marked images and texts"),
            take("lookup_dicts", "Dictionaries of data sets"),
            take("schemas", "Descriptions of data"),
            take("models", "Trained models"),
            take("training_runs", "Trainings"),
            take("metrics_history", "Measurements during trainings").csv(),
            take("service_models", "Models used for training"),
            take("speech_samples", "Speech samples with their texts"),
            take("speech_changes", "Corrections of speech samples"),
            take("speech_run_samples", "Which samples a training used"),
        ],
    )],
    private: &[],
    left: &[leave(
        Why::Working,
        &["ml_studio_schema_version", "speech_capture"],
    )],
};

pub(super) const TRAFFIC: Database = Database {
    file: "traffic-stats.db",
    taken: &[(
        Group::Log,
        &[
            take("traffic_hour", "Traffic by hour"),
            take("traffic_minute", "Traffic by minute"),
        ],
    )],
    private: &[],
    left: &[leave(
        Why::Working,
        &[
            "app_schema_version",
            "traffic_stats_meta",
            "traffic_stats_ship",
        ],
    )],
};

pub(super) const REQUESTS: Database = Database {
    file: "api-requests.db",
    taken: &[(
        Group::Log,
        &[take("api_requests", "Requests from other programs").csv()],
    )],
    private: &[],
    left: &[leave(Why::Working, &["numbers"])],
};

pub(super) const S3_LOG: Database = Database {
    file: "access_log.db",
    taken: &[(
        Group::Log,
        &[
            take("records", "Reads and writes of files").csv(),
            take(
                "batches",
                "Seals of those records: each carries the hash of the one before",
            ),
            take("anchor", "The last seal"),
        ],
    )],
    private: &[],
    left: &[leave(Why::Working, &["archive_state"])],
};

pub(super) const TABLES: Database = Database {
    file: "queries.db",
    taken: &[(
        Group::Log,
        &[take(
            "queries",
            "Questions asked about tables, without the answers",
        )
        .csv()],
    )],
    private: &[],
    left: &[],
};

/// One file for every connection to another message system that keeps a journal.
pub(super) const BUS_JOURNAL: Database = Database {
    file: "bus-log",
    taken: &[(
        Group::Messages,
        &[take("message_log", "Messages that passed through a connection").without(&["key_hash"])],
    )],
    private: &[],
    left: &[leave(Why::Working, &["schema_version"])],
};

pub(super) const TENTABUS: Database = Database {
    file: "tentabus.db",
    taken: &[(
        Group::Messages,
        &[
            take("bus_groups", "Readers of topics").csv(),
            take("bus_lag_samples", "How far readers were behind"),
            take(
                "bus_dlq_samples",
                "How many messages could not be delivered",
            ),
            take("bus_bridge_state", "State of connections to other systems"),
            take(
                "bus_bridge_samples",
                "Traffic of connections to other systems",
            ),
        ],
    )],
    private: &[],
    left: &[leave(Why::Working, &["app_schema_version"])],
};

pub(super) const TENTANAS: Database = Database {
    file: "tentanas.db",
    taken: &[(
        Group::Setup,
        &[
            take("nas_settings", "Disks and shares: settings").keyed("key", "value"),
            take("nas_shares", "Shares").csv(),
            take("nas_share_users", "Users of shares, without passwords").csv(),
            take("nas_share_grants", "Rights to shares").csv(),
            take(
                "nas_targets",
                "Disks lent over the network, without passwords",
            )
            .without(&["auth_secret", "auth_mutual_secret"]),
            take("nas_target_initiators", "Who may use those disks"),
            take("nas_disks", "Disks").csv(),
            take("nas_elastic_arrays", "Arrays of disks"),
            take("nas_elastic_disks", "Disks of arrays"),
            take("nas_elastic_schedules", "Work of arrays planned in time"),
            take("nas_elastic_mover_settings", "How arrays move files"),
            take("nas_elastic_folder_cache", "Folders kept on fast disks"),
            take("nas_snapshot_schedules", "Snapshots planned in time"),
            take("nas_snapshot_protection", "Protected snapshots"),
            take("nas_scrub_schedules", "Checks of disks planned in time"),
            take("nas_trim_schedules", "Cleaning of disks planned in time"),
            take(
                "nas_pending_approvals",
                "Requests that needed a second person",
            ),
            take("nas_alerts", "Warnings about disks").csv(),
            take("nas_jobs", "Work done on disks"),
            take("nas_access_events", "Who opened which file on a share").csv(),
        ],
    )],
    private: &[],
    left: &[
        leave(
            Why::Server,
            &[
                "nas_disk_hourly",
                "nas_disk_samples",
                "nas_environment",
                "nas_known_pools",
                "nas_pool_samples",
            ],
        ),
        leave(
            Why::Working,
            &[
                "app_schema_version",
                "nas_elastic_disk_aliases",
                "nas_elastic_operations",
                "nas_forward_cursors",
                "nas_job_disks",
                "nas_target_initiator_seen",
            ],
        ),
    ],
};

pub(super) const TENTAVM: Database = Database {
    file: "tentavm.db",
    taken: &[(
        Group::Setup,
        &[
            take("vm_guest_events", "Virtual machines: what happened"),
            take("vm_job_logs", "Virtual machines: log of work"),
            take(
                "vm_host_settings",
                "Virtual machines: settings of this host",
            )
            .keyed("key", "value"),
        ],
    )],
    private: &[],
    left: &[
        leave(
            Why::Secret,
            &[
                "vm_connector_recipients",
                "vm_connector_secrets",
                "vm_provisioning_inputs",
            ],
        ),
        leave(
            Why::Working,
            &[
                "app_schema_version",
                "vm_probe_cache",
                "vm_runtime_map",
                "vm_saga_steps",
            ],
        ),
    ],
};

/// A project here belongs to one person and the console shows it to nobody
/// else until that person shares it.
pub(super) const TENTAQUANT: Database = Database {
    file: "tentaquant.db",
    taken: &[(
        Group::Models,
        &[take("settings", "Quantum computing: settings").keyed("key", "value_json")],
    )],
    private: &[
        private(
            "projects",
            Some("owner_user_id"),
            "Quantum computing: projects",
        ),
        private(
            "project_shares",
            Some("user_id"),
            "Quantum computing: shared projects",
        ),
        private("files", None, "Quantum computing: files"),
        private("notebooks", None, "Quantum computing: notebooks"),
        private(
            "notebook_versions",
            None,
            "Quantum computing: versions of notebooks",
        ),
        private("cell_outputs", None, "Quantum computing: results"),
        private("runs", Some("user_id"), "Quantum computing: runs"),
        private(
            "kata_progress",
            Some("user_id"),
            "Quantum computing: exercises",
        ),
        private(
            "user_settings",
            Some("user_id"),
            "Quantum computing: settings of people",
        ),
    ],
    left: &[leave(Why::Working, &["app_schema_version"])],
};

pub(super) const BENCHMARK: Database = Database {
    file: "benchmark.db",
    taken: &[(
        Group::Models,
        &[
            take("benchmarks", "Speed tests of models"),
            take("benchmark_targets", "Tested models, without keys").without(&["api_key_enc"]),
            take("benchmark_runs", "Runs of speed tests"),
            take("benchmark_results", "Results of speed tests").csv(),
        ],
    )],
    private: &[],
    left: &[leave(Why::Working, &["app_schema_version"])],
};

/// Belongs to one workspace. A session is seen only by the person who runs it.
pub(super) const WORKSPACE: Database = Database {
    file: "workspace.db",
    taken: &[],
    private: &[
        private("sessions", Some("user_id"), "Code sessions"),
        private(
            "session_events",
            None,
            "Code sessions: conversation and steps",
        ),
        private("session_tasks", None, "Code sessions: plan"),
        private("session_runs", None, "Code sessions: runs of agents"),
        private("session_operations", None, "Code sessions: operations"),
        private("session_grants", None, "Code sessions: what was allowed"),
        private("approvals", None, "Code sessions: questions and answers"),
        private("patch_sets", None, "Code sessions: changes"),
        private("patch_files", None, "Code sessions: changed files"),
        private("patch_hunks", None, "Code sessions: changed lines"),
        private(
            "artifacts",
            None,
            "Code sessions: files, listed by checksum",
        ),
    ],
    left: &[
        leave(Why::Rebuilt, &["index_files", "index_state"]),
        leave(
            Why::Working,
            &[
                "audit_outbox",
                "cli_instances",
                "sandboxes",
                "workspace_reservation",
                "workspace_schema_version",
                "worktrees",
            ],
        ),
    ],
};

pub(super) const CODE_STUDIO: Database = Database {
    file: "code_studio.db",
    taken: &[],
    private: &[],
    left: &[
        leave(Why::Secret, &["code_workspace_secrets"]),
        leave(
            Why::Working,
            &["app_schema_version", "code_workspace_saga_steps"],
        ),
    ],
};
