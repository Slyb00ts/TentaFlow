//! Where the numbers of a measurement come from. Every source is one function:
//! it starts its tool, says it is ready, waits for the end and writes what it
//! saw. What it could not do it tells as a reason, never as an empty result.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use parking_lot::Mutex;
use tentaflow_protocol::profiling::{
    EventCategory, GpuVendor, ProfileScope, ProfileSourceFlags as Flags, ProfileTarget,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::record::{Book, Recorder};
use super::tools::{self, Machine};
use crate::elevation::ElevationToken;

mod cards;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
mod amd;
#[cfg(any(target_os = "linux", test))]
mod intel;
#[cfg(target_os = "linux")]
mod nvidia;
#[cfg(any(target_os = "linux", test))]
mod perf;
mod system;

pub struct Source {
    pub id: &'static str,
    /// The `ProfileSourceFlags` it answers.
    pub gives: u32,
    pub main: EventCategory,
    /// The program it runs, by its id in `tools`.
    pub tool: Option<&'static str>,
    check: fn(&Ask) -> Result<(), Blocked>,
    run: fn(Cx) -> BoxFuture<'static, Result<(), String>>,
}

/// What a source is asked for, before it starts.
#[allow(unused)]
pub struct Ask<'a> {
    pub machine: &'a Machine,
    pub target: &'a ProfileTarget,
    /// The administrator's password is there, or TentaFlow runs as root.
    pub root: bool,
}

/// Why a source stays out of a measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// Works only with the administrator's password.
    Password,
    /// Its program is not installed.
    Tool,
    /// No card of the kind it reads.
    NoCard,
    /// Not on this operating system.
    System,
}

impl Blocked {
    /// The word the console translates.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Tool => "tool",
            Self::NoCard => "no_card",
            Self::System => "system",
        }
    }
}

macro_rules! run {
    ($f:path) => {
        |cx| Box::pin($f(cx))
    };
}

#[allow(unused)]
async fn nowhere(_: Cx) -> Result<(), String> {
    Err(Blocked::System.as_str().into())
}

pub static ALL: &[Source] = &[
    Source {
        id: "system",
        gives: Flags::CPU_UTIL | Flags::RAM_USAGE | Flags::DISK_IO | Flags::NETWORK,
        main: EventCategory::CpuUtil,
        tool: None,
        check: |_| Ok(()),
        run: run!(system::run),
    },
    Source {
        id: "cards",
        gives: Flags::GPU,
        main: EventCategory::GpuUtilSample,
        tool: None,
        check: |ask| {
            if ask.machine.info.cards.is_empty() {
                Err(Blocked::NoCard)
            } else {
                Ok(())
            }
        },
        run: run!(cards::run),
    },
    #[cfg(target_os = "linux")]
    Source {
        id: "functions",
        gives: Flags::CPU_SAMPLING,
        main: EventCategory::CpuSample,
        tool: Some("perf"),
        check: perf::check,
        run: run!(perf::functions),
    },
    #[cfg(target_os = "macos")]
    Source {
        id: "functions",
        gives: Flags::CPU_SAMPLING,
        main: EventCategory::CpuSample,
        tool: Some("sample"),
        check: |ask| ask.administrator(),
        run: run!(mac::functions),
    },
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Source {
        id: "functions",
        gives: Flags::CPU_SAMPLING,
        main: EventCategory::CpuSample,
        tool: None,
        check: |_| Err(Blocked::System),
        run: run!(nowhere),
    },
    #[cfg(target_os = "linux")]
    Source {
        id: "counters",
        gives: Flags::CPU_COUNTERS | Flags::RAM_BANDWIDTH | Flags::POWER,
        main: EventCategory::CpuCounter,
        tool: Some("perf"),
        check: perf::check,
        run: run!(perf::counters),
    },
    #[cfg(target_os = "macos")]
    Source {
        id: "power",
        gives: Flags::POWER,
        main: EventCategory::PowerSample,
        tool: None,
        check: |_| Ok(()),
        run: run!(mac::power),
    },
    #[cfg(not(target_os = "linux"))]
    Source {
        id: "counters",
        gives: Flags::CPU_COUNTERS,
        main: EventCategory::CpuCounter,
        tool: None,
        check: |_| Err(Blocked::System),
        run: run!(nowhere),
    },
    #[cfg(target_os = "linux")]
    Source {
        id: "nvidia.work",
        gives: Flags::GPU_WORK,
        main: EventCategory::GpuKernel,
        tool: Some("nsys"),
        check: |ask| ask.card(GpuVendor::Nvidia),
        run: run!(nvidia::work),
    },
    #[cfg(target_os = "linux")]
    Source {
        id: "nvidia.units",
        gives: Flags::GPU_WORK,
        main: EventCategory::Custom,
        tool: Some("nsys"),
        check: |ask| {
            ask.card(GpuVendor::Nvidia)?;
            ask.administrator()
        },
        run: run!(nvidia::units),
    },
    #[cfg(target_os = "linux")]
    Source {
        id: "amd.work",
        gives: Flags::GPU_WORK,
        main: EventCategory::GpuKernel,
        tool: Some("rocprofv3"),
        check: |ask| {
            ask.card(GpuVendor::Amd)?;
            ask.administrator()
        },
        run: run!(amd::work),
    },
    #[cfg(target_os = "linux")]
    Source {
        id: "intel.units",
        gives: Flags::GPU | Flags::GPU_WORK,
        main: EventCategory::Custom,
        tool: Some("intel_gpu_top"),
        check: |ask| {
            ask.card(GpuVendor::Intel)?;
            ask.administrator()
        },
        run: run!(intel::units),
    },
];

impl Ask<'_> {
    #[allow(unused)]
    fn administrator(&self) -> Result<(), Blocked> {
        if self.root {
            Ok(())
        } else {
            Err(Blocked::Password)
        }
    }

    #[allow(unused)]
    fn card(&self, vendor: GpuVendor) -> Result<(), Blocked> {
        if self.machine.makers.contains(&vendor) {
            Ok(())
        } else {
            Err(Blocked::NoCard)
        }
    }
}

impl Source {
    /// Whether it can take part. The missing program is told before the missing
    /// password: the password also installs the program.
    pub fn check(&self, ask: &Ask) -> Result<(), Blocked> {
        match (self.check)(ask) {
            Err(why @ (Blocked::NoCard | Blocked::System)) => Err(why),
            _ if self.tool.is_some_and(|t| tools::find(t).is_none()) => Err(Blocked::Tool),
            other => other,
        }
    }

    pub fn start(&self, cx: Cx) -> BoxFuture<'static, Result<(), String>> {
        (self.run)(cx)
    }
}

/// What one source gets for one measurement.
#[allow(unused)]
pub struct Cx {
    pub scope: Arc<ProfileScope>,
    pub machine: Arc<Machine>,
    /// Its own directory for the files of its tool.
    pub dir: PathBuf,
    pub source: u16,
    pub recorder: Arc<Recorder>,
    pub password: Option<Arc<ElevationToken>>,
    pub end: CancellationToken,
    pub ready: Mutex<Option<oneshot::Sender<()>>>,
    /// Remarks for the reader of the report, as words the console translates.
    pub notes: Arc<Mutex<Vec<String>>>,
}

#[allow(unused)]
impl Cx {
    /// From now on it measures.
    pub fn ready(&self) {
        if let Some(tell) = self.ready.lock().take() {
            let _ = tell.send(());
        }
    }

    pub async fn ended(&self) {
        self.end.cancelled().await;
    }

    /// For a source on a thread of its own: waits, `false` = the end has come.
    pub fn sleep(&self, time: Duration) -> bool {
        tokio::runtime::Handle::current()
            .block_on(tokio::time::timeout(time, self.end.cancelled()))
            .is_err()
    }

    pub fn now(&self) -> u64 {
        self.recorder.now()
    }

    pub fn write<R>(&self, f: impl FnOnce(&mut Book) -> R) -> R {
        self.recorder.write(self.source, f)
    }

    pub fn note(&self, word: &str) {
        self.notes.lock().push(word.to_owned());
    }

    /// The one program to look at; `None` = the whole machine.
    pub fn pid(&self) -> Option<u32> {
        match self.scope.target {
            ProfileTarget::SystemWide => None,
            ProfileTarget::OwnProcess => Some(std::process::id()),
            ProfileTarget::Pid(pid) => Some(pid),
        }
    }

    /// How long it will last, as far as known at the start.
    pub fn seconds(&self) -> u32 {
        match self.scope.duration_seconds {
            0 => tentaflow_protocol::profiling::MAX_PROFILE_DURATION_SECONDS,
            n => n,
        }
    }

    #[cfg(unix)]
    pub async fn shell(&self) -> Result<super::shell::Shell, String> {
        super::shell::Shell::open(self.password.as_deref())
            .await
            .map_err(|e| e.to_string())
    }
}

/// Opens what a tool left as an SQLite file.
#[cfg(target_os = "linux")]
fn results(path: &std::path::Path) -> rusqlite::Result<rusqlite::Connection> {
    rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// The ids of the sources this machine can use, given the password where one is
/// needed. Told to the other servers with every heartbeat.
pub fn available() -> Vec<String> {
    let machine = Machine::read();
    let ask = Ask { machine: &machine, target: &ProfileTarget::SystemWide, root: true };
    ALL.iter().filter(|s| s.check(&ask).is_ok()).map(|s| s.id.to_owned()).collect()
}
