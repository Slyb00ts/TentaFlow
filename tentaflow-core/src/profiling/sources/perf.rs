//! `perf`, the tool of the Linux kernel, the same for Intel, AMD and ARM: which
//! functions take the time of the processor, and what its counters say. The
//! makers name some counters their own way; the names are chosen here.

use std::collections::HashMap;
use std::path::Path;

use tentaflow_protocol::profiling::{CounterKind, EventPayload, PowerDomain};
#[cfg(target_os = "linux")]
use tentaflow_protocol::profiling::ProfileTarget;

use crate::profiling::record::Book;

#[cfg(target_os = "linux")]
use super::{Ask, Blocked, Cx};
#[cfg(target_os = "linux")]
use crate::profiling::{shell::quote, tools};

const SECOND: u64 = 1_000_000_000;
/// Enough to tell the shares; more only makes the report heavy. A sample with
/// a copy of the stack weighs hundreds of times more than one without.
const SAMPLES_WHOLE: u64 = 400_000;
const SAMPLES_ONE: u64 = 40_000;

#[cfg(target_os = "linux")]
pub fn check(ask: &Ask) -> Result<(), Blocked> {
    // One program of one's own may be watched without the administrator.
    if ask.root || !matches!(ask.target, ProfileTarget::SystemWide) {
        Ok(())
    } else {
        Err(Blocked::Password)
    }
}

/// How often to look, so that the whole measurement stays within the limit.
fn often(asked: u32, limit: u64, lanes: u64, seconds: u32) -> u64 {
    let most = limit / (lanes * u64::from(seconds)).max(1);
    let asked = if asked == 0 { 99 } else { u64::from(asked) };
    // An odd number does not fall into step with what runs on the clock.
    asked.min(most).max(9) | 1
}

#[cfg(target_os = "linux")]
pub async fn functions(cx: Cx) -> Result<(), String> {
    let perf = tools::path("perf")?;
    let data = quote(&cx.dir.join("perf.data").to_string_lossy());
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    let (who, stacks, limit) = match cx.pid() {
        None => ("-a".to_owned(), "--call-graph fp", SAMPLES_WHOLE),
        // Programs are rarely built with frame pointers; for one of them the
        // copy of its stack is affordable.
        Some(pid) => (format!("-p {pid}"), "--call-graph dwarf,16384", SAMPLES_ONE),
    };
    let hz = often(cx.scope.cpu_sampling_hz, limit, cores.min(limit / 5000), cx.seconds());
    let record = |stacks: &str| {
        format!("{perf} record {who} -F {hz} -k CLOCK_MONOTONIC {stacks} -o {data} --")
    };
    let mut sh = cx.shell().await?;
    let job = match sh.start(&record(stacks), &cx.dir, "perf-record").await {
        // Newer kernels show an ordinary user the functions, not who called them.
        Err(_) if !sh.root() => {
            cx.note("no_callers");
            sh.start(&record(""), &cx.dir, "perf-record").await?
        }
        job => job?,
    };
    cx.ready();
    cx.ended().await;
    sh.stop(job).await?;

    let mut script = Script::default();
    let read = format!(
        "{perf} script -f -i {data} --ns --no-inline -F comm,pid,tid,time,ip,sym,dso 2>/dev/null"
    );
    let ok = sh
        .each(&read, |line| cx.write(|book| script.line(line, book, &|ns| cx.recorder.at_monotonic(ns))))
        .await?;
    sh.hand_over(&cx.dir).await;
    cx.write(|book| script.finish(book));
    match (ok, script.samples) {
        (false, 0) => Err(format!("perf script: {}", last_line(&cx.dir.join("perf-record.log")))),
        (_, 0) => {
            cx.note("no_samples");
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(target_os = "linux")]
fn last_line(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.trim().lines().last().unwrap_or_default().to_owned()
}

/// Reads `perf script`: a line with the program, then its functions from the
/// running one down, then an empty line. Equal stacks of one thread within a
/// second become one event that knows how many they were.
#[derive(Default)]
struct Script {
    /// Time, program, thread of the sample being read.
    open: Option<(u64, u32, u32)>,
    stack: Vec<u32>,
    frames: HashMap<String, u32>,
    programs: HashMap<u32, String>,
    threads: HashMap<(u32, String), (u32, u32)>,
    base: (u32, u32),
    counted: HashMap<(u64, u32, u32), u32>,
    samples: u64,
}

impl Script {
    fn line(&mut self, line: &str, book: &mut Book, clock: &dyn Fn(u64) -> u64) {
        if line.trim().is_empty() {
            return self.close(book);
        }
        if self.open.is_some() {
            return self.frame(line, book);
        }
        let Some((comm, pid, tid, time, rest)) = header(line) else {
            return;
        };
        self.open = Some((clock(time), pid, tid));
        self.base = *self.threads.entry((tid, comm.to_owned())).or_insert_with(|| {
            let program = self.programs.entry(pid).or_insert_with(|| {
                std::fs::read_to_string(format!("/proc/{pid}/comm"))
                    .map_or_else(|_| comm.to_owned(), |s| s.trim().to_owned())
            });
            (book.frame(comm, "[thread]"), book.frame(program, "[program]"))
        });
        if !rest.is_empty() {
            // No callers: the function stands on the same line.
            self.frame(rest, book);
            self.close(book);
        }
    }

    fn frame(&mut self, line: &str, book: &mut Book) {
        let line = line.trim();
        let Some((_address, what)) = line.split_once(' ') else {
            return;
        };
        let id = match self.frames.get(what) {
            Some(id) => *id,
            None => {
                let (symbol, module) = function(what);
                let id = book.frame(&symbol, module);
                self.frames.insert(what.to_owned(), id);
                id
            }
        };
        self.stack.push(id);
    }

    fn close(&mut self, book: &mut Book) {
        let Some((time, _, tid)) = self.open.take() else {
            return;
        };
        let mut stack = std::mem::take(&mut self.stack);
        if stack.is_empty() {
            return;
        }
        stack.extend([self.base.0, self.base.1]);
        let stack = book.stack(stack);
        *self.counted.entry((time / SECOND, tid, stack)).or_default() += 1;
        self.samples += 1;
    }

    fn finish(&mut self, book: &mut Book) {
        self.close(book);
        for ((second, tid, stack_id), count) in self.counted.drain() {
            let sample = EventPayload::CpuSample { tid, cpu: 0, stack_id, count };
            book.reading(second * SECOND, tid, sample);
        }
    }
}

/// `name of thread  12/34  5.678901234:  rest`. The name may hold spaces.
fn header(line: &str) -> Option<(&str, u32, u32, u64, &str)> {
    let mut from = 0;
    loop {
        // The time is the first word like `5.678901234:` after one like `12/34`.
        let colon = from + line[from..].find(':')?;
        from = colon + 1;
        let Some((head, time)) = line[..colon].rsplit_once(' ') else {
            continue;
        };
        let Some((secs, nanos)) = time.split_once('.') else {
            continue;
        };
        let Some((comm, ids)) = head.trim_end().rsplit_once(' ') else {
            continue;
        };
        let Some((pid, tid)) = ids.split_once('/') else {
            continue;
        };
        if let (Ok(s), Ok(n), Ok(pid), Ok(tid)) =
            (secs.parse::<u64>(), nanos.parse::<u64>(), pid.parse(), tid.parse())
        {
            let nanos = n * 10u64.pow(9u32.saturating_sub(nanos.len() as u32));
            return Some((comm.trim(), pid, tid, s * SECOND + nanos, line[from..].trim()));
        }
    }
}

/// `name (file)` apart, the name readable, the file without its directory.
fn function(what: &str) -> (String, &str) {
    let (symbol, file) = match what.rsplit_once(" (") {
        Some((symbol, file)) => (symbol, file.trim_end_matches(')')),
        None => (what, ""),
    };
    let file = file.rsplit('/').next().unwrap_or(file);
    let symbol = match rustc_demangle::try_demangle(symbol) {
        Ok(name) => format!("{name:#}"),
        Err(_) => symbol.to_owned(),
    };
    (symbol, file)
}

/// One counter: how `perf` names it and what it is for the report.
#[derive(Clone)]
struct Counter {
    event: String,
    is: Is,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Is {
    Cycles,
    Instructions,
    Branches,
    BranchMisses,
    Cache,
    CacheMisses,
    Switches,
    Faults,
    Package,
    Cores,
    Memory,
    /// Memory traffic: both ways told apart, or only together.
    Read,
    Written,
    Moved,
}

/// The counters this processor has. `devices` is where the kernel lists them.
fn counters_of(devices: &Path, whole: bool) -> Vec<Counter> {
    let mut all = Vec::new();
    let mut add = |event: &str, is| all.push(Counter { event: event.to_owned(), is });
    add("cycles", Is::Cycles);
    add("instructions", Is::Instructions);
    add("branches", Is::Branches);
    add("branch-misses", Is::BranchMisses);
    add("context-switches", Is::Switches);
    add("page-faults", Is::Faults);
    if !whole {
        // The rest belongs to the machine, not to a program.
        add("cache-references", Is::Cache);
        add("cache-misses", Is::CacheMisses);
        return all;
    }
    let has = |path: &str| devices.join(path).exists();
    if has("amd_l3") {
        // On AMD the general names count the second level.
        add("amd_l3/event=0x4,umask=0xff/", Is::Cache);
        add("amd_l3/event=0x4,umask=0x1/", Is::CacheMisses);
    } else {
        add("cache-references", Is::Cache);
        add("cache-misses", Is::CacheMisses);
    }
    for (event, is) in [
        ("energy-pkg", Is::Package),
        ("energy-cores", Is::Cores),
        ("energy-ram", Is::Memory),
    ] {
        if has(&format!("power/events/{event}")) {
            add(&format!("power/{event}/"), is);
        }
    }
    let intel = |pmu: &str, event: &str| {
        std::fs::read_dir(devices).is_ok_and(|all| {
            all.flatten().any(|d| {
                d.file_name().to_string_lossy().starts_with(pmu)
                    && d.path().join("events").join(event).exists()
            })
        })
    };
    if intel("uncore_imc_free_running", "data_read") {
        add("uncore_imc_free_running/data_read/", Is::Read);
        add("uncore_imc_free_running/data_write/", Is::Written);
    } else if intel("uncore_imc", "cas_count_read") {
        add("uncore_imc/cas_count_read/", Is::Read);
        add("uncore_imc/cas_count_write/", Is::Written);
    } else if has("amd_umc_0") {
        add("umc_cas_cmd.rd", Is::Read);
        add("umc_cas_cmd.wr", Is::Written);
    } else if has("amd_df") {
        for channel in 0..8 {
            add(&format!("amd_df/event={:#x},umask=0x38/", channel * 0x40 + 7), Is::Moved);
        }
    }
    all
}

#[cfg(target_os = "linux")]
pub async fn counters(cx: Cx) -> Result<(), String> {
    use tentaflow_protocol::profiling::ProfileSourceFlags as Flags;
    let perf = tools::path("perf")?;
    let mut all = counters_of(Path::new("/sys/bus/event_source/devices"), cx.pid().is_none());
    all.retain(|c| {
        cx.scope.sources.contains(match c.is {
            Is::Package | Is::Cores | Is::Memory => Flags::POWER,
            Is::Read | Is::Written | Is::Moved => Flags::RAM_BANDWIDTH,
            _ => Flags::CPU_COUNTERS,
        })
    });
    if all.is_empty() {
        cx.note("no_counters");
        cx.ready();
        return Ok(());
    }
    let events: Vec<String> = all.iter().map(|c| format!("-e {}", quote(&c.event))).collect();
    let out = cx.dir.join("perf-stat.txt");
    let who = cx.pid().map_or("-a".to_owned(), |pid| format!("-p {pid}"));
    let tool = format!(
        "{perf} stat {who} -I 1000 -x ';' {} -o {} --",
        events.join(" "),
        quote(&out.to_string_lossy())
    );
    let mut sh = cx.shell().await?;
    let job = sh.start(&tool, &cx.dir, "perf-stat").await?;
    let started = cx.now();
    cx.ready();
    cx.ended().await;
    sh.stop(job).await?;
    sh.hand_over(&cx.dir).await;
    let text = std::fs::read_to_string(&out).map_err(|e| format!("perf stat: {e}"))?;
    let read = cx.write(|book| write_counters(&text, &all, started, book));
    if read == 0 {
        cx.note("no_counters");
    }
    Ok(())
}

/// Reads `perf stat -I -x ';'` and writes one set of events for every interval.
/// Gives how many intervals had anything.
fn write_counters(text: &str, all: &[Counter], started: u64, book: &mut Book) -> usize {
    let mut intervals: Vec<(f64, HashMap<Is, f64>)> = Vec::new();
    for line in text.lines() {
        // time;value;unit;event;…
        let words: Vec<&str> = line.split(';').collect();
        let [time, value, unit, event, ..] = words[..] else {
            continue;
        };
        // `<not supported>` and `<not counted>` are no numbers.
        let (Ok(time), Ok(value)) = (time.trim().parse::<f64>(), value.parse::<f64>()) else {
            continue;
        };
        let Some(is) = all.iter().find(|c| names(event, &c.event)).map(|c| c.is) else {
            continue;
        };
        let value = match (is, unit) {
            (Is::Read | Is::Written | Is::Moved, "MiB") => value * 1024.0 * 1024.0,
            // Without a unit the memory controller counts lines of 64 bytes.
            (Is::Read | Is::Written | Is::Moved, _) => value * 64.0,
            _ => value,
        };
        if intervals.last().is_none_or(|(t, _)| *t != time) {
            intervals.push((time, HashMap::new()));
        }
        if let Some((_, sums)) = intervals.last_mut() {
            *sums.entry(is).or_default() += value;
        }
    }
    let mut before = 0.0;
    for (time, sums) in &intervals {
        let secs = (time - before).max(1e-3);
        before = *time;
        let at = started + (time * 1e9) as u64;
        let get = |is: Is| sums.get(&is).copied();
        let share = |part: Is, of: Is| Some(100.0 * get(part)? / get(of).filter(|n| *n > 0.0)?);
        let rate = |is: Is| get(is).map(|n| n / secs);
        let per_cycle = || Some(get(Is::Instructions)? / get(Is::Cycles).filter(|n| *n > 0.0)?);
        for (kind, value) in [
            (CounterKind::Ipc, per_cycle()),
            (CounterKind::CacheMissL3, share(Is::CacheMisses, Is::Cache)),
            (CounterKind::BranchMiss, share(Is::BranchMisses, Is::Branches)),
            (CounterKind::ContextSwitches, rate(Is::Switches)),
            (CounterKind::PageFaults, rate(Is::Faults)),
        ] {
            if let Some(value) = value {
                book.reading(at, 0, EventPayload::CpuCounter { kind, value });
            }
        }
        for (domain, is) in [
            (PowerDomain::CpuPkg, Is::Package),
            (PowerDomain::CpuCore, Is::Cores),
            (PowerDomain::Dram, Is::Memory),
        ] {
            // Joules over seconds.
            if let Some(watts) = rate(is) {
                book.reading(at, 0, EventPayload::PowerSample { domain, watts: watts as f32 });
            }
        }
        let bytes = |is: Is| rate(is).unwrap_or(0.0) as u64;
        if [Is::Read, Is::Written, Is::Moved].iter().any(|is| sums.contains_key(is)) {
            let traffic = EventPayload::RamBandwidth {
                read_bps: bytes(Is::Read),
                write_bps: bytes(Is::Written),
                both_bps: bytes(Is::Moved),
            };
            book.reading(at, 0, traffic);
        }
    }
    intervals.len()
}

/// Whether `perf` tells about the event it was asked for: it may add `:u`, and
/// on a processor with two kinds of cores the kind (`cpu_core/cycles/`).
fn names(told: &str, asked: &str) -> bool {
    let told = told.split_once(':').map_or(told, |(name, _)| name);
    told == asked
        || told
            .strip_prefix("cpu_core/")
            .or_else(|| told.strip_prefix("cpu_atom/"))
            .is_some_and(|t| t.split('/').next() == Some(asked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiling::record::{Recorder, Written};

    fn read(text: &str) -> Written {
        let recorder = Recorder::new();
        let mut script = Script::default();
        recorder.write(0, |book| {
            for line in text.lines() {
                script.line(line, book, &|ns| ns);
            }
            script.finish(book);
        });
        recorder.finish(0)
    }

    fn stack(w: &Written, stack: u32) -> Vec<String> {
        w.stacks[stack as usize]
            .iter()
            .map(|f| w.frames[*f as usize].symbol.clone())
            .collect()
    }

    #[test]
    fn stacks_of_perf_are_counted_by_second_with_the_program_at_the_bottom() {
        let text = "tokio-runtime w 4194303/4194304 12.500000001: \n\
            \t    5581 alloc::vec::Vec<T,A>::push (/opt/tentaflow/tentaflow)\n\
            \t    5582 _RNvCskwGfYPst2Cb_3foo16example_function (/opt/tentaflow/tentaflow)\n\
            \n\
            tokio-runtime w 4194303/4194304 12.600000000: \n\
            \t    5581 alloc::vec::Vec<T,A>::push (/opt/tentaflow/tentaflow)\n\
            \t    5582 _RNvCskwGfYPst2Cb_3foo16example_function (/opt/tentaflow/tentaflow)\n\
            \n\
            tokio-runtime w 4194303/4194304 13.100000000: \n\
            \tffffffff8100 do_syscall_64 ([kernel.kallsyms])\n\
            \n";
        let got = read(text);
        let samples: Vec<_> = got
            .events
            .iter()
            .map(|e| match e.payload {
                EventPayload::CpuSample { tid, stack_id, count, .. } => {
                    (e.t_start_ns / SECOND, tid, stack(&got, stack_id), count)
                }
                _ => panic!("{e:?}"),
            })
            .collect();
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let end = ["tokio-runtime w", "tokio-runtime w"];
        assert_eq!(
            samples,
            vec![
                (
                    12,
                    4194304,
                    words(&["alloc::vec::Vec<T,A>::push", "foo::example_function", end[0], end[1]]),
                    2
                ),
                (13, 4194304, words(&["do_syscall_64", end[0], end[1]]), 1),
            ]
        );
        assert!(got.frames.iter().any(|f| f.module == "tentaflow"));
        assert!(got.frames.iter().any(|f| f.module == "[kernel.kallsyms]"));
    }

    #[test]
    fn without_callers_the_function_stands_on_the_line_of_the_program() {
        let got = read("sh 4194303/4194303 7.000000005:   7f00 [unknown] (/usr/bin/bash)\n");
        assert_eq!(got.events.len(), 1);
        assert_eq!(got.frames[2].symbol, "[unknown]");
        assert_eq!(got.frames[2].module, "bash");
    }

    #[test]
    fn a_name_of_a_thread_may_hold_a_colon() {
        let got = header("kworker/1:2-events  81/81  3.5: ").unwrap();
        assert_eq!(got, ("kworker/1:2-events", 81, 81, 3_500_000_000, ""));
    }

    fn counter(event: &str, is: Is) -> Counter {
        Counter { event: event.into(), is }
    }

    #[test]
    fn counters_become_shares_rates_and_watts() {
        let all = [
            counter("cycles", Is::Cycles),
            counter("instructions", Is::Instructions),
            counter("branches", Is::Branches),
            counter("branch-misses", Is::BranchMisses),
            counter("context-switches", Is::Switches),
            counter("power/energy-pkg/", Is::Package),
            counter("amd_df/event=0x7,umask=0x38/", Is::Moved),
            counter("amd_df/event=0x47,umask=0x38/", Is::Moved),
        ];
        let text = "# started on Fri Dec 25\n\n\
            2.000000000;1000;;cycles:u;10;100.00;;\n\
            2.000000000;1500;;instructions:u;10;100.00;;\n\
            2.000000000;200;;branches;10;100.00;;\n\
            2.000000000;5;;branch-misses;10;100.00;;\n\
            2.000000000;80;;context-switches;10;100.00;;\n\
            2.000000000;130.5;Joules;power/energy-pkg/;10;100.00;;\n\
            2.000000000;1000;;amd_df/event=0x7,umask=0x38/;10;100.00;;\n\
            2.000000000;3000;;amd_df/event=0x47,umask=0x38/;10;100.00;;\n\
            4.000000000;<not counted>;;cycles:u;0;0.00;;\n";
        let recorder = Recorder::new();
        assert_eq!(recorder.write(0, |b| write_counters(text, &all, SECOND, b)), 1);
        let got: Vec<_> = recorder.finish(0).events.into_iter().map(|e| e.payload).collect();
        assert_eq!(
            got,
            vec![
                EventPayload::CpuCounter { kind: CounterKind::Ipc, value: 1.5 },
                EventPayload::CpuCounter { kind: CounterKind::BranchMiss, value: 2.5 },
                EventPayload::CpuCounter { kind: CounterKind::ContextSwitches, value: 40.0 },
                EventPayload::PowerSample { domain: PowerDomain::CpuPkg, watts: 65.25 },
                EventPayload::RamBandwidth { read_bps: 0, write_bps: 0, both_bps: 128_000 },
            ]
        );
    }

    #[test]
    fn every_processor_gets_the_names_it_knows() {
        let dir = tempfile::tempdir().unwrap();
        let make = |path: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        };
        let events = |whole| -> Vec<String> {
            counters_of(dir.path(), whole).into_iter().map(|c| c.event).collect()
        };
        assert!(events(true).contains(&"cache-misses".to_owned()));
        make("power/events/energy-pkg");
        make("uncore_imc_0/events/cas_count_read");
        let intel = events(true);
        assert!(intel.contains(&"power/energy-pkg/".to_owned()));
        assert!(intel.contains(&"uncore_imc/cas_count_write/".to_owned()));
        assert!(!events(false).iter().any(|e| e.contains('/')), "one program has no power of its own");
        std::fs::remove_dir_all(dir.path().join("uncore_imc_0")).unwrap();
        make("amd_l3/type");
        make("amd_df/type");
        let amd = events(true);
        assert!(amd.contains(&"amd_l3/event=0x4,umask=0x1/".to_owned()));
        assert!(amd.contains(&"amd_df/event=0x1c7,umask=0x38/".to_owned()));
    }

    #[test]
    fn a_processor_with_two_kinds_of_cores_is_one_processor() {
        assert!(names("cpu_core/cycles/", "cycles"));
        assert!(names("cpu_atom/cycles/u", "cycles"));
        assert!(names("cycles:u", "cycles"));
        assert!(!names("cycles", "instructions"));
    }

    #[test]
    fn a_long_look_at_many_cores_is_a_rarer_one() {
        assert_eq!(often(99, SAMPLES_WHOLE, 32, 60), 99);
        assert_eq!(often(99, SAMPLES_WHOLE, 32, 600), 21);
        assert_eq!(often(0, SAMPLES_ONE, 8, 600), 9);
    }
}
