// =============================================================================
// File: dispatch/ml_studio_role_tests.rs - who may do what in an ML Studio
//       project, asked through the ordinary dispatcher
// =============================================================================

use super::*;

use std::collections::HashSet;
use std::sync::Arc;

use tentaflow_protocol::SessionAuth;

use crate::db::repository as core_repository;
use crate::dispatch::app_gate::test_support::{grant, install_app_instance};
use crate::dispatch::{dispatch, state::AppState, test_handler_context};
use crate::services::org;

/// One project with an owner, an editor and a viewer, all of whom may work in
/// ML Studio as an application: only the project role tells them apart.
struct Project {
    state: Arc<AppState>,
    addon_id: String,
    owner: String,
    editor: String,
    viewer: String,
    project_id: String,
    model_id: String,
    dataset_id: String,
    vision_model: String,
}

fn account(state: &Arc<AppState>, addon_id: &str, name: &str, permissions: &[&str]) -> String {
    let username = format!("{name}-{}", uuid::Uuid::new_v4().simple());
    let id = core_repository::create_user_account(
        &state.db,
        &username,
        "hash",
        name,
        &format!("{username}@example.test"),
    )
    .unwrap();
    state
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1",
            [&id],
        )
        .unwrap();
    for permission in permissions {
        grant(state, addon_id, &id, permission);
    }
    id
}

fn context(state: &Arc<AppState>, user_id: &str) -> HandlerContext {
    let mut ctx = test_handler_context(
        state.clone(),
        Some("user"),
        Some(OrgContext {
            user_id: user_id.to_string(),
            org_id: org::DEFAULT_ORG_ID.to_string(),
            role_id: "role".to_string(),
            permissions: HashSet::new(),
        }),
    );
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(user_id).unwrap().into_bytes(),
        role: Some("user".to_string()),
    };
    ctx
}

/// The databases of both studios are process-wide, so their directory has to
/// outlive this test.
fn open_studio_databases() {
    let dir = tempfile::tempdir().unwrap().keep();
    crate::ml_studio::db::init(&dir.join("ml_studio.db")).unwrap();
    crate::project_studio::db::init(&dir.join("projects.db")).unwrap();
}

fn project() -> Project {
    open_studio_databases();
    let state = AppState::for_test();
    let addon_id = install_app_instance(&state, PACKAGE_ID, "a", &[]);
    let work = [PERM_READ, PERM_WRITE];
    let owner = account(&state, &addon_id, "owner", &work);
    let editor = account(&state, &addon_id, "editor", &work);
    let viewer = account(&state, &addon_id, "viewer", &work);
    // The database is one for the whole process and takes a project name once.
    let name = format!("Parking {}", uuid::Uuid::new_v4().simple());
    let project_id =
        repository::create_project(&owner, org::DEFAULT_ORG_ID, &name, "", "recognition")
            .unwrap()
            .project
            .project_id;
    repository::invite_member(&project_id, &owner, &editor, "editor").unwrap();
    repository::invite_member(&project_id, &owner, &viewer, "viewer").unwrap();
    let images = tempfile::tempdir().unwrap().keep();
    let train = images.join("train");
    std::fs::create_dir_all(&train).unwrap();
    std::fs::write(
        train.join("_annotations.coco.json"),
        r#"{"images":[],"annotations":[],"categories":[{"id":1,"name":"car"}]}"#,
    )
    .unwrap();
    let dataset_id = repository::create_dataset(
        &owner,
        &project_id,
        "Parking photos",
        "coco_path",
        0,
        0,
        "{}",
        images.to_string_lossy().as_bytes(),
    )
    .unwrap()
    .dataset_id;
    let model_id = repository::insert_model(
        &project_id,
        "Parking model",
        "rf-detr",
        "base",
        "{}",
        Some(&dataset_id),
        None,
    )
    .unwrap();
    let vision_model = format!("parking-{}", uuid::Uuid::new_v4().simple());
    core_repository::register_vision_model(
        &state.db,
        &core_repository::VisionModelRow {
            model_name: vision_model.clone(),
            op: "detect".to_string(),
            file_name: format!("{vision_model}.onnx"),
            sha256: "0".repeat(64),
            classes_json: r#"["car"]"#.to_string(),
            preprocess_json: r#"{"resolution":576}"#.to_string(),
            output_contract: "rfdetr".to_string(),
            source: "trained".to_string(),
            default_threshold: None,
            org_id: org::DEFAULT_ORG_ID.to_string(),
            project_id: Some(project_id.clone()),
            source_model_id: Some(model_id.clone()),
            created_at: 0,
            updated_at: 0,
        },
        None,
    )
    .unwrap();
    Project {
        state,
        addon_id,
        owner,
        editor,
        viewer,
        project_id,
        model_id,
        dataset_id,
        vision_model,
    }
}

impl Project {
    /// Every operation that changes the project, uses its models for work or
    /// takes them out of it.
    fn work(&self) -> Vec<(&'static str, MlStudioPayload)> {
        let model_id = self.model_id.clone();
        vec![
            (
                "save annotations",
                MlStudioPayload::RecogSaveAnnotationsRequest(
                    tentaflow_protocol::MlStudioRecogSaveAnnotationsRequest {
                        dataset_id: self.dataset_id.clone(),
                        image_id: "1".to_string(),
                        annotations_json: "[]".to_string(),
                        approve: true,
                    },
                ),
            ),
            (
                "detect",
                MlStudioPayload::RecogDetectRequest(
                    tentaflow_protocol::MlStudioRecogDetectRequest {
                        model_id: model_id.clone(),
                        threshold: 0.5,
                        image_b64: String::new(),
                    },
                ),
            ),
            (
                "export",
                MlStudioPayload::FtExportRequest(tentaflow_protocol::MlStudioFtExportRequest {
                    model_id: model_id.clone(),
                    outtype: "q8_0".to_string(),
                }),
            ),
            (
                "deploy",
                MlStudioPayload::FtDeployRequest(tentaflow_protocol::MlStudioFtDeployRequest {
                    model_id: model_id.clone(),
                    target_node_id: String::new(),
                }),
            ),
            (
                "ask the model",
                MlStudioPayload::FtChatRequest(tentaflow_protocol::MlStudioFtChatRequest {
                    model_id: model_id.clone(),
                    message: "hello".to_string(),
                    max_tokens: 8,
                }),
            ),
            (
                "publish",
                MlStudioPayload::VisionModelPublishRequest(
                    tentaflow_protocol::MlStudioVisionModelPublishRequest {
                        model_id,
                        model_name: "parking".to_string(),
                        op: "detect".to_string(),
                        threshold: None,
                        alias: None,
                    },
                ),
            ),
            (
                "delete a published model",
                MlStudioPayload::VisionModelDeleteRequest(
                    tentaflow_protocol::MlStudioVisionModelDeleteRequest {
                        model_name: self.vision_model.clone(),
                    },
                ),
            ),
        ]
    }

    async fn ask(&self, user_id: &str, request: MlStudioPayload) -> Result<(), ProtocolError> {
        let ctx = context(&self.state, user_id);
        match dispatch(&MessageBody::MlStudioBody(request), &ctx).await {
            (MessageBody::MlStudioBody(_), false) => Ok(()),
            (MessageBody::Error(e), _) => Err(e),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_only_looks() {
    let project = project();
    let mut let_through = Vec::new();
    for (name, request) in project.work() {
        match project.ask(&project.viewer, request).await {
            Err(e)
                if e.code == ProtocolErrorCode::PolicyDenied
                    && e.reason
                        .as_ref()
                        .is_some_and(|r| r.code == VIEWER_ONLY_LOOKS) => {}
            other => let_through.push((name, other)),
        }
    }
    assert!(
        let_through.is_empty(),
        "a viewer was not refused: {let_through:#?}"
    );
    assert!(
        core_repository::get_vision_model(&project.state.db, &project.vision_model)
            .unwrap()
            .is_some(),
        "a refused viewer still deleted the published model"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_and_the_owner_are_not_stopped_by_the_role() {
    let project = project();
    for user in [&project.editor, &project.owner] {
        for (name, request) in project.work() {
            if let Err(e) = project.ask(user, request).await {
                // The model itself may still be unusable here; the role may not be the reason.
                let by_role = e.reason.as_ref().is_some_and(|r| {
                    [
                        VIEWER_ONLY_LOOKS,
                        OWNER_ONLY,
                        ADMIN_ONLY,
                        NO_WORK_PERMISSION,
                    ]
                    .contains(&r.code.as_str())
                });
                assert!(
                    !by_role && e.code != ProtocolErrorCode::AppUnavailable,
                    "{name}: {e:?}"
                );
            }
        }
    }
}

/// A stranger must not learn from the refusal that the project exists.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_is_told_nothing_about_the_project() {
    let project = project();
    let stranger = account(
        &project.state,
        &project.addon_id,
        "stranger",
        &[PERM_READ, PERM_WRITE],
    );
    for (name, request) in project.work() {
        let refusal = project.ask(&stranger, request).await.unwrap_err();
        assert_eq!(
            refusal.code,
            ProtocolErrorCode::NotFound,
            "{name}: {refusal:?}"
        );
    }
}

/// `mlstudio.read` is what every account has by default, and it promises to
/// browse projects, datasets, models and training runs.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_account_that_is_a_viewer_sees_the_whole_project() {
    let project = project();
    let guest = account(&project.state, &project.addon_id, "guest", &[PERM_READ]);
    repository::invite_member(&project.project_id, &project.owner, &guest, "viewer").unwrap();
    // Added the way an upload does it: a profile of anything but a table used to be refused as corrupt.
    let rows_id = finalize_dataset_upload(
        &project.owner,
        &project.project_id,
        "Questions",
        "questions.jsonl",
        br#"{"question":"a"}"#,
    )
    .unwrap()
    .dataset_id;
    let project_id = || project.project_id.clone();
    let looks = vec![
        (
            "resources",
            MlStudioPayload::ProjectResourcesRequest(
                tentaflow_protocol::MlStudioProjectResourcesRequest {
                    project_id: project_id(),
                },
            ),
        ),
        (
            "resource grants",
            MlStudioPayload::ProjectGrantsListRequest(
                tentaflow_protocol::MlStudioProjectGrantsListRequest {
                    project_id: project_id(),
                },
            ),
        ),
        (
            "running jobs",
            MlStudioPayload::JobsOverviewRequest(
                tentaflow_protocol::MlStudioJobsOverviewRequest {},
            ),
        ),
        (
            "published models",
            MlStudioPayload::VisionModelsListRequest(
                tentaflow_protocol::MlStudioVisionModelsListRequest {},
            ),
        ),
        (
            "schema",
            MlStudioPayload::SchemaGetRequest(tentaflow_protocol::MlStudioSchemaGetRequest {
                project_id: project_id(),
            }),
        ),
        (
            "lookup dictionaries",
            MlStudioPayload::LookupDictsListRequest(
                tentaflow_protocol::MlStudioLookupDictsListRequest {
                    project_id: project_id(),
                },
            ),
        ),
        (
            "dataset profile",
            MlStudioPayload::DatasetProfileRequest(
                tentaflow_protocol::MlStudioDatasetProfileRequest {
                    dataset_id: rows_id.clone(),
                },
            ),
        ),
        (
            "dataset rows",
            MlStudioPayload::DatasetRowsRequest(tentaflow_protocol::MlStudioDatasetRowsRequest {
                dataset_id: rows_id,
                limit: Some(10),
            }),
        ),
        (
            "images",
            MlStudioPayload::RecogImagesListRequest(
                tentaflow_protocol::MlStudioRecogImagesListRequest {
                    dataset_id: project.dataset_id.clone(),
                },
            ),
        ),
        (
            "one image",
            MlStudioPayload::RecogImageRequest(tentaflow_protocol::MlStudioRecogImageRequest {
                dataset_id: project.dataset_id.clone(),
                image_id: "1".to_string(),
            }),
        ),
        (
            "export status",
            MlStudioPayload::FtExportStatusRequest(
                tentaflow_protocol::MlStudioFtExportStatusRequest {
                    model_id: project.model_id.clone(),
                },
            ),
        ),
    ];
    let mut refused = Vec::new();
    for (name, request) in looks {
        if let Err(e) = project.ask(&guest, request).await {
            refused.push((name, e));
        }
    }
    assert!(
        refused.is_empty(),
        "a viewer could not look at: {refused:#?}"
    );
}
