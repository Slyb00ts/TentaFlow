// ============ File: places.rs - Where the entries of the catalogue are kept, told only to a reader who may open that place. ============

use super::{json, Actor, Error, Result};
use crate::bus::instance::BusInstanceId;
use crate::db::repository::list_package_instances;
use crate::dispatch::{app_gate, ml_studio, project_studio, s3, HandlerContext};
use crate::{ml_studio::repository as studies, project_studio::repository as projects};
use rusqlite::params;
use std::collections::{BTreeMap, HashMap};
use tentaflow_protocol::compliance::{AssetLabel, DataResult};
use tentaflow_protocol::project_studio::access::{ProjectArea, ProjectPermissionLevel};

struct Entry {
    label: AssetLabel,
    namespace: String,
    native: String,
    /// What a file came to its project from.
    source: Option<String>,
}

/// The names of the listed assets and of the places they are kept in. Each place is asked by its
/// own rules at this moment; one that is refused, gone or cannot be read leaves its assets without
/// a place, never the reader without the assets.
pub(crate) fn labels(ctx: &HandlerContext, ids: &[String]) -> Result<DataResult> {
    let mut entries = entries(ctx, ids)?;
    in_projects(ctx, &mut entries);
    in_studies(ctx, &mut entries);
    on_buses(ctx, &mut entries);
    in_buckets(ctx, &mut entries);
    Ok(DataResult::Labels {
        assets: entries.into_iter().map(|entry| entry.label).collect(),
    })
}

fn entries(ctx: &HandlerContext, ids: &[String]) -> Result<Vec<Entry>> {
    if ids.len() > 512 || ids.iter().any(|id| id.len() > 256) {
        return Err(Error::Invalid("linked assets"));
    }
    let scope = ctx.org_context.as_ref().ok_or(Error::Denied)?;
    let conn = ctx.state.db.read().map_err(|_| Error::Unavailable)?;
    let tx = conn.unchecked_transaction()?;
    Actor::load(&tx, scope, &ctx.state.local_node_id)?.require("compliance.catalog.read")?;
    let mut statement = tx.prepare(
        "SELECT a.asset_id,a.name,a.kind,a.updated_at,a.removed_at IS NOT NULL,a.namespace_id,a.native_id,
           CASE a.kind WHEN 'project_file' THEN json_extract(v.manifest,'$.source') END
         FROM data_assets a JOIN data_versions v ON v.org_id=a.org_id AND v.asset_id=a.asset_id
           AND v.version_id=a.current_version
         WHERE a.org_id=?1 AND a.asset_id IN (SELECT value FROM json_each(?2))",
    )?;
    let found = statement
        .query_map(params![scope.org_id, json(&ids)?], |r| {
            Ok(Entry {
                label: AssetLabel {
                    asset_id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                    place: vec![],
                    updated_at: r.get(3)?,
                    removed: r.get(4)?,
                },
                namespace: r.get(5)?,
                native: r.get(6)?,
                source: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

/// The assets of `kinds` by the key the catalogue has for their place.
fn held<'a>(entries: &'a mut [Entry], kinds: &[&str]) -> BTreeMap<String, Vec<&'a mut Entry>> {
    let mut places: BTreeMap<String, Vec<&'a mut Entry>> = BTreeMap::new();
    for entry in entries.iter_mut() {
        if kinds.contains(&entry.label.kind.as_str()) {
            places
                .entry(entry.namespace.clone())
                .or_default()
                .push(entry);
        }
    }
    places
}

fn folder(path: &str) -> Option<String> {
    let (folder, _) = path.rsplit_once('/')?;
    let folder = folder.trim_matches('/');
    (!folder.is_empty()).then(|| folder.to_owned())
}

/// A file has the source and the folder it came with only for a reader of that project's knowledge.
fn in_projects(ctx: &HandlerContext, entries: &mut [Entry]) {
    let Ok(org) = project_studio::require_read(ctx) else {
        return;
    };
    let kinds = ["project_file", "project_attachment", "project_url"];
    for (id, files) in held(entries, &kinds) {
        let Ok((project, access)) = project_studio::require_project_access(ctx, org, &id) else {
            continue;
        };
        // The list of projects leaves out one that ended, so it is not named here either.
        if access.ended {
            continue;
        }
        let mut known = HashMap::new();
        if access.allows(ProjectArea::Knowledge, ProjectPermissionLevel::Read) {
            let (sources, natives): (Vec<&str>, Vec<&str>) = files
                .iter()
                .filter_map(|file| Some((file.source.as_deref()?, file.native.as_str())))
                .unzip();
            match projects::read_file_places(&project.dir_path, &sources, &natives) {
                Ok(found) => known = found,
                Err(error) => tracing::warn!(%error, "sources of catalogued files"),
            }
        }
        for file in files {
            file.label.place.push(project.name.clone());
            if let Some(source) = &file.source {
                file.label.place.extend(known.get(source).cloned());
                let path = known.get(&file.native);
                file.label.place.extend(path.and_then(|path| folder(path)));
            }
        }
    }
}

fn in_studies(ctx: &HandlerContext, entries: &mut [Entry]) {
    let Ok(org) = ml_studio::require_read(ctx) else {
        return;
    };
    for (id, datasets) in held(entries, &["ml_dataset"]) {
        match studies::get_project(&org.user_id, &id) {
            Ok(Some(study)) if study.project.org_id == org.org_id => {
                for dataset in datasets {
                    dataset.label.place.push(study.project.name.clone());
                }
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "projects of catalogued datasets"),
        }
    }
}

/// The only bus a reader may open tells no two topics apart, so it is not named.
fn on_buses(ctx: &HandlerContext, entries: &mut [Entry]) {
    let topics = held(entries, &["bus_input", "bus_records"]);
    if topics.is_empty() {
        return;
    }
    const PACKAGE: &str = BusInstanceId::PACKAGE_ID;
    let buses: HashMap<String, String> = match list_package_instances(&ctx.state.db, PACKAGE) {
        Ok(all) => all
            .into_iter()
            .filter(|(id, ..)| {
                app_gate::require_instance_permission(ctx, PACKAGE, id, "bus.read").is_ok()
            })
            .map(|(id, _, name)| (id, name))
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "buses of catalogued topics");
            return;
        }
    };
    if buses.len() < 2 {
        return;
    }
    for (id, topics) in topics {
        for topic in topics {
            topic.label.place.extend(buses.get(&id).cloned());
        }
    }
}

fn in_buckets(ctx: &HandlerContext, entries: &mut [Entry]) {
    for (id, files) in held(entries, &["s3_object"]) {
        // `<object id>/<key>`: a key may be given to another object later.
        let keys: Vec<&str> = files
            .iter()
            .map(|file| file.native.split_once('/').map_or("", |(_, key)| key))
            .collect();
        match s3::known_files(ctx, &id, &keys) {
            Ok(Some((bucket, readable))) => {
                let folders: Vec<_> = keys.iter().map(|key| folder(key)).collect();
                for ((file, readable), folder) in files.into_iter().zip(readable).zip(folders) {
                    file.label.place.push(bucket.clone());
                    file.label.place.extend(folder.filter(|_| readable));
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(code = ?error.code, "buckets of catalogued files"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::governance::{catalog, digest};
    use crate::dispatch::{app_gate::test_support::install_app, state::AppState};
    use crate::project_studio::{models::MemberInput, project_db};
    use std::sync::Arc;

    const ORG: &str = "org-default";

    /// Somebody who may read the catalogue of the organization, and nothing else yet.
    fn keeper(state: &Arc<AppState>, name: &str) -> HandlerContext {
        let user =
            crate::db::repository::create_user_account(&state.db, name, "$test$hash", name, "")
                .unwrap();
        let added = state.db.write().unwrap().execute(
            "INSERT OR REPLACE INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
             SELECT ?1,?2,role_id,'2026-12-22T10:00:00Z','test' FROM roles WHERE name='dpo'",
            [ORG, &user],
        );
        assert_eq!(added.unwrap(), 1);
        let scope = crate::services::rbac::resolve_org_context(&state.db, &user, Some(ORG));
        crate::dispatch::test_handler_context(state.clone(), None, Some(scope.unwrap()))
    }

    /// Two files of one name in two sources of a project: its member is told where each is, another
    /// reader of the catalogue only that there are two, and so is the member once they are out.
    #[test]
    fn a_place_is_told_only_to_who_may_open_it_now() {
        let root = tempfile::tempdir().unwrap();
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let state = AppState::for_test();
        install_app(&state, "projekty", &["project_studio.read"]);
        let (member, stranger) = (keeper(&state, "member"), keeper(&state, "stranger"));
        let user = member.org_context.as_ref().unwrap().user_id.clone();
        let project = format!("places-{}", uuid::Uuid::new_v4());
        let dir = root.path().join(&project);
        std::fs::create_dir_all(&dir).unwrap();
        projects::create_project(
            &project,
            ORG,
            &project,
            "",
            "custom",
            "[\"knowledge\"]",
            "owner",
            &dir.to_string_lossy(),
            "",
            None,
            false,
            false,
            false,
            &[MemberInput {
                user_id: user.clone(),
                functions: vec!["developer".into()],
                project_admin: false,
                expires_at: None,
            }],
        )
        .unwrap();
        // The registry of projects outlives the test, like its pool.
        std::mem::forget(root);

        let content = project_db::open(&project).unwrap();
        let sha = digest(b"request");
        let ids = [
            ("templates", "Templates", "request.txt"),
            ("archive", "Archive", "2026/new/request.txt"),
        ]
        .map(|(source, name, path)| {
            projects::create_source(&content, source, "document", name, "{}", "owner").unwrap();
            let file = projects::upsert_source_file(&content, source, path, &sha, 7, "text/plain")
                .unwrap();
            let source = catalog::Source {
                kind: "project_file",
                namespace: &project,
                native_id: &file,
                name: "request.txt",
                source_version: &sha,
                digest: &sha,
                manifest: &serde_json::json!({"source": source}),
                owner: None,
            };
            catalog::register(&state.db, ORG, source).unwrap().asset_id
        });
        let places = |ctx: &HandlerContext| {
            let DataResult::Labels { assets } = labels(ctx, &ids).unwrap() else {
                panic!()
            };
            ids.clone().map(|id| {
                let found = assets.iter().find(|asset| asset.asset_id == id).unwrap();
                assert_eq!((found.name.as_str(), found.removed), ("request.txt", false));
                found.place.clone()
            })
        };
        let nowhere: [Vec<String>; 2] = Default::default();

        assert_eq!(
            places(&member),
            [
                vec![project.clone(), "Templates".into()],
                vec![project.clone(), "Archive".into(), "2026/new".into()]
            ]
        );
        assert_eq!(places(&stranger), nowhere);
        assert!(projects::remove_member(&project, &user).unwrap());
        assert_eq!(places(&member), nowhere);

        let mut blind = stranger.clone();
        let scope = blind.org_context.as_mut().unwrap();
        scope.permissions.remove("compliance.catalog.read");
        assert!(matches!(labels(&blind, &ids), Err(Error::Denied)));
        let many = vec![ids[0].clone(); 513];
        assert!(matches!(labels(&stranger, &many), Err(Error::Invalid(_))));
    }
}
