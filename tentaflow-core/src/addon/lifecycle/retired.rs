// ============ File: retired.rs - Remove Notes' private analysis artifacts after adoption of Core knowledge ============

use anyhow::Result;
use rusqlite::params;

use super::parse_manifest_toml;
use crate::db::DbPool;
use crate::services::vector::{NamespaceLocation, NamespaceManager};

const ALIASES: [&str; 2] = ["notes-llm", "notes-embeddings"];
const INDICES: [&str; 2] = ["notes", "entities"];

/// An instance pins a version. A newer catalog package alone says nothing
/// about the code that is still using the instance's local data. Check both
/// the package identity and the persisted instance manifest under one lock.
fn targets(db: &DbPool, instance: Option<&str>) -> Result<Vec<(String, String, String)>> {
    let mut conn = db.write()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let instances = tx
        .prepare(
            "SELECT a.addon_id, a.manifest_json FROM addons a
             JOIN addon_packages p ON p.package_id=a.package_id AND p.version=a.package_version
             WHERE a.package_id='notes' AND p.source='bundled'
               AND (?1 IS NULL OR a.addon_id=?1)",
        )?
        .query_map([instance], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut targets = Vec::new();
    for (addon, raw) in instances {
        let Ok(manifest) = parse_manifest_toml(&raw) else {
            continue;
        };
        if manifest.addon_id != addon || !manifest.knowledge_sources.iter().any(|id| id == "notes")
        {
            continue;
        }
        // Addon-owned aliases are local derived state. Manual aliases belong
        // to the administrator and have a separate replication ledger.
        for alias in ALIASES {
            if manifest.aliases.iter().any(|a| a.id == alias)
                || manifest.uses_aliases.iter().any(|a| a.id == alias)
            {
                continue;
            }
            tx.execute(
                "DELETE FROM addon_uses_alias WHERE addon_id=?1 AND alias_target_name=?2",
                params![addon, alias],
            )?;
            tx.execute(
                "DELETE FROM model_aliases WHERE alias=?2 AND id IN (
                    SELECT alias_id FROM model_alias_owners
                    WHERE owner_type='addon' AND owner_id=?1
                 )",
                params![addon, alias],
            )?;
        }
        for ns in INDICES {
            if manifest.vector_namespaces.iter().any(|v| v.name == ns) {
                continue;
            }
            let mut rows = tx.prepare(
                "SELECT org_id FROM addon_vector_namespaces WHERE addon_id=?1 AND namespace=?2",
            )?;
            for org in rows.query_map(params![addon, ns], |row| row.get::<_, String>(0))? {
                targets.push((org?, addon.clone(), ns.to_owned()));
            }
        }
    }
    tx.commit()?;
    Ok(targets)
}

fn remove_indices(
    vectors: &NamespaceManager,
    targets: Vec<(String, String, String)>,
) -> Result<()> {
    let mut failure = None;
    for (org, addon, namespace) in targets {
        if let Err(e) = vectors.delete_namespace(&org, &addon, &namespace, NamespaceLocation::Addon)
        {
            tracing::warn!(%org, %addon, %namespace, "could not remove retired analysis index: {e}");
            failure = Some(e);
        }
    }
    if let Some(e) = failure {
        return Err(e.into());
    }
    Ok(())
}

/// Never roll back an installed package because a previously open index
/// is busy. Its registry row lets the next process start retry the removal.
pub(in crate::addon) fn reconcile(db: &DbPool, instance: Option<&str>) {
    let outcome = targets(db, instance).and_then(|pending| {
        if pending.is_empty() {
            return Ok(());
        }
        remove_indices(crate::services::vector_namespace_manager(db), pending)
    });
    if let Err(e) = outcome {
        tracing::warn!("cleanup of retired Notes analysis will be retried on startup: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Arc};

    #[test]
    fn only_migrated_notes_lose_their_own_analysis_aliases_and_vector_data() -> Result<()> {
        let conn = rusqlite::Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON")?;
        crate::db::migrations::run(&conn)?;
        let root = tempfile::tempdir()?;
        let notes = "notes-abcd1234";
        let other = "notes-efab1234";
        let old = "notes-00000000";
        let base_manifest = include_str!("../../../addons/notes/manifest.toml");
        let manifest =
            |id: &str| base_manifest.replacen("id = \"notes\"", &format!("id = \"{id}\""), 1);
        conn.execute_batch(
            "INSERT INTO addon_packages (package_id,version) VALUES ('notes','1'),('elsewhere','1');",
        )?;
        for (id, package, raw) in [
            (notes, "notes", manifest(notes)),
            (other, "elsewhere", manifest(other)),
            (
                old,
                "notes",
                format!("[addon]\nid='{old}'\nname='Old'\nversion='1.0.0'\nwasm_file='addon.wasm'"),
            ),
        ] {
            conn.execute(
                "INSERT INTO addons (addon_id,name,version,package_id,package_version,manifest_json)
                 VALUES (?1,?1,'1',?2,'1',?3)",
                params![id, package, raw],
            )?;
        }
        for alias in ["notes-llm", "notes-embeddings", "notes-stt"] {
            conn.execute(
                "INSERT INTO model_aliases(alias,target_model) VALUES (?1,'bound-model')",
                [alias],
            )?;
            conn.execute(
                "INSERT INTO model_alias_owners(alias_id,owner_type,owner_id)
                 VALUES (last_insert_rowid(),'addon',?1)",
                [notes],
            )?;
            conn.execute(
                "INSERT INTO addon_uses_alias(addon_id,alias_target_name,required,reason,grant_status,created_at)
                 VALUES (?1,?2,0,'test','auto_granted',1)",
                params![notes, alias],
            )?;
        }

        let data = |org: &str, id: &str, ns: &str| {
            root.path()
                .join(org)
                .join(id)
                .join("vectors")
                .join(format!("{ns}.usearch"))
        };
        let misplaced = root.path().join("unrelated");
        fs::write(&misplaced, "private")?;
        for (org, id, ns) in [
            ("org-a", notes, "notes"),
            ("org-b", notes, "entities"),
            ("org-a", notes, "keep"),
            ("org-a", other, "notes"),
            ("org-a", old, "entities"),
        ] {
            let path = data(org, id, ns);
            fs::create_dir_all(path.parent().unwrap())?;
            if ns == "entities" {
                fs::create_dir(&path)?;
                fs::write(path.join("index"), "vectors")?;
            } else {
                fs::write(&path, "vectors")?;
            }
            // A stale registry path may refer to a different resource.
            let recorded = if org == "org-b" { &misplaced } else { &path };
            conn.execute(
                "INSERT INTO addon_vector_namespaces
                 (org_id,addon_id,namespace,dim,metric,file_path,created_at,updated_at)
                 VALUES (?1,?2,?3,3,'cosine',?4,datetime('now'),datetime('now'))",
                params![org, id, ns, recorded.to_string_lossy()],
            )?;
        }
        let db = Arc::new(crate::db::Db::from_connection(conn));
        let vectors = NamespaceManager::with_root(db.clone(), root.path().to_path_buf());
        let pending = targets(&db, Some(notes))?;
        assert_eq!(pending.len(), 2);
        assert!(remove_indices(&vectors, pending).is_err());
        assert_eq!(fs::read_to_string(&misplaced)?, "private");
        assert!(!data("org-a", notes, "notes").exists());
        assert!(data("org-b", notes, "entities").exists());
        {
            let conn = db.write()?;
            assert_eq!(conn.query_row(
                "SELECT a.alias || '=' || a.target_model FROM model_aliases a JOIN addon_uses_alias u
                 ON a.alias=u.alias_target_name WHERE u.addon_id=?1", [notes], |r| r.get::<_, String>(0)
            )?, "notes-stt=bound-model");
            assert_eq!(
                conn.query_row("SELECT COUNT(*) FROM model_aliases", [], |r| r
                    .get::<_, i64>(0))?,
                1
            );
            conn.execute_batch(
                "INSERT INTO model_aliases(alias,target_model) VALUES ('notes-llm','manual');
                 INSERT INTO model_alias_owners(alias_id,owner_type) VALUES (last_insert_rowid(),'manual');",
            )?;
            conn.execute(
                "UPDATE addon_vector_namespaces SET file_path=?1 WHERE org_id='org-b'",
                [data("org-b", notes, "entities").to_string_lossy()],
            )?;
        }
        let retry = targets(&db, None)?;
        assert_eq!(retry.len(), 1);
        remove_indices(&vectors, retry)?;
        assert!(targets(&db, None)?.is_empty());
        assert!(!data("org-b", notes, "entities").exists());
        for (id, ns) in [(notes, "keep"), (other, "notes"), (old, "entities")] {
            assert!(data("org-a", id, ns).exists());
        }
        let conn = db.read()?;
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM addon_vector_namespaces", [], |r| r
                .get::<_, i64>(0))?,
            3
        );
        assert_eq!(
            conn.query_row(
                "SELECT target_model FROM model_aliases WHERE alias='notes-llm'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "manual"
        );
        Ok(())
    }
}
