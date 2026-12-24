// ===== File: services/takeout/run.rs - does the steps of a takeout one after another =====
//
// The work is in one thread of its own. It rests after each stretch of work,
// so the people using the server keep most of the disk, and it stops by itself
// when a disk fills up or goes away. Whatever happens, what is whole stays and
// the next run goes on from there.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::runtime::Handle;

use super::buckets;
use super::databases;
use super::describe;
use super::files;
use super::folder::{Draft, Folder};
use super::messages;
use super::processes;
use super::registers;
use super::state::{Lost, State};
use super::tables::Group;
use super::vectors;
use crate::db::DbPool;
use crate::services::vector::NamespaceManager;

/// One piece of work, short enough to be done again from its start, or one
/// that remembers its files and goes on after the last whole one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "work", rename_all = "snake_case")]
pub enum Work {
    Database(databases::Source),
    Files(files::Source),
    Bucket(buckets::Source),
    Messages(messages::Source),
    Processes(processes::Source),
    Vectors(vectors::Source),
    Register(registers::Source),
}

impl Work {
    /// How the lists call it when it fails as a whole.
    fn name(&self) -> String {
        match self {
            Self::Database(source) => source.name(),
            Self::Files(source) => source.place(),
            Self::Bucket(source) => source.place(),
            Self::Messages(source) => source.place(),
            Self::Processes(_) => processes::place(),
            Self::Vectors(source) => source.place(),
            Self::Register(source) => source.place(),
        }
    }
}

/// What a step will come to, before anything is written.
#[derive(Debug, Default)]
pub struct Size {
    pub by_group: BTreeMap<Group, u64>,
    /// Accounts with something private in it.
    pub people: BTreeSet<String>,
    /// Tables without a rule.
    pub unknown: usize,
}

impl Work {
    pub fn measure(&self, runtime: &Handle) -> Result<Size> {
        let (group, bytes) = match self {
            Self::Database(source) => return databases::measure(source),
            Self::Files(source) => (source.group, files::measure(source)?),
            Self::Bucket(source) => (Group::Files, buckets::measure(source, runtime)?),
            Self::Messages(source) => (Group::Messages, files::held(&source.log)),
            Self::Vectors(source) => (source.group, source.bytes),
            // Small beside the tables they come from.
            Self::Processes(_) | Self::Register(_) => return Ok(Size::default()),
        };
        Ok(Size {
            by_group: [(group, bytes)].into(),
            ..Size::default()
        })
    }
}

/// Why a takeout stopped before its end. It can go on later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Halt {
    #[error("paused")]
    Paused,
    #[error("the disk with the takeout is full")]
    NoSpace,
    #[error("the disk of the server is almost full")]
    ServerSpace,
    #[error("the folder of the takeout is not there")]
    Gone,
    #[error("the folder of the takeout cannot be written to")]
    CannotWrite,
}

impl Halt {
    pub fn code(self) -> &'static str {
        match self {
            Self::Paused => "paused",
            Self::NoSpace => "no_space",
            Self::ServerSpace => "server_space",
            Self::Gone => "gone",
            Self::CannotWrite => "cannot_write",
        }
    }
}

/// How long after the start of the server its parts may still be missing.
const STARTING: Duration = Duration::from_secs(60);

/// What is going on right now, for the screen.
pub struct Live {
    stop: AtomicBool,
    /// Bytes gone through since the work started, also of files not whole yet.
    moved: AtomicU64,
    started: Instant,
    /// Bytes the final check has read, also before a pause.
    checked: AtomicU64,
    now: Mutex<Now>,
}

#[derive(Debug, Clone, Default)]
pub struct Now {
    /// `None` with a name = the final check reads that file.
    pub part: Option<Group>,
    pub name: String,
    /// Bytes of the file being written.
    pub bytes: u64,
}

impl Live {
    pub fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            moved: AtomicU64::new(0),
            started: Instant::now(),
            checked: AtomicU64::new(0),
            now: Mutex::default(),
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Asked between pieces of work, whether somebody paused it.
    pub fn go_on(&self) -> Result<(), Halt> {
        if self.stop.load(Ordering::Relaxed) {
            Err(Halt::Paused)
        } else {
            Ok(())
        }
    }

    pub fn now(&self) -> Now {
        self.lock().clone()
    }

    /// Bytes in a second since the start; `None` while it is too early to say.
    pub fn speed(&self) -> Option<f64> {
        let seconds = self.started.elapsed().as_secs_f64();
        let moved = self.moved.load(Ordering::Relaxed) as f64;
        (seconds > 10.0 && moved > 0.0).then_some(moved / seconds)
    }

    fn show(&self, part: Group, name: &str) {
        *self.lock() = Now {
            part: Some(part),
            name: name.to_string(),
            bytes: 0,
        };
    }

    pub fn checked(&self) -> u64 {
        self.checked.load(Ordering::Relaxed)
    }

    /// The final check starts, with so much read already.
    pub fn check(&self, before: u64) {
        self.checked.store(before, Ordering::Relaxed);
    }

    pub fn checking(&self, name: &str) {
        *self.lock() = Now {
            part: None,
            name: name.to_string(),
            bytes: 0,
        };
    }

    pub fn found_whole(&self, bytes: u64) {
        self.checked.fetch_add(bytes, Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// How long it rests for every second of work.
#[derive(Clone, Copy)]
pub enum Rest {
    /// Reading a database: the shorter, the less its log grows.
    Short,
    /// Copying files: half of the time is left to the others.
    Long,
}

/// Called between pieces of work: lets others work, looks at the disks and
/// stops when asked to.
pub struct Pace {
    live: Arc<Live>,
    root: PathBuf,
    /// The database being read, whose log grows meanwhile.
    read: Option<PathBuf>,
    rest: f32,
    room: fn(&Path) -> Option<u64>,
    worked: Instant,
    looked: Option<Instant>,
}

impl Pace {
    pub fn beat(&mut self, bytes: usize) -> Result<(), Halt> {
        self.live.go_on()?;
        let bytes = bytes as u64;
        self.live.moved.fetch_add(bytes, Ordering::Relaxed);
        self.live.lock().bytes += bytes;
        if self
            .looked
            .is_none_or(|looked| looked.elapsed() > Duration::from_secs(1))
        {
            self.looked = Some(Instant::now());
            if (self.room)(&self.root) == Some(0) {
                return Err(Halt::NoSpace);
            }
            if self
                .read
                .as_deref()
                .is_some_and(|read| (self.room)(read) == Some(0))
            {
                return Err(Halt::ServerSpace);
            }
        }
        let worked = self.worked.elapsed();
        if worked > Duration::from_millis(40) {
            std::thread::sleep(worked.mul_f32(self.rest).min(Duration::from_secs(1)));
            self.worked = Instant::now();
        }
        Ok(())
    }
}

/// Everything a step works with.
pub struct Run {
    pub state: State,
    pub folder: Folder,
    pub live: Arc<Live>,
    pub room: fn(&Path) -> Option<u64>,
    /// The main database, for the parts of the program that read it themselves.
    pub db: DbPool,
    pub indexes: Arc<NamespaceManager>,
    /// Of the server; the work itself runs outside of it.
    pub runtime: Handle,
}

impl Run {
    pub fn all(mut self) -> Result<()> {
        for (id, path) in self.state.unfinished(None)? {
            self.folder.remove(&path).map_err(|e| self.blocked(&e))?;
            self.state.forget(id)?;
        }
        while let Some(step) = self.state.next_step::<Work>()? {
            let note = match self.step(step.ord, &step.work) {
                Ok(note) => note,
                Err(e) if e.is::<Halt>() => return Err(e),
                // One damaged database must not hold up all the others.
                Err(e) => {
                    let name = step.work.name();
                    tracing::warn!(name, "takeout: {e:#}");
                    self.state.miss(step.ord, &name, Lost::Unreadable)?;
                    Value::Null
                }
            };
            self.state.finish_step(step.ord, &note)?;
        }
        describe::finish(&mut self)?;
        self.folder
            .finish()
            .map_err(|_| Halt::CannotWrite)
            .map_err(Into::into)
    }

    fn step(&mut self, ord: i64, work: &Work) -> Result<Value> {
        Ok(match work {
            Work::Database(source) => serde_json::to_value(databases::take(self, ord, source)?)?,
            Work::Files(source) => files::take(self, ord, source)?,
            Work::Bucket(source) => buckets::take(self, ord, source)?,
            Work::Messages(source) => messages::take(self, ord, source)?,
            Work::Processes(source) => processes::take(self, ord, source)?,
            Work::Vectors(source) => vectors::take(self, ord, source)?,
            Work::Register(source) => registers::take(self, ord, source)?,
        })
    }

    pub fn pace(&self, rest: Rest, read: Option<&Path>) -> Pace {
        Pace {
            live: self.live.clone(),
            root: self.folder.root().to_path_buf(),
            read: read.map(Path::to_path_buf),
            rest: match rest {
                Rest::Short => 0.25,
                Rest::Long => 1.0,
            },
            room: self.room,
            worked: Instant::now(),
            looked: None,
        }
    }

    pub fn show(&self, part: Group, name: &str) {
        self.live.show(part, name);
    }

    pub fn draft(&self) -> Result<Draft, Halt> {
        self.folder.draft().map_err(|e| self.blocked(&e))
    }

    /// Gives a whole file its name, `wanted` or one near it, writes down what
    /// the lists say about it and says its checksum.
    pub fn keep(
        &mut self,
        step: i64,
        group: Group,
        source: &str,
        wanted: &str,
        draft: Draft,
        about: &impl Serialize,
    ) -> Result<String> {
        let path = self.state.claim(step, group, source, wanted)?;
        let kept = self
            .folder
            .keep(draft, &path)
            .map_err(|e| self.blocked(&e))?;
        self.state.filed(source, kept.size, &kept.sha256, about)?;
        Ok(kept.sha256)
    }

    /// A part of the program that may still be starting, together with the
    /// server. `None` = it is turned off.
    pub fn started<T>(&self, part: impl Fn() -> Option<T>) -> Result<Option<T>, Halt> {
        loop {
            let found = part();
            if found.is_some() || self.live.started.elapsed() > STARTING {
                return Ok(found);
            }
            self.live.go_on()?;
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Undoes a step that has to be done again as a whole.
    pub fn start_again(&mut self, step: i64) -> Result<()> {
        for (id, path) in self.state.unfinished(Some(step))? {
            self.folder.remove(&path).map_err(|e| self.blocked(&e))?;
            self.state.forget(id)?;
        }
        Ok(())
    }

    /// What it means that the folder did not take a file.
    pub fn blocked(&self, error: &dyn fmt::Display) -> Halt {
        tracing::warn!(folder = %self.folder.root().display(), "takeout: {error}");
        if !self.folder.is_there() {
            Halt::Gone
        } else if (self.room)(self.folder.root()) == Some(0) {
            Halt::NoSpace
        } else {
            Halt::CannotWrite
        }
    }
}
