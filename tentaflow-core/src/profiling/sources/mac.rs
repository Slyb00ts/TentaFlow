//! macOS brings its tools with it: `sample` tells what the programs are doing,
//! to the administrator only, and the system itself tells the power.

use std::time::Duration;

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tentaflow_protocol::profiling::EventPayload;

use super::Cx;
use crate::mesh::macos_gpu_metrics::PowerMeter;
use crate::profiling::record::Book;
use crate::profiling::shell::quote;

/// `sample` looks at one program for a time given up front, so the measurement
/// is made of short looks at the programs that are busiest just then.
const LOOK_SECS: u32 = 3;
const PROGRAMS: usize = 8;

pub async fn functions(cx: Cx) -> Result<(), String> {
    let mut sh = cx.shell().await?;
    let mut system = System::new();
    cx.ready();
    let mut thread = 0;
    while !cx.end.is_cancelled() {
        let pids = match cx.pid() {
            Some(pid) => vec![pid],
            None => busiest(&mut system),
        };
        let from = cx.now();
        let looks: Vec<(u32, String)> = pids
            .iter()
            .map(|pid| (*pid, format!("{}/{pid}.txt", cx.dir.display())))
            .collect();
        let each: Vec<String> = looks
            .iter()
            .map(|(pid, file)| {
                format!("sample {pid} {LOOK_SECS} 10 -mayDie -file {} >/dev/null 2>&1 &", quote(file))
            })
            .collect();
        // A program may end meanwhile: then there is no file of it.
        let _ = sh.run(&format!("{} wait", each.join(" "))).await;
        for (pid, file) in &looks {
            let bytes = sh.run(&format!("cat {0} && rm -f {0}", quote(file))).await;
            if let Ok(text) = bytes {
                cx.write(|book| thread = write_looks(&text, *pid, thread, from, book));
            }
        }
    }
    Ok(())
}

fn busiest(system: &mut System) -> Vec<u32> {
    let kind = ProcessRefreshKind::nothing().with_cpu();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    let mut all: Vec<_> = system.processes().values().collect();
    all.sort_by(|a, b| b.cpu_usage().total_cmp(&a.cpu_usage()));
    all.iter().take(PROGRAMS).map(|p| p.pid().as_u32()).collect()
}

/// Reads the tree of `sample`: every line has the number of looks that passed
/// through the function, its depth is where the number stands. What the callees
/// do not account for is the time of the function itself.
fn write_looks(text: &str, pid: u32, first_thread: u32, at: u64, book: &mut Book) -> u32 {
    struct Open {
        column: usize,
        frame: u32,
        looks: u32,
        inside: u32,
        waits: bool,
    }
    let program = text
        .lines()
        .find_map(|l| l.strip_prefix("Process:"))
        .and_then(|l| l.rsplit_once(" ["))
        .map_or_else(|| pid.to_string(), |(name, _)| name.trim().to_owned());
    let program = book.frame(&program, "[program]");
    let mut thread = first_thread;
    let mut open: Vec<Open> = Vec::new();
    let close_to = |open: &mut Vec<Open>, column: usize, thread: u32, book: &mut Book| {
        while open.last().is_some_and(|o| o.column >= column) {
            let Some(done) = open.pop() else { return };
            let own = done.looks.saturating_sub(done.inside);
            if let Some(above) = open.last_mut() {
                above.inside += done.looks;
            }
            if own == 0 || done.waits || open.is_empty() {
                continue;
            }
            let mut stack = vec![done.frame];
            stack.extend(open.iter().rev().map(|o| o.frame));
            stack.push(program);
            let stack_id = book.stack(stack);
            let sample = EventPayload::CpuSample { tid: thread, cpu: 0, stack_id, count: own };
            book.reading(at, thread, sample);
        }
    };
    let tree = text.lines().skip_while(|l| !l.starts_with("Call graph:")).skip(1);
    for line in tree.take_while(|l| !l.trim().is_empty()) {
        let Some(column) = line.find(|c: char| c.is_ascii_digit()) else {
            continue;
        };
        let Some((looks, what)) = line[column..].split_once(' ') else {
            continue;
        };
        let Ok(looks) = looks.parse() else { continue };
        close_to(&mut open, column, thread, book);
        let what = what.trim();
        let frame;
        let mut waits = false;
        if what.starts_with("Thread_") {
            thread += 1;
            let name = what.split_once("  ").map_or(what, |(_, name)| name.trim());
            frame = book.frame(name, "[thread]");
        } else {
            let (symbol, rest) = what.split_once("  (in ").unwrap_or((what, ""));
            let module = rest.split_once(')').map_or("", |(module, _)| module);
            // The system is asked to wait there; the processor does not work.
            waits = module == "libsystem_kernel.dylib";
            frame = book.frame(symbol, module);
        }
        open.push(Open { column, frame, looks, inside: 0, waits });
    }
    close_to(&mut open, 0, thread, book);
    thread
}

pub async fn power(cx: Cx) -> Result<(), String> {
    let reader = tokio::task::spawn_blocking(move || {
        let Some(mut meter) = PowerMeter::new() else {
            cx.note("no_counters");
            return;
        };
        cx.ready();
        while cx.sleep(Duration::from_secs(1)) {
            let now = cx.now();
            let read = meter.read();
            cx.write(|book| {
                for (domain, watts) in read {
                    book.reading(now, 0, EventPayload::PowerSample { domain, watts });
                }
            });
        }
    });
    reader.await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiling::record::Recorder;

    #[test]
    fn the_time_of_a_function_is_what_its_callees_do_not_account_for() {
        let text = "Analysis of sampling kreci (pid 77) every 10 milliseconds\n\
            Process:         kreci [77]\n\n\
            Call graph:\n    \
                300 Thread_9264218   DispatchQueue_1: com.apple.main-thread  (serial)\n    \
                + 300 start  (in dyld) + 6992  [0x19a8f0274]\n    \
                +   300 main  (in kreci) + 36  [0x1009b0e5c]\n    \
                +     200 liczy  (in kreci) + 44,40  [0x1009b0d88,0x1009b0d84]\n    \
                +     60 read  (in libsystem_kernel.dylib) + 8  [0x1009b0d88]\n    \
                300 Thread_9264222\n      \
                300 __workq_kernreturn  (in libsystem_kernel.dylib) + 8  [0x19a8f0274]\n\n\
            Total number in stack (recursive counted multiple, when >=5):\n";
        let recorder = Recorder::new();
        recorder.write(0, |book| write_looks(text, 77, 0, 5, book));
        let got = recorder.finish(0);
        let told: Vec<(u32, Vec<&str>)> = got
            .events
            .iter()
            .map(|e| match e.payload {
                EventPayload::CpuSample { stack_id, count, .. } => {
                    let stack = &got.stacks[stack_id as usize];
                    let names = stack.iter().map(|f| got.frames[*f as usize].symbol.as_str());
                    (count, names.collect())
                }
                _ => panic!("{e:?}"),
            })
            .collect();
        let main = "DispatchQueue_1: com.apple.main-thread  (serial)";
        assert_eq!(
            told,
            vec![
                (200, vec!["liczy", "main", "start", main, "kreci"]),
                (40, vec!["main", "start", main, "kreci"]),
            ]
        );
    }
}
