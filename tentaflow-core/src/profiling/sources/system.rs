//! Processor, memory, disks, network and programs, read from the system itself
//! twice a second. Needs no tool and no password on any system.

use std::collections::HashMap;
use std::time::Duration;

use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Networks, Process, ProcessRefreshKind, ProcessesToUpdate,
    System,
};
use tentaflow_protocol::profiling::{EventPayload, ProfileSourceFlags as Flags};

use super::Cx;
use crate::profiling::record::Book;

const EVERY: Duration = Duration::from_millis(500);
/// Going through every program costs more, and a list of them changes slowly.
const PROGRAMS_EVERY_TICKS: u32 = 4;
/// Of the busiest, the largest and the ones that read and write most.
const PROGRAMS_KEPT: usize = 15;

pub async fn run(cx: Cx) -> Result<(), String> {
    let reader = tokio::task::spawn_blocking(move || {
        let mut reader = Reader::new(cx.scope.sources);
        reader.tick(0, 1.0, &mut |_| {});
        cx.ready();
        let mut before = cx.now();
        while cx.sleep(EVERY) {
            let now = cx.now();
            let secs = (now - before) as f64 / 1e9;
            before = now;
            reader.tick(now, secs, &mut |write| cx.write(|book| write(book)));
        }
    });
    reader.await.map_err(|e| e.to_string())
}

struct Reader {
    wants: Flags,
    ticks: u32,
    system: System,
    networks: Networks,
    disks: Disks,
    faults: u64,
}

type Write<'a> = &'a mut dyn FnMut(&dyn Fn(&mut Book));

impl Reader {
    fn new(wants: Flags) -> Self {
        Self {
            wants,
            ticks: 0,
            system: System::new(),
            networks: Networks::new_with_refreshed_list(),
            disks: Disks::default(),
            faults: 0,
        }
    }

    /// Reads everything asked for and writes what changed since the last time.
    fn tick(&mut self, now: u64, secs: f64, write: Write) {
        let per_second = |n: u64| (n as f64 / secs) as u64;
        if self.wants.contains(Flags::CPU_UTIL) {
            self.system
                .refresh_cpu_specifics(CpuRefreshKind::nothing().with_cpu_usage().with_frequency());
            write(&|book| {
                for (core, cpu) in self.system.cpus().iter().enumerate() {
                    let util = EventPayload::CpuUtil {
                        core: core as u16,
                        util_pct: cpu.cpu_usage(),
                        freq_mhz: cpu.frequency() as u32,
                    };
                    book.reading(now, core as u32, util);
                }
            });
        }
        if self.wants.contains(Flags::RAM_USAGE) {
            self.system
                .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
            let faults = page_faults();
            let faulted = per_second(faults.saturating_sub(self.faults));
            self.faults = faults;
            write(&|book| {
                let ram = EventPayload::RamSample {
                    used_bytes: self.system.used_memory(),
                    available_bytes: self.system.available_memory(),
                    page_faults_per_s: faulted,
                };
                book.reading(now, 0, ram);
            });
        }
        if self.wants.contains(Flags::DISK_IO) {
            let busy = self.disks.since_last();
            write(&|book| {
                for (lane, (name, d)) in busy.iter().enumerate() {
                    let burst = EventPayload::DiskIoBurst {
                        device_name_id: book.name(name),
                        read_bps: per_second(d.read_bytes),
                        write_bps: per_second(d.written_bytes),
                        iops_r: per_second(d.reads) as u32,
                        iops_w: per_second(d.writes) as u32,
                        await_ms_p99: d.waited_ms as f32 / (d.reads + d.writes).max(1) as f32,
                    };
                    book.reading(now, lane as u32, burst);
                }
            });
        }
        if self.wants.contains(Flags::NETWORK) {
            self.networks.refresh(true);
            let mut all: Vec<_> = self.networks.iter().filter(|(n, _)| !loopback(n)).collect();
            all.sort_by_key(|(name, _)| name.as_str());
            write(&|book| {
                for (lane, (name, n)) in all.iter().enumerate() {
                    let sample = EventPayload::NetworkSample {
                        iface_name_id: book.name(name),
                        rx_bps: per_second(n.received()),
                        tx_bps: per_second(n.transmitted()),
                        rx_pps: per_second(n.packets_received()) as u32,
                        tx_pps: per_second(n.packets_transmitted()) as u32,
                    };
                    book.reading(now, lane as u32, sample);
                }
            });
        }
        if self.ticks % PROGRAMS_EVERY_TICKS == 0 {
            self.system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing()
                    .with_cpu()
                    .with_memory()
                    .with_disk_usage()
                    .without_tasks(),
            );
            write(&|book| self.programs(now, book));
        }
        self.ticks += 1;
    }

    fn programs(&self, now: u64, book: &mut Book) {
        let cores = self.system.cpus().len().max(1) as f32;
        let all: Vec<&Process> = self.system.processes().values().collect();
        let mut each = |by: fn(&Process) -> u64, payload: &dyn Fn(&Process, u32, u32) -> EventPayload| {
            for p in most(&all, by) {
                let name = book.name(&p.name().to_string_lossy());
                let pid = p.pid().as_u32();
                book.reading(now, 0, payload(p, pid, name));
            }
        };
        if self.wants.contains(Flags::CPU_UTIL) {
            each(|p| (p.cpu_usage() * 100.0) as u64, &|p, pid, comm_name_id| {
                EventPayload::ProcessCpuSample {
                    pid,
                    comm_name_id,
                    // Of the whole machine, like the use of the processor.
                    cpu_pct: p.cpu_usage() / cores,
                }
            });
        }
        if self.wants.contains(Flags::RAM_USAGE) {
            each(Process::memory, &|p, pid, comm_name_id| EventPayload::ProcessRssSample {
                pid,
                comm_name_id,
                rss_bytes: p.memory(),
                vsz_bytes: p.virtual_memory(),
            });
        }
        if self.wants.contains(Flags::DISK_IO) {
            let moved = |p: &Process| {
                let d = p.disk_usage();
                d.read_bytes + d.written_bytes
            };
            each(moved, &|p, pid, comm_name_id| {
                let d = p.disk_usage();
                EventPayload::ProcessIoSample {
                    pid,
                    comm_name_id,
                    read_bytes: d.total_read_bytes,
                    write_bytes: d.total_written_bytes,
                }
            });
        }
    }
}

/// The programs with the largest reading, without those that have none.
fn most<'a>(all: &[&'a Process], by: fn(&Process) -> u64) -> Vec<&'a Process> {
    let mut rated: Vec<_> = all.iter().map(|p| (by(p), *p)).filter(|(n, _)| *n > 0).collect();
    rated.sort_unstable_by_key(|(n, _)| std::cmp::Reverse(*n));
    rated.into_iter().take(PROGRAMS_KEPT).map(|(_, p)| p).collect()
}

fn loopback(name: &str) -> bool {
    name == "lo" || name == "lo0" || name.contains("Loopback")
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Moved {
    reads: u64,
    writes: u64,
    read_bytes: u64,
    written_bytes: u64,
    waited_ms: u64,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct Disks {
    before: HashMap<String, Moved>,
}

#[cfg(target_os = "linux")]
impl Disks {
    fn since_last(&mut self) -> Vec<(String, Moved)> {
        let text = std::fs::read_to_string("/proc/diskstats").unwrap_or_default();
        let all = disk_totals(&text, |name| {
            // Whole real disks: no partitions, loops, RAID or encryption layers,
            // which would count the same bytes again.
            std::path::Path::new("/sys/block").join(name).join("device").exists()
        });
        let moved = all
            .iter()
            .filter_map(|(name, now)| {
                let was = self.before.get(name)?;
                let less = |f: fn(&Moved) -> u64| f(now).saturating_sub(f(was));
                let moved = Moved {
                    reads: less(|m| m.reads),
                    writes: less(|m| m.writes),
                    read_bytes: less(|m| m.read_bytes),
                    written_bytes: less(|m| m.written_bytes),
                    waited_ms: less(|m| m.waited_ms),
                };
                Some((name.clone(), moved))
            })
            .collect();
        self.before = all.into_iter().collect();
        moved
    }
}

/// `/proc/diskstats`: totals since the start of the machine.
#[cfg(any(target_os = "linux", test))]
fn disk_totals(text: &str, whole: impl Fn(&str) -> bool) -> Vec<(String, Moved)> {
    const SECTOR: u64 = 512;
    text.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let name = *words.get(2)?;
            let n = |at: usize| words.get(at).and_then(|w| w.parse::<u64>().ok()).unwrap_or(0);
            whole(name).then(|| {
                let moved = Moved {
                    reads: n(3),
                    read_bytes: n(5) * SECTOR,
                    writes: n(7),
                    written_bytes: n(9) * SECTOR,
                    waited_ms: n(6) + n(10),
                };
                (name.to_owned(), moved)
            })
        })
        .collect()
}

/// Elsewhere the system tells the bytes, not the number of operations.
#[cfg(not(target_os = "linux"))]
#[derive(Default)]
struct Disks {
    disks: Option<sysinfo::Disks>,
}

#[cfg(not(target_os = "linux"))]
impl Disks {
    fn since_last(&mut self) -> Vec<(String, Moved)> {
        let kind = sysinfo::DiskRefreshKind::nothing().with_io_usage();
        let Some(disks) = &mut self.disks else {
            self.disks = Some(sysinfo::Disks::new_with_refreshed_list_specifics(kind));
            return Vec::new();
        };
        disks.refresh_specifics(true, kind);
        // Volumes of one name are parts of one disk and each tells all of it.
        let mut by_disk: HashMap<String, Moved> = HashMap::new();
        for d in disks.list() {
            let usage = d.usage();
            let moved = by_disk.entry(d.name().to_string_lossy().into_owned()).or_default();
            moved.read_bytes = moved.read_bytes.max(usage.read_bytes);
            moved.written_bytes = moved.written_bytes.max(usage.written_bytes);
        }
        let mut all: Vec<_> = by_disk.into_iter().collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

#[cfg(target_os = "linux")]
fn page_faults() -> u64 {
    let text = std::fs::read_to_string("/proc/vmstat").unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("pgfault "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

#[cfg(not(target_os = "linux"))]
fn page_faults() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disks_are_read_whole_and_in_bytes() {
        let text = "   8       0 sda 100 5 2000 40 50 6 1000 60 0 70 100 0 0 0 0\n   \
                    8       1 sda1 90 5 1900 30 50 6 1000 60 0 70 90\n";
        let got = disk_totals(text, |name| name == "sda");
        let sda = Moved {
            reads: 100,
            read_bytes: 2000 * 512,
            writes: 50,
            written_bytes: 1000 * 512,
            waited_ms: 100,
        };
        assert_eq!(got, vec![("sda".to_owned(), sda)]);
    }
}
