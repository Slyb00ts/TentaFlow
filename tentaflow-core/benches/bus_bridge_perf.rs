// =============================================================================
// File: benches/bus_bridge_perf.rs - gates G-M1, G-M2, G-0, G-R of the MQTT bridge
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 7, "Bramki wydajnosci". Plain `main`
// (harness = false) like `bus_replication.rs`: it prints measured numbers and a
// verdict per gate and exits non-zero when a gate is missed. The numbers of the
// gates are the plan's proposals; `TENTAFLOW_BRIDGE_GATE_*` overrides them for a
// calibration run (and the override is printed, so a run cannot hide it).
//
//   G-M1  MQTT out, 1 KiB: QoS 1 with inflight >= 1000 >= 20 000 msg/s, QoS 0 >= 80 000 msg/s
//   G-M2  MQTT in,  1 KiB: QoS 1 >= 20 000 msg/s
//   G-0   N messages TentaBus -> broker -> TentaBus with 3 broker restarts and
//         one kill -9 of the node: 0 lost (N = 1 000 000 unless scaled down)
//   G-R   RSS per active route <= 64 MiB, and a soak with no growth
//
// What is measured: a real `BusService`, the real supervisor and MQTT driver,
// against the mosquitto of `tests/bridges/docker-compose.yml`, on one machine.
// A rate is taken from the first sample in which the route had delivered
// something to the moment it had delivered all, so the supervisor's start-up
// tick is not in it.
//
//   TENTAFLOW_BRIDGE_PERF_ONLY=m1,m2,r,soak,g0   which parts to run (default: all but soak)
//   TENTAFLOW_BRIDGE_PERF_N=200000               messages per throughput run
//   TENTAFLOW_BRIDGE_G0_TOTAL=1000000            G-0 size
//   TENTAFLOW_BRIDGE_G0_RATE=0                   G-0 generator rate (0 = as fast as it goes)
//   TENTAFLOW_BRIDGE_SOAK_SECS=3600              soak length
// =============================================================================

#[path = "../tests/bridges/common.rs"]
mod common;

use std::time::{Duration, Instant};

use common::*;

const SIZE: usize = 1024;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The proposal of the plan, or the override of a calibration run.
fn gate(name: &str, proposal: u64) -> u64 {
    match std::env::var(format!("TENTAFLOW_BRIDGE_GATE_{name}")) {
        Ok(v) => {
            let n = v.parse().expect("gate override is a number");
            println!("NOTE gate {name} overridden: {n} (the plan proposes {proposal})");
            n
        }
        Err(_) => proposal,
    }
}

/// CPU seconds this process has used (user + system).
fn cpu_secs() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit(')').next().unwrap_or("");
    let f: Vec<&str> = after.split_whitespace().collect();
    let tick = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    (tick(11) + tick(12)) / 100.0
}

fn status_kib(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))
                .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        })
        .unwrap_or(0)
}

/// What the C allocator holds, in MiB: (in use, free inside its arenas, mapped
/// separately). Growth of the first is memory the program keeps; growth of the
/// second with the first flat is fragmentation.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn heap_mib() -> (u64, u64, u64) {
    // SAFETY: `mallinfo2` only reads the allocator's own counters and has no
    // preconditions; it returns a plain struct by value.
    let info = unsafe { libc::mallinfo2() };
    let mib = |bytes: usize| bytes as u64 / (1024 * 1024);
    (mib(info.uordblks), mib(info.fordblks), mib(info.hblkhd))
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn heap_mib() -> (u64, u64, u64) {
    (0, 0, 0)
}

/// CPU of the broker container, one sample (`docker stats` takes about two seconds).
fn broker_cpu(b: &Brokers) -> String {
    // A broker started by hand (no container) has no `docker stats`.
    let Some(container) = b.container.as_deref() else {
        return "n/a (no container)".into();
    };
    let out = std::process::Command::new("docker")
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.CPUPerc}} {{.MemUsage}}",
            container,
        ])
        .output();
    out.ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

struct Run {
    rate: f64,
    cores: f64,
    broker: String,
    seconds: f64,
}

impl Run {
    fn show(&self) -> String {
        format!(
            "{:.0} msg/s ({:.1} MiB/s) in {:.2}s, process cpu {:.2} cores, broker {}",
            self.rate,
            self.rate * SIZE as f64 / (1024.0 * 1024.0),
            self.seconds,
            self.cores,
            self.broker
        )
    }
}

/// Polls `progress` (messages done) until it reaches `n`; the rate is taken
/// from the first sample above zero.
async fn timed(
    n: u64,
    b: &Brokers,
    mut progress: impl FnMut() -> u64,
    limit: Duration,
) -> Result<Run, String> {
    let begun = Instant::now();
    let mut first: Option<(Instant, u64, f64)> = None;
    let mut broker = String::new();
    let mut sampled = false;
    loop {
        let done = progress();
        let now = Instant::now();
        if first.is_none() && done > 0 {
            first = Some((now, done, cpu_secs()));
        }
        if let Some((t0, d0, c0)) = first {
            if !sampled && now.duration_since(t0) > Duration::from_secs(1) {
                sampled = true;
                let cpu = broker_cpu(b);
                broker = cpu;
            }
            if done >= n {
                let secs = now.duration_since(t0).as_secs_f64().max(1e-6);
                return Ok(Run {
                    rate: (n - d0) as f64 / secs,
                    cores: (cpu_secs() - c0) / secs,
                    broker,
                    seconds: secs,
                });
            }
        }
        if begun.elapsed() > limit {
            return Err(format!("only {done} of {n} after {limit:?}"));
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// G-M1: n preloaded messages of 1 KiB out through one route.
async fn measure_out(
    b: &Brokers,
    qos: u8,
    inflight: u64,
    batch: u64,
    n: u64,
    subscriber: bool,
) -> Result<Run, String> {
    let rig = Rig::new();
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, mqtt) = (format!("perf.{run}.out"), format!("perf/{run}/o"));
    rig.topic(&topic, 1);
    let tap = if subscriber {
        Some(
            Tap::start(
                b,
                &b.plain,
                &mqtt,
                TapOptions {
                    store: false,
                    ..Default::default()
                },
            )
            .await,
        )
    } else {
        None
    };
    // Window and batch 0 leave the route's own defaults in force.
    let mut def = BridgeDef::mqtt(&format!("perf-{run}"), b, &b.plain, "v5")
        .limit("max_inflight_bytes", serde_json::json!(32 * 1024 * 1024));
    if inflight > 0 {
        def = def.endpoint("max_inflight", serde_json::json!(inflight));
    }
    if batch > 0 {
        def = def.limit("max_inflight_msgs", serde_json::json!(batch));
    }
    let bridge = rig.create_bridge(def.route(RouteDef::out(&topic, &mqtt, qos)));
    rig.set_enabled(&bridge, true);
    let mut next = 0;
    while next < n {
        let end = (next + 50_000).min(n);
        rig.publish_seq(&topic, 0, next..end, SIZE, &[], false);
        next = end;
    }
    let sup = rig.supervisor();
    let result = timed(
        n,
        b,
        || route_msgs(&sup, &bridge, 0),
        Duration::from_secs(300),
    )
    .await;
    if let (Some(tap), Ok(_)) = (&tap, &result) {
        let _ = tap.wait_for(n as usize, Duration::from_secs(60)).await;
        if tap.len() < n as usize && qos > 0 {
            return Err(format!("the subscriber saw {} of {n}", tap.len()));
        }
    }
    sup.close(Duration::from_secs(5)).await;
    result
}

/// G-M2: n messages of 1 KiB waiting in the route's session, taken in.
async fn measure_in(b: &Brokers, qos: u8, n: u64) -> Result<Run, String> {
    let rig = Rig::new();
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, mqtt) = (format!("perf.{run}.in"), format!("perf/{run}/i"));
    rig.topic(&topic, 1);
    let bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("perfin-{run}"), b, &b.plain, "v5")
            .limit("max_inflight_msgs", serde_json::json!(1000))
            .limit("max_inflight_bytes", serde_json::json!(32 * 1024 * 1024))
            .route(RouteDef::inbound(&topic, &format!("{mqtt}/#"), qos)),
    );
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    if wait_running(&sup, &bridge, 0, Duration::from_secs(60))
        .await
        .is_none()
    {
        return Err("the in route never ran".into());
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    // The session keeps what arrives while the bridge is switched off, so the
    // measured part is the bridge taking in a backlog, not the feeder's speed.
    rig.set_enabled(&bridge, false);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let t = format!("{mqtt}/x");
    feed(b, &b.plain, true, n, 2000, move |i| Feed {
        topic: t.clone(),
        payload: payload(0, i, SIZE),
        props: Vec::new(),
        content_type: None,
        retain: false,
        qos,
    })
    .await?;
    rig.set_enabled(&bridge, true);
    let result = timed(n, b, || rig.count(&topic), Duration::from_secs(300)).await;
    sup.close(Duration::from_secs(5)).await;
    result
}

/// What the gates said. A gate that was not measured is not a pass: the run
/// counts the verdicts it produced against the ones the selected parts owe.
#[derive(Default)]
struct Verdicts {
    failed: bool,
    blocked: usize,
    produced: usize,
}

impl Verdicts {
    fn verdict(&mut self, gate: &str, ok: bool, what: &str) {
        println!(
            "{gate} verdict {} - {what}",
            if ok { "PASS" } else { "FAIL" }
        );
        self.produced += 1;
        self.failed |= !ok;
    }

    /// The gate could not be measured (a tool or a reading is missing).
    fn blocked(&mut self, gate: &str, why: &str) {
        println!("{gate} verdict BLOCKED - {why}");
        self.produced += 1;
        self.blocked += 1;
    }

    fn check(&mut self, name: &str, what: &str, measured: f64, gate: u64) {
        self.verdict(
            name,
            measured >= gate as f64,
            &format!("{what}: {measured:.0} msg/s against a gate of {gate} msg/s"),
        );
    }
}

async fn gate_m1(b: &Brokers, v: &mut Verdicts, n: u64) {
    let g1 = gate("M1_QOS1", 20_000);
    let g0 = gate("M1_QOS0", 80_000);
    // (QoS, window, subscriber, pump batch). A batch as large as the window
    // drains the window at every batch end; a larger one lets it slide.
    // The gate rows are the ones with the window at 1000 and the batch at the
    // largest value a route accepts (10 000).
    for (qos, inflight, sub, batch) in [
        // Defaults of the route (window and batch 0): informational rows.
        (1u8, 0u64, true, 0u64),
        (0, 0, true, 0),
        (1, 100, true, 100),
        (1, 1000, false, 1000),
        (1, 1000, true, 1000),
        (1, 1000, true, 3000),
        (1, 1000, true, 10_000),
        (1, 5000, true, 5000),
        (0, 1000, false, 1000),
        (0, 1000, true, 1000),
        (0, 1000, true, 10_000),
    ] {
        // A single variant for a profiler: TENTAFLOW_BRIDGE_M1_ONLY=qos:window:subscriber:batch
        if let Ok(only) = std::env::var("TENTAFLOW_BRIDGE_M1_ONLY") {
            if only != format!("{qos}:{inflight}:{sub}:{batch}") {
                continue;
            }
        }
        let count = if qos == 0 { n * 2 } else { n };
        match measure_out(b, qos, inflight, batch, count, sub).await {
            Ok(r) => {
                println!(
                    "RESULT G-M1 out qos{qos} inflight={inflight} batch={batch} subscriber={sub} n={count}: {}",
                    r.show()
                );
                if sub && inflight == 1000 && batch == 10_000 {
                    v.check(
                        "G-M1",
                        &format!("out QoS{qos} inflight 1000 batch 10000"),
                        r.rate,
                        if qos == 1 { g1 } else { g0 },
                    );
                }
            }
            Err(e) => {
                v.verdict(
                    "G-M1",
                    false,
                    &format!(
                        "out qos{qos} inflight={inflight} batch={batch} subscriber={sub}: {e}"
                    ),
                );
            }
        }
    }
}

async fn gate_m2(b: &Brokers, v: &mut Verdicts, n: u64) {
    let g = gate("M2_QOS1", 20_000);
    // The gate is the QoS 1 one. QoS 0 is measured too: the broker keeps it for
    // a route that is away only with `queue_qos0_messages` (tests/bridges/mosquitto.conf).
    for qos in [1u8, 0] {
        match measure_in(b, qos, n).await {
            Ok(r) => {
                println!("RESULT G-M2 in qos{qos} n={n}: {}", r.show());
                if qos == 1 {
                    v.check("G-M2", "in QoS1", r.rate, g);
                }
            }
            Err(e) => {
                v.verdict("G-M2", false, &format!("in qos{qos}: {e}"));
            }
        }
    }
}

/// G-R, first part: the memory one active route costs while it moves data.
async fn gate_r(b: &Brokers, v: &mut Verdicts, n: u64) {
    let limit_kib = gate("R_MIB_PER_ROUTE", 64) * 1024;
    let mut points = Vec::new();
    for routes in [1usize, 4] {
        let rig = Rig::new();
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let mut def = BridgeDef::mqtt(&format!("mem-{run}"), b, &b.plain, "v5")
            .endpoint("max_inflight", serde_json::json!(1000))
            .limit("max_inflight_msgs", serde_json::json!(1000));
        let mut topics = Vec::new();
        for i in 0..routes {
            let topic = format!("mem.{run}.{i}");
            rig.topic(&topic, 1);
            def = def.route(RouteDef::out(&topic, &format!("mem/{run}/{i}"), 1));
            topics.push(topic);
        }
        let bridge = rig.create_bridge(def);
        rig.set_enabled(&bridge, true);
        for topic in &topics {
            let mut next = 0;
            while next < n {
                let end = (next + 50_000).min(n);
                rig.publish_seq(topic, 0, next..end, SIZE, &[], false);
                next = end;
            }
        }
        let before_anon = status_kib("RssAnon:");
        let before_total = status_kib("VmRSS:");
        let sup = rig.supervisor();
        let started = Instant::now();
        let mut peak_anon = 0;
        let mut peak_total = 0;
        loop {
            peak_anon = peak_anon.max(status_kib("RssAnon:"));
            peak_total = peak_total.max(status_kib("VmRSS:"));
            let done: u64 = (0..routes).map(|i| route_msgs(&sup, &bridge, i)).sum();
            if done >= n * routes as u64 || started.elapsed() > Duration::from_secs(300) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let secs = started.elapsed().as_secs_f64();
        let total: u64 = (0..routes).map(|i| route_msgs(&sup, &bridge, i)).sum();
        if before_anon == 0 || peak_anon == 0 {
            sup.close(Duration::from_secs(5)).await;
            v.blocked("G-R", "RssAnon of /proc/self/status reads 0 (no /proc?)");
            return;
        }
        if total < n * routes as u64 {
            sup.close(Duration::from_secs(5)).await;
            v.verdict(
                "G-R",
                false,
                &format!(
                    "{routes} routes moved {total} of {} messages in the 300 s limit",
                    n * routes as u64
                ),
            );
            return;
        }
        println!(
            "RESULT G-R routes={routes}: {:.0} msg/s in total; RssAnon {} -> {} MiB, VmRSS {} -> {} MiB",
            total as f64 / secs,
            before_anon / 1024,
            peak_anon / 1024,
            before_total / 1024,
            peak_total / 1024
        );
        points.push((routes as u64, peak_anon.saturating_sub(before_anon)));
        sup.close(Duration::from_secs(5)).await;
    }
    // Per route: the growth between one and four routes over the three more.
    let per_route = (points[1].1.saturating_sub(points[0].1)) / 3;
    let one_route = points[0].1;
    println!(
        "RESULT G-R anonymous memory per active route: {} MiB (slope 1 to 4 routes), {} MiB (one route over idle)",
        per_route / 1024,
        one_route / 1024
    );
    let worst = per_route.max(one_route);
    v.verdict(
        "G-R",
        worst <= limit_kib,
        &format!(
            "per route {} MiB against a gate of {} MiB",
            worst / 1024,
            limit_kib / 1024
        ),
    );
}

/// G-R, second part: a soak. Traffic TentaBus -> broker -> TentaBus at a steady
/// rate while the resident memory is sampled; no growth is the gate.
async fn soak(b: &Brokers, v: &mut Verdicts) {
    let secs = env_u64("TENTAFLOW_BRIDGE_SOAK_SECS", 3600);
    let rate = env_u64("TENTAFLOW_BRIDGE_SOAK_RATE", 5_000);
    // The rig builds `BusService::new` directly, which does not start the
    // background sweeper that `bus::init` starts, so the soak runs the sweep
    // itself at every sample (below). Without it nothing reclaims a segment and
    // the per-batch indexes of every segment stay in memory.
    // `TENTAFLOW_BRIDGE_SOAK_DISK=1` keeps the databases in files: the default
    // rig holds both SQLite databases in memory, where every row the engine
    // writes (audit, status, producer state) stays in the resident set.
    let disk = std::env::var("TENTAFLOW_BRIDGE_SOAK_DISK").is_ok_and(|v| v == "1");
    let disk_dir = tempfile::tempdir().expect("soak dir");
    let rig = std::sync::Arc::new(if disk {
        Rig::with(RigOptions {
            dir: Some(disk_dir.path().to_path_buf()),
            ..Default::default()
        })
    } else {
        Rig::new()
    });
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (a, bt) = (format!("soak.{run}.a"), format!("soak.{run}.b"));
    let mqtt = format!("soak/{run}/d");
    let small = |name: &str| tentaflow_core::bus::topics::TopicOptions {
        partitions: Some(1),
        // The soak must not fill the disk: the smallest size limit a topic
        // allows (the time limit has a one hour floor).
        retention_ms: Some(3_600_000),
        retention_bytes_per_partition: Some(64 * 1024 * 1024),
        ..{
            let _ = name;
            Default::default()
        }
    };
    rig.topic_with(&a, small(&a));
    rig.topic_with(&bt, small(&bt));
    let out_bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("soak-out-{run}"), b, &b.plain, "v5")
            .route(RouteDef::out(&a, &mqtt, 1)),
    );
    let in_bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("soak-in-{run}"), b, &b.plain, "v5")
            .route(RouteDef::inbound(&bt, &mqtt, 1)),
    );
    // Control runs tell the engine's memory from the bridges':
    // `TENTAFLOW_BRIDGE_SOAK_BRIDGES=0` leaves both bridges off, `out` runs only
    // the out bridge (nothing reads topic B then).
    let mode = std::env::var("TENTAFLOW_BRIDGE_SOAK_BRIDGES").unwrap_or_else(|_| "1".into());
    let bridges_on = mode == "1";
    if mode == "1" || mode == "out" {
        rig.set_enabled(&out_bridge, true);
    }
    if bridges_on {
        rig.set_enabled(&in_bridge, true);
    }
    let sup = rig.supervisor();
    if bridges_on {
        assert!(wait_running(&sup, &in_bridge, 0, Duration::from_secs(60))
            .await
            .is_some());
    } else if mode == "out" {
        assert!(wait_running(&sup, &out_bridge, 0, Duration::from_secs(60))
            .await
            .is_some());
    }
    tokio::time::sleep(Duration::from_secs(1)).await;

    #[cfg(bridge_dhat)]
    let heap_profile = dhat::Profiler::builder()
        .file_name(
            std::env::var("TENTAFLOW_BRIDGE_DHAT_FILE").unwrap_or_else(|_| "dhat-heap.json".into()),
        )
        .build();
    let started = Instant::now();
    let total = rate * secs;
    let generator = {
        let (rig, a) = (rig.clone(), a.clone());
        tokio::spawn(async move {
            let mut next = 0u64;
            while next < total {
                let end = (next + 250).min(total);
                rig.publish_seq(&a, 0, next..end, SIZE, &[], false);
                next = end;
                let due = Duration::from_secs_f64(next as f64 / rate as f64);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    tokio::time::sleep(wait).await;
                }
            }
            next
        })
    };
    println!(
        "NOTE soak: {rate} msg/s of 1 KiB through both bridges for {secs} s (sampling every 10 s)"
    );
    let mut samples: Vec<(f64, u64, u64)> = Vec::new();
    while started.elapsed() < Duration::from_secs(secs) {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let t = started.elapsed().as_secs_f64();
        let (anon, vm) = (status_kib("RssAnon:"), status_kib("VmRSS:"));
        samples.push((t, anon, vm));
        let (live, free, mapped) = heap_mib();
        // SAFETY: reads SQLite's global allocation counter; no preconditions.
        let sqlite_kib = unsafe { rusqlite::ffi::sqlite3_memory_used() } / 1024;
        // What the retention sweep sees: the soak topics must be reclaimed by
        // it, or their per-batch indexes stay in memory.
        let swept = rig.svc.run_retention_sweep();
        println!(
            "SOAK t={t:.0}s anon={} MiB vmrss={} MiB heap live={live} free={free} mapped={mapped} MiB sqlite={sqlite_kib} KiB sweep orgs={} topics={} deleted={} out={} in={}",
            anon / 1024,
            vm / 1024,
            swept.orgs_swept,
            swept.topics_swept,
            swept.deleted_segments,
            route_msgs(&sup, &out_bridge, 0),
            route_msgs(&sup, &in_bridge, 0)
        );
    }
    #[cfg(bridge_dhat)]
    drop(heap_profile);
    let published = generator.await.unwrap_or(0);
    // Drain, then count what arrived at the end.
    let drained = !bridges_on
        || wait_until(Duration::from_secs(120), || {
            route_msgs(&sup, &in_bridge, 0) >= published
        })
        .await;
    println!(
        "RESULT soak: published {published}, in route delivered {} (drained: {drained})",
        route_msgs(&sup, &in_bridge, 0)
    );
    sup.close(Duration::from_secs(5)).await;

    // Growth: the median of the last quarter of the samples against the median
    // of the quarter that starts after the first 20 % (the warm-up).
    let n = samples.len();
    if n < 8 {
        v.blocked("G-R soak", &format!("too short for a trend ({n} samples)"));
        return;
    }
    let median = |mut xs: Vec<u64>| {
        xs.sort_unstable();
        xs[xs.len() / 2]
    };
    let warm = n / 5;
    let quarter = (n - warm) / 4;
    let early = median(samples[warm..warm + quarter].iter().map(|s| s.1).collect());
    let late = median(samples[n - quarter..].iter().map(|s| s.1).collect());
    let hours = (samples[n - 1].0 - samples[warm].0) / 3600.0;
    let slope = (late as f64 - early as f64) / 1024.0 / hours.max(1e-9);
    println!(
        "RESULT soak: anonymous memory early {} MiB, late {} MiB, trend {:.1} MiB/h over {:.2} h",
        early / 1024,
        late / 1024,
        slope,
        hours
    );
    if early == 0 || late == 0 {
        v.blocked(
            "G-R soak",
            "RssAnon of /proc/self/status reads 0 (no /proc?)",
        );
        return;
    }
    // No growth: at most 8 MiB between the two (the plan's allowance).
    let allowed = 8 * 1024;
    let ok = late <= early + allowed && drained && published > 0;
    v.verdict(
        "G-R soak",
        ok,
        &format!(
            "soak of {secs} s: growth {} MiB allowed {} MiB",
            late.saturating_sub(early) / 1024,
            allowed / 1024
        ),
    );
}

async fn g0(b: &Brokers, v: &mut Verdicts) {
    let total = env_u64("TENTAFLOW_BRIDGE_G0_TOTAL", 1_000_000);
    println!("NOTE G-0: {total} messages of 1 KiB, 3 broker restarts and 1 kill -9");
    let report = loop_scenario(
        b,
        &LoopSpec {
            total,
            size: SIZE,
            restarts: 3,
            kills: 1,
            rate: env_u64("TENTAFLOW_BRIDGE_G0_RATE", 0),
            broker: b.plain.clone(),
            child_args: Vec::new(),
            limit: Duration::from_secs(3 * 3600),
        },
    )
    .await;
    println!("RESULT G-0 {}", report.summary());
    println!("NOTE G-0 child logs: {}", report.child_log.display());
    let ok = report.wire.lost.is_empty()
        && report.inbound.lost.is_empty()
        && report.wire.order_violations == 0
        && report.inbound.order_violations == 0
        && report
            .events
            .iter()
            .all(|e| e.recovery < Duration::from_secs(60));
    v.verdict(
        "G-0",
        ok,
        &format!(
            "lost on the wire {}, lost in topic B {}",
            report.wire.lost.len(),
            report.inbound.lost.len()
        ),
    );
}

/// Reference ceiling, no bridge: the same rumqttc client library publishing
/// 1 KiB messages to the same broker with a subscriber on the other side. What
/// the bridge reaches is read against this.
async fn ceiling(b: &Brokers, n: u64) {
    for (qos, window) in [(0u8, 1000usize), (1, 100), (1, 1000), (1, 5000)] {
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let topic = format!("ceil/{run}");
        let tap = Tap::start(
            b,
            &b.plain,
            &topic,
            TapOptions {
                store: false,
                ..Default::default()
            },
        )
        .await;
        let payload = bytes::Bytes::from(vec![b'x'; SIZE]);
        let (bb, addr, t) = (b.clone(), b.plain.clone(), topic.clone());
        let feeding = tokio::spawn(async move {
            feed(&bb, &addr, true, n, window, move |_| Feed {
                topic: t.clone(),
                payload: payload.clone(),
                props: Vec::new(),
                content_type: None,
                retain: false,
                qos,
            })
            .await
        });
        let result = timed(n, b, || tap.len() as u64, Duration::from_secs(300)).await;
        let _ = feeding.await;
        match result {
            Ok(r) => println!(
                "RESULT CEILING raw rumqttc qos{qos} window={window} n={n}: {}",
                r.show()
            ),
            Err(e) => println!("RESULT CEILING qos{qos} window={window}: {e}"),
        }
    }
}

/// Heap profile of the soak: build with `RUSTFLAGS="--cfg bridge_dhat"` and the
/// soak writes `TENTAFLOW_BRIDGE_DHAT_FILE` (default dhat-heap.json) when its
/// sampling loop ends, while the bridges are still running.
#[cfg(bridge_dhat)]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

fn main() {
    // The same arena cap as the server binary, so the soak measures what
    // production runs.
    tentaflow_core::malloc_arenas::cap_malloc_arenas();
    // `TENTAFLOW_BRIDGE_LOG=warn` shows the engine's own warnings (a retention
    // sweep that fails is only ever logged).
    if let Ok(level) = std::env::var("TENTAFLOW_BRIDGE_LOG") {
        if let Ok(level) = level.parse::<tracing::Level>() {
            tracing_subscriber::fmt().with_max_level(level).init();
        }
    }
    if std::env::var(CHILD_ENV).is_ok() {
        child_main();
        return;
    }
    let b = brokers();
    let only = std::env::var("TENTAFLOW_BRIDGE_PERF_ONLY").unwrap_or_else(|_| "m1,m2,r,g0".into());
    let wants = |name: &str| only.split(',').any(|p| p.trim() == name);
    let n = env_u64("TENTAFLOW_BRIDGE_PERF_N", 200_000);
    println!(
        "bus_bridge_perf: broker {} (container {}), messages of {SIZE} bytes, n={n}",
        b.plain.hostport(),
        b.container.as_deref().unwrap_or("?")
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .expect("runtime");
    let mut v = Verdicts::default();
    runtime.block_on(async {
        if wants("m1") {
            gate_m1(&b, &mut v, n).await;
        }
        if wants("ceil") {
            ceiling(&b, n * 2).await;
        }
        if wants("m2") {
            gate_m2(&b, &mut v, n).await;
        }
        if wants("r") {
            gate_r(&b, &mut v, n).await;
        }
        if wants("soak") {
            soak(&b, &mut v).await;
        }
        if wants("g0") {
            g0(&b, &mut v).await;
        }
    });
    // Verdicts owed by the selected parts: G-M1 two (QoS 1 and QoS 0 rows, none
    // when one variant is picked for a profiler), G-M2, G-R and the soak one each,
    // G-0 one.
    let m1_filtered = std::env::var("TENTAFLOW_BRIDGE_M1_ONLY").is_ok();
    let expected = [
        (wants("m1") && !m1_filtered, 2),
        (wants("m2"), 1),
        (wants("r"), 1),
        (wants("soak"), 1),
        (wants("g0"), 1),
    ]
    .iter()
    .filter(|(selected, _)| *selected)
    .map(|(_, count)| count)
    .sum::<usize>();
    if v.failed {
        println!("bus_bridge_perf: AT LEAST ONE GATE FAILED");
        std::process::exit(1);
    }
    if v.blocked > 0 || v.produced < expected {
        println!(
            "bus_bridge_perf: BLOCKED - {} verdicts of {expected} owed, {} of them blocked",
            v.produced, v.blocked
        );
        std::process::exit(3);
    }
    if v.produced == 0 {
        println!("bus_bridge_perf: no gate was evaluated (a diagnostic run)");
        return;
    }
    println!("bus_bridge_perf: all {} gates run passed", v.produced);
}
