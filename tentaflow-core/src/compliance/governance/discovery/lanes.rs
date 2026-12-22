// ============ File: lanes.rs - Read documents apart from the sweep that finds them, so a slow one delays only its own kind. ============

use super::{Document, Engines, Error, FlowActor, FlowOrigin, Result, TaskInput, REQUESTED};
use crate::compliance::governance::catalog;
use crate::db::DbPool;
use parking_lot::{Condvar, Mutex};
use std::collections::{btree_map::Entry, BTreeMap};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

/// Longer files and longer texts leave the quick lane.
pub(super) const QUICK_BYTES: usize = 256 * 1024;

/// One thread each. A call into the PDF library or the system's OCR cannot be
/// interrupted from outside, so what may hang never shares a lane with what cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    /// Every document starts here and is sent on once its content is known.
    Quick,
    Long,
    Pdf,
    Ocr,
}

const LANES: [(Lane, &str); 4] = [
    (Lane::Quick, "catalogue-quick"),
    (Lane::Long, "catalogue-long"),
    (Lane::Pdf, "catalogue-pdf"),
    (Lane::Ocr, "catalogue-ocr"),
];

/// A catalogued version to be read. `load` runs when its turn comes, possibly
/// more than once, and must return the bytes the version was registered with:
/// `Error::Io` is tried again later, `Error::Conflict` drops the work because
/// the source has moved on. It runs on a lane's own thread, so it may block on
/// the runtime. Whenever a version leaves the queue - read, refused, a duplicate
/// or no longer due - its `Work` is dropped, so a producer can bound its share
/// of the queue with a permit held in `load`.
pub(crate) struct Work {
    pub org: String,
    pub origin: FlowOrigin,
    pub actor: FlowActor,
    pub input: TaskInput,
    pub mime: String,
    pub load: Box<dyn Fn() -> Result<Vec<u8>> + Send>,
}

impl Work {
    fn document<'a>(&'a self, db: &'a DbPool, node: &'a str) -> Document<'a> {
        Document {
            db,
            node,
            org: &self.org,
            origin: self.origin,
            actor: &self.actor,
            input: &self.input,
            mime: &self.mime,
            retry: REQUESTED.lock().contains(&self.input.version_id),
        }
    }

    fn process(&mut self, db: &DbPool, node: &str, lane: Lane) -> Result<Option<Lane>> {
        // While this waited, a person may have decided or a newer version may have arrived.
        self.input = {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            catalog::input(
                &conn,
                &self.org,
                &self.input.asset_id,
                &self.input.version_id,
                "",
            )?
        };
        let document = self.document(db, node);
        {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            if !document.is_current(&conn)? {
                return Ok(None);
            }
        }
        let engines = Engines::installed();
        if !document.due(&engines)? {
            return Ok(None);
        }
        document.examine(lane, &engines, || (self.load)())
    }
}

type Known = BTreeMap<String, Option<(Lane, Instant)>>;

/// The versions waiting for a lane (`None`) or being read. A sweep repeats every two
/// minutes and must not queue again what it queued before, nor may a lane read what a
/// caller is reading on its own thread.
static KNOWN: Mutex<Known> = Mutex::new(Known::new());
static RELEASED: Condvar = Condvar::new();

/// The right to read one version, for one reader of this node at a time. It ends with
/// its holder, also when the reading fails.
pub(super) struct Claim(String);

impl Claim {
    /// Nothing while somebody reads the version. One that only waits for a lane is taken
    /// over: when its turn comes, the lane finds it being read or no longer due.
    fn take(known: &mut Known, version: &str, lane: Lane) -> Option<Self> {
        if matches!(known.get(version), Some(Some(_))) {
            return None;
        }
        known.insert(version.to_owned(), Some((lane, Instant::now())));
        Some(Self(version.to_owned()))
    }

    /// For a caller that cannot go on without the assessment. It must hold no database
    /// connection, and has to look again whether the version is still due: the reader it
    /// waited for may have assessed it.
    pub(super) fn wait(version: &str, lane: Lane) -> Self {
        let mut known = KNOWN.lock();
        loop {
            if let Some(claim) = Self::take(&mut known, version, lane) {
                return claim;
            }
            RELEASED.wait(&mut known);
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        KNOWN.lock().remove(&self.0);
        RELEASED.notify_all();
    }
}

#[derive(Clone)]
struct Lanes {
    db: DbPool,
    node: String,
    doors: Vec<mpsc::Sender<Work>>,
}

static RUNNING: OnceLock<Lanes> = OnceLock::new();

/// Starts the threads. They are not joined at shutdown: the attempt a stopped
/// process leaves open is closed as unknown at the next start.
pub(super) fn start(db: &DbPool, node: &str) {
    RUNNING.get_or_init(|| Lanes::open(db.clone(), node.to_owned()));
}

/// One pass over documents that may need reading. Opened once for many of
/// them, because naming the installed engines waits for the shared classifier.
pub(crate) struct Intake {
    lanes: &'static Lanes,
    engines: Engines,
}

impl Intake {
    pub(crate) fn open() -> Result<Self> {
        Ok(Self {
            lanes: RUNNING.get().ok_or(Error::Unavailable)?,
            engines: Engines::installed(),
        })
    }

    /// Queues a version unless its assessment still holds or it is queued
    /// already. The answer is the assessment written to the catalogue later.
    pub(crate) fn offer(&self, work: Work) -> Result<()> {
        let lanes = self.lanes;
        if work.document(&lanes.db, &lanes.node).due(&self.engines)? {
            lanes.queue(Lane::Quick, work);
        }
        Ok(())
    }
}

impl Lanes {
    fn open(db: DbPool, node: String) -> Self {
        let (doors, queues): (Vec<_>, Vec<_>) = LANES.iter().map(|_| mpsc::channel()).unzip();
        let lanes = Self { db, node, doors };
        for ((lane, name), queue) in LANES.into_iter().zip(queues) {
            let lanes = lanes.clone();
            let runtime = Handle::current();
            let started = std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    let _runtime = runtime.enter();
                    for work in queue {
                        lanes.read(lane, work);
                    }
                });
            if let Err(error) = started {
                tracing::error!(name,%error,"catalogue lane did not start");
            }
        }
        lanes
    }

    /// Leaves out a version that waits or is being read already.
    fn queue(&self, lane: Lane, work: Work) {
        let version = work.input.version_id.clone();
        if let Entry::Vacant(entry) = KNOWN.lock().entry(version.clone()) {
            entry.insert(None);
        } else {
            return;
        }
        if self.doors[lane as usize].send(work).is_err() {
            let mut known = KNOWN.lock();
            if matches!(known.get(&version), Some(None)) {
                known.remove(&version);
            }
            tracing::error!(?lane, "catalogue lane is not running");
        }
    }

    fn read(&self, lane: Lane, mut work: Work) {
        let version = work.input.version_id.clone();
        // Waiting here would hold up every document behind this one. If the other reader
        // fails, the next sweep offers the version again.
        let Some(claim) = Claim::take(&mut KNOWN.lock(), &version, lane) else {
            return;
        };
        let outcome = work.process(&self.db, &self.node, lane);
        let next = outcome.unwrap_or_else(|error| {
            match error {
                // Replaced, removed or decided by a person during the reading.
                Error::Conflict => {}
                error => {
                    tracing::warn!(asset=%work.input.asset_id,%error,"document assessment did not commit")
                }
            }
            None
        });
        match next {
            Some(lane) => {
                drop(claim);
                self.queue(lane, work);
            }
            None => {
                REQUESTED.lock().remove(&version);
            }
        }
    }
}

/// A hung library call cannot be ended, only told to whoever reads the log.
pub(super) fn report_stalled() {
    for (version, reading) in KNOWN.lock().iter() {
        let Some((lane, since)) = reading else {
            continue;
        };
        let spent = since.elapsed();
        if spent > Duration::from_secs(600) {
            let minutes = spent.as_secs() / 60;
            tracing::warn!(?lane,%version,minutes,"a document is taking unusually long to read");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::governance::digest;
    use rusqlite::Connection;
    use std::sync::Arc;

    const ORG: &str = "org-default";
    const NODE: &str = "node";
    const TEXT: &[u8] = b"tresc\nzgloszenie 7\n";

    fn version(db: &DbPool, key: &str) -> TaskInput {
        catalog::register(
            db,
            ORG,
            catalog::Source {
                kind: "ml_dataset",
                namespace: "project",
                native_id: key,
                name: key,
                owner: None,
                digest: &digest(TEXT),
                source_version: "1",
                manifest: &serde_json::json!({}),
            },
        )
        .unwrap()
    }

    fn work(input: &TaskInput) -> Work {
        Work {
            org: ORG.into(),
            origin: FlowOrigin::Dashboard,
            actor: FlowActor::system_component("catalog.ml_studio"),
            input: input.clone(),
            mime: "text/csv".into(),
            load: Box::new(|| Ok(TEXT.to_vec())),
        }
    }

    fn classify(db: &DbPool, input: &TaskInput) -> Result<()> {
        work(input)
            .document(db, NODE)
            .classify(|| Ok(TEXT.to_vec()))
    }

    fn assessments(db: &DbPool, input: &TaskInput) -> i64 {
        let conn = db.read().unwrap();
        conn.query_row(
            "SELECT count(*) FROM data_assessments WHERE version_id=?1",
            [&input.version_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// A sweep once found a training copy while the request that made it was still reading
    /// it, and the node ran the model over the same version twice.
    #[test]
    fn a_version_wanted_by_a_lane_and_a_caller_is_read_once_whoever_comes_first() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let lanes = Lanes {
            db: db.clone(),
            node: NODE.into(),
            doors: Vec::new(),
        };

        // The lane does not wait for the caller, and leaves it the version.
        let input = version(&db, "caller-first");
        let caller = Claim::wait(&input.version_id, Lane::Long);
        lanes.read(Lane::Quick, work(&input));
        assert_eq!(assessments(&db, &input), 0);
        assert!(KNOWN.lock().contains_key(&input.version_id));
        drop(caller);
        classify(&db, &input).unwrap();
        lanes.read(Lane::Quick, work(&input));
        assert_eq!(assessments(&db, &input), 1);

        // The caller comes back only once the lane has written the assessment.
        let input = version(&db, "lane-first");
        let lane = Claim::wait(&input.version_id, Lane::Quick);
        std::thread::scope(|scope| {
            let caller = scope.spawn(|| classify(&db, &input));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!caller.is_finished());
            work(&input).process(&db, NODE, Lane::Quick).unwrap();
            drop(lane);
            caller.join().unwrap().unwrap();
        });
        assert_eq!(assessments(&db, &input), 1);

        // A person's decision ends the reading for good, also where a finding outweighs it and
        // another detector than this node's made that finding.
        let engines = Engines {
            detector: Some("detector".into()),
            ocr: std::cell::OnceCell::new(),
        };
        let input = version(&db, "decided");
        assert!(work(&input).document(&db, NODE).due(&engines).unwrap());
        for (status, due) in [
            ("not_detected", true),
            ("excluded", false),
            ("detected", false),
        ] {
            let assessment = tentaflow_protocol::compliance::AssetAssessment {
                assessment_id: crate::compliance::governance::id(),
                version_id: input.version_id.clone(),
                status: status.into(),
                categories: match status {
                    "detected" => vec!["EMAIL_ADDRESS".into()],
                    _ => vec![],
                },
                reason: "full_text".into(),
                detector: Some("another".into()),
                task_id: None,
                actor_id: "u".into(),
                created_at: crate::compliance::governance::now(),
            };
            let (asset, version) = (&input.asset_id, &input.version_id);
            let known = crate::compliance::governance::commit(&db, |tx| {
                let basis = catalog::input(tx, ORG, asset, version, "")?;
                catalog::assess(tx, ORG, &basis, assessment, None)?;
                catalog::input(tx, ORG, asset, version, "")
            })
            .unwrap();
            let document = work(&known);
            let document = document.document(&db, NODE);
            assert_eq!(document.standing().unwrap().unwrap().status, status);
            assert_eq!(document.due(&engines).unwrap(), due, "{status}");
        }

        // A reading that failed holds nobody up.
        let lost = TaskInput {
            version_id: "lost".into(),
            ..input
        };
        assert!(classify(&db, &lost).is_err());
        assert!(!KNOWN.lock().contains_key("lost"));
    }
}
