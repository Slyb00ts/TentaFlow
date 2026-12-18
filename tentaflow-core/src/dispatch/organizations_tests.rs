// =============================================================================
// File: dispatch/organizations_tests.rs - the page "Organizations" through the
//       ordinary dispatcher
// =============================================================================

use super::*;

use std::collections::HashSet;
use std::sync::Arc;

use tentaflow_protocol::SessionAuth;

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
            target_id: "statistics".to_string(),
        },
        P::ReqOrganizationsOnNode { org_id: None },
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

    ask(&ctx, delete_request(&org_id, "Szpital")).await.unwrap();
    erasures::org_erasure_finished(&state.db, &org_id, 1).unwrap();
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

fn node(label: &str, answer: Answer) -> Node {
    Node {
        node_id: label.to_string(),
        label: label.to_string(),
        this_node: false,
        answer,
    }
}

fn database(state: &str, rows_deleted: u64) -> OrganizationDatabase {
    OrganizationDatabase {
        target_id: "statistics".to_string(),
        label: "Historia".to_string(),
        kind: "statistics".to_string(),
        managed: true,
        rows: None,
        state: state.to_string(),
        rows_deleted,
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
