// =============================================================================
// File: s3/index/mod.rs - the index of files of one instance on this node.
//
//       It answers a search across buckets (`tentaflow_s3::search`): by name,
//       date, size, kind and descriptive fields. The truth stays in the
//       databases of the buckets; the index holds only what is searched for
//       and can be made anew from them at any time.
//
//       A loop takes over what changes. The bucket notes every change in the
//       transaction that made it, the index stores it together with a new
//       token, and only then the bucket drops the note
//       (`tentaflow_s3::store::feed`). So nothing is lost when the node stops
//       at any point, a change taken twice changes nothing, and an index and
//       a bucket that name different tokens know that one of them came from
//       an older copy: that bucket is read again from the start.
//
//       Where it is kept is the node's choice (`S3NodeSettings::index_db`):
//       a file next to the node's other data (`file.rs`) or a PostgreSQL
//       database (`pg.rs`). Another choice starts an empty index, which fills
//       itself.
// =============================================================================

mod file;
mod pg;
mod plan;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use parking_lot::Mutex;
use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::s3::{S3IndexDb, S3IndexDbChoice, S3IndexHealth};
use tentaflow_s3::search::{bucket_number, folded, Asked, Found, FoundFile, Place};
use tentaflow_s3::store::feed::{Change, Changes, Following, Listed};
use tentaflow_s3::store::Engine;
use tentaflow_s3::BucketRecord;

use super::setup::refusal;
use crate::bus::bridge::journal::PgSettings;
use crate::bus::bridge::model::BridgeConfig;
use crate::bus::bridge::store as bridge_store;
use crate::bus::bridge::supervisor::parse_hosts;
use crate::db::repository::bus_bridges::DbBusBridge;
use crate::db::repository::s3 as repo;
use crate::db::DbPool;
use crate::metrics::traffic::ship::{pg_journal, BridgeSource};
use crate::services::environment::get_node_environment;
use plan::{Dialect, Plan, Sql};

const TICK: Duration = Duration::from_secs(1);
/// Versions taken over, or read from a bucket, at once.
const BATCH: usize = 500;
/// Rows of a bucket that is read again taken away at once.
const CLEAR: usize = 2_000;
/// Between two steps of a long reading: the disks and the bucket belong to
/// the ordinary requests first.
const BREATH: Duration = Duration::from_millis(5);
/// How long one question of the engine may walk through the files.
const WALKS_FOR: Duration = Duration::from_millis(500);
/// Files walked through at once: few at first, since an unfiltered search is
/// answered by the first ones.
const STRETCH: usize = 500;
const LONGEST_STRETCH: usize = 16_000;

/// A version as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    seq: i64,
    key: String,
    /// The key in the form names are compared in.
    name: String,
    latest: bool,
    size: i64,
    modified_ms: i64,
    kind: Option<&'static str>,
    sha256: Option<String>,
    /// Fields and tags, in the form of [`plan::field`] and [`plan::value`].
    said: Vec<(String, String)>,
}

impl From<Listed> for Row {
    fn from(l: Listed) -> Self {
        let meta = l.meta.iter().map(|(n, v)| (plan::field(n), plan::value(v)));
        let tags = l.tags.iter().map(|(n, v)| (plan::tag(n), plan::value(v)));
        let mut said: Vec<_> = meta.chain(tags).collect();
        said.sort();
        said.dedup();
        Self {
            seq: l.seq,
            name: folded(&l.key),
            key: l.key,
            latest: l.latest,
            size: i64::try_from(l.size).unwrap_or(i64::MAX),
            modified_ms: l.modified_ms,
            kind: l.class.as_ref().map(|c| c.kind_str()),
            sha256: l.sha256,
            said,
        }
    }
}

/// How far the index has come with a bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// What it knew before is taken away.
    Clear,
    /// The bucket is read; the next page begins after this version.
    Read(String, i64),
    /// Everything is known, changes are taken over.
    Follow,
}

impl Step {
    /// The columns `step`, `at_key` and `at_seq`.
    fn columns(&self) -> (i64, Option<&str>, Option<i64>) {
        match self {
            Self::Clear => (0, None, None),
            Self::Read(key, seq) => (1, Some(key), Some(*seq)),
            Self::Follow => (2, None, None),
        }
    }

    fn of(step: i64, at_key: Option<String>, at_seq: Option<i64>) -> Self {
        match (step, at_key, at_seq) {
            (1, Some(key), Some(seq)) => Self::Read(key, seq),
            (2, ..) => Self::Follow,
            _ => Self::Clear,
        }
    }
}

/// What the index and the bucket agreed on last.
#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    token: String,
    /// The token before, until the bucket has heard of the new one.
    was: Option<String>,
    /// The last change taken over.
    mark: i64,
    step: Step,
}

impl State {
    fn new(token: String, mark: i64) -> Self {
        Self {
            token,
            was: None,
            mark,
            step: Step::Clear,
        }
    }

    /// Whether the bucket goes on from where the index is.
    fn agrees(&self, bucket: &Following) -> bool {
        match &bucket.token {
            None => false,
            Some(t) if *t == self.token => true,
            // The index stored a batch and stopped before the bucket heard.
            Some(t) => self.was.as_ref() == Some(t) && bucket.mark >= self.mark,
        }
    }
}

/// Everything one write stores, in one transaction.
struct Batch<'a> {
    bucket_id: &'a str,
    rows: Vec<Row>,
    gone: Vec<i64>,
    state: &'a State,
}

enum Store {
    File(Arc<file::FileStore>),
    Shared(Box<pg::SharedStore>),
}

impl Store {
    /// `true` when a damaged index was taken away and nothing is known now.
    async fn renew(&self) -> Result<bool> {
        match self {
            Self::File(f) => f.run(|f| f.renew()).await,
            // Its server looks after what it keeps.
            Self::Shared(_) => Ok(false),
        }
    }

    async fn states(&self) -> Result<HashMap<String, State>> {
        match self {
            Self::File(f) => f.run(|f| f.states()).await,
            Self::Shared(p) => p.states().await,
        }
    }

    async fn write(&self, batch: Batch<'_>) -> Result<()> {
        match self {
            Self::File(f) => {
                let (bucket_id, state) = (batch.bucket_id.to_string(), batch.state.clone());
                let (rows, gone) = (batch.rows, batch.gone);
                f.run(move |f| {
                    f.write(Batch {
                        bucket_id: &bucket_id,
                        rows,
                        gone,
                        state: &state,
                    })
                })
                .await
            }
            Self::Shared(p) => p.write(batch).await,
        }
    }

    /// Takes away up to `limit` rows of a bucket; `true` when none is left.
    async fn clear(&self, bucket_id: &str, limit: usize) -> Result<bool> {
        match self {
            Self::File(f) => {
                let bucket_id = bucket_id.to_string();
                f.run(move |f| f.clear(&bucket_id, limit)).await
            }
            Self::Shared(p) => p.clear(bucket_id, limit).await,
        }
    }

    /// Forgets a bucket whose rows are gone.
    async fn forget(&self, bucket_id: &str) -> Result<()> {
        match self {
            Self::File(f) => {
                let bucket_id = bucket_id.to_string();
                f.run(move |f| f.forget(&bucket_id)).await
            }
            Self::Shared(p) => p.forget(bucket_id).await,
        }
    }

    async fn dialect(&self) -> Result<Dialect> {
        match self {
            Self::File(_) => Ok(Dialect::Sqlite),
            Self::Shared(p) => p.dialect().await,
        }
    }

    async fn count(&self, sql: Sql) -> Result<i64> {
        match self {
            Self::File(f) => f.run(move |f| f.count(&sql)).await,
            Self::Shared(p) => p.count(&sql).await,
        }
    }

    /// Rows of a place and a name, which may be missing.
    async fn places(&self, sql: Sql) -> Result<Vec<(Place, Option<String>)>> {
        match self {
            Self::File(f) => f.run(move |f| f.places(&sql)).await,
            Self::Shared(p) => p.places(&sql).await,
        }
    }
}

/// The index of one instance on this node.
pub struct Index {
    store: Store,
    /// Known states of the buckets, `None` = to be read from the store. Only
    /// the loop changes them.
    states: tokio::sync::Mutex<Option<HashMap<String, State>>>,
    /// Buckets the index knows whole, but for what changed a moment ago. Any
    /// other one may hold more files than a search finds.
    whole: Mutex<HashSet<String>>,
    /// How many others there were in the last round.
    building: AtomicU32,
    /// Why the last round failed.
    trouble: Mutex<Option<String>>,
    /// [`plan::FEW`] and [`STRETCH`]; the tests search with smaller ones.
    few: i64,
    stretch: usize,
}

/// The bridge an index may be kept through: a message journal on PostgreSQL
/// that is switched on.
fn usable(db: &DbPool, row: &DbBusBridge) -> Option<(BridgeConfig, PgSettings)> {
    let env = get_node_environment(db);
    let (config, journal) = pg_journal(row, env).ok().filter(|_| row.enabled)?;
    Some((config, journal.postgres?))
}

/// The databases an administrator of the organization may choose from.
pub fn choices(db: &DbPool, org_id: &str) -> Result<Vec<S3IndexDbChoice>> {
    let rows = bridge_store::list_org(db, org_id)?;
    let choice = |row: DbBusBridge| {
        let (config, pg) = usable(db, &row)?;
        let hosts = parse_hosts(&config.endpoint).ok()?;
        let (host, port) = hosts.into_iter().next()?;
        Some(S3IndexDbChoice {
            db: S3IndexDb {
                instance_id: row.instance_id,
                org_id: row.org_id,
                bridge_id: row.bridge_id,
            },
            name: row.name,
            address: format!("{host}:{port}"),
            script: (!pg.managed).then(|| pg::script(&pg.schema, &pg.user)),
            database: pg.database,
            schema: pg.schema,
        })
    };
    Ok(rows.into_iter().filter_map(choice).collect())
}

/// Refuses a database the index of `instance_id` could not be kept in.
pub fn check(db: &DbPool, instance_id: &str, chosen: Option<&S3IndexDb>) -> Result<()> {
    let Some(c) = chosen else {
        return Ok(());
    };
    // A bridge of another organization is not told apart from none.
    let ours = repo::s3_instance_org(db, instance_id)?.is_none_or(|org| org == c.org_id);
    let row = bridge_store::get(db, &c.instance_id, &c.org_id, &c.bridge_id)?;
    let Some(row) = row.filter(|_| ours) else {
        return Err(refusal(
            "index_db_missing",
            [],
            "the bridge chosen for the index of files is not there",
        ));
    };
    if usable(db, &row).is_none() {
        return Err(refusal(
            "index_db_unusable",
            [("name", row.name)],
            "the bridge chosen for the index of files is off or leads to no PostgreSQL",
        ));
    }
    Ok(())
}

impl Index {
    /// `data_dir`: where the node keeps the instance's own data.
    pub fn open(
        db: &DbPool,
        data_dir: &Path,
        node_id: &str,
        chosen: Option<&S3IndexDb>,
    ) -> Arc<Self> {
        let file = data_dir.join("file_index.db");
        let store = match chosen {
            None => Store::File(Arc::new(file::FileStore::new(file))),
            Some(db_ref) => {
                // Nobody would look for copies of descriptions here any more.
                if let Err(e) = file::take_away(&file) {
                    tracing::warn!("s3 index: the file it was kept in stays: {e:#}");
                }
                Store::Shared(Box::new(pg::SharedStore::new(
                    Arc::new(BridgeSource {
                        pool: db.clone(),
                        cipher: crate::addon::native_apps::global_settings_cipher(),
                    }),
                    db_ref.clone(),
                    node_id.to_string(),
                )))
            }
        };
        Arc::new(Self::over(store))
    }

    fn over(store: Store) -> Self {
        Self {
            store,
            states: Default::default(),
            whole: Default::default(),
            building: AtomicU32::new(0),
            trouble: Default::default(),
            few: plan::FEW,
            stretch: STRETCH,
        }
    }

    pub fn health(&self) -> S3IndexHealth {
        let code = match &self.store {
            Store::File(_) => "index_file_failed",
            Store::Shared(_) => "index_db_failed",
        };
        // Its text is for the log.
        let failed = self.trouble.lock().is_some();
        S3IndexHealth {
            building: self.building.load(Ordering::Relaxed),
            problem: failed.then(|| ErrorReason {
                code: code.into(),
                ..Default::default()
            }),
        }
    }

    /// The files that meet the criteria, the newest first.
    pub async fn find(
        &self,
        asked: &Asked<'_>,
        after: Option<Place>,
        limit: usize,
    ) -> Result<Found> {
        let behind = self.trouble.lock().is_some() || {
            let whole = self.whole.lock();
            asked.buckets.iter().any(|b| !whole.contains(b))
        };
        let plan = Plan::new(self.store.dialect().await?, asked, after);
        let ids: HashMap<i64, &String> = asked
            .buckets
            .iter()
            .map(|id| (bucket_number(id), id))
            .collect();
        let mut found = Found {
            behind,
            ..Default::default()
        };
        let keep = |found: &mut Found, place: Place, key: String| {
            if let Some(id) = ids.get(&place.bucket) {
                found.files.push(FoundFile {
                    bucket_id: id.to_string(),
                    key,
                    place,
                });
            }
        };
        for pick in plan.picks() {
            let n = self.store.count(plan.count(&pick, self.few)).await?;
            if n > self.few {
                continue;
            }
            if n > 0 {
                let rows = self.store.places(plan.among(&pick, limit + 1)).await?;
                for (place, key) in rows {
                    if found.files.len() == limit {
                        found.upto = found.files.last().map(|f| f.place);
                        break;
                    }
                    keep(&mut found, place, key.unwrap_or_default());
                }
            }
            return Ok(found);
        }
        let started = std::time::Instant::now();
        let mut after = after;
        let mut stretch = self.stretch;
        loop {
            let rows = self.store.places(plan.walk(after, stretch)).await?;
            let last = rows.len() < stretch;
            for (place, key) in rows {
                if found.files.len() == limit {
                    found.upto = after;
                    return Ok(found);
                }
                after = Some(place);
                if let Some(key) = key {
                    keep(&mut found, place, key);
                }
            }
            if last {
                return Ok(found);
            }
            if found.files.len() == limit || started.elapsed() >= WALKS_FOR {
                found.upto = after;
                return Ok(found);
            }
            stretch = (stretch * 4).min(LONGEST_STRETCH);
        }
    }

    /// One step with one bucket; `true` when there is more to do right away.
    async fn step(
        &self,
        engine: &Engine,
        bucket: &BucketRecord,
        states: &mut HashMap<String, State>,
    ) -> Result<bool> {
        let (name, id) = (&bucket.name, &bucket.bucket_id);
        let noted = engine.changes(name, id, BATCH).await?;
        let state = states.get(id).filter(|s| s.agrees(&noted.following));
        let Some(mut state) = state.cloned() else {
            if states.contains_key(id) {
                tracing::info!(bucket = %name, "s3 index: the bucket is read again from the start");
            }
            self.whole.lock().remove(id);
            let following = engine.follow(name, id).await?;
            let token = following.token.unwrap_or_default();
            let state = State::new(token, following.mark);
            self.store(id, Vec::new(), Vec::new(), &state).await?;
            states.insert(id.clone(), state);
            return Ok(true);
        };
        let more = noted.changes.len() == BATCH;
        let held = noted.following.token.clone().unwrap_or_default();
        if !noted.changes.is_empty() || held != state.token {
            let upto = noted.upto;
            self.take_in(id, noted, &mut state).await?;
            // Known before the bucket hears of it: a failure in between is
            // the case `agrees` is for.
            states.insert(id.clone(), state.clone());
            let now = state.token.clone();
            engine.take_changes(name, id, upto, held, now).await?;
        }
        let next = match &state.step {
            Step::Follow => {
                let mut whole = self.whole.lock();
                if more {
                    whole.remove(id);
                } else {
                    whole.insert(id.clone());
                }
                return Ok(more);
            }
            Step::Clear => {
                if self.store.clear(id, CLEAR).await? {
                    state.step = Step::Read(String::new(), 0);
                    Vec::new()
                } else {
                    return Ok(true);
                }
            }
            Step::Read(key, seq) => {
                let after = (key.clone(), *seq);
                let (page, next) = engine.listed_after(name, id, after, BATCH).await?;
                state.step = next.map_or(Step::Follow, |(key, seq)| Step::Read(key, seq));
                page.into_iter().map(Row::from).collect()
            }
        };
        self.store(id, next, Vec::new(), &state).await?;
        states.insert(id.clone(), state);
        Ok(true)
    }

    /// Stores the changes a bucket noted, with a new token for it to hold.
    async fn take_in(&self, bucket_id: &str, noted: Changes, state: &mut State) -> Result<()> {
        let mut rows = Vec::new();
        let mut gone = Vec::new();
        for change in noted.changes {
            match change {
                Change::Listed(l) => rows.push(Row::from(*l)),
                Change::Gone { seq, .. } => gone.push(seq),
            }
        }
        state.mark = state.mark.max(noted.upto);
        state.was = noted.following.token;
        state.token = uuid::Uuid::new_v4().simple().to_string();
        self.store(bucket_id, rows, gone, state).await
    }

    async fn store(
        &self,
        bucket_id: &str,
        rows: Vec<Row>,
        gone: Vec<i64>,
        state: &State,
    ) -> Result<()> {
        self.store
            .write(Batch {
                bucket_id,
                rows,
                gone,
                state,
            })
            .await
    }

    /// One step with every bucket; `true` when there is more to do.
    async fn round(&self, engine: &Engine) -> Result<bool> {
        let mut states = self.states.lock().await;
        if self.store.renew().await? {
            self.whole.lock().clear();
            states.take();
        }
        if states.is_none() {
            *states = Some(self.store.states().await?);
        }
        let states = states.as_mut().expect("read above");
        let buckets = engine.list_buckets().await?;
        let mut more = false;
        let mut failed = None;
        for b in &buckets {
            // The next round looks at what the one that failed left.
            match self.step(engine, b, states).await {
                Ok(m) => more |= m,
                // Deleted since the list was made: the next round forgets it.
                Err(e) if matches!(e.downcast_ref(), Some(tentaflow_s3::Error::NoSuchBucket)) => {
                    more = true;
                }
                Err(e) => failed = Some(e.context(format!("bucket {}", b.name))),
            }
        }
        let here: HashSet<&String> = buckets.iter().map(|b| &b.bucket_id).collect();
        let left: Vec<String> = states
            .keys()
            .filter(|id| !here.contains(id))
            .cloned()
            .collect();
        for id in left {
            self.whole.lock().remove(&id);
            if self.store.clear(&id, CLEAR).await? {
                self.store.forget(&id).await?;
                states.remove(&id);
            } else {
                more = true;
            }
        }
        let whole = self.whole.lock();
        let known = here.iter().filter(|id| whole.contains(**id)).count();
        let building = (buckets.len() - known) as u32;
        self.building.store(building, Ordering::Relaxed);
        match failed {
            Some(e) => Err(e),
            None => Ok(more),
        }
    }

    async fn run(self: Arc<Self>, engine: Arc<Engine>, instance_id: String) {
        loop {
            // Taking changes over is a write in the bucket.
            if engine.writes_paused() {
                tokio::time::sleep(TICK).await;
                continue;
            }
            let wait = match self.round(&engine).await {
                Ok(more) => {
                    self.trouble.lock().take();
                    if more {
                        BREATH
                    } else {
                        TICK
                    }
                }
                Err(e) => {
                    let text = format!("{e:#}");
                    if self.trouble.lock().as_ref() != Some(&text) {
                        tracing::warn!("s3 instance {instance_id}: index of files: {text}");
                        *self.trouble.lock() = Some(text);
                    }
                    // What was stored is not certain: read it again.
                    self.states.lock().await.take();
                    TICK
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// The loop of one instance; aborted when the instance stops.
    pub fn spawn(self: &Arc<Self>, engine: Arc<Engine>, id: String) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.clone().run(engine, id))
    }
}
