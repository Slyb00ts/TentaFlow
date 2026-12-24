// =============================================================================
// File: dispatch/ready_roles_tests.rs - what picking a ready role gives a person,
//       through the requests the console sends
// =============================================================================

use std::sync::Arc;

use tentaflow_protocol::model_register::Payload as Register;
use tentaflow_protocol::{
    AddonUiPayload, AuditLogFilters, AuditLogListRequest, ExternalServiceForm,
    ExternalServiceLogin, ExternalServicePayload as S, ExternalServiceSecret, IamPayload as P,
    MessageBody, PromptsPayload, ProtocolErrorCode, SchedulerJobUpsertRequest,
    SchedulerJobsListRequest, SchedulerPayload as C, SchedulerRunsListRequest, SessionAuth,
    SubjectRights, UserInfo,
};

use super::app_gate::test_support::{
    install_app, install_app_instance_with_manifest, set_permission,
};
use super::{admit, dispatch, test_handler_context, AppState, HandlerContext};
use crate::auth::ready_roles::{ANALYST_GROUP, AUDITOR_GROUP, PREVIOUS_ACCESS_GROUP};
use crate::db::models::FlowParams;
use crate::db::repository::{self, resource_permissions as entries};
use crate::scheduler::store as schedules;
use crate::services::rbac::middleware::SessionOrgContext;

struct Node {
    state: Arc<AppState>,
    admin: String,
}

impl Node {
    fn new() -> Self {
        let state = AppState::for_test();
        let admin = repository::list_user_accounts(&state.db).unwrap();
        let admin = admin.into_iter().find(|u| u.is_admin).unwrap().id;
        let node = Self { state, admin };
        node.may_work(&node.admin);
        node
    }

    /// The account has chosen its own password.
    fn may_work(&self, id: &str) {
        let sql = "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1";
        self.state.db.write().unwrap().execute(sql, [id]).unwrap();
    }

    /// An open connection of a person, signed in as `role`.
    fn connection(&self, user_id: &str, role: &str) -> HandlerContext {
        let mut ctx = test_handler_context(self.state.clone(), None, None);
        ctx.session = SessionAuth::UserSession {
            user_id: uuid::Uuid::parse_str(user_id).unwrap().into_bytes(),
            role: Some(role.into()),
        };
        ctx
    }

    /// One request on the connection, let in the way a connection lets it in.
    async fn on(&self, ctx: &mut HandlerContext, body: MessageBody) -> MessageBody {
        let SessionAuth::UserSession { user_id, .. } = &ctx.session else {
            panic!("nobody is signed in");
        };
        let id = uuid::Uuid::from_bytes(*user_id).to_string();
        let org = SessionOrgContext::of_user(self.state.db.clone(), id).current();
        ctx.org_context = org.map(|org| (*org).clone());
        match admit(&body, ctx) {
            Ok(()) => dispatch(&body, ctx).await.0,
            Err(error) => MessageBody::Error(error),
        }
    }

    async fn ask(&self, user_id: &str, body: MessageBody) -> MessageBody {
        self.on(&mut self.connection(user_id, "user"), body).await
    }

    async fn iam(&self, user_id: &str, request: P) -> Result<P, (ProtocolErrorCode, String)> {
        match self.ask(user_id, MessageBody::IamBody(request)).await {
            MessageBody::IamBody(answer) => Ok(answer),
            MessageBody::Error(e) => {
                let why = e.reason.map(|r| r.code).unwrap_or(e.message);
                Err((e.code, why))
            }
            other => panic!("{other:?}"),
        }
    }

    async fn prompts(
        &self,
        user_id: &str,
        request: PromptsPayload,
    ) -> Result<PromptsPayload, ProtocolErrorCode> {
        match self.ask(user_id, MessageBody::PromptsBody(request)).await {
            MessageBody::PromptsBody(answer) => Ok(answer),
            MessageBody::Error(e) => Err(e.code),
            other => panic!("{other:?}"),
        }
    }

    async fn by_admin(&self, request: P) -> Result<P, String> {
        let answer = self.iam(&self.admin, request).await;
        answer.map_err(|(_, why)| why)
    }

    async fn person(&self, name: &str, role: &str) -> String {
        let created = self.by_admin(new_person(name, role, &[])).await.unwrap();
        let P::ResCreateUser { user_id } = created else {
            panic!("{created:?}");
        };
        self.may_work(&user_id);
        user_id
    }

    async fn give(&self, user: &UserInfo, role: &str, is_active: bool) -> Result<P, String> {
        self.by_admin(P::ReqUpdateUser {
            user_id: user.id.clone(),
            display_name: user.display_name.clone(),
            email: user.email.clone(),
            is_active,
            role: role.into(),
        })
        .await
    }

    async fn info(&self, user_id: &str) -> UserInfo {
        let request = P::ReqGetUser {
            user_id: user_id.into(),
        };
        match self.by_admin(request).await.unwrap() {
            P::ResGetUser { user } => user,
            other => panic!("{other:?}"),
        }
    }

    async fn rights(&self, subject_type: &str, subject_id: &str) -> SubjectRights {
        let request = P::ReqSubjectRights {
            subject_type: subject_type.into(),
            subject_id: subject_id.into(),
        };
        match self.by_admin(request).await.unwrap() {
            P::ResSubjectRights { rights } => rights,
            other => panic!("{other:?}"),
        }
    }

    fn flow(&self, name: &str, author: Option<&str>) -> String {
        let flow = FlowParams {
            name,
            description: None,
            is_default: false,
            service_type: None,
            flow_json: "{}",
            status: "active",
            published_model_name: None,
            actor_user_id: author,
        };
        repository::create_flow(&self.state.db, &flow).unwrap()
    }

    fn may_use_model(&self, user_id: &str) -> bool {
        let conn = self.state.db.read().unwrap();
        crate::auth::acl::may_use_model(&conn, user_id, "bielik").unwrap()
    }

    fn module_opens(&self, module: &str, user_id: &str, right: &str) -> bool {
        let checker = self.state.permission_checker.as_ref().unwrap();
        checker.refresh_all();
        checker.check(module, user_id, right, None).is_granted()
    }
}

fn new_person(name: &str, role: &str, groups: &[&str]) -> P {
    P::ReqCreateUser {
        username: name.into(),
        password: "poprawne-haslo-2026".into(),
        display_name: name.into(),
        email: String::new(),
        role: role.into(),
        group_ids: groups.iter().map(|id| id.to_string()).collect(),
        must_change_password: false,
    }
}

/// One choice gives the group, the role of the account and the one of the
/// organization, another choice puts all three in place of the first, and the
/// group of a role is not given in any other way.
#[tokio::test]
async fn a_role_is_given_and_changed_in_one_choice() {
    let node = Node::new();
    let anna = node.person("anna", "analyst").await;
    let info = node.info(&anna).await;
    assert_eq!(info.ready_role.as_deref(), Some("analyst"));
    assert_eq!(
        (info.role.as_str(), info.group_ids.as_slice()),
        ("power_user", &[ANALYST_GROUP.to_string()][..])
    );
    assert!(node.may_use_model(&anna));

    node.give(&info, "biobank_operator", true).await.unwrap();
    let info = node.info(&anna).await;
    assert_eq!(info.ready_role.as_deref(), Some("biobank_operator"));
    assert_eq!((info.role.as_str(), info.group_ids.len()), ("user", 1));
    assert!(!node.may_use_model(&anna));

    // A researcher talks in "Chat", which answers through its own flow.
    let piotr = node.person("piotr", "researcher").await;
    let other = node.flow("Opis", None);
    let may_use_flow = |id: &str| {
        let conn = node.state.db.read().unwrap();
        crate::auth::acl::may_use_flow(&conn, &piotr, id, None).unwrap()
    };
    assert!(may_use_flow(crate::db::seed::DEFAULT_CHAT_FLOW_ID));
    assert!(!may_use_flow(&other));

    // An account without a role may do nothing, and it says it has none.
    let nobody = node.person("nobody", "").await;
    assert_eq!(node.info(&nobody).await.ready_role, None);
    assert!(!node.may_use_model(&nobody));

    let refused = |why: Result<P, String>| why.unwrap_err();
    assert_eq!(
        refused(node.by_admin(new_person("ola", "", &[AUDITOR_GROUP])).await),
        "role_group"
    );
    let groups = P::ReqSetUserGroups {
        user_id: nobody.clone(),
        group_ids: vec![ANALYST_GROUP.into()],
    };
    assert_eq!(refused(node.by_admin(groups).await), "role_group");
    let delete = P::ReqDeleteGroup {
        group_id: ANALYST_GROUP.into(),
    };
    assert_eq!(refused(node.by_admin(delete).await), "role_group");
    assert!(node
        .by_admin(new_person("ola", "power_user", &[]))
        .await
        .is_err());
}

/// Whoever had an account before the roles keeps the access from then until
/// they are given a role; the log says both.
#[tokio::test]
async fn a_role_ends_the_previous_access() {
    let node = Node::new();
    let olaf = node.person("olaf", "").await;
    let lab = repository::create_group(&node.state.db, "Laboratorium", "").unwrap();
    {
        let conn = node.state.db.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        repository::previous_access::keep(&tx).unwrap();
        tx.commit().unwrap();
    }
    repository::add_user_to_group(&node.state.db, &lab, &olaf).unwrap();
    assert!(node.may_use_model(&olaf));

    let info = node.info(&olaf).await;
    assert!(info.group_ids.iter().any(|id| id == PREVIOUS_ACCESS_GROUP));
    node.give(&info, "biobank_operator", true).await.unwrap();
    let info = node.info(&olaf).await;
    assert!(!info.group_ids.iter().any(|id| id == PREVIOUS_ACCESS_GROUP));
    assert!(info.group_ids.contains(&lab), "an ordinary group stays");
    assert!(!node.may_use_model(&olaf));

    let request = MessageBody::AuditLogListRequestBody(AuditLogListRequest {
        filters: AuditLogFilters {
            subject: Some(format!("user:{olaf}")),
            kind: Some("rights".into()),
            ..Default::default()
        },
        offset: 0,
        limit: 10,
    });
    let MessageBody::AuditLogListResponseBody(log) = node.ask(&node.admin, request).await else {
        panic!("no log");
    };
    let given = log.entries.iter().find(|e| e.action == "iam.user.role");
    let details: serde_json::Value =
        serde_json::from_str(given.unwrap().details.as_deref().unwrap()).unwrap();
    assert_eq!(details["role"]["to"], "biobank_operator");
    assert_eq!(details["previous_access_ended"], true);
}

/// Somebody is always left who can give a role back.
#[tokio::test]
async fn the_last_administrator_stays() {
    let node = Node::new();
    let boss = node.info(&node.admin).await;
    let why = |answer: Result<P, String>| answer.unwrap_err();
    assert_eq!(
        why(node.give(&boss, "auditor", true).await),
        "last_administrator"
    );
    assert_eq!(why(node.give(&boss, "", false).await), "last_administrator");
    let delete = || P::ReqDeleteUser {
        user_id: node.admin.clone(),
    };
    assert_eq!(why(node.by_admin(delete()).await), "last_administrator");

    node.person("second", "administrator").await;
    node.give(&boss, "auditor", true).await.unwrap();
}

/// An auditor reads the log, the accounts, their rights, every flow by name,
/// the prompts and the register of models, changes none of it, and no module
/// lets them in, also one that lets in everybody.
#[tokio::test]
async fn an_auditor_reads_and_changes_nothing() {
    let node = Node::new();
    let module = install_app(&node.state, "ml-studio", &["mlstudio.read"]);
    crate::addon::lifecycle::seed_installed_modules(&node.state.db).unwrap();
    let auditor = node.person("auditor", "auditor").await;
    let anna = node.person("anna", "").await;
    node.flow("Opis", None);

    assert!(node.module_opens(&module, &anna, "mlstudio.read"));
    assert!(!node.module_opens(&module, &auditor, "mlstudio.read"));
    assert!(!node.may_use_model(&auditor));

    let log = MessageBody::AuditLogListRequestBody(AuditLogListRequest {
        filters: AuditLogFilters::default(),
        offset: 0,
        limit: 10,
    });
    let answer = node.ask(&auditor, log).await;
    assert!(matches!(answer, MessageBody::AuditLogListResponseBody(l) if l.total_count > 0));
    assert!(node.iam(&auditor, P::ReqListUsers).await.is_ok());
    let of_anna = |kind: &str| P::ReqSubjectRights {
        subject_type: kind.into(),
        subject_id: anna.clone(),
    };
    assert!(node.iam(&auditor, of_anna("user")).await.is_ok());
    let answer = node.ask(&auditor, MessageBody::FlowListRequest).await;
    assert!(
        matches!(answer, MessageBody::FlowListResponse { flows } if flows.iter().any(|f| f.name == "Opis"))
    );
    let models = MessageBody::ModelRegisterBody(Register::ListRequest);
    let answer = node.ask(&auditor, models).await;
    assert!(matches!(
        answer,
        MessageBody::ModelRegisterBody(Register::ListResponse { .. })
    ));
    let answer = node.prompts(&auditor, PromptsPayload::ListRequest).await;
    assert!(matches!(answer, Ok(PromptsPayload::ListResponse { .. })));
    let answer = node.prompts(&anna, PromptsPayload::ListRequest).await;
    assert_eq!(answer.unwrap_err(), ProtocolErrorCode::PolicyDenied);

    let changes = [
        new_person("nowa", "administrator", &[]),
        P::ReqSetPermission {
            resource_type: "model".into(),
            resource_id: "*".into(),
            subject_type: "user".into(),
            subject_id: auditor.clone(),
            access_level: "allow".into(),
        },
        P::ReqDeleteUser {
            user_id: anna.clone(),
        },
        P::ReqCreateGroup {
            name: "Nowa".into(),
            description: String::new(),
        },
    ];
    for change in changes {
        let refused = node.iam(&auditor, change).await.unwrap_err();
        let no_right = (ProtocolErrorCode::PolicyDenied, "no_right".to_string());
        assert_eq!(refused, no_right);
    }
    let new = PromptsPayload::SaveRequest {
        id: None,
        base_version_id: None,
        name: "Nowy".into(),
        description: String::new(),
        content: "Odpowiadaj krótko.".into(),
        note: String::new(),
    };
    let refused = node.prompts(&auditor, new).await.unwrap_err();
    assert_eq!(refused, ProtocolErrorCode::PolicyDenied);
    // A person without the role reads nobody's rights.
    let refused = node.iam(&anna, of_anna("user")).await.unwrap_err();
    assert_eq!(
        refused,
        (ProtocolErrorCode::PolicyDenied, "no_right".into())
    );
}

/// An auditor sees which services flows call and what starts by itself, without
/// the data a run starts with, and changes neither.
#[tokio::test]
async fn an_auditor_sees_services_and_schedules() {
    let node = Node::new();
    let services = crate::external_services::ExternalServices::new(
        node.state.db.clone(),
        Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32])),
        "test-node".into(),
    );
    let flows = node.state.router.flow_dispatcher().unwrap();
    flows.set_external_services(Arc::new(services));
    let auditor = node.person("auditor", "auditor").await;
    let anna = node.person("anna", "").await;

    let service = |request| MessageBody::ExternalServiceBody(request);
    let save = || {
        service(S::SaveRequest {
            service_id: None,
            expected_updated_at_ms: 0,
            form: ExternalServiceForm {
                name: "Rejestr".into(),
                base_url: "https://rejestr.example".into(),
                login: ExternalServiceLogin::Bearer,
                ..Default::default()
            },
            secret: Some(ExternalServiceSecret("klucz-4412".into())),
        })
    };
    let saved = node.ask(&node.admin, save()).await;
    let MessageBody::ExternalServiceBody(S::SaveResponse { service: held }) = saved else {
        panic!("{saved:?}");
    };
    let service_id = held.service_id;
    let get = || {
        let service_id = service_id.clone();
        service(S::GetRequest { service_id })
    };
    let answer = node.ask(&auditor, service(S::ListRequest {})).await;
    assert!(
        matches!(&answer, MessageBody::ExternalServiceBody(S::ListResponse { services }) if services.len() == 1),
        "{answer:?}"
    );
    let answer = format!("{:?}", node.ask(&auditor, get()).await);
    assert!(answer.contains("rejestr.example") && !answer.contains("klucz-4412"));

    let flow = node.flow("Raport", None);
    let schedule = |request| MessageBody::SchedulerBody(request);
    let job = serde_json::json!({
        "name": "Co noc", "enabled": true, "target_type": "flow", "target_addon_id": "",
        "target_action_id": flow, "payload_json": "\"Jan Kowalski\"",
        "schedule_kind": "interval", "schedule_expr": "1h", "timezone": "UTC",
    });
    let upsert = || {
        let job_json = job.to_string();
        schedule(C::JobUpsertRequest(SchedulerJobUpsertRequest { job_json }))
    };
    let answer = node.ask(&node.admin, upsert()).await;
    assert!(
        matches!(answer, MessageBody::SchedulerBody(_)),
        "{answer:?}"
    );
    // Three ends as the scheduler records them: an addon answers or fails in its
    // own words, and a flow stops at a block with a reason that quotes a service.
    let db = &node.state.db;
    let mut jobs = schedules::list(db).unwrap().into_iter();
    let job_id = jobs.find(|job| job.name == "Co noc").unwrap().id;
    let step = r#"{"failed_step":{"label":"Pobierz","kind":"external_service"}}"#;
    for (status, result, error) in [
        ("success", Some(r#"{"failed_step":"Jan Kowalski"}"#), None),
        (
            "failed",
            Some(step),
            Some("external_service.job_failed: Jan Kowalski"),
        ),
        ("failed", None, Some("Jan Kowalski nie ma zgody")),
    ] {
        let run = schedules::take_by_hand(db, &job_id).unwrap().unwrap();
        schedules::finish_run(db, &run.id, status, result, error).unwrap();
    }
    let runs = || {
        let job_id = job_id.clone();
        let request = SchedulerRunsListRequest { job_id, limit: 10 };
        schedule(C::RunsListRequest(request))
    };
    let answer = format!("{:?}", node.ask(&node.admin, runs()).await);
    assert_eq!(answer.matches("Jan Kowalski").count(), 3, "{answer}");
    let answer = format!("{:?}", node.ask(&auditor, runs()).await);
    assert!(!answer.contains("Kowalski"), "{answer}");
    assert!(answer.contains("Pobierz") && answer.contains("external_service.job_failed:"));

    let list = || schedule(C::JobsListRequest(SchedulerJobsListRequest));
    let answer = format!("{:?}", node.ask(&node.admin, list()).await);
    assert!(answer.contains("Co noc") && answer.contains("Jan Kowalski"));
    let answer = format!("{:?}", node.ask(&auditor, list()).await);
    assert!(answer.contains("Co noc") && !answer.contains("Jan Kowalski"));

    let delete = service(S::DeleteRequest {
        service_id: service_id.clone(),
    });
    for (who, request) in [
        (&auditor, save()),
        (&auditor, delete),
        (&auditor, upsert()),
        (&anna, get()),
        (&anna, list()),
        (&anna, runs()),
    ] {
        let answer = node.ask(who, request).await;
        assert!(
            matches!(&answer, MessageBody::Error(e) if e.code == ProtocolErrorCode::PolicyDenied),
            "{answer:?}"
        );
    }
}

/// A connection opened by an administrator goes by the role the account has
/// now, not by the one it was opened with.
#[tokio::test]
async fn an_open_connection_loses_administrator_with_the_role() {
    let node = Node::new();
    let anna = node.person("anna", "administrator").await;
    let mut open = node.connection(&anna, "admin");
    let create = |name: &str| {
        MessageBody::IamBody(P::ReqCreateGroup {
            name: name.into(),
            description: String::new(),
        })
    };
    let answer = node.on(&mut open, create("A")).await;
    assert!(matches!(answer, MessageBody::IamBody(_)), "{answer:?}");

    let info = node.info(&anna).await;
    node.give(&info, "analyst", true).await.unwrap();
    let answer = node.on(&mut open, create("B")).await;
    assert!(
        matches!(&answer, MessageBody::Error(e) if e.code == ProtocolErrorCode::PolicyDenied),
        "{answer:?}"
    );
}

/// What the rights of a module say when it is installed or updated is written
/// once: a later start changes nothing an administrator has set.
#[tokio::test]
async fn a_module_brings_its_rights_once() {
    let node = Node::new();
    let module = install_app(&node.state, "ml-studio", &[]);
    let seed = || crate::addon::lifecycle::seed_installed_modules(&node.state.db).unwrap();
    seed();
    let anna = node.person("anna", "analyst").await;
    let ewa = node.person("ewa", "biobank_operator").await;
    assert!(node.module_opens(&module, &anna, "mlstudio.write"));
    assert!(!node.module_opens(&module, &ewa, "mlstudio.read"));

    set_permission(
        &node.state,
        &module,
        "group",
        ANALYST_GROUP,
        "mlstudio.write",
        "inherit",
    );
    seed();
    assert!(!node.module_opens(&module, &anna, "mlstudio.write"));
    assert!(node.module_opens(&module, &anna, "mlstudio.read"));
}

/// Every panel of an add-on needs its `ui` right, so its tile is shown only to
/// those who have it.
#[tokio::test]
async fn an_add_on_is_listed_for_those_who_may_open_it() {
    let node = Node::new();
    let manifest = include_str!("../../addons/notes/manifest.toml");
    let notes =
        install_app_instance_with_manifest(&node.state, "notes", "notes-1", manifest, &["collab"]);
    let anna = node.person("anna", "").await;
    let ewa = node.person("ewa", "").await;
    set_permission(&node.state, &notes, "user", &anna, "ui", "allow");

    for (who, sees) in [(&anna, true), (&ewa, false), (&node.admin, true)] {
        let request = MessageBody::AddonUiBody(AddonUiPayload::ReqAppsList);
        let answer = node.ask(who, request).await;
        let MessageBody::AddonUiBody(AddonUiPayload::ResAppsList { apps }) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(apps.iter().any(|app| app.addon_id == notes), sees);
    }
}

/// Of flows and aliases a person sees those they may use, and one they may not
/// is answered as one that is not there.
#[tokio::test]
async fn a_list_shows_what_the_person_may_use() {
    let node = Node::new();
    let anna = node.person("anna", "").await;
    let db = &node.state.db;
    let theirs = node.flow("Moj", Some(&anna));
    let given = node.flow("Dany", None);
    let other = node.flow("Obcy", None);
    entries::set(db, "flow", &given, "user", &anna, "allow").unwrap();
    db.write()
        .unwrap()
        .execute_batch(
            "INSERT INTO model_aliases (alias, target_model) VALUES ('fast', 'bielik'), ('big', 'inny');",
        )
        .unwrap();
    entries::set(db, "alias", "*", "user", &anna, "allow").unwrap();
    entries::set(db, "model", "bielik", "user", &anna, "allow").unwrap();

    let MessageBody::FlowListResponse { flows } =
        node.ask(&anna, MessageBody::FlowListRequest).await
    else {
        panic!("no flows");
    };
    let mut seen: Vec<String> = flows.into_iter().map(|f| f.id).collect();
    seen.sort();
    let mut expected = vec![theirs, given];
    expected.sort();
    assert_eq!(seen, expected);
    let detail = MessageBody::FlowDetailRequest { flow_id: other };
    let answer = node.ask(&anna, detail).await;
    assert!(
        matches!(&answer, MessageBody::Error(e) if e.code == ProtocolErrorCode::NotFound),
        "{answer:?}"
    );

    let MessageBody::ModelAliasListResponseBody(list) =
        node.ask(&anna, MessageBody::ModelAliasListRequest).await
    else {
        panic!("no aliases");
    };
    let names: Vec<_> = list.aliases.iter().map(|a| a.alias.as_str()).collect();
    assert_eq!(names, ["fast"]);
}

/// The page of a person says what the gates then do, and names the entry behind
/// it: the exception, the role or the group, and whether it is about every
/// thing. An administrator has no list.
#[tokio::test]
async fn the_overview_says_what_the_gates_do_and_why() {
    let node = Node::new();
    let anna = node.person("anna", "analyst").await;
    let db = &node.state.db;
    let lab = repository::create_group(db, "Laboratorium", "").unwrap();
    repository::add_user_to_group(db, &lab, &anna).unwrap();
    let flow = node.flow("Opis", None);
    let module = install_app(&node.state, "ml-studio", &[]);
    db.write()
        .unwrap()
        .execute_batch(
            "INSERT INTO model_aliases (alias, target_model) VALUES ('fast', 'secret');
             INSERT INTO addon_permission_catalog (addon_id, permission_id, display_name) VALUES
                 ('ml-studio-testinst', 'mlstudio.read', 'Read'),
                 ('ml-studio-testinst', 'mlstudio.write', 'Write');",
        )
        .unwrap();
    crate::addon::lifecycle::seed_installed_modules(db).unwrap();
    set_permission(
        &node.state,
        &module,
        "user",
        &anna,
        "mlstudio.write",
        "deny",
    );
    node.state
        .permission_checker
        .as_ref()
        .unwrap()
        .refresh_all();
    entries::set(db, "model", "secret", "group", &lab, "deny").unwrap();
    entries::set(db, "model", "open", "group", &lab, "allow").unwrap();
    entries::set(db, "flow", &flow, "user", &anna, "deny").unwrap();

    let rights = node.rights("user", &anna).await;
    assert!(rights.active && !rights.administrator);
    let told = |kind: &str, id: &str, right: &str| {
        let thing = rights.things.iter().find(|t| t.kind == kind && t.id == id);
        let thing = thing.unwrap_or_else(|| panic!("{kind} {id}"));
        let right = thing.rights.iter().find(|r| r.right == right).unwrap();
        let groups: Vec<_> = right.groups.iter().map(|g| g.id.clone()).collect();
        (
            right.allowed,
            right.from.clone(),
            groups.join(","),
            right.every,
            right.own.clone(),
        )
    };
    let row = |allowed, from: &str, groups: &str, every, own: &str| {
        (
            allowed,
            from.to_string(),
            groups.to_string(),
            every,
            own.to_string(),
        )
    };
    assert_eq!(
        told("model", "*", "*"),
        row(true, "group", ANALYST_GROUP, true, "")
    );
    assert_eq!(
        told("model", "secret", "*"),
        row(false, "group", &lab, false, "")
    );
    assert_eq!(
        told("model", "open", "*"),
        row(true, "group", &lab, false, "")
    );
    assert_eq!(
        told("flow", &flow, "*"),
        row(false, "own", "", false, "deny")
    );
    assert_eq!(
        told("alias", "fast", "*"),
        row(false, "target", ANALYST_GROUP, true, "")
    );
    assert_eq!(
        told("module", &module, "mlstudio.read"),
        row(true, "group", ANALYST_GROUP, false, "")
    );
    assert_eq!(
        told("module", &module, "mlstudio.write"),
        row(false, "own", "", false, "deny")
    );

    // The entries of the group alone.
    let of_lab = node.rights("group", &lab).await;
    let secret = of_lab.things.iter().find(|t| t.id == "secret").unwrap();
    assert_eq!(
        (
            secret.rights[0].from.as_str(),
            secret.rights[0].own.as_str()
        ),
        ("own", "deny")
    );

    let boss = node.rights("user", &node.admin).await;
    assert!(boss.administrator && boss.things.is_empty());
    let info = node.info(&anna).await;
    node.give(&info, "", false).await.unwrap();
    let off = node.rights("user", &anna).await;
    assert!(!off.active && off.things.is_empty());
}
