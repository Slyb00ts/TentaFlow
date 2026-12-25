// =============================================================================
// File: tables/mod.rs - "Tabele i zapytania": tables and queries over the files
//       of "Magazyn danych".
//
//       The `tentaflow-tables` crate runs the programs (Lakekeeper with
//       PostgreSQL, Trino, Spark) and looks after them. This module gives it
//       its place: one node, one bucket of a store on that node, one key to
//       the bucket for each program, and the secrets, which stay sealed in the
//       database of that node.
//
//       The bucket belongs to nobody who could sign in: while the app has it,
//       the store lets in the three keys and no one else
//       (`db/repository/tables.rs::tables_in`).
// =============================================================================

pub mod files;
pub mod jobs;
pub mod journal;
pub mod native;
pub mod queries;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tentaflow_protocol::s3::{S3KeyScope, S3KeySpec};
use tentaflow_protocol::tables::TablesLimits;
use tentaflow_s3::store::lifecycle::{LifecycleConfig, LifecycleRule};
use tentaflow_tables::secrets::{Secrets, StoreKey, StoreKeys};
use tentaflow_tables::service::{self, Config, Service, Store};
use tentaflow_tables::stack::{Images, Memory, Stack};

use crate::addon::native_apps::global_settings_cipher;
use crate::db::repository::s3 as store_repo;
use crate::db::repository::tables as repo;
use crate::db::DbPool;
use crate::s3::setup::refusal;

use files::Files;
use journal::Journal;

pub use crate::db::repository::tables::TABLES_PACKAGE_ID as PACKAGE_ID;

/// The name of the new bucket; a number follows it when it is taken.
const BUCKET: &str = "tabele-i-zapytania";
const KEEP_COPIES: usize = 14;
/// The journal, in the directory of the app.
const QUERIES: &str = "queries.db";
/// Parts of uploads a program never finished go after so many days. A write cut
/// short leaves up to a few hundred MB, and no query may run longer than a day.
const UNFINISHED_DAYS: u32 = 2;

/// The programs of this node: the ones working, or the last ones, which may
/// still be on their way down.
static SERVICE: Mutex<Option<Arc<Service>>> = Mutex::new(None);

/// The journal of this node's queries, from the first start of the programs.
static JOURNAL: Mutex<Option<Arc<Journal>>> = Mutex::new(None);

/// What the tables name in the store, by the instance of the app: opened at
/// the first need, also while the programs are off.
static FILES: Mutex<BTreeMap<String, Arc<Files>>> = Mutex::new(BTreeMap::new());

/// One change of the settings at a time.
static CHANGING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The programs of this node, the ones on their way down included.
pub fn last() -> Option<Arc<Service>> {
    SERVICE.lock().clone()
}

/// The programs as long as nobody asked them to end.
pub fn running() -> Option<Arc<Service>> {
    last().filter(|s| !s.ending())
}

pub fn journal() -> Option<Arc<Journal>> {
    JOURNAL.lock().clone()
}

/// The files of the store the tables name; `None`: they were never checked
/// on this node.
pub fn files(db: &DbPool) -> Result<Option<Arc<Files>>> {
    let Some(instance) = repo::tables_instance(db)? else {
        return Ok(None);
    };
    let mut all = FILES.lock();
    if let Some(files) = all.get(&instance) {
        return Ok(Some(files.clone()));
    }
    let path = crate::s3::instance_data_dir(&instance)?.join(files::FILES);
    if !path.exists() {
        return Ok(None);
    }
    let files = Arc::new(Files::open(&path)?);
    all.insert(instance, files.clone());
    Ok(Some(files))
}

fn open_files(instance_id: &str, data_dir: &Path) -> Result<()> {
    let mut all = FILES.lock();
    if !all.contains_key(instance_id) {
        let files = Files::open(&data_dir.join(files::FILES))?;
        all.insert(instance_id.to_string(), Arc::new(files));
    }
    Ok(())
}

/// The list of files of an instance of the app, in a test.
#[cfg(test)]
pub fn files_at(instance_id: &str, files: Arc<Files>) {
    FILES.lock().insert(instance_id.to_string(), files);
}

/// What a query may take, as the administrator set it.
pub fn limits(db: &DbPool) -> Result<TablesLimits> {
    Ok(repo::tables_settings(db)?
        .map(|s| s.limits)
        .unwrap_or_default())
}

fn memory(limits: &TablesLimits) -> Memory {
    Memory {
        queries: limits.memory_gb * 1024,
        ..Memory::default()
    }
}

/// Containers of another TentaFlow on the same host have other names.
fn project(data_dir: &Path) -> String {
    let id = Sha256::digest(data_dir.as_os_str().as_encoded_bytes());
    format!("tentaflow-tables-{}", hex::encode(&id[..4]))
}

fn seal_context(instance_id: &str) -> Vec<u8> {
    format!("tables-programs:{instance_id}").into_bytes()
}

fn unsealed(db: &DbPool, instance_id: &str) -> Result<Secrets> {
    let sealed = repo::tables_secrets(db, instance_id)?;
    let sealed = sealed.context("the secrets of the programs are not on this node")?;
    let cipher = global_settings_cipher().context("no settings cipher")?;
    let plain = cipher.decrypt_bound(&sealed, &seal_context(instance_id))?;
    Ok(serde_json::from_str(&plain.value)?)
}

/// Makes the programs of this node what the settings say. Safe to call again.
pub fn apply(db: &DbPool, instance_id: &str, data_dir: &Path) -> Result<()> {
    let node = crate::s3::local_node_id();
    let settings = repo::tables_settings(db)?.filter(|s| s.on && s.node_id == node);
    let mut place = SERVICE.lock();
    let Some(settings) = settings else {
        if let Some(service) = place.as_ref() {
            service.end(true);
        }
        return Ok(());
    };
    let memory = memory(&settings.limits);
    if place
        .as_ref()
        .is_some_and(|s| !s.ending() && s.memory() == memory)
    {
        return Ok(());
    }
    tokio::runtime::Handle::try_current().map_err(|_| anyhow!("no tokio runtime"))?;
    {
        let mut journal = JOURNAL.lock();
        if journal.is_none() {
            *journal = Some(Arc::new(Journal::open(&data_dir.join(QUERIES))?));
        }
        if let Some(journal) = journal.as_ref() {
            journal.keep(settings.limits.journal_days);
        }
    }
    open_files(instance_id, data_dir)?;
    files::every_day(db.clone());
    let store_instance = settings.store_instance;
    let config = Config {
        project: project(data_dir),
        data: data_dir.to_path_buf(),
        memory,
        images: Images::current(),
        bucket: settings.bucket,
        owner: repo::TABLES_OWNER.into(),
        keep_copies: KEEP_COPIES,
        store: Arc::new(move || {
            let run = crate::s3::running(&store_instance)?;
            Some(Store {
                engine: run.engine.clone(),
                service: run.service.clone(),
            })
        }),
        rights: {
            let db = db.clone();
            Arc::new(move |asked| {
                files::decide(asked).unwrap_or_else(|| queries::decide(&db, asked))
            })
        },
    };
    let secrets = unsealed(db, instance_id)?;
    *place = Some(Arc::new(service::start(config, secrets, place.clone())?));
    Ok(())
}

/// Asks the programs of this node to end, with a copy of the list of tables.
pub fn end() {
    if let Some(service) = last() {
        service.end(true);
    }
}

/// Ends the programs of this node and waits until their containers are gone,
/// also those an earlier start of TentaFlow left.
async fn gone(data_dir: &Path) -> Result<()> {
    end();
    if let Some(service) = last() {
        service.ended().await?;
    } else if data_dir.join("database").exists() {
        let stack = Stack::new(
            &project(data_dir),
            data_dir.to_path_buf(),
            Memory::default(),
        );
        stack.down().await?;
    }
    // Its files go with the directory of the app.
    *JOURNAL.lock() = None;
    FILES.lock().clear();
    Ok(())
}

/// Who turns the app on, and where.
pub struct Place<'a> {
    pub db: &'a DbPool,
    pub instance_id: &'a str,
    pub org_id: &'a str,
    pub actor: &'a str,
}

impl Place<'_> {
    fn data_dir(&self) -> Result<PathBuf> {
        crate::s3::instance_data_dir(self.instance_id)
    }

    /// The stores running on this node that belong to the organization.
    pub fn stores(&self) -> Result<Vec<String>> {
        let mut ours = Vec::new();
        for (id, _) in crate::s3::all_running() {
            let org = store_repo::s3_instance_org(self.db, &id)?;
            if org.as_deref() == Some(self.org_id) {
                ours.push(id);
            }
        }
        ours.sort();
        Ok(ours)
    }

    /// Turns the app on here. `may_use` says whether the person may take room
    /// in a store.
    pub async fn turn_on(&self, store: Option<&str>, may_use: impl Fn(&str) -> bool) -> Result<()> {
        let _changing = CHANGING.lock().await;
        let node = crate::s3::local_node_id();
        let before = repo::tables_settings(self.db)?;
        if let Some(there) = before.as_ref().filter(|s| s.node_id != node) {
            // Its list of tables is on that node.
            return Err(refusal(
                "tables_elsewhere",
                [("node", there.node_id.clone())],
                "the tables are on another node",
            ));
        }
        let kept = before.as_ref().map(|s| s.store_instance.as_str());
        let store = self.store(kept, store)?;
        if !may_use(&store) {
            return Err(refusal(
                "role",
                [("permission", "s3.admin".into())],
                "s3.admin of the store is needed",
            ));
        }
        match before {
            Some(settings) => {
                let on = repo::TablesSettings {
                    on: true,
                    ..settings
                };
                self.save(&on, None, "tables.turn_on")?;
            }
            None => self.set_up(&store, node).await?,
        }
        apply(self.db, self.instance_id, &self.data_dir()?)
    }

    pub async fn turn_off(&self) -> Result<()> {
        let _changing = CHANGING.lock().await;
        if let Some(settings) = repo::tables_settings(self.db)?.filter(|s| s.on) {
            let off = repo::TablesSettings {
                on: false,
                ..settings
            };
            self.save(&off, None, "tables.turn_off")?;
        }
        end();
        Ok(())
    }

    /// Sets what a query may take. Other memory starts the programs anew.
    pub async fn set_limits(&self, limits: &TablesLimits) -> Result<()> {
        let _changing = CHANGING.lock().await;
        for (field, value, may) in [
            ("minutes", u64::from(limits.minutes), 1..=1440),
            ("file_rows", limits.file_rows, 1_000..=10_000_000),
            ("memory_gb", u64::from(limits.memory_gb), 4..=1024),
            ("journal_days", u64::from(limits.journal_days), 30..=3650),
        ] {
            if !may.contains(&value) {
                let (least, most) = (may.start().to_string(), may.end().to_string());
                return Err(refusal(
                    "tables_limit",
                    [("field", field.into()), ("least", least), ("most", most)],
                    "a limit is too small or too big",
                ));
            }
        }
        let before = repo::tables_settings(self.db)?;
        let before = before.ok_or_else(|| refusal("tables_off", [], "the app was never on"))?;
        let now = repo::TablesSettings {
            limits: *limits,
            ..before
        };
        self.save(&now, None, "tables.limits")?;
        if now.on {
            apply(self.db, self.instance_id, &self.data_dir()?)?;
        }
        Ok(())
    }

    fn save(
        &self,
        settings: &repo::TablesSettings,
        secrets: Option<&str>,
        action: &str,
    ) -> Result<()> {
        repo::tables_settings_set(
            self.db,
            self.instance_id,
            settings,
            secrets,
            action,
            self.actor,
        )
    }

    /// The store of the tables: the one they are in, or else the one asked
    /// for, or the only one there is.
    fn store(&self, kept: Option<&str>, asked: Option<&str>) -> Result<String> {
        if let Some(kept) = kept {
            if asked.is_some_and(|a| a != kept) {
                return Err(refusal(
                    "tables_other_store",
                    [("store", kept.to_string())],
                    "the tables are in another store",
                ));
            }
            return Ok(kept.to_string());
        }
        let mut stores = self.stores()?;
        match asked {
            Some(asked) if stores.iter().any(|s| s == asked) => Ok(asked.to_string()),
            None if stores.len() == 1 => Ok(stores.remove(0)),
            None if stores.len() > 1 => Err(refusal(
                "tables_which_store",
                [],
                "there are several stores on this node",
            )),
            _ => Err(refusal(
                "tables_no_store",
                [],
                "no such store runs on this node",
            )),
        }
    }

    /// The bucket, the keys and the secrets.
    async fn set_up(&self, store: &str, node: String) -> Result<()> {
        let (bucket, bucket_id) = self.bucket(store).await?;
        let keys = self.keys(store, &bucket, &bucket_id, &node)?;
        let ids = [&keys.catalog, &keys.queries, &keys.jobs].map(|k| k.id.clone());
        let saved = (|| {
            let cipher = global_settings_cipher().context("no settings cipher")?;
            let secrets = serde_json::to_string(&Secrets::new(keys)?)?;
            let sealed = cipher.encrypt_bound(&secrets, &seal_context(self.instance_id))?;
            let settings = repo::TablesSettings {
                org_id: self.org_id.to_string(),
                node_id: node.clone(),
                store_instance: store.to_string(),
                bucket,
                bucket_id,
                keys: ids.to_vec(),
                on: true,
                limits: TablesLimits::default(),
            };
            self.save(&settings, Some(&sealed), "tables.turn_on")
        })();
        if saved.is_err() {
            // The bucket is found again next time.
            self.forget_keys(&ids, &node);
        }
        saved
    }

    fn forget_keys(&self, ids: &[String], node: &str) {
        for id in ids {
            let gone = store_repo::s3_key_delete(self.db, id, Some(self.actor), Some(node));
            if let Err(e) = gone {
                tracing::warn!("tables: the key {id} stays: {e:#}");
            }
        }
    }

    /// The bucket an earlier installation left, with its tables, or a new one.
    async fn bucket(&self, store: &str) -> Result<(String, String)> {
        let run = crate::s3::running(store).context("the store does not run")?;
        let owner = tentaflow_s3::Principal {
            owner_id: repo::TABLES_OWNER.into(),
            tenant: Some(self.org_id.to_string()),
            ..Default::default()
        };
        for number in 1..100 {
            let name = match number {
                1 => BUCKET.to_string(),
                n => format!("{BUCKET}-{n}"),
            };
            if let Some(there) = store_repo::s3_bucket_get(self.db, store, &name)? {
                let left = there.owner_subject() == repo::TABLES_OWNER
                    && there.org_id == self.org_id
                    && there.home_node == crate::s3::local_node_id();
                if left {
                    return Ok((name, there.bucket_id));
                }
                continue;
            }
            let made = run.engine.create_bucket(&name, &owner, false).await?;
            let unfinished = LifecycleRule {
                id: "unfinished-uploads".into(),
                enabled: true,
                prefix: Some(String::new()),
                filter: None,
                expiration: None,
                noncurrent: None,
                abort_mpu_days: Some(UNFINISHED_DAYS),
            };
            let rules = LifecycleConfig {
                rules: vec![unfinished],
            };
            let set = run.engine.put_bucket_lifecycle(&name, Some(rules), None);
            tentaflow_s3::authz::on_bucket(&name, &made.bucket_id, set).await?;
            return Ok((name, made.bucket_id));
        }
        Err(anyhow!("no free name for the bucket of the tables"))
    }

    /// A key for each program, to the folder of the tables only.
    fn keys(&self, store: &str, bucket: &str, bucket_id: &str, node: &str) -> Result<StoreKeys> {
        let cipher = global_settings_cipher().context("no settings cipher")?;
        let mut made: Vec<String> = Vec::new();
        let mut key = |name: &str| -> Result<StoreKey> {
            let spec = S3KeySpec {
                name: format!("Tabele i zapytania: {name}"),
                kind: "service".into(),
                project_id: None,
                expires_at_ms: None,
                scope: S3KeyScope {
                    prefixes: vec![format!("{bucket}/{}/", tentaflow_tables::catalog::FOLDER)],
                    actions: vec!["read".into(), "write".into()],
                    ..Default::default()
                },
            };
            let rights = [store_repo::KeyRight {
                bucket: bucket.to_string(),
                bucket_id: bucket_id.to_string(),
                actions: spec.scope.actions.clone(),
            }];
            let (row, secret) = crate::s3::keys::create(
                self.db,
                &cipher,
                store,
                self.org_id,
                &spec,
                &rights,
                None,
                self.actor,
                Some(node),
            )?;
            made.push(row.access_key_id.clone());
            Ok(StoreKey {
                id: row.access_key_id,
                secret: secret.to_string(),
            })
        };
        let all = (|| {
            Ok(StoreKeys {
                catalog: key("Lakekeeper")?,
                queries: key("Trino")?,
                jobs: key("Spark")?,
            })
        })();
        if all.is_err() {
            self.forget_keys(&made, node);
        }
        all
    }
}
