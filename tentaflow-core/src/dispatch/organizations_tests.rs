// =============================================================================
// File: dispatch/organizations_tests.rs - the page "Organizations" through the
//       ordinary dispatcher
// =============================================================================

use super::*;

use std::collections::HashSet;
use std::sync::Arc;

use tentaflow_protocol::{OrganizationErasureOnNode, SessionAuth};

use crate::dispatch::{dispatch, test_handler_context};
use crate::services::rbac::OrgContext;

/// A request context of one account with `role`, in the default organization.
fn context(state: &Arc<AppState>, role: &str) -> HandlerContext {
    let user_id = match repository::list_user_accounts(&state.db)
        .unwrap()
        .into_iter()
        .find(|user| user.username == "page-admin")
    {
        Some(user) => user.id,
        None => repository::create_user_account(
            &state.db,
            "page-admin",
            "hash",
            "Anna Nowak",
            "anna@example.test",
        )
        .unwrap(),
    };
    let mut ctx = test_handler_context(
        state.clone(),
        Some(role),
        Some(OrgContext {
            user_id: user_id.clone(),
            org_id: org::DEFAULT_ORG_ID.to_string(),
            role_id: "role".to_string(),
            permissions: HashSet::new(),
        }),
    );
    // The dispatcher looks the account of the session up first.
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&user_id).unwrap().into_bytes(),
        role: Some(role.to_string()),
    };
    state
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1",
            [&user_id],
        )
        .unwrap();
    ctx
}

async fn ask(ctx: &HandlerContext, request: P) -> Result<P, ProtocolError> {
    match dispatch(&MessageBody::IamBody(request), ctx).await {
        (MessageBody::IamBody(answer), false) => Ok(answer),
        (MessageBody::Error(e), _) => Err(e),
        other => panic!("{other:?}"),
    }
}

async fn listed(ctx: &HandlerContext) -> Vec<OrganizationOverview> {
    match ask(ctx, P::ReqOrganizationsOverview).await.unwrap() {
        P::ResOrganizationsOverview { orgs } => orgs,
        other => panic!("{other:?}"),
    }
}

async fn created(ctx: &HandlerContext, name: &str) -> Result<String, ProtocolError> {
    match ask(
        ctx,
        P::ReqCreateOrganization {
            name: name.to_string(),
        },
    )
    .await?
    {
        P::ResCreateOrganization { org_id } => Ok(org_id),
        other => panic!("{other:?}"),
    }
}

fn delete_request(org_id: &str, confirm_name: &str) -> P {
    P::ReqDeleteOrganization {
        org_id: org_id.to_string(),
        confirm_name: confirm_name.to_string(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_administrator_adds_and_deletes_an_organization() {
    let state = AppState::for_test();
    let ctx = context(&state, "admin");
    let org_id = created(&ctx, "  Szpital Zachód ").await.unwrap();
    let taken = created(&ctx, "szpital zachód").await.unwrap_err();
    assert!(taken.message.starts_with("organizations.name_taken"));
    assert!(created(&ctx, "   ").await.is_err());
    // Another name that shortens to the same one.
    created(&ctx, "Szpital Zach?d").await.unwrap();

    let before = listed(&ctx).await;
    let found = before.iter().find(|org| org.org_id == org_id).unwrap();
    assert_eq!(found.name, "Szpital Zachód");
    assert!(!found.is_default && found.deletion.is_none());
    assert!(before
        .iter()
        .any(|org| org.is_default && org.org_id == org::DEFAULT_ORG_ID));

    match ask(
        &ctx,
        P::ReqOrganizationDeletionPreview {
            org_id: org_id.clone(),
        },
    )
    .await
    .unwrap()
    {
        P::ResOrganizationDeletionPreview { preview } => {
            assert_eq!(preview.name, "Szpital Zachód");
            assert!(preview.blockers.is_empty(), "{:?}", preview.blockers);
            assert_eq!(preview.nodes.len(), 1);
            assert!(preview.nodes[0].this_node && preview.nodes[0].answer == "ok");
        }
        other => panic!("{other:?}"),
    }

    for typed in ["Szpital Zachod", "szpital zachód", ""] {
        let refused = ask(&ctx, delete_request(&org_id, typed)).await.unwrap_err();
        assert!(refused.message.starts_with("organizations.name_mismatch"));
    }
    let refused = ask(
        &ctx,
        delete_request(
            org::DEFAULT_ORG_ID,
            &before.iter().find(|org| org.is_default).unwrap().name,
        ),
    )
    .await
    .unwrap_err();
    assert!(refused.message.starts_with("organizations.blocked"));
    assert!(listed(&ctx).await.iter().all(|org| org.deletion.is_none()));

    ask(&ctx, delete_request(&org_id, "Szpital Zachód"))
        .await
        .unwrap();
    let after = listed(&ctx).await;
    let gone = after.iter().find(|org| org.org_id == org_id).unwrap();
    assert_eq!(gone.deletion.as_ref().unwrap().state, "running");
    assert!(ask(&ctx, delete_request(&org_id, "Szpital Zachód"))
        .await
        .is_err());
    match ask(
        &ctx,
        P::ReqOrganizationDeletionProgress {
            org_id: org_id.clone(),
        },
    )
    .await
    .unwrap()
    {
        P::ResOrganizationDeletionProgress { progress } => {
            assert_eq!(progress.name, "Szpital Zachód");
            assert_eq!(progress.requested_by.as_deref(), Some("Anna Nowak"));
            assert_eq!(progress.overall.state, "running");
        }
        other => panic!("{other:?}"),
    }
    // The name is free again, and the new one is another organization.
    assert_ne!(created(&ctx, "Szpital Zachód").await.unwrap(), org_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_but_an_administrator_reaches_the_page() {
    let state = AppState::for_test();
    let org_id = created(&context(&state, "admin"), "Szpital").await.unwrap();
    let user = context(&state, "user");
    for request in [
        P::ReqOrganizationsOverview,
        P::ReqCreateOrganization {
            name: "Inna".to_string(),
        },
        P::ReqOrganizationDeletionPreview {
            org_id: org_id.clone(),
        },
        delete_request(&org_id, "Szpital"),
        P::ReqOrganizationDeletionProgress {
            org_id: org_id.clone(),
        },
        P::ReqConfirmDatabaseCleared {
            org_id: org_id.clone(),
            target_id: "statistics@0".to_string(),
        },
        P::ReqOrganizationsOnNode { org_id: None },
        P::ReqOrganizationMembers {
            org_id: org_id.clone(),
        },
        P::ReqSetOrganizationMember {
            org_id: org_id.clone(),
            user_id: "someone".to_string(),
            role: "org_admin".to_string(),
        },
        P::ReqRemoveOrganizationMember {
            org_id: org_id.clone(),
            user_id: "someone".to_string(),
        },
    ] {
        let refused = ask(&user, request.clone()).await.unwrap_err();
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied, "{request:?}");
    }
    assert_eq!(
        org::get_organization(&state.db, &org_id)
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
}

/// TB-08 F6: what `tentaflow-cli org invite|remove` does, on the page, for the
/// same person: the administrator of the platform.
#[tokio::test(flavor = "multi_thread")]
async fn an_administrator_adds_a_member_changes_the_role_and_removes_them() {
    let state = AppState::for_test();
    let ctx = context(&state, "admin");
    let org_id = created(&ctx, "Szpital").await.unwrap();
    let jan =
        repository::create_user_account(&state.db, "jan", "hash", "Jan Kowalski", "").unwrap();
    let members = || async {
        match ask(
            &ctx,
            P::ReqOrganizationMembers {
                org_id: org_id.clone(),
            },
        )
        .await
        .unwrap()
        {
            P::ResOrganizationMembers { members, roles } => {
                assert_eq!(roles, org::MEMBER_ROLES);
                members
                    .into_iter()
                    .map(|member| (member.display_name, member.role))
                    .collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        }
    };
    let set = |user_id: &str, role: &str| P::ReqSetOrganizationMember {
        org_id: org_id.clone(),
        user_id: user_id.to_string(),
        role: role.to_string(),
    };
    let creator = members().await;

    ask(&ctx, set(&jan, "org_viewer")).await.unwrap();
    assert!(members()
        .await
        .contains(&("Jan Kowalski".to_string(), "org_viewer".to_string())));
    ask(&ctx, set(&jan, "org_operator")).await.unwrap();
    assert_eq!(
        org::get_user_role_in_org(&state.db, &jan, &org_id)
            .unwrap()
            .unwrap()
            .name,
        "org_operator"
    );

    let refused = ask(&ctx, set(&jan, "owner")).await.unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::BadRequest);
    let refused = ask(&ctx, set("nobody", "org_viewer")).await.unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::NotFound);
    let me = actor(&ctx).unwrap();
    let refused = ask(
        &ctx,
        P::ReqRemoveOrganizationMember {
            org_id: org_id.clone(),
            user_id: me,
        },
    )
    .await
    .unwrap_err();
    assert!(refused.message.starts_with("organizations.member_self"));

    ask(
        &ctx,
        P::ReqRemoveOrganizationMember {
            org_id: org_id.clone(),
            user_id: jan.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(members().await, creator);
    assert!(org::get_user_role_in_org(&state.db, &jan, &org_id)
        .unwrap()
        .is_none());

    ask(&ctx, delete_request(&org_id, "Szpital")).await.unwrap();
    let refused = ask(&ctx, set(&jan, "org_viewer")).await.unwrap_err();
    assert!(refused.message.starts_with("organizations.deleted"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_is_off_is_waited_for_and_one_elsewhere_is_not_asked() {
    let state = AppState::for_test();
    let ctx = context(&state, "admin");
    let org_id = created(&ctx, "Szpital").await.unwrap();
    let (off, test_bed) = ("a".repeat(64), "b".repeat(64));
    for (node, host) in [(&off, "rentgen"), (&test_bed, "poligon")] {
        repository::add_trusted_node(&state.db, node, "key", host, "test", None).unwrap();
    }
    repository::set_trusted_node_environment(
        &state.db,
        &test_bed,
        tentaflow_protocol::environment::NodeEnvironment::Test,
    )
    .unwrap();

    // Regression (TB-08 S3): the list did not say that the numbers lack a node.
    let unanswered: Vec<Vec<String>> = listed(&ctx)
        .await
        .into_iter()
        .map(|org| org.unanswered)
        .collect();
    assert!(unanswered.iter().all(|labels| labels == &["rentgen"]));

    ask(&ctx, delete_request(&org_id, "Szpital")).await.unwrap();
    let asked = erasures::org_erasure_get(&state.db, &org_id)
        .unwrap()
        .unwrap()
        .request;
    erasures::org_erasure_finished(
        &state.db,
        &org_id,
        &asked,
        1,
        org::erasure::finished_account,
    )
    .unwrap();
    match ask(&ctx, P::ReqOrganizationDeletionProgress { org_id })
        .await
        .unwrap()
    {
        P::ResOrganizationDeletionProgress { progress } => {
            let nodes: Vec<(&str, &str, &str)> = progress
                .nodes
                .iter()
                .skip(1)
                .map(|node| {
                    (
                        node.label.as_str(),
                        node.answer.as_str(),
                        node.state.as_str(),
                    )
                })
                .collect();
            assert_eq!(nodes, [("rentgen", "off", "waiting")]);
            assert_eq!(
                progress.overall,
                OrganizationDeletionState {
                    state: "waiting_node".to_string(),
                    subject: "rentgen".to_string(),
                }
            );
        }
        other => panic!("{other:?}"),
    }
}

async fn progress_of(ctx: &HandlerContext, org_id: &str) -> OrganizationDeletionProgress {
    let request = P::ReqOrganizationDeletionProgress {
        org_id: org_id.to_string(),
    };
    match ask(ctx, request).await.unwrap() {
        P::ResOrganizationDeletionProgress { progress } => progress,
        other => panic!("{other:?}"),
    }
}

/// The administrator of a database runs the script once. A node that may still
/// write there would leave rows nobody looks for again.
#[tokio::test(flavor = "multi_thread")]
async fn the_script_waits_until_every_node_of_the_mesh_has_stopped_writing() {
    let state = AppState::for_test();
    let ctx = context(&state, "admin");
    let org_id = created(&ctx, "Szpital").await.unwrap();
    let off = "a".repeat(64);
    repository::add_trusted_node(&state.db, &off, "key", "rentgen", "test", None).unwrap();
    let environment = crate::services::environment::get_node_environment(&state.db);
    state
        .db
        .write()
        .unwrap()
        .execute(
            "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, \
                 environment, endpoint_json, tls_json, auth_json, routes_json, key_uid, \
                 created_at_ms, updated_at_ms) \
             VALUES ('tentabus-00000001', ?1, 'b-1', 'Baza', 'message_log', 0, ?2, ?3, '{}', ?4, \
                 '[]', 'key', 1, 1)",
            [
                org_id.as_str(),
                environment.as_str(),
                r#"{"backend":"postgres","hosts":["db.example.test:5432"],"database":"audit",
                    "schema":"szpital","table":"message_log","schema_mode":"external",
                    "retention_days":30}"#,
                r#"{"mechanism":"scram_sha_256","username":"tf"}"#,
            ],
        )
        .unwrap();
    ask(&ctx, delete_request(&org_id, "Szpital")).await.unwrap();

    let confirm = |target_id: &str| {
        ask(
            &ctx,
            P::ReqConfirmDatabaseCleared {
                org_id: org_id.clone(),
                target_id: target_id.to_string(),
            },
        )
    };
    // This node first, then the one that is off; then that one leaves the mesh.
    let here = progress_of(&ctx, &org_id).await.nodes[0].label.clone();
    let waits: [(String, fn(&DbPool, &str, &str)); 2] = [
        (here, |db, org_id, _| {
            erasures::org_erasure_writes_ended(db, org_id).unwrap()
        }),
        ("rentgen".to_string(), |db, _, off| {
            repository::remove_trusted_node(db, off).unwrap()
        }),
    ];
    for (label, stops) in waits {
        let progress = progress_of(&ctx, &org_id).await;
        assert_eq!(progress.still_writing.as_deref(), Some(label.as_str()));
        assert_eq!(progress.databases[0].script, "");
        assert_eq!(
            progress.databases[0].place,
            "db.example.test:5432/audit/szpital"
        );
        let refused = confirm(&progress.databases[0].target_id).await.unwrap_err();
        assert_eq!(refused.code, ProtocolErrorCode::Conflict);
        assert!(
            refused
                .message
                .starts_with(&format!("organizations.still_writing: '{label}'")),
            "{}",
            refused.message
        );
        stops(&state.db, &org_id, &off);
    }
    let progress = progress_of(&ctx, &org_id).await;
    assert_eq!(progress.still_writing, None);
    assert!(progress.databases[0].script.contains("DELETE"));
    confirm(&progress.databases[0].target_id).await.unwrap();
    let progress = progress_of(&ctx, &org_id).await;
    assert_eq!(progress.databases[0].state, "confirmed");
}

fn node(label: &str, answer: Answer) -> Node {
    Node {
        node_id: label.to_string(),
        label: label.to_string(),
        this_node: false,
        answer,
        finished: Vec::new(),
    }
}

fn database(state: &str, rows_deleted: u64) -> OrganizationDatabase {
    OrganizationDatabase {
        target_id: "statistics@0".to_string(),
        label: "Historia".to_string(),
        place: "db.example.test:5432/audit/stats".to_string(),
        kind: "statistics".to_string(),
        managed: true,
        rows: None,
        state: state.to_string(),
        rows_deleted,
        rows_at_least: false,
        error: None,
        confirmed_by: None,
        confirmed_at_ms: None,
        script: String::new(),
    }
}

fn cleared(label: &str, state: &str, databases: Vec<OrganizationDatabase>) -> Node {
    node(
        label,
        Answer::Ok(vec![OrganizationOnNode {
            org_id: "o".to_string(),
            data: OrganizationData::default(),
            kept_s3_keys: vec![format!("s3-{label}")],
            erasure: Some(OrganizationErasureOnNode {
                state: state.to_string(),
                writes_ended: state == "done",
                removed: OrganizationData::default(),
                error: None,
                finished_at_ms: None,
                databases,
            }),
        }]),
    )
}

#[test]
fn the_deletion_is_done_only_when_every_node_and_database_is() {
    let word = |nodes: &[Node]| {
        let wire: Vec<OrganizationNode> = nodes
            .iter()
            .map(|node| node.wire("o", |org| org.data.clone()))
            .collect();
        let state = overall(&wire, &merged_databases(nodes, "o"));
        (state.state, state.subject)
    };
    let expect = |state: &str, subject: &str| (state.to_string(), subject.to_string());
    let done = || cleared("a", "done", vec![database("done", 5)]);
    assert_eq!(
        word(&[done(), cleared("b", "done", vec![database("done", 2)])]),
        expect("done", "")
    );
    assert_eq!(
        word(&[done(), cleared("b", "running", vec![])]),
        expect("running", "b")
    );
    assert_eq!(
        word(&[
            done(),
            cleared("b", "running", vec![]),
            cleared("c", "failed", vec![])
        ]),
        expect("failed", "c")
    );
    for silent in [
        Answer::Ok(Vec::new()),
        Answer::Unsupported,
        Answer::Off {
            last_seen_ms: None,
            why: None,
        },
    ] {
        assert_eq!(
            word(&[done(), node("b", silent)]),
            expect("waiting_node", "b")
        );
    }
    assert_eq!(
        word(&[done(), cleared("b", "done", vec![database("pending", 0)])]),
        expect("waiting_database", "Historia")
    );
    // One node heard the administrator already: that is the end of it.
    let heard = merged_databases(
        &[
            cleared("a", "done", vec![database("pending", 1)]),
            cleared("b", "done", vec![database("confirmed", 2)]),
        ],
        "o",
    );
    assert_eq!(
        (heard[0].state.as_str(), heard[0].rows_deleted),
        ("confirmed", 3)
    );
}

/// Regression (TB-08 S2): a finished deletion went back to waiting for a node as
/// soon as that node was switched off. What it said once it was done stands for
/// it while it does not answer, and it writes nothing any more.
#[test]
fn a_node_that_said_it_was_done_stays_done_when_it_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::init(&dir.path().join("test.db")).unwrap();
    let word = |nodes: Vec<Node>| {
        let nodes = recall_finished(&db, nodes).unwrap();
        let wire: Vec<OrganizationNode> = nodes
            .iter()
            .map(|node| node.wire("o", |org| org.data.clone()))
            .collect();
        let state = overall(&wire, &merged_databases(&nodes, "o")).state;
        (state, still_writing(&nodes, "o").map(str::to_string))
    };
    let off = || {
        node(
            "b",
            Answer::Off {
                last_seen_ms: None,
                why: None,
            },
        )
    };
    let done = |label: &str| cleared(label, "done", vec![database("done", 1)]);
    let waiting = ("waiting_node".to_string(), Some("b".to_string()));
    assert_eq!(word(vec![done("a"), off()]), waiting);
    assert_eq!(word(vec![done("a"), done("b")]), ("done".to_string(), None));
    assert_eq!(word(vec![done("a"), off()]), ("done".to_string(), None));
}

/// Regression (TB-08 review, D7): a node with an older build was counted among
/// those that are off or do not answer, and the page said so of a running one.
#[test]
fn a_node_with_an_older_build_is_not_called_off() {
    let (unanswered, outdated) = silent_nodes(&[
        cleared("a", "done", vec![]),
        node("stary", Answer::Unsupported),
        node(
            "wylaczony",
            Answer::Off {
                last_seen_ms: None,
                why: None,
            },
        ),
    ]);
    assert_eq!(unanswered, ["wylaczony"]);
    assert_eq!(outdated, ["stary"]);
}

#[test]
fn an_old_node_and_keys_kept_on_another_one_stand_in_the_way() {
    let blocker = |kind: &str, subject: &str| OrganizationBlocker {
        kind: kind.to_string(),
        subject: subject.to_string(),
    };
    let found = with_other_nodes(
        vec![OrgDeletionBlocker::S3KeptKeys {
            instance_id: "s3-a".to_string(),
        }],
        "o",
        &[
            cleared("a", "done", vec![]),
            cleared("b", "done", vec![]),
            node("stary", Answer::Unsupported),
            node(
                "wylaczony",
                Answer::Off {
                    last_seen_ms: None,
                    why: None,
                },
            ),
        ],
    );
    assert_eq!(
        found,
        [
            blocker("s3_kept_keys", "s3-a"),
            blocker("s3_kept_keys", "s3-b"),
            blocker("node_unsupported", "stary"),
        ]
    );
}
