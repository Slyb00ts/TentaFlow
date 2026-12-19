// ===== File: disk.rs - the durable steps of a partition =====
//
// Every change a partition makes to its directory that a restart would read
// back - a batch in a segment, a cut, a sidecar replaced - calls `step` right
// before it, and every flush goes through `sync`. In a normal build both do
// nothing of their own. With the `crash-points` feature (tests only) a
// directory can be put on a `SimulatedDisk`, which stops taking steps when
// told to: what is on disk then is what a crash between two durable steps
// leaves behind.

#[cfg(not(feature = "crash-points"))]
use std::{io, path::Path};

#[cfg(feature = "crash-points")]
pub use simulated::SimulatedDisk;

/// About to change what is durable at `path`. An error means the change must
/// not happen.
#[cfg(not(feature = "crash-points"))]
#[inline(always)]
pub(crate) fn step(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Runs `flush` for the file or directory at `path`.
#[cfg(not(feature = "crash-points"))]
#[inline(always)]
pub(crate) fn sync(_path: &Path, flush: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    flush()
}

/// Whether `dir` is on a simulated disk, where nothing may depend on the wall
/// clock.
#[cfg(not(feature = "crash-points"))]
#[inline(always)]
pub(crate) fn is_simulated(_dir: &Path) -> bool {
    false
}

#[cfg(feature = "crash-points")]
pub(crate) use simulated::{is_simulated, step, sync};

#[cfg(feature = "crash-points")]
mod simulated {
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};

    use parking_lot::{Mutex, RwLock};

    #[derive(Default)]
    struct DiskState {
        steps: u64,
        /// Steps left before the disk stops; `None` for a disk with no stop
        /// planned.
        left: Option<u64>,
        /// Writes and flushes left before an error that passes, and how many
        /// of them it fails.
        error: Option<(u64, u64)>,
        stopped: bool,
        /// What the step that met the stopped disk was about to change.
        stopped_at: Option<PathBuf>,
    }

    impl DiskState {
        /// Counts down to an error that passes, and through it.
        fn pass_error(&mut self) -> io::Result<()> {
            match self.error {
                None => Ok(()),
                Some((0, failing)) => {
                    self.error = (failing > 1).then_some((0, failing - 1));
                    Err(io::Error::other("the simulated disk refuses one operation"))
                }
                Some((before, failing)) => {
                    self.error = Some((before - 1, failing));
                    Ok(())
                }
            }
        }
    }

    /// The disk under one directory tree. Steps count from its creation; once
    /// stopped it never takes another one, like the disk of a machine that
    /// lost power, and a restart works on a copy of the directory.
    pub struct SimulatedDisk {
        root: PathBuf,
        state: Mutex<DiskState>,
    }

    static DISKS: OnceLock<RwLock<HashMap<PathBuf, Arc<SimulatedDisk>>>> = OnceLock::new();
    /// `DISKS.len()`, so a partition outside any simulation pays one load.
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);

    fn disks() -> &'static RwLock<HashMap<PathBuf, Arc<SimulatedDisk>>> {
        DISKS.get_or_init(Default::default)
    }

    fn disk_of(path: &Path) -> Option<Arc<SimulatedDisk>> {
        if ACTIVE.load(Ordering::Acquire) == 0 {
            return None;
        }
        let disks = disks().read();
        path.ancestors().find_map(|dir| disks.get(dir).cloned())
    }

    impl SimulatedDisk {
        /// Puts everything under `root` on a simulated disk until `remove`.
        pub fn install(root: impl Into<PathBuf>) -> Arc<Self> {
            let root = root.into();
            let disk = Arc::new(Self {
                root: root.clone(),
                state: Mutex::new(DiskState::default()),
            });
            let mut disks = disks().write();
            disks.insert(root, Arc::clone(&disk));
            ACTIVE.store(disks.len(), Ordering::Release);
            disk
        }

        /// Ends the simulation of this directory tree.
        pub fn remove(&self) {
            let mut disks = disks().write();
            disks.remove(&self.root);
            ACTIVE.store(disks.len(), Ordering::Release);
        }

        /// Lets `steps` more steps through, then stops.
        pub fn stop_after(&self, steps: u64) {
            self.state.lock().left = Some(steps);
        }

        /// Fails the `failing` writes and flushes that come after the next
        /// `before`, and works again.
        pub fn fail_after(&self, before: u64, failing: u64) {
            self.state.lock().error = Some((before, failing));
        }

        /// Whether what was to pass before the error of `fail_after` has passed.
        pub fn error_is_due(&self) -> bool {
            !matches!(self.state.lock().error, Some((1.., _)))
        }

        /// Takes back a stop or an error that has not come yet.
        pub fn keep_running(&self) {
            let mut state = self.state.lock();
            state.left = None;
            state.error = None;
        }

        pub fn stop(&self) {
            self.state.lock().stopped = true;
        }

        pub fn is_stopped(&self) -> bool {
            self.state.lock().stopped
        }

        /// The file the first refused step was about to change.
        pub fn stopped_at(&self) -> Option<PathBuf> {
            self.state.lock().stopped_at.clone()
        }

        /// Steps taken so far.
        pub fn steps(&self) -> u64 {
            self.state.lock().steps
        }

        /// Takes one step, for what is kept beside the partition as well.
        pub fn step(&self, path: &Path) -> io::Result<()> {
            let mut state = self.state.lock();
            state.pass_error()?;
            if !state.stopped {
                match &mut state.left {
                    Some(0) => state.stopped = true,
                    Some(left) => *left -= 1,
                    None => {}
                }
            }
            if state.stopped {
                if state.stopped_at.is_none() {
                    state.stopped_at = Some(path.to_path_buf());
                }
                return Err(io::Error::other("the simulated disk has stopped"));
            }
            state.steps += 1;
            Ok(())
        }
    }

    pub(crate) fn step(path: &Path) -> io::Result<()> {
        match disk_of(path) {
            Some(disk) => disk.step(path),
            None => Ok(()),
        }
    }

    /// A step that returned is durable on a simulated disk already.
    pub(crate) fn sync(path: &Path, flush: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        if let Some(disk) = disk_of(path) {
            return disk.state.lock().pass_error();
        }
        flush()
    }

    pub(crate) fn is_simulated(dir: &Path) -> bool {
        disk_of(dir).is_some()
    }
}
