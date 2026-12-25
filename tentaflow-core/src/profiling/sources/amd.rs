//! What AMD cards compute, by the profiler of ROCm (`rocprofv3`). It joins the
//! programs that use a card while they run, which takes the administrator, and
//! needs a ROCm that can do that (7.1 and later).

use std::path::Path;

use rusqlite::Connection;
use tentaflow_protocol::profiling::{EventPayload, TransferKind};

use super::Cx;
use crate::mesh::peer_store::GpuVendor;
use crate::profiling::record::{Book, Recorder};
use crate::profiling::shell::quote;
use crate::profiling::tools;

/// Joining a program stops it for a moment, so not all of a long list.
const PROGRAMS: usize = 6;

pub async fn work(cx: Cx) -> Result<(), String> {
    let rocprof = tools::path("rocprofv3")?;
    let mut programs = on_the_cards();
    if let Some(pid) = cx.pid() {
        programs.retain(|p| *p == pid);
    }
    programs.truncate(PROGRAMS);
    if programs.is_empty() {
        cx.ready();
        cx.note("no_card_work");
        cx.ended().await;
        return Ok(());
    }
    let mut sh = cx.shell().await?;
    let dir = quote(&cx.dir.to_string_lossy());
    let mut jobs = Vec::new();
    for pid in &programs {
        // It lets the program go when a line comes on its input, which happens
        // when the waiting program of `Shell::start` ends.
        let tool = format!(
            "sh -c '{{ \"$@\"; echo; }} | \"$ROCPROF\" --attach {pid} --attach-children=false \
             --attach-sync-output=true --kernel-trace --memory-copy-trace \
             --output-format rocpd -d \"$OUT\" -o p{pid}' amd"
        );
        let tool = format!("env ROCPROF={rocprof} OUT={dir} {tool}");
        jobs.push(sh.start(&tool, &cx.dir, &format!("p{pid}")).await?);
    }
    cx.ready();
    cx.ended().await;
    for job in jobs {
        sh.stop(job).await?;
    }
    sh.hand_over(&cx.dir).await;
    let card = |nth: usize| cx.machine.nth_of(GpuVendor::Amd, nth).unwrap_or(nth as u32);
    let mut why = String::new();
    let mut seen = 0;
    for pid in &programs {
        match result_of(&cx.dir, *pid) {
            Some(path) => {
                seen += super::results(&path)
                    .and_then(|db| cx.write(|book| read(&db, &cx.recorder, card, book)))
                    .map_err(|e| format!("rocprofv3 data: {e}"))?;
            }
            None => why = last_words(&cx.dir.join(format!("p{pid}.log"))),
        }
    }
    if seen == 0 {
        if !why.is_empty() {
            return Err(why);
        }
        cx.note("no_card_work");
    }
    Ok(())
}

/// The programs that use an AMD card, as the driver lists them. One in a
/// container sees other files than the profiler, so it cannot be joined.
fn on_the_cards() -> Vec<u32> {
    let place = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/mnt")).ok();
    let here = place("self");
    std::fs::read_dir("/sys/class/kfd/kfd/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|pid| match place(pid) {
            Some(there) => here.as_ref() == Some(&there),
            None => true, // Only the administrator may look; let the tool tell.
        })
        .filter_map(|pid| pid.parse().ok())
        .collect()
}

fn result_of(dir: &Path, pid: u32) -> Option<std::path::PathBuf> {
    let start = format!("p{pid}");
    std::fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path()).find(|path| {
        path.extension().is_some_and(|e| e == "db")
            && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&start))
    })
}

fn last_words(log: &Path) -> String {
    let said = std::fs::read(log).unwrap_or_default();
    let said = String::from_utf8_lossy(&said);
    let lines: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

/// Reads the views `kernels` and `memory_copies`, which are the same in every
/// version of the file so far (3.0.0 to 3.0.4). `card` gives the place in the
/// report for the number of the card among those of AMD.
fn read(
    db: &Connection,
    clock: &Recorder,
    card: impl Fn(usize) -> u32,
    book: &mut Book,
) -> rusqlite::Result<u64> {
    let card = |nth: i64| card(nth.max(0) as usize);
    let mut seen = 0;
    let mut query = db.prepare(
        "SELECT start, end, name, agent_type_index, grid_x, grid_y, grid_z, \
         workgroup_x, workgroup_y, workgroup_z, lds_size FROM kernels",
    )?;
    let mut rows = query.query([])?;
    while let Some(r) = rows.next()? {
        let name: Option<String> = r.get(2)?;
        let device_id = card(r.get(3)?);
        let kernel = EventPayload::GpuKernel {
            device_id,
            name_id: book.name(short(name.as_deref().unwrap_or("?"))),
            grid: [r.get(4)?, r.get(5)?, r.get(6)?],
            block: [r.get(7)?, r.get(8)?, r.get(9)?],
            shared_mem_bytes: r.get::<_, Option<i64>>(10)?.unwrap_or(0) as u64,
            count: 1,
        };
        let at = |ns: i64| clock.at_monotonic(ns.max(0) as u64);
        book.span(at(r.get(0)?), at(r.get(1)?), device_id, kernel);
        seen += 1;
    }
    let mut query = db.prepare(
        "SELECT start, end, size, src_agent_type, src_agent_type_index, \
         dst_agent_type, dst_agent_type_index FROM memory_copies",
    )?;
    let mut rows = query.query([])?;
    while let Some(r) = rows.next()? {
        let (from, to): (Option<String>, Option<String>) = (r.get(3)?, r.get(5)?);
        let on_card = |kind: &Option<String>| kind.as_deref() == Some("GPU");
        let (kind, device_id) = match (on_card(&from), on_card(&to)) {
            (true, true) => (TransferKind::D2D, card(r.get(6)?)),
            (true, false) => (TransferKind::D2H, card(r.get(4)?)),
            (false, true) => (TransferKind::H2D, card(r.get(6)?)),
            (false, false) => continue,
        };
        let bytes = r.get::<_, i64>(2)? as u64;
        let at = |ns: i64| clock.at_monotonic(ns.max(0) as u64);
        let copy = EventPayload::GpuMemTransfer { device_id, kind, bytes, count: 1 };
        book.span(at(r.get(0)?), at(r.get(1)?), device_id, copy);
        seen += 1;
    }
    Ok(seen)
}

/// `void rocprim::detail::sort<int>(int*) [clone .kd]` is told without what the
/// compiler added.
fn short(name: &str) -> &str {
    name.split(" [clone").next().unwrap_or(name).trim_end_matches(".kd")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The columns of the two views as ROCm 10.2 defines them.
    #[test]
    fn computations_and_copies_are_read_under_the_numbers_of_the_report() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE kernels (start INTEGER, end INTEGER, name TEXT, agent_type_index INTEGER,
               grid_x INTEGER, grid_y INTEGER, grid_z INTEGER, workgroup_x INTEGER,
               workgroup_y INTEGER, workgroup_z INTEGER, lds_size INTEGER);
             INSERT INTO kernels VALUES (10, 30, 'gemm(float*) [clone .kd]', 1, 64, 1, 1, 8, 1, 1, 0);
             CREATE TABLE memory_copies (start INTEGER, end INTEGER, size INTEGER,
               src_agent_type TEXT, src_agent_type_index INTEGER, dst_agent_type TEXT,
               dst_agent_type_index INTEGER);
             INSERT INTO memory_copies VALUES (1, 2, 4096, 'CPU', 0, 'GPU', 1),
               (3, 4, 512, 'GPU', 1, 'CPU', 0);",
        )
        .unwrap();
        let recorder = Recorder::new();
        // An NVIDIA card stands before the two of AMD.
        let seen = recorder.write(0, |b| read(&db, &recorder, |nth| nth as u32 + 1, b)).unwrap();
        assert_eq!(seen, 3);
        let got = recorder.finish(0);
        assert_eq!(got.names, ["gemm(float*)"]);
        assert!(got.events.iter().all(|e| e.lane_hint == 2));
        let copied: Vec<_> = got
            .events
            .iter()
            .filter_map(|e| match e.payload {
                EventPayload::GpuMemTransfer { kind, bytes, .. } => Some((kind, bytes)),
                _ => None,
            })
            .collect();
        assert_eq!(copied, [(TransferKind::H2D, 4096), (TransferKind::D2H, 512)]);
    }
}
