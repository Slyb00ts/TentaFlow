// =============================================================================
// File: auth/ready_roles.rs - the roles an administrator picks when they add a
//       person: administrator, analyst, researcher, biobank operator, auditor
//
// A role is not a mechanism of its own. It is a group with a fixed number, whose
// entries are the ones every group has (modules, models, topics, buckets), and
// the account and organization role that go with it. Picking a role writes those
// three in one transaction (`db::repository::ready_roles`), and whoever asks
// about a right asks the same tables as before.
//
// What a role may do in a module stands in the manifest of the module
// (`roles = ["analyst"]` of a permission), so a module installed later brings it
// along. An administrator changes it like any entry of a group.
// =============================================================================

use crate::db::repository::resource_permissions::EVERY;
use crate::db::seed::DEFAULT_CHAT_FLOW_ID;

/// The groups of the roles; one number on every node.
pub const ANALYST_GROUP: &str = "00000000-0000-4000-8000-000000000011";
pub const RESEARCHER_GROUP: &str = "00000000-0000-4000-8000-000000000012";
pub const BIOBANK_OPERATOR_GROUP: &str = "00000000-0000-4000-8000-000000000013";
pub const AUDITOR_GROUP: &str = "00000000-0000-4000-8000-000000000014";

/// The people who keep what everybody could do before the rights were closed
/// (`db::repository::previous_access`).
pub const PREVIOUS_ACCESS_GROUP: &str = "00000000-0000-4000-8000-000000000002";

/// The organization role of an account nobody picked a role for: it belongs to
/// the organization and may do nothing there.
pub const NO_ROLE: &str = "role-member";

/// Rights of the organization role that open what otherwise only an
/// administrator reads. None of them changes anything.
pub mod right {
    /// The audit log.
    pub const AUDIT_READ: &str = "audit.read";
    /// Accounts, groups and who may do what.
    pub const IAM_READ: &str = "iam.read";
    /// Settings of the node, nodes, services, pairings, registries, containers;
    /// every flow, agent, alias and model by name. Secrets are masked.
    pub const SYSTEM_READ: &str = "system.read";
    /// Every model with its versions and the history of operations on it.
    pub const MODEL_REGISTRY_READ: &str = "models.registry.read";
}

pub struct ReadyRole {
    /// What the protocol and the audit log call it.
    pub key: &'static str,
    /// The group whose entries are its rights. An administrator has none: they
    /// may do everything without an entry.
    pub group: Option<Group>,
    /// `user_accounts.role`.
    pub account_role: &'static str,
    pub org_role: OrgRole,
}

pub struct Group {
    pub id: &'static str,
    /// As stored; a screen says it in the language of the reader.
    pub name: &'static str,
    pub description: &'static str,
    /// What the role may use from the start: a kind of resource and an id,
    /// [`EVERY`] for every one of the kind.
    pub opens: &'static [(&'static str, &'static str)],
}

pub struct OrgRole {
    pub id: &'static str,
    pub name: &'static str,
    pub permissions: &'static [&'static str],
}

pub const ADMINISTRATOR: ReadyRole = ReadyRole {
    key: "administrator",
    group: None,
    account_role: "admin",
    org_role: OrgRole {
        id: "role-org-admin",
        name: "org_admin",
        permissions: &[],
    },
};

const ANALYST: ReadyRole = ReadyRole {
    key: "analyst",
    group: Some(Group {
        id: ANALYST_GROUP,
        name: "Analityk",
        description: "Rozmawia z modelami, buduje i uruchamia przepływy, trenuje modele i widzi \
             statystyki. Odczytuje wskazane buckety S3 i topiki.",
        opens: &[("model", EVERY), ("alias", EVERY), ("flow", EVERY)],
    }),
    // ML Studio and the flow builder are for power users.
    account_role: "power_user",
    org_role: OrgRole {
        id: "role-analyst",
        name: "analyst",
        permissions: &[
            "org.read",
            "document.read",
            "document.write",
            "events.read",
            "flow.invoke",
            "gate.check",
            "metrics.read",
            "policy.read",
            "service.call",
            "service.read",
            "sql.read",
            "tokens.read",
            "vector.read",
        ],
    },
};

const RESEARCHER: ReadyRole = ReadyRole {
    key: "researcher",
    group: Some(Group {
        id: RESEARCHER_GROUP,
        name: "Badacz",
        description: "Rozmawia z modelami, prowadzi projekty badawcze, trenuje modele i uruchamia \
             obliczenia kwantowe. Odczytuje wskazane buckety S3.",
        // "Chat" answers through this flow.
        opens: &[
            ("model", EVERY),
            ("alias", EVERY),
            ("flow", DEFAULT_CHAT_FLOW_ID),
        ],
    }),
    account_role: "power_user",
    org_role: OrgRole {
        id: "role-researcher",
        name: "researcher",
        permissions: &[
            "org.read",
            "document.read",
            "document.write",
            "events.read",
            "flow.invoke",
            "gate.check",
            "policy.read",
            "service.call",
            "service.read",
            "sql.read",
            "vector.read",
        ],
    },
};

const BIOBANK_OPERATOR: ReadyRole = ReadyRole {
    key: "biobank_operator",
    group: Some(Group {
        id: BIOBANK_OPERATOR_GROUP,
        name: "Operator biobanku",
        description: "Odczytuje i zapisuje pliki we wskazanych bucketach S3 i czyta wskazane \
             topiki. Bez modeli i trenowania.",
        opens: &[],
    }),
    account_role: "user",
    org_role: OrgRole {
        id: "role-biobank-operator",
        name: "biobank_operator",
        permissions: &["org.read", "events.read"],
    },
};

const AUDITOR: ReadyRole = ReadyRole {
    key: "auditor",
    group: Some(Group {
        id: AUDITOR_GROUP,
        name: "Audytor",
        description: "Czyta dziennik, uprawnienia i ustawienia. Niczego nie zmienia i nie widzi \
             treści danych.",
        opens: &[],
    }),
    account_role: "user",
    org_role: OrgRole {
        id: "role-auditor",
        name: "auditor",
        permissions: &[
            "org.read",
            right::AUDIT_READ,
            right::IAM_READ,
            right::SYSTEM_READ,
            right::MODEL_REGISTRY_READ,
        ],
    },
};

pub static ALL: [ReadyRole; 5] = [
    ADMINISTRATOR,
    ANALYST,
    RESEARCHER,
    BIOBANK_OPERATOR,
    AUDITOR,
];

pub fn by_key(key: &str) -> Option<&'static ReadyRole> {
    ALL.iter().find(|role| role.key == key)
}

/// The role whose group this is.
pub fn by_group(group_id: &str) -> Option<&'static ReadyRole> {
    ALL.iter().find(|role| {
        role.group
            .as_ref()
            .is_some_and(|group| group.id == group_id)
    })
}

/// The ready role of an account: an administrator by the account, anybody else
/// by the group.
pub fn of(account_role: &str, is_admin: bool, group_ids: &[String]) -> Option<&'static ReadyRole> {
    if is_admin || account_role == ADMINISTRATOR.account_role {
        return Some(&ADMINISTRATOR);
    }
    group_ids.iter().find_map(|id| by_group(id))
}

/// Whether the product brings this group. A screen says its name and its
/// description in the language of the reader (`www/js/lib/ready-roles.js`), so
/// they do not change.
pub fn is_built_in(group_id: &str) -> bool {
    group_id == PREVIOUS_ACCESS_GROUP || by_group(group_id).is_some()
}

/// The groups of the roles, with the role each belongs to.
pub fn groups() -> impl Iterator<Item = (&'static ReadyRole, &'static Group)> {
    ALL.iter()
        .filter_map(|role| role.group.as_ref().map(|group| (role, group)))
}

/// The roles a module may give a permission to: the ones with a group, but the
/// auditor, who is kept out of every module.
pub fn a_module_may_name(key: &str) -> bool {
    by_key(key).is_some_and(|role| {
        role.group
            .as_ref()
            .is_some_and(|group| group.id != AUDITOR_GROUP)
    })
}
