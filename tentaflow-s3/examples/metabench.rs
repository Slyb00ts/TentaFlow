//! K0.3: metadata micro-benchmark of the per-bucket SQLite store.
//!
//! ```text
//! cargo run --profile release-fast --example metabench -- <dir> [inserts=1000000] [buckets=8] [list_rows=10000000]
//! ```
//! A: `inserts` puts into one bucket from 64 concurrent tasks (group commit).
//! B: 8 buckets in parallel, `inserts / 8` puts each, 64 tasks per bucket.
//! C: a bucket with `list_rows` keys; 1000-key listings with `/` delimiter.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tentaflow_s3::store::list::{list_current, ListParams};
use tentaflow_s3::store::meta::{AuditKey, MetaDb, ObjectMeta, ObjectRecord, WriteCond};

fn tasks() -> usize {
    std::env::var("TASKS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64)
}

fn strict() -> bool {
    std::env::var("RELAXED").is_err()
}

fn key_for(i: u64) -> String {
    // DICOM-like layout: study / series / instance.
    format!(
        "dicom/st{:06}/se{:02}/{:08}.dcm",
        i / 1000,
        (i / 100) % 10,
        i
    )
}

fn record(key: String, i: u64) -> ObjectRecord {
    ObjectRecord {
        key,
        seq: 0,
        version_id: "null".into(),
        size: 512 * 1024,
        etag: format!("{:032x}", i),
        last_modified_ms: 1_765_000_000_000 + i as i64,
        data_id: Some(format!("{:032x}", i.wrapping_mul(0x9E37_79B9_7F4A_7C15))),
        segments: None,
        meta: ObjectMeta {
            content_type: Some("application/dicom".into()),
            ..Default::default()
        },
        checksum: None,
        part_checksums: None,
        is_latest: true,
        is_delete_marker: false,
        retention: None,
        legal_hold: false,
        tags: Vec::new(),
        sse: None,
        class: None,
        sha256: None,
    }
}

fn pct(v: &mut [Duration], p: f64) -> Duration {
    v.sort();
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

async fn fill(db: Arc<MetaDb>, n: u64, offset: u64) -> (f64, Vec<Duration>) {
    let start = Instant::now();
    let mut handles = Vec::new();
    let n_tasks = tasks() as u64;
    for t in 0..n_tasks {
        let db = db.clone();
        handles.push(tokio::spawn(async move {
            let mut lat = Vec::new();
            let mut i = t;
            while i < n {
                let id = offset + i;
                let t0 = Instant::now();
                db.put(
                    record(key_for(id), id),
                    WriteCond::None,
                    Default::default(),
                    Default::default(),
                )
                .await
                .expect("put");
                lat.push(t0.elapsed());
                i += n_tasks;
            }
            lat
        }));
    }
    let mut lat = Vec::new();
    for h in handles {
        lat.extend(h.await.unwrap());
    }
    (n as f64 / start.elapsed().as_secs_f64(), lat)
}

fn bulk_load(path: &std::path::Path, n: u64) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.pragma_update(None, "synchronous", "OFF").unwrap();
    let mut i = 0u64;
    while i < n {
        c.execute_batch("BEGIN").unwrap();
        {
            let mut v = c
                .prepare_cached(
                    "INSERT INTO versions (key, seq, version_id, is_latest, is_delete_marker, size, etag, \
                     last_modified_ms, data_id) VALUES (?1, ?2, 'null', 1, 0, ?3, ?4, ?5, ?6)",
                )
                .unwrap();
            let mut cur = c
                .prepare_cached(
                    "INSERT INTO current (key, seq, size, etag, last_modified_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .unwrap();
            for j in i..(i + 100_000).min(n) {
                let k = key_for(j);
                let etag = format!("{j:032x}");
                v.execute(rusqlite::params![
                    k,
                    j as i64 + 1,
                    524288,
                    etag,
                    1_765_000_000_000i64,
                    format!("{j:032x}")
                ])
                .unwrap();
                cur.execute(rusqlite::params![
                    k,
                    j as i64 + 1,
                    524288,
                    etag,
                    1_765_000_000_000i64
                ])
                .unwrap();
            }
        }
        c.execute_batch("COMMIT").unwrap();
        i += 100_000;
    }
    c.execute("UPDATE stats SET objects = ?1, last_seq = ?1", [n as i64])
        .unwrap();
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(args.get(1).expect("dir"));
    let inserts: u64 = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(1_000_000);
    let buckets: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(8);
    let list_rows: u64 = args
        .get(4)
        .map(|s| s.parse().unwrap())
        .unwrap_or(10_000_000);
    std::fs::create_dir_all(&dir).unwrap();

    // A: one bucket.
    let p = dir.join("a.db");
    let _ = std::fs::remove_file(&p);
    let db = MetaDb::open(
        &p,
        strict(),
        Default::default(),
        AuditKey::derive(&[0; 32], "bench"),
    )
    .unwrap();
    let (rate, mut lat) = fill(db.clone(), inserts, 0).await;
    println!(
        "tasks per bucket {}, synchronous {}",
        tasks(),
        if strict() { "FULL" } else { "NORMAL" }
    );
    println!(
        "A  1 bucket   {inserts} puts: {rate:>8.0} puts/s  p50 {:?}  p99 {:?}",
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.99)
    );
    db.close();

    // B: buckets in parallel.
    let per = inserts / buckets as u64;
    let mut hs = Vec::new();
    let start = Instant::now();
    for b in 0..buckets {
        let p = dir.join(format!("b{b}.db"));
        let _ = std::fs::remove_file(&p);
        let db = MetaDb::open(
            &p,
            strict(),
            Default::default(),
            AuditKey::derive(&[0; 32], "bench"),
        )
        .unwrap();
        hs.push(tokio::spawn(async move {
            let r = fill(db.clone(), per, 0).await;
            db.close();
            r
        }));
    }
    let mut rates = Vec::new();
    let mut all = Vec::new();
    for h in hs {
        let (r, l) = h.await.unwrap();
        rates.push(r);
        all.extend(l);
    }
    let total = per as f64 * buckets as f64 / start.elapsed().as_secs_f64();
    rates.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "B  {buckets} buckets x {per} puts: total {total:>8.0} puts/s, per bucket min {:.0} max {:.0}  p50 {:?}  p99 {:?}",
        rates[0],
        rates[rates.len() - 1],
        pct(&mut all, 0.5),
        pct(&mut all, 0.99)
    );

    // C: listing at list_rows.
    let p = dir.join("c.db");
    let _ = std::fs::remove_file(&p);
    MetaDb::open(
        &p,
        strict(),
        Default::default(),
        AuditKey::derive(&[0; 32], "bench"),
    )
    .unwrap()
    .close();
    let t = Instant::now();
    bulk_load(&p, list_rows);
    println!("C  bulk load {list_rows} rows in {:?}", t.elapsed());
    let db = MetaDb::open(
        &p,
        strict(),
        Default::default(),
        AuditKey::derive(&[0; 32], "bench"),
    )
    .unwrap();
    let studies = list_rows / 1000;
    for (name, prefix_of, delim) in [
        ("study/ + '/'", 0u8, Some("/")),
        ("dicom/ + '/' (studies)", 1, Some("/")),
        ("study/ no delim", 2, None),
    ] {
        let mut lat = Vec::new();
        let mut entries = 0usize;
        for i in 0..1000u64 {
            let st = (i.wrapping_mul(7919)) % studies.max(1);
            let prefix = match prefix_of {
                0 => format!("dicom/st{st:06}/"),
                1 => "dicom/".to_string(),
                _ => format!("dicom/st{st:06}/"),
            };
            let marker = if prefix_of == 1 {
                Some(format!("dicom/st{st:06}/"))
            } else {
                None
            };
            let params = ListParams {
                prefix,
                delimiter: delim.map(String::from),
                marker,
                max_keys: 1000,
            };
            let t0 = Instant::now();
            let page = db.read(move |c| list_current(c, &params)).await.unwrap();
            lat.push(t0.elapsed());
            entries += page.entries.len();
        }
        println!(
            "C  list {name:<26} 1000 calls, avg {} entries: p50 {:?}  p99 {:?}",
            entries / 1000,
            pct(&mut lat, 0.5),
            pct(&mut lat, 0.99)
        );
    }
    db.close();
    for f in std::fs::read_dir(&dir).unwrap().flatten() {
        let _ = std::fs::remove_file(f.path());
    }
}
