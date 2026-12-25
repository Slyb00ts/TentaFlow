//! What NVIDIA cards compute, by Nsight Systems (`nsys`). It sees the programs
//! that started after it did, so a service has to be restarted during the
//! measurement to be seen. The units of the card (how many compute, how much
//! goes through its memory) it shows to the administrator only.

use std::collections::HashMap;

use rusqlite::Connection;
use tentaflow_protocol::profiling::{EventPayload, TransferKind};

use super::Cx;
use crate::profiling::record::{Book, Recorder};
use crate::profiling::shell::{quote, Shell};
use crate::profiling::tools;

/// More separate computations than this are told together, second by second.
const APART: i64 = 40_000;
/// What is worth a line in the report, out of about forty measures of a card.
const UNITS: [&str; 6] = [
    "GR Active",
    "SMs Active",
    "DRAM Read Bandwidth",
    "DRAM Write Bandwidth",
    "PCIe RX Throughput",
    "PCIe TX Throughput",
];

pub async fn work(cx: Cx) -> Result<(), String> {
    let mut sh = Shell::open(None).await.map_err(|e| e.to_string())?;
    let options = "--trace=cuda,nvtx --cuda-trace-scope=system-wide";
    record(&cx, &mut sh, options, |db, cards, book| {
        let clock = Clock::read(db, &cx.recorder)?;
        let seen = computations(db, &clock, cards, book)? + transfers(db, &clock, cards, book)?;
        calls(db, &clock, book)?;
        if seen == 0 {
            cx.note("no_card_work");
        }
        Ok(())
    })
    .await
}

pub async fn units(cx: Cx) -> Result<(), String> {
    let mut sh = cx.shell().await?;
    let options = "--trace=none --gpu-metrics-devices=all --gpu-metrics-frequency=100";
    record(&cx, &mut sh, options, |db, cards, book| {
        let clock = Clock::read(db, &cx.recorder)?;
        measures(db, &clock, cards, book)
    })
    .await
}

/// Runs `nsys` until the end of the measurement and hands its data over.
async fn record(
    cx: &Cx,
    sh: &mut Shell,
    options: &str,
    read: impl FnOnce(&Connection, &Cards, &mut Book) -> rusqlite::Result<()>,
) -> Result<(), String> {
    let nsys = tools::path("nsys")?;
    let file = |name: &str| quote(&cx.dir.join(name).to_string_lossy());
    let tool = format!(
        "{nsys} profile {options} --sample=none --cpuctxsw=none --force-overwrite=true -o {}",
        file("card.nsys-rep")
    );
    let job = sh.start(&tool, &cx.dir, "nsys").await?;
    cx.ready();
    cx.ended().await;
    sh.stop(job).await?;
    sh.run(&format!(
        "{nsys} export --type sqlite --force-overwrite=true --output {} {}",
        file("card.sqlite"),
        file("card.nsys-rep")
    ))
    .await
    .map_err(|e| format!("nsys export: {e}"))?;
    sh.hand_over(&cx.dir).await;
    let path = cx.dir.join("card.sqlite");
    let done = super::results(&path).and_then(|db| {
        let cards = Cards::read(&db, |slot| cx.machine.card_at(slot))?;
        cx.write(|book| read(&db, &cards, book))
    });
    // The other file holds the same and opens in the program of NVIDIA.
    let _ = std::fs::remove_file(&path);
    done.map_err(|e| format!("nsys data: {e}"))
}

/// Every program numbers the cards it sees from 0 and `nsys` numbers them its
/// own way; here is the place of each in the report.
#[derive(Default)]
struct Cards {
    by_nsys: HashMap<i64, u32>,
    /// By the program and the number the card has for it.
    by_program: HashMap<(i64, i64), u32>,
}

impl Cards {
    fn read(db: &Connection, place: impl Fn(&str) -> Option<u32>) -> rusqlite::Result<Self> {
        let mut cards = Self::default();
        if has(db, "TARGET_INFO_GPU")? {
            let mut query = db.prepare("SELECT id, busLocation FROM TARGET_INFO_GPU")?;
            let mut rows = query.query([])?;
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                let slot: Option<String> = r.get(1)?;
                cards.by_nsys.insert(id, slot.and_then(|s| place(&s)).unwrap_or(id as u32));
            }
        }
        if has(db, "TARGET_INFO_CUDA_DEVICE")? {
            let mut query = db.prepare("SELECT pid, cudaId, gpuId FROM TARGET_INFO_CUDA_DEVICE")?;
            let mut rows = query.query([])?;
            while let Some(r) = rows.next()? {
                let own: i64 = r.get(1)?;
                let place = cards.of_nsys(r.get::<_, Option<i64>>(2)?.unwrap_or(own));
                cards.by_program.insert((r.get(0)?, own), place);
            }
        }
        Ok(cards)
    }

    fn of_nsys(&self, id: i64) -> u32 {
        self.by_nsys.get(&id).copied().unwrap_or(id as u32)
    }

    fn of_program(&self, pid: i64, id: i64) -> u32 {
        self.by_program.get(&(pid, id)).copied().unwrap_or(id as u32)
    }
}

/// Its times count from its own start, told on the monotonic clock.
struct Clock<'a> {
    start: u64,
    recorder: &'a Recorder,
}

impl<'a> Clock<'a> {
    fn read(db: &Connection, recorder: &'a Recorder) -> rusqlite::Result<Self> {
        let start: i64 =
            db.query_row("SELECT systemClockNs FROM TARGET_INFO_SESSION_START_TIME", [], |r| {
                r.get(0)
            })?;
        Ok(Self { start: start as u64, recorder })
    }

    fn at(&self, ns: i64) -> u64 {
        self.recorder.at_monotonic(self.start + ns.max(0) as u64)
    }
}

/// `nsys` leaves out the tables it had nothing for.
fn has(db: &Connection, table: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |r| r.get(0),
    )
}

const PROGRAM: &str = "(t.globalPid >> 24) & 0xFFFFFF";

/// The rows of a table: each apart while there are not too many, otherwise the
/// equal ones of a second as one that lasted as long as all of them.
fn rows(
    db: &Connection,
    table: &str,
    same: &[&str],
    sum: &str,
    mut row: impl FnMut(&rusqlite::Row, i64, i64, u32) -> rusqlite::Result<()>,
) -> rusqlite::Result<u64> {
    if !has(db, table)? {
        return Ok(0);
    }
    let all: i64 = db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
    let same = same.join(", ");
    let sql = if all <= APART {
        format!("SELECT t.start, t.end, 1, {sum}, {same} FROM {table} t")
    } else {
        format!(
            "SELECT MIN(t.start), MIN(t.start) + SUM(t.end - t.start), COUNT(*), SUM({sum}), {same} \
             FROM {table} t GROUP BY t.start / 1000000000, {same}"
        )
    };
    let mut query = db.prepare(&sql)?;
    let mut found = query.query([])?;
    while let Some(r) = found.next()? {
        row(r, r.get(0)?, r.get(1)?, r.get(2)?)?;
    }
    Ok(all as u64)
}

const NAME_OF: &str = "(SELECT value FROM StringIds s WHERE s.id = ";

fn computations(
    db: &Connection,
    clock: &Clock,
    cards: &Cards,
    book: &mut Book,
) -> rusqlite::Result<u64> {
    let name = format!("{NAME_OF} t.shortName)");
    rows(
        db,
        "CUPTI_ACTIVITY_KIND_KERNEL",
        &[
            &name,
            PROGRAM,
            "t.deviceId",
            "t.gridX",
            "t.gridY",
            "t.gridZ",
            "t.blockX",
            "t.blockY",
            "t.blockZ",
        ],
        "t.staticSharedMemory + t.dynamicSharedMemory",
        |r, from, to, count| {
            let name: Option<String> = r.get(4)?;
            let device_id = cards.of_program(r.get(5)?, r.get(6)?);
            let kernel = EventPayload::GpuKernel {
                device_id,
                name_id: book.name(name.as_deref().unwrap_or("?")),
                grid: [r.get(7)?, r.get(8)?, r.get(9)?],
                block: [r.get(10)?, r.get(11)?, r.get(12)?],
                shared_mem_bytes: r.get::<_, i64>(3)? as u64 / u64::from(count.max(1)),
                count,
            };
            book.span(clock.at(from), clock.at(to), device_id, kernel);
            Ok(())
        },
    )
}

fn transfers(
    db: &Connection,
    clock: &Clock,
    cards: &Cards,
    book: &mut Book,
) -> rusqlite::Result<u64> {
    let same = ["t.copyKind", PROGRAM, "t.deviceId"];
    rows(db, "CUPTI_ACTIVITY_KIND_MEMCPY", &same, "t.bytes", |r, from, to, count| {
        let device_id = cards.of_program(r.get(5)?, r.get(6)?);
        let kind = match r.get::<_, u32>(4)? {
            1 | 3 => TransferKind::H2D,
            2 | 4 => TransferKind::D2H,
            11..=13 => TransferKind::UnifiedAccess,
            9 => return Ok(()), // Between two places in the memory of the server.
            _ => TransferKind::D2D,
        };
        let bytes = r.get::<_, i64>(3)? as u64;
        let copy = EventPayload::GpuMemTransfer { device_id, kind, bytes, count };
        book.span(clock.at(from), clock.at(to), device_id, copy);
        Ok(())
    })
}

/// What the programs asked the card for, and how long they waited for it.
fn calls(db: &Connection, clock: &Clock, book: &mut Book) -> rusqlite::Result<u64> {
    let name = format!("{NAME_OF} t.nameId)");
    rows(db, "CUPTI_ACTIVITY_KIND_RUNTIME", &[&name, "t.returnValue"], "0", |r, from, to, count| {
        let name: Option<String> = r.get(4)?;
        let name = name.as_deref().unwrap_or("?");
        let call = EventPayload::GpuApiCall {
            device_id: 0,
            // `cudaMemcpyAsync_v3020`: the version of the function says nothing.
            name_id: book.name(name.rsplit_once("_v").map_or(name, |(name, _)| name)),
            return_code: r.get::<_, i64>(5)? as i32,
            count,
        };
        book.span(clock.at(from), clock.at(to), 0, call);
        Ok(())
    })
}

fn measures(
    db: &Connection,
    clock: &Clock,
    cards: &Cards,
    book: &mut Book,
) -> rusqlite::Result<()> {
    if !has(db, "GPU_METRICS")? {
        return Ok(());
    }
    let mut query = db.prepare(
        "SELECT MIN(m.timestamp), m.typeId & 0xFF, i.metricName, AVG(m.value) \
         FROM GPU_METRICS m \
         JOIN TARGET_INFO_GPU_METRICS i ON i.typeId = m.typeId AND i.metricId = m.metricId \
         GROUP BY m.timestamp / 1000000000, m.typeId, m.metricId",
    )?;
    let mut rows = query.query([])?;
    while let Some(r) = rows.next()? {
        let name: String = r.get(2)?;
        if UNITS.iter().any(|u| name.starts_with(u)) {
            let value = EventPayload::Custom { name_id: book.name(&name), value: r.get(3)? };
            book.reading(clock.at(r.get(0)?), cards.of_nsys(r.get(1)?), value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tables and columns `nsys` 2025.6 really writes, with two rows of one
    /// program that was given only the third card.
    fn data() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE StringIds (id INTEGER, value TEXT);
             INSERT INTO StringIds VALUES (7, 'Kernel2'), (8, 'cudaMemcpyAsync_v3020');
             CREATE TABLE TARGET_INFO_SESSION_START_TIME (systemClockNs INTEGER);
             INSERT INTO TARGET_INFO_SESSION_START_TIME VALUES (5000000000);
             CREATE TABLE TARGET_INFO_GPU (id INTEGER, busLocation TEXT);
             INSERT INTO TARGET_INFO_GPU VALUES (3, '0000:c1:00.0'), (2, '0000:81:00.0');
             CREATE TABLE TARGET_INFO_CUDA_DEVICE (gpuId INTEGER, cudaId INTEGER, pid INTEGER);
             INSERT INTO TARGET_INFO_CUDA_DEVICE VALUES (2, 0, 2243700);
             CREATE TABLE CUPTI_ACTIVITY_KIND_KERNEL (start INTEGER, end INTEGER, deviceId INTEGER,
               globalPid INTEGER, shortName INTEGER, gridX INTEGER, gridY INTEGER, gridZ INTEGER,
               blockX INTEGER, blockY INTEGER, blockZ INTEGER, staticSharedMemory INTEGER,
               dynamicSharedMemory INTEGER);
             INSERT INTO CUPTI_ACTIVITY_KIND_KERNEL VALUES
               (100, 300, 0, 319118016249856, 7, 128, 1, 5, 256, 1, 1, 0, 49152);
             CREATE TABLE CUPTI_ACTIVITY_KIND_MEMCPY (start INTEGER, end INTEGER, deviceId INTEGER,
               globalPid INTEGER, bytes INTEGER, copyKind INTEGER);
             INSERT INTO CUPTI_ACTIVITY_KIND_MEMCPY VALUES
               (400, 900, 0, 319118016249856, 16777216, 2);
             CREATE TABLE CUPTI_ACTIVITY_KIND_RUNTIME (start INTEGER, end INTEGER, nameId INTEGER,
               returnValue INTEGER);
             INSERT INTO CUPTI_ACTIVITY_KIND_RUNTIME VALUES (50, 950, 8, 0);",
        )
        .unwrap();
        db
    }

    fn read(db: &Connection) -> crate::profiling::record::Written {
        let recorder = Recorder::new();
        let clock = Clock { start: 0, recorder: &recorder };
        // The report counts the cards from the other end.
        let cards = Cards::read(db, |slot| (slot == "0000:81:00.0").then_some(1)).unwrap();
        recorder.write(0, |book| {
            computations(db, &clock, &cards, book).unwrap();
            transfers(db, &clock, &cards, book).unwrap();
            calls(db, &clock, book).unwrap();
        });
        recorder.finish(0)
    }

    #[test]
    fn work_of_a_card_is_told_under_the_number_it_has_in_the_report() {
        let got = read(&data());
        assert_eq!(got.names, ["Kernel2", "cudaMemcpyAsync"]);
        let payloads: Vec<_> = got.events.iter().map(|e| (e.lane_hint, &e.payload)).collect();
        assert!(payloads.contains(&(
            1,
            &EventPayload::GpuKernel {
                device_id: 1,
                name_id: 0,
                grid: [128, 1, 5],
                block: [256, 1, 1],
                shared_mem_bytes: 49152,
                count: 1,
            }
        )));
        assert!(payloads.contains(&(
            1,
            &EventPayload::GpuMemTransfer {
                device_id: 1,
                kind: TransferKind::D2H,
                bytes: 16 << 20,
                count: 1,
            }
        )));
    }

    #[test]
    fn very_many_computations_are_told_second_by_second() {
        let db = data();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 49999)
             INSERT INTO CUPTI_ACTIVITY_KIND_KERNEL
             SELECT 2000000000 + i * 40000, 2000000000 + i * 40000 + 10, 0, 319118016249856, 7,
                    1, 1, 1, 1, 1, 1, 0, 0 FROM n;",
        )
        .unwrap();
        let got = read(&db);
        let counted: u32 = got
            .events
            .iter()
            .filter_map(|e| match e.payload {
                EventPayload::GpuKernel { count, .. } => Some(count),
                _ => None,
            })
            .sum();
        assert_eq!(counted, 50_001);
        assert!(got.events.len() < 10, "{}", got.events.len());
    }

    #[test]
    fn no_program_on_the_cards_is_not_an_error() {
        let db = Connection::open_in_memory().unwrap();
        assert!(read(&db).events.is_empty());
    }
}
