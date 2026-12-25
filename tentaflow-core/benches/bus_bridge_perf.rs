// =============================================================================
// File: benches/bus_bridge_perf.rs - gates G-M1, G-M2, G-0, G-R of the MQTT bridge
//       and G-A1 of the AMQP bridge
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 7, "Bramki wydajnosci". Plain `main`
// (harness = false) like `bus_replication.rs`: it prints measured numbers and a
// verdict per gate and exits non-zero when a gate is missed. The numbers of the
// gates are the plan's proposals; `TENTAFLOW_BRIDGE_GATE_*` overrides them for a
// calibration run (and the override is printed, so a run cannot hide it).
//
//   G-M1  MQTT out, 1 KiB: QoS 1 with inflight >= 1000 >= 20 000 msg/s; QoS 0 >= 80 percent
//         of the raw rumqttc ceiling measured in the same run (see "Ratio gates")
//   G-M2  MQTT in,  1 KiB: QoS 1 >= 20 000 msg/s
//   G-0   N messages TentaBus -> broker -> TentaBus with 3 broker restarts and
//         one kill -9 of the node: 0 lost (N = 1 000 000 unless scaled down)
//   G-R   RSS per active route <= 64 MiB, and a soak with no growth
//   G-K1  Kafka, 1 KiB, a topic of 6 partitions (RF 1, acks all), no compression (the verdict) and
//         lz4 (informative), uniform keys (the parts k1out and k1in, PLAN-M5-MOSTKI 18.13):
//         out >= 80 percent of the raw rskafka producer of the same process and run (the same
//         partitions, compression and batch_bytes, one request in flight per partition,
//         partitions independent); in >= 80 percent of min(raw fetch of all partitions at once
//         with the data dropped, raw `publish_each_quarantining` of the same records) (K-D7).
//         Informative rows: lz4, SCRAM, TLS (SASL_SSL), batch 10 000, a TentaBus topic of
//         6 partitions, 64 source partitions in, RSS and the p99 latency of out.
//   G-PG1 PostgreSQL message journal (PLAN-TB05 section 4.2, part pg1): rows a second one
//         leader writes at the default batch of 500 rows, metadata mode, 1 and 4 partitions.
//         Informative: the plan's target is >= 5000 rows/s per leader, printed with the
//         number, never a verdict.
//   G-A1  AMQP, 1 KiB (section 17.10; the parts a1out, a1in and the raw ceiling a1ceil, below):
//         out with confirms >= 80 percent of the raw lapin 1 x 1 publisher measured in the
//         same run (see "Ratio gates"); in with prefetch 500 >= 30 000 msg/s
//
// Ratio gates (the owner's decision): G-M1 QoS 0, G-A1 out, G-K1 out and G-K1 in are not an absolute number
// but a share of what the broker and the client library give with no bridge on the same
// host: after every bridge run the same process measures the raw publisher (rumqttc
// QoS 0 window 1000 for MQTT; lapin, one connection, one channel, confirms, window 1000
// for AMQP, because partition order means one channel) with the same message size and
// count. The verdict line prints the bridge rate, the ceiling, the ratio, the threshold
// (0.80) and PASS or FAIL, on the run with the median ratio; a ceiling that could not
// be measured makes the gate BLOCKED, never PASS. Every other gate keeps its absolute
// number. `TENTAFLOW_BRIDGE_M1_REPEAT` / `_A1_REPEAT` / `_K1_REPEAT` repeat the pair (default 1).
//
// Measurement protocol of G-K1 on a shared host (M5-K9d; the gate script sets it): N = 800 000
// (every run at least 3 s at the rates seen so far; the org's publish metering is off for both
// arms, see `k1_unmetered`) unless `TENTAFLOW_BRIDGE_PERF_N` says otherwise (a run shorter than 3 s is flagged), five
// repeats (`TENTAFLOW_BRIDGE_K1_REPEAT=5`, the verdict is the run with the median ratio), the
// process pinned to a fixed CPU set with the bridge and the ceiling arms in the one pinned
// process, the one-minute load and the CPU clock of the pinned CPUs (`/proc/cpuinfo`, mean of the
// set) printed at the start of every run and at its end, and a run that would start above
// `TENTAFLOW_BRIDGE_PERF_MAX_LOAD` waits for the load to fall. Pinning cuts the variance that the
// scheduler's placement of the pump's threads adds (K9c); it changes the absolute rates, never
// the fairness of the ratio, because both arms get the same CPUs.
//
// What is measured: a real `BusService`, the real supervisor and MQTT driver,
// against the mosquitto of `tests/bridges/docker-compose.yml`, on one machine.
// A rate is taken from the first sample in which the route had delivered
// something to the moment it had delivered all, so the supervisor's start-up
// tick is not in it.
//
//   TENTAFLOW_BRIDGE_PERF_ONLY=m1,m2,r,soak,g0   which parts to run (default: all but soak);
//                                                 a1out,a1in,a1ceil,a1chan are the AMQP ones and need
//                                                 only the RabbitMQ of the `amqp` compose profile
//   TENTAFLOW_BRIDGE_PERF_N=200000               messages per throughput run
//   k1out,k1in are the Kafka ones and need only the Kafka of the `kafka` compose profile
//   pg1 needs only the PostgreSQL of the `postgres` compose profile (TENTAFLOW_BRIDGE_TEST_PG_*)
//   TENTAFLOW_BRIDGE_GATE_M1_QOS0_RATIO / _A1_OUT_RATIO / _K1_OUT_RATIO / _K1_IN_RATIO   the ratio thresholds (default 0.80; G-K1 out 0.25, in 0.50)
//   TENTAFLOW_BRIDGE_K1_ONLY=none|lz4|scram|tls|batch10000|tb6|p64   one row (no verdict)
//   TENTAFLOW_BRIDGE_K1_SKIP_CEILING=1           the bridge alone, for a profiler (no verdict)
//   TENTAFLOW_BRIDGE_PERF_CPUS=0-1               pin the whole process (the bridge arm and the ceiling arm alike,
//                                                 they run in this one process) to these CPUs (Linux, `sched_setaffinity`;
//                                                 `taskset -c` on the binary does the same)
//   TENTAFLOW_BRIDGE_PERF_MAX_LOAD=30            a run does not start while the host's one-minute load is above this
//                                                 (it waits up to 10 minutes, then the gate is BLOCKED)
//   TENTAFLOW_BRIDGE_G0_TOTAL=1000000            G-0 size
//   TENTAFLOW_BRIDGE_G0_RATE=0                   G-0 generator rate (0 = as fast as it goes)
//   TENTAFLOW_BRIDGE_SOAK_SECS=3600              soak length
// =============================================================================

#![allow(unexpected_cfgs)] // `bridge_count_allocs` is set on the command line, see `counting`

#[path = "../tests/bridges/common.rs"]
mod common;
#[path = "../tests/bridges/pg.rs"]
mod pg;

use std::time::{Duration, Instant};

use bytes::Bytes;
use tentaflow_core::bus::{PublishBatch, PublishRecord};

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

/// The ratio threshold of a gate that reads against a raw ceiling, or the
/// override of a calibration run (printed like `gate`).
fn ratio_gate(name: &str, proposal: f64) -> f64 {
    match std::env::var(format!("TENTAFLOW_BRIDGE_GATE_{name}")) {
        Ok(v) => {
            let r = v.parse().expect("gate override is a number");
            println!("NOTE gate {name} overridden: {r} (the owner decided {proposal})");
            r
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
        .or_else(ps_rss_kib)
        .unwrap_or(0)
}

/// The resident size from `ps` where there is no /proc (macOS; no peak there,
/// so the peak field shows the current size).
fn ps_rss_kib() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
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
fn broker_cpu(container: Option<&str>) -> String {
    // A broker started by hand (no container) has no `docker stats`.
    let Some(container) = container else {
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

/// CPU time of the broker container in microseconds, from its cgroup (v2, the
/// systemd driver of Docker): exact over a window, unlike one `docker stats`
/// sample. `None` when there is no container or no readable cgroup.
fn broker_cgroup_usec(container: Option<&str>) -> Option<u64> {
    let container = container?;
    let id = std::process::Command::new("docker")
        .args(["inspect", "-f", "{{.Id}}", container])
        .output()
        .ok()?;
    let id = String::from_utf8_lossy(&id.stdout).trim().to_string();
    let stat = std::fs::read_to_string(format!(
        "/sys/fs/cgroup/system.slice/docker-{id}.scope/cpu.stat"
    ))
    .ok()?;
    stat.lines()
        .find_map(|l| l.strip_prefix("usage_usec "))
        .and_then(|v| v.trim().parse().ok())
}

/// What this process asked of the kernel: `read`/`write` system calls from
/// `/proc/self/io` (a socket `send`/`recv` may not be in these two counters) and
/// context switches summed over its threads.
#[derive(Clone, Copy, Default)]
struct Kernel {
    syscr: u64,
    syscw: u64,
    voluntary: u64,
    involuntary: u64,
}

fn kernel_counters() -> Kernel {
    let mut k = Kernel::default();
    let number = |parts: &mut std::str::SplitWhitespace<'_>| {
        parts
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    if let Ok(io) = std::fs::read_to_string("/proc/self/io") {
        for line in io.lines() {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("syscr:") => k.syscr = number(&mut parts),
                Some("syscw:") => k.syscw = number(&mut parts),
                _ => {}
            }
        }
    }
    if let Ok(tasks) = std::fs::read_dir("/proc/self/task") {
        for task in tasks.flatten() {
            let status = std::fs::read_to_string(task.path().join("status")).unwrap_or_default();
            for line in status.lines() {
                let mut parts = line.split_whitespace();
                match parts.next() {
                    Some("voluntary_ctxt_switches:") => k.voluntary += number(&mut parts),
                    Some("nonvoluntary_ctxt_switches:") => k.involuntary += number(&mut parts),
                    _ => {}
                }
            }
        }
    }
    k
}

struct Run {
    rate: f64,
    cores: f64,
    broker: String,
    seconds: f64,
    /// Per message: `read` and `write` system calls, context switches.
    per_message: (f64, f64, f64),
    /// CPU cores the broker container used over the window (its cgroup).
    broker_cores: Option<f64>,
}

impl Run {
    fn show(&self) -> String {
        format!(
            "{:.0} msg/s ({:.1} MiB/s) in {:.2}s, process cpu {:.2} cores, broker {} ({} cores), per message: {:.3} read(2), {:.3} write(2), {:.3} ctx switches",
            self.rate,
            self.rate * SIZE as f64 / (1024.0 * 1024.0),
            self.seconds,
            self.cores,
            self.broker,
            self.broker_cores
                .map_or("n/a".to_string(), |c| format!("{c:.2}")),
            self.per_message.0,
            self.per_message.1,
            self.per_message.2
        )
    }
}

/// Polls `progress` (messages done) until it reaches `n`; the rate is taken
/// from the first sample above zero.
async fn timed(
    n: u64,
    container: Option<&str>,
    mut progress: impl FnMut() -> u64,
    limit: Duration,
) -> Result<Run, String> {
    let begun = Instant::now();
    let mut first: Option<(Instant, u64, f64, Kernel, Option<u64>)> = None;
    // `docker stats` takes about a second: it runs beside the polling, never in it. A
    // poll that waits for it ends the window late, so every run that is over within about
    // two seconds is reported at the same N / 2.05 s whatever the bridge did.
    let mut broker_sample: Option<tokio::task::JoinHandle<String>> = None;
    loop {
        let done = progress();
        let now = Instant::now();
        if first.is_none() && done > 0 {
            first = Some((
                now,
                done,
                cpu_secs(),
                kernel_counters(),
                broker_cgroup_usec(container),
            ));
        }
        if let Some((t0, d0, c0, k0, b0)) = first {
            if broker_sample.is_none() && now.duration_since(t0) > Duration::from_secs(1) {
                let container = container.map(str::to_string);
                broker_sample = Some(tokio::task::spawn_blocking(move || {
                    broker_cpu(container.as_deref())
                }));
            }
            if done >= n {
                let secs = now.duration_since(t0).as_secs_f64().max(1e-6);
                let k1 = kernel_counters();
                let b1 = broker_cgroup_usec(container);
                let broker = match broker_sample.take() {
                    Some(sample) => sample.await.unwrap_or_default(),
                    None => String::new(),
                };
                let messages = (n - d0).max(1) as f64;
                return Ok(Run {
                    rate: (n - d0) as f64 / secs,
                    cores: (cpu_secs() - c0) / secs,
                    broker,
                    seconds: secs,
                    broker_cores: b0
                        .zip(b1)
                        .map(|(a, z)| z.saturating_sub(a) as f64 / 1e6 / secs),
                    per_message: (
                        k1.syscr.saturating_sub(k0.syscr) as f64 / messages,
                        k1.syscw.saturating_sub(k0.syscw) as f64 / messages,
                        (k1.voluntary + k1.involuntary)
                            .saturating_sub(k0.voluntary + k0.involuntary)
                            as f64
                            / messages,
                    ),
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
        b.container.as_deref(),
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
    let result = timed(
        n,
        b.container.as_deref(),
        || rig.count(&topic),
        Duration::from_secs(300),
    )
    .await;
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

    /// A gate that is a share of the raw ceiling. `pairs` are the (bridge,
    /// ceiling) rates of each run, measured in the same process one after the
    /// other; the verdict is the run with the median ratio. No run, or a
    /// ceiling of zero, is BLOCKED.
    fn ratio(&mut self, name: &str, what: &str, pairs: &[(f64, f64)], threshold: f64) {
        let mut ratios: Vec<(f64, f64, f64)> = pairs
            .iter()
            .filter(|(_, ceiling)| *ceiling > 0.0)
            .map(|(bridge, ceiling)| (bridge / ceiling, *bridge, *ceiling))
            .collect();
        if ratios.is_empty() || ratios.len() != pairs.len() {
            self.blocked(name, &format!("{what}: the raw ceiling was not measured"));
            return;
        }
        ratios.sort_by(|x, y| x.0.partial_cmp(&y.0).expect("ratios are numbers"));
        let (ratio, bridge, ceiling) = ratios[ratios.len() / 2];
        self.verdict(
            name,
            ratio >= threshold,
            &format!(
                "{what}, median of {}: bridge {bridge:.0} msg/s, ceiling {ceiling:.0} msg/s, ratio {ratio:.2} against a threshold of {threshold:.2}",
                ratios.len()
            ),
        );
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
    let g0_ratio = ratio_gate("M1_QOS0_RATIO", 0.80);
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
        if qos == 0 && sub && inflight == 1000 && batch == 10_000 {
            // The gate row of QoS 0: the bridge, then the raw publisher with the
            // same count, `repeat` times; the verdict reads the ratio.
            let repeat = env_u64("TENTAFLOW_BRIDGE_M1_REPEAT", 1).max(1);
            let mut pairs = Vec::new();
            let mut failed = false;
            for i in 1..=repeat {
                let load = load_average();
                let bridge = measure_out(b, qos, inflight, batch, count, sub).await;
                let raw = measure_raw_mqtt(b, 0, 1000, count).await;
                match (bridge, raw) {
                    (Ok(r), Ok(c)) => {
                        println!(
                            "RESULT G-M1 out qos0 inflight=1000 batch=10000 subscriber=true n={count} run {i}/{repeat} (load {load}): bridge {:.0} msg/s, ceiling {:.0} msg/s, ratio {:.2}; bridge: {}; ceiling: {}",
                            r.rate,
                            c.rate,
                            r.rate / c.rate.max(1.0),
                            r.show(),
                            c.show()
                        );
                        pairs.push((r.rate, c.rate));
                    }
                    (Err(e), _) => {
                        v.verdict(
                            "G-M1",
                            false,
                            &format!("out qos0 inflight=1000 batch=10000: {e}"),
                        );
                        failed = true;
                        break;
                    }
                    (_, Err(e)) => {
                        v.blocked(
                            "G-M1",
                            &format!("out QoS0: the raw ceiling could not be measured: {e}"),
                        );
                        failed = true;
                        break;
                    }
                }
            }
            if !failed {
                v.ratio(
                    "G-M1",
                    "out QoS0 inflight 1000 batch 10000",
                    &pairs,
                    g0_ratio,
                );
            }
            continue;
        }
        match measure_out(b, qos, inflight, batch, count, sub).await {
            Ok(r) => {
                println!(
                    "RESULT G-M1 out qos{qos} inflight={inflight} batch={batch} subscriber={sub} n={count}: {}",
                    r.show()
                );
                if qos == 1 && sub && inflight == 1000 && batch == 10_000 {
                    v.check("G-M1", "out QoS1 inflight 1000 batch 10000", r.rate, g1);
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
        match measure_raw_mqtt(b, qos, window, n).await {
            Ok(r) => println!(
                "RESULT CEILING raw rumqttc qos{qos} window={window} n={n}: {}",
                r.show()
            ),
            Err(e) => println!("RESULT CEILING qos{qos} window={window}: {e}"),
        }
    }
}

/// One raw rumqttc run: `n` messages of 1 KiB at `qos` with `window` in flight
/// into a subscriber that counts them.
async fn measure_raw_mqtt(b: &Brokers, qos: u8, window: usize, n: u64) -> Result<Run, String> {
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
    let result = timed(
        n,
        b.container.as_deref(),
        || tap.len() as u64,
        Duration::from_secs(300),
    )
    .await;
    let _ = feeding.await;
    result
}

// ---------------------------------------------------------------------------
// G-A1: the AMQP bridge against RabbitMQ
// ---------------------------------------------------------------------------
// SUM/tentabus/PLAN-M5-MOSTKI.md section 17.10. Measured like G-M1/G-M2 (a rate
// from the first sample with progress to the last message), with the broker of
// `tests/bridges/docker-compose.yml` (profile `amqp`) on the same machine:
//
//   a1out   out, 1 KiB, confirms, persistent, `max_inflight_msgs` 1000, a durable
//           classic queue with a draining consumer: >= 80 percent of the raw lapin
//           1 x 1 publisher of the same run (gate row)
//   a1in    in, 1 KiB, a backlog preloaded into a durable classic queue, prefetch
//           500, manual acknowledgement: >= 30 000 msg/s (gate row)
//   a1ceil  the same broker with a plain lapin publisher and consumer and no
//           bridge: what the broker and the client library can do at all
//   a1chan  the same raw publisher by connections x channels (TENTAFLOW_BRIDGE_A1_SHAPES,
//           default 1x1,1x2,1x4,2x1), with the host load average: whether the limit of one
//           publisher is the channel, the connection or the queue. Not part of the gate stage.
//
// Rows without a verdict: a quorum queue, TLS, prefetch 2000.
//
//   TENTAFLOW_BRIDGE_A1_ONLY=classic:1000   one variant of a1out/a1in (label:parameter,
//                                           the parameter is the batch (out) or the prefetch (in))
//   TENTAFLOW_BRIDGE_A1_REPEAT=3            every gate row this many times; the verdict is
//                                           taken on the median
//   TENTAFLOW_BRIDGE_GATE_A1_IN             the absolute gate of a1in (msg/s), as `gate()` reads it
//   TENTAFLOW_BRIDGE_GATE_A1_OUT_RATIO      the ratio of a1out (default 0.80)

/// A queue of the bench: its type and whether the bridge reaches the broker over TLS.
#[derive(Clone, Copy)]
struct A1Variant {
    quorum: bool,
    tls: bool,
}

impl A1Variant {
    const CLASSIC: A1Variant = A1Variant {
        quorum: false,
        tls: false,
    };

    fn label(self) -> &'static str {
        match (self.quorum, self.tls) {
            (false, false) => "classic",
            (true, false) => "quorum",
            (false, true) => "classic+tls",
            (true, true) => "quorum+tls",
        }
    }
}

fn a1_selected(variant: A1Variant, parameter: u64) -> bool {
    match std::env::var("TENTAFLOW_BRIDGE_A1_ONLY") {
        Ok(only) => only == format!("{}:{parameter}", variant.label()),
        Err(_) => true,
    }
}

async fn a1_queue(a: &AmqpBrokers, name: &str, variant: A1Variant) {
    let kind = if variant.quorum { "quorum" } else { "classic" };
    a.declare_queue(name, serde_json::json!({ "x-queue-type": kind }))
        .await;
}

/// The bridge of a run: plain, or TLS with the test CA when `variant` asks.
fn a1_bridge(a: &AmqpBrokers, name: &str, variant: A1Variant) -> Result<BridgeDef, String> {
    if variant.tls {
        let addr = a
            .tls
            .as_ref()
            .ok_or("the broker has no TLS listener (TENTAFLOW_BRIDGE_TEST_AMQP_TLS_URL)")?;
        Ok(BridgeDef::amqp(name, a, addr)
            .tls(serde_json::json!({"mode": "server", "ca_pem": a.cert("ca.crt")})))
    } else {
        Ok(BridgeDef::amqp(name, a, &a.plain))
    }
}

/// Counts what a consumer receives and drops it: a reader of the out queue
/// that costs next to nothing, so it is not what the gate measures.
struct Drain {
    count: std::sync::Arc<std::sync::atomic::AtomicU64>,
    task: tokio::task::JoinHandle<()>,
    _connection: lapin::Connection,
}

impl Drain {
    async fn start(a: &AmqpBrokers, queue: &str) -> Drain {
        use futures::StreamExt;
        let connection = a.connect().await;
        let channel = connection.create_channel().await.expect("drain channel");
        let mut consumer = channel
            .basic_consume(
                queue.into(),
                "drain".into(),
                lapin::options::BasicConsumeOptions {
                    no_ack: true,
                    ..Default::default()
                },
                lapin::types::FieldTable::default(),
            )
            .await
            .unwrap_or_else(|e| panic!("drain consume {queue}: {e}"));
        let count = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let task = {
            let count = count.clone();
            tokio::spawn(async move {
                let _channel = channel;
                while let Some(Ok(_)) = consumer.next().await {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            })
        };
        Drain {
            count,
            task,
            _connection: connection,
        }
    }

    fn len(&self) -> u64 {
        self.count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for Drain {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// G-A1 out: `n` preloaded messages of 1 KiB out through one route.
async fn measure_a1_out(
    a: &AmqpBrokers,
    variant: A1Variant,
    batch: u64,
    n: u64,
) -> Result<Run, String> {
    let rig = Rig::new();
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, queue) = (format!("aperf.{run}.out"), format!("aperf.{run}.q"));
    rig.topic(&topic, 1);
    a1_queue(a, &queue, variant).await;
    let drain = Drain::start(a, &queue).await;
    let def = a1_bridge(a, &format!("aperf-{run}"), variant)?
        .limit("max_inflight_bytes", serde_json::json!(32 * 1024 * 1024))
        .limit("max_inflight_msgs", serde_json::json!(batch));
    // The default exchange: the routing key is the queue.
    let bridge = rig.create_bridge(def.route(RouteDef::amqp_out(&topic, "", &queue)));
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
        a.container.as_deref(),
        || route_msgs(&sup, &bridge, 0),
        Duration::from_secs(300),
    )
    .await;
    if result.is_ok() {
        let seen = wait_until(Duration::from_secs(60), || drain.len() >= n).await;
        if !seen {
            return Err(format!("the reader saw {} of {n}", drain.len()));
        }
    }
    sup.close(Duration::from_secs(5)).await;
    a.delete_queue(&queue).await;
    result
}

/// G-A1 in: `n` messages of 1 KiB waiting in the queue, taken in at `prefetch`.
async fn measure_a1_in(
    a: &AmqpBrokers,
    variant: A1Variant,
    prefetch: u64,
    n: u64,
) -> Result<Run, String> {
    let rig = Rig::new();
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, queue) = (format!("aperf.{run}.in"), format!("aperf.{run}.q"));
    rig.topic(&topic, 1);
    a1_queue(a, &queue, variant).await;
    // The backlog is there before the bridge starts, so the measured part is the
    // bridge taking in a backlog, not the feeder's speed.
    raw_publish(a, &queue, n, 1000, true, true).await?;
    let def = a1_bridge(a, &format!("aperfin-{run}"), variant)?
        .limit("max_inflight_msgs", serde_json::json!(prefetch.max(1000)))
        .limit("max_inflight_bytes", serde_json::json!(32 * 1024 * 1024));
    let bridge = rig.create_bridge(def.route(
        RouteDef::amqp_in(&topic, &queue).external("prefetch", serde_json::json!(prefetch)),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    let result = timed(
        n,
        a.container.as_deref(),
        || rig.count(&topic),
        Duration::from_secs(300),
    )
    .await;
    sup.close(Duration::from_secs(5)).await;
    a.delete_queue(&queue).await;
    result
}

fn median(mut rates: Vec<f64>) -> f64 {
    rates.sort_by(|x, y| x.partial_cmp(y).expect("rates are numbers"));
    rates[rates.len() / 2]
}

async fn gate_a1(a: &AmqpBrokers, v: &mut Verdicts, n: u64, out: bool) {
    let repeat = env_u64("TENTAFLOW_BRIDGE_A1_REPEAT", 1).max(1);
    let (name, goal) = if out {
        ("G-A1 out", 0)
    } else {
        ("G-A1 in", gate("A1_IN", 30_000))
    };
    let out_ratio = ratio_gate("A1_OUT_RATIO", 0.80);
    // (variant, batch for out or prefetch for in, is the gate row)
    let rows: &[(A1Variant, u64, bool)] = if out {
        &[
            (A1Variant::CLASSIC, 1000, true),
            (A1Variant::CLASSIC, 100, false),
            (A1Variant::CLASSIC, 10_000, false),
            (
                A1Variant {
                    quorum: true,
                    tls: false,
                },
                1000,
                false,
            ),
            (
                A1Variant {
                    quorum: false,
                    tls: true,
                },
                1000,
                false,
            ),
        ]
    } else {
        &[
            (A1Variant::CLASSIC, 500, true),
            (A1Variant::CLASSIC, 2000, false),
            (
                A1Variant {
                    quorum: true,
                    tls: false,
                },
                500,
                false,
            ),
            (
                A1Variant {
                    quorum: false,
                    tls: true,
                },
                500,
                false,
            ),
        ]
    };
    let mut gated = false;
    for &(variant, parameter, is_gate) in rows {
        if !a1_selected(variant, parameter) {
            continue;
        }
        let runs = if is_gate { repeat } else { 1 };
        let mut rates = Vec::new();
        // The gate row of out also measures the raw 1 x 1 publisher, after the
        // bridge, with the same message size and count.
        let mut pairs: Vec<(f64, f64)> = Vec::new();
        for i in 1..=runs {
            let load = load_average();
            let result = if out {
                measure_a1_out(a, variant, parameter, n).await
            } else {
                measure_a1_in(a, variant, parameter, n).await
            };
            match result {
                Ok(r) => {
                    println!(
                        "RESULT {name} {} {}={parameter} n={n} run {i}/{runs} (load {load}): {}",
                        variant.label(),
                        if out { "batch" } else { "prefetch" },
                        r.show()
                    );
                    if out && is_gate {
                        match measure_raw_out(a, n, 1000, true, true).await {
                            Ok(c) => {
                                println!(
                                    "RESULT {name} raw lapin 1 x 1 ceiling n={n} run {i}/{runs}: bridge {:.0} msg/s, ceiling {:.0} msg/s, ratio {:.2}; {}",
                                    r.rate,
                                    c.rate,
                                    r.rate / c.rate.max(1.0),
                                    c.show()
                                );
                                pairs.push((r.rate, c.rate));
                            }
                            Err(e) => {
                                v.blocked(
                                    name,
                                    &format!("the raw lapin ceiling could not be measured: {e}"),
                                );
                                gated = true;
                                break;
                            }
                        }
                    }
                    rates.push(r.rate);
                }
                Err(e) => {
                    if is_gate {
                        v.verdict(
                            name,
                            false,
                            &format!("{} {parameter}: {e}", variant.label()),
                        );
                        gated = true;
                    } else {
                        println!("RESULT {name} {} {parameter}: {e}", variant.label());
                    }
                    break;
                }
            }
        }
        if is_gate && rates.len() as u64 == runs && out && pairs.len() as u64 == runs {
            gated = true;
            v.ratio(
                name,
                &format!("{} batch {parameter}", variant.label()),
                &pairs,
                out_ratio,
            );
        } else if is_gate && rates.len() as u64 == runs && !out {
            gated = true;
            v.check(
                name,
                &format!("{} prefetch {parameter}, median of {runs}", variant.label()),
                median(rates),
                goal,
            );
        }
    }
    if !gated && std::env::var("TENTAFLOW_BRIDGE_A1_ONLY").is_ok() {
        println!("NOTE {name}: the selected variant is not the gate row, no verdict");
    }
}

/// `n` messages of 1 KiB, persistent, to `queue` with a plain lapin publisher
/// and confirms. `sliding`: a window of `window` unconfirmed messages that moves
/// with every confirm; otherwise the shape of the bridge, a burst of `window`
/// and then all its confirms.
async fn raw_publish(
    a: &AmqpBrokers,
    queue: &str,
    n: u64,
    window: usize,
    sliding: bool,
    persistent: bool,
) -> Result<(), String> {
    let connection = a.connect().await;
    let channel = connection
        .create_channel()
        .await
        .map_err(|e| e.to_string())?;
    channel
        .confirm_select(lapin::options::ConfirmSelectOptions::default())
        .await
        .map_err(|e| e.to_string())?;
    let body = vec![b'x'; SIZE];
    let props =
        lapin::BasicProperties::default().with_delivery_mode(if persistent { 2 } else { 1 });
    let mut pending = std::collections::VecDeque::with_capacity(window + 1);
    let mut settle = |confirm: lapin::Confirmation| match confirm {
        lapin::Confirmation::Ack(_) => Ok(()),
        other => Err(format!("not acknowledged: {other:?}")),
    };
    for _ in 0..n {
        let confirm = channel
            .basic_publish(
                "".into(),
                queue.into(),
                lapin::options::BasicPublishOptions::default(),
                &body,
                props.clone(),
            )
            .await
            .map_err(|e| e.to_string())?;
        pending.push_back(confirm);
        if pending.len() >= window {
            if sliding {
                let oldest = pending.pop_front().expect("a pending confirm");
                settle(oldest.await.map_err(|e| e.to_string())?)?;
            } else {
                while let Some(confirm) = pending.pop_front() {
                    settle(confirm.await.map_err(|e| e.to_string())?)?;
                }
            }
        }
    }
    while let Some(confirm) = pending.pop_front() {
        settle(confirm.await.map_err(|e| e.to_string())?)?;
    }
    let _ = connection.close(200, "done".into()).await;
    Ok(())
}

/// The raw publisher on `connections` connections with `channels` confirm-mode
/// channels on each, all into one queue, `window` unconfirmed messages sliding
/// per channel. `n` messages are shared out evenly. Tells whether the limit of a
/// single publisher is the channel (a process in the broker), the connection
/// (one IO thread in the client) or the queue.
async fn raw_publish_striped(
    a: &AmqpBrokers,
    queue: &str,
    n: u64,
    window: usize,
    connections: usize,
    channels: usize,
) -> Result<(), String> {
    let per_channel = n / (connections * channels) as u64;
    let mut tasks = Vec::new();
    let mut held = Vec::new();
    for _ in 0..connections {
        let connection = a.connect().await;
        for _ in 0..channels {
            let channel = connection
                .create_channel()
                .await
                .map_err(|e| e.to_string())?;
            channel
                .confirm_select(lapin::options::ConfirmSelectOptions::default())
                .await
                .map_err(|e| e.to_string())?;
            let queue = queue.to_string();
            tasks.push(tokio::spawn(async move {
                let body = vec![b'x'; SIZE];
                let props = lapin::BasicProperties::default().with_delivery_mode(2);
                let mut pending = std::collections::VecDeque::with_capacity(window + 1);
                for _ in 0..per_channel {
                    let confirm = channel
                        .basic_publish(
                            "".into(),
                            queue.as_str().into(),
                            lapin::options::BasicPublishOptions::default(),
                            &body,
                            props.clone(),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    pending.push_back(confirm);
                    if pending.len() >= window {
                        let oldest = pending.pop_front().expect("a pending confirm");
                        oldest.await.map_err(|e| e.to_string())?;
                    }
                }
                while let Some(confirm) = pending.pop_front() {
                    confirm.await.map_err(|e| e.to_string())?;
                }
                Ok::<(), String>(())
            }));
        }
        held.push(connection);
    }
    for task in tasks {
        task.await.map_err(|e| e.to_string())??;
    }
    for connection in held {
        let _ = connection.close(200, "done".into()).await;
    }
    Ok(())
}

/// The one-minute load average of the host, for the shared rig.
fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .or_else(|| {
            // macOS: `{ 3.08 3.90 3.77 }`.
            let out = std::process::Command::new("sysctl")
                .args(["-n", "vm.loadavg"])
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).replace(['{', '}'], ""))
        })
        .and_then(|l| l.split_whitespace().next().map(str::to_string))
        .unwrap_or_else(|| "?".into())
}

/// The CPUs this process may run on, as the kernel lists them (`0-1,4`), or
/// `?` where the platform has no such list.
fn allowed_cpu_list() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_else(|| "?".into())
}

/// `0-1,4` as CPU numbers.
fn parse_cpu_list(list: &str) -> Vec<usize> {
    let mut cpus = Vec::new();
    for part in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                    cpus.extend(a..=b);
                }
            }
            None => cpus.extend(part.parse::<usize>()),
        }
    }
    cpus
}

/// Pins the process to `TENTAFLOW_BRIDGE_PERF_CPUS` before any thread exists,
/// so every thread of the bridge arm and of the ceiling arm inherits the set.
#[cfg(target_os = "linux")]
fn pin_to_requested_cpus() {
    let Ok(list) = std::env::var("TENTAFLOW_BRIDGE_PERF_CPUS") else {
        return;
    };
    let cpus = parse_cpu_list(&list);
    if cpus.is_empty() {
        eprintln!("bus_bridge_perf: TENTAFLOW_BRIDGE_PERF_CPUS={list} names no CPU, ignored");
        return;
    }
    // SAFETY: `set` is a zeroed `cpu_set_t` that `CPU_SET` fills within its size.
    let result = unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for cpu in cpus {
            if cpu < libc::CPU_SETSIZE as usize {
                libc::CPU_SET(cpu, &mut set);
            }
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set)
    };
    if result != 0 {
        eprintln!(
            "bus_bridge_perf: sched_setaffinity({list}) failed: {}",
            std::io::Error::last_os_error()
        );
    }
}

#[cfg(not(target_os = "linux"))]
fn pin_to_requested_cpus() {}

/// The clock of the CPUs this process may run on right now (`/proc/cpuinfo`,
/// the MHz the kernel last saw): `mean/min/max MHz`, or `?` where unknown. An
/// instantaneous reading, not a window average: `perf stat -e cycles:u,task-clock`
/// around the binary gives the effective clock of a whole run.
fn clock_mhz() -> String {
    let allowed = parse_cpu_list(&allowed_cpu_list());
    let Ok(info) = std::fs::read_to_string("/proc/cpuinfo") else {
        return "?".into();
    };
    let mut mhz: Vec<f64> = Vec::new();
    let mut cpu: Option<usize> = None;
    for line in info.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        match name.trim() {
            "processor" => cpu = value.trim().parse().ok(),
            "cpu MHz" => {
                if cpu.is_some_and(|c| allowed.contains(&c)) {
                    mhz.extend(value.trim().parse::<f64>());
                }
            }
            _ => {}
        }
    }
    if mhz.is_empty() {
        return "?".into();
    }
    let mean = mhz.iter().sum::<f64>() / mhz.len() as f64;
    let min = mhz.iter().cloned().fold(f64::MAX, f64::min);
    let max = mhz.iter().cloned().fold(0.0, f64::max);
    format!("{mean:.0}/{min:.0}/{max:.0} MHz")
}

/// Waits (up to ten minutes) until the host's one-minute load is at most
/// `TENTAFLOW_BRIDGE_PERF_MAX_LOAD` (30): a run on a busy shared host says
/// nothing about the bridge. `false` when the load did not fall.
async fn wait_for_quiet_host() -> bool {
    let max = env_u64("TENTAFLOW_BRIDGE_PERF_MAX_LOAD", 30) as f64;
    for _ in 0..60 {
        match load_average().parse::<f64>() {
            Ok(load) if load > max => {
                println!("NOTE host load {load} is above {max}, the run waits");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            _ => return true,
        }
    }
    false
}

/// Raw publisher by connections x channels (G-A1 out: what limits one route).
/// `TENTAFLOW_BRIDGE_A1_SHAPES` lists the shapes, `CxH` with C connections and H
/// channels each (default `1x1,1x2,1x4,2x1`); one run per shape and call, so
/// that a caller can interleave calls.
async fn a1_channels(a: &AmqpBrokers, n: u64) {
    let shapes =
        std::env::var("TENTAFLOW_BRIDGE_A1_SHAPES").unwrap_or_else(|_| "1x1,1x2,1x4,2x1".into());
    for shape in shapes.split(',') {
        let Some((c, h)) = shape.split_once('x') else {
            continue;
        };
        let (Ok(c), Ok(h)) = (c.parse::<usize>(), h.parse::<usize>()) else {
            continue;
        };
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let queue = format!("achan.{run}");
        a1_queue(a, &queue, A1Variant::CLASSIC).await;
        let drain = Drain::start(a, &queue).await;
        let load = load_average();
        let (aa, q) = (a.clone(), queue.clone());
        let publishing =
            tokio::spawn(async move { raw_publish_striped(&aa, &q, n, 1000, c, h).await });
        let result = timed(
            n,
            a.container.as_deref(),
            || drain.len(),
            Duration::from_secs(300),
        )
        .await;
        let sent = publishing.await;
        match (result, sent) {
            (Ok(r), Ok(Ok(()))) => println!(
                "RESULT CHANNELS raw lapin out {c} connection(s) x {h} channel(s) n={n} load {load}: {}",
                r.show()
            ),
            (Err(e), _) => println!("RESULT CHANNELS raw lapin out {shape}: {e}"),
            (_, other) => println!("RESULT CHANNELS raw lapin out {shape}: publisher {other:?}"),
        }
        drop(drain);
        a.delete_queue(&queue).await;
    }
}

/// A plain lapin consumer with manual acknowledgement: `prefetch` unacknowledged
/// at most, one `basic_ack(multiple)` per half a prefetch. Counts what it gets.
struct RawConsumer {
    count: std::sync::Arc<std::sync::atomic::AtomicU64>,
    task: tokio::task::JoinHandle<()>,
    _connection: lapin::Connection,
}

impl RawConsumer {
    async fn start(a: &AmqpBrokers, queue: &str, prefetch: u16) -> RawConsumer {
        use futures::StreamExt;
        let connection = a.connect().await;
        let channel = connection.create_channel().await.expect("channel");
        channel
            .basic_qos(prefetch, lapin::options::BasicQosOptions::default())
            .await
            .expect("qos");
        let mut consumer = channel
            .basic_consume(
                queue.into(),
                "raw".into(),
                lapin::options::BasicConsumeOptions::default(),
                lapin::types::FieldTable::default(),
            )
            .await
            .unwrap_or_else(|e| panic!("raw consume {queue}: {e}"));
        let count = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let task = {
            let count = count.clone();
            tokio::spawn(async move {
                let every = u64::from((prefetch / 2).max(1));
                let mut since = 0u64;
                while let Some(Ok(delivery)) = consumer.next().await {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    since += 1;
                    if since >= every {
                        since = 0;
                        let _ = channel
                            .basic_ack(
                                delivery.delivery_tag,
                                lapin::options::BasicAckOptions { multiple: true },
                            )
                            .await;
                    }
                }
            })
        };
        RawConsumer {
            count,
            task,
            _connection: connection,
        }
    }

    fn len(&self) -> u64 {
        self.count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for RawConsumer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// One raw lapin publisher run (one connection, one channel, confirms) into a
/// durable classic queue with a draining consumer: `n` messages of 1 KiB.
async fn measure_raw_out(
    a: &AmqpBrokers,
    n: u64,
    window: usize,
    sliding: bool,
    persistent: bool,
) -> Result<Run, String> {
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let queue = format!("aceil.{run}");
    a1_queue(a, &queue, A1Variant::CLASSIC).await;
    let drain = Drain::start(a, &queue).await;
    let (aa, q) = (a.clone(), queue.clone());
    let publishing =
        tokio::spawn(async move { raw_publish(&aa, &q, n, window, sliding, persistent).await });
    let result = timed(
        n,
        a.container.as_deref(),
        || drain.len(),
        Duration::from_secs(300),
    )
    .await;
    let sent = publishing.await;
    drop(drain);
    a.delete_queue(&queue).await;
    match sent {
        Ok(Ok(())) => result,
        Ok(Err(e)) => Err(format!("publisher: {e}")),
        Err(e) => Err(format!("publisher: {e}")),
    }
}

/// Reference ceiling, no bridge: a plain lapin publisher with confirms into a
/// durable classic queue with a draining consumer, and a plain lapin consumer
/// with manual acknowledgements over a preloaded backlog. What the bridge
/// reaches is read against this.
async fn a1_ceiling(a: &AmqpBrokers, n: u64) {
    for (window, sliding, persistent) in [
        (1000usize, true, true),
        (1000, false, true),
        (100, true, true),
        // No disk: what the broker does when the queue does not persist.
        (1000, true, false),
    ] {
        let shape = format!(
            "{}{}",
            if sliding { "sliding" } else { "burst" },
            if persistent { "" } else { " transient" }
        );
        match measure_raw_out(a, n, window, sliding, persistent).await {
            Ok(r) => println!(
                "RESULT CEILING raw lapin out {shape} window={window} n={n}: {}",
                r.show()
            ),
            Err(e) => println!("RESULT CEILING raw lapin out {shape} window={window}: {e}"),
        }
    }
    // Two publishers at once, into two queues and into one: if two queues add up
    // to more than one queue gives, the limit is the single queue process of the
    // broker; if two publishers into one queue add up as well, it is the one
    // connection of the client.
    for shared_queue in [false, true] {
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let queues = if shared_queue {
            vec![format!("aceil.{run}.a")]
        } else {
            vec![format!("aceil.{run}.a"), format!("aceil.{run}.b")]
        };
        let mut drains = Vec::new();
        for queue in &queues {
            a1_queue(a, queue, A1Variant::CLASSIC).await;
            drains.push(Drain::start(a, queue).await);
        }
        let mut publishing = Vec::new();
        for i in 0..2 {
            let (aa, q) = (a.clone(), queues[i % queues.len()].clone());
            publishing.push(tokio::spawn(async move {
                raw_publish(&aa, &q, n / 2, 1000, true, true).await
            }));
        }
        let result = timed(
            n,
            a.container.as_deref(),
            || drains.iter().map(Drain::len).sum(),
            Duration::from_secs(300),
        )
        .await;
        for task in publishing {
            let _ = task.await;
        }
        let shape = if shared_queue {
            "2 publishers 1 queue"
        } else {
            "2 publishers 2 queues"
        };
        match result {
            Ok(r) => println!(
                "RESULT CEILING raw lapin out {shape} sliding window=1000 n={n}: {}",
                r.show()
            ),
            Err(e) => println!("RESULT CEILING raw lapin out {shape}: {e}"),
        }
        drop(drains);
        for queue in &queues {
            a.delete_queue(queue).await;
        }
    }
    for prefetch in [500u16, 2000] {
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let queue = format!("aceil.{run}");
        a1_queue(a, &queue, A1Variant::CLASSIC).await;
        if let Err(e) = raw_publish(a, &queue, n, 1000, true, true).await {
            println!("RESULT CEILING raw lapin in prefetch={prefetch}: preload {e}");
            continue;
        }
        let consumer = RawConsumer::start(a, &queue, prefetch).await;
        let result = timed(
            n,
            a.container.as_deref(),
            || consumer.len(),
            Duration::from_secs(300),
        )
        .await;
        match result {
            Ok(r) => println!(
                "RESULT CEILING raw lapin in prefetch={prefetch} n={n}: {}",
                r.show()
            ),
            Err(e) => println!("RESULT CEILING raw lapin in prefetch={prefetch}: {e}"),
        }
        drop(consumer);
        a.delete_queue(&queue).await;
    }
}

// ---------------------------------------------------------------------------
// G-K1: the Kafka bridge against the raw rskafka client (ratio gates)
// ---------------------------------------------------------------------------

/// The `batch_bytes` of the bridge's connection and of the raw producer.
const K1_BATCH_BYTES: usize = 1_000_000;
/// What the pump hands the driver per `receive` is up to `max_inflight_msgs`;
/// one stream (Kafka partition) run of it is at most this many records.
const K1_STREAM_CHUNK: usize = 256;

#[derive(Clone, Copy, PartialEq)]
enum K1Listener {
    /// PLAINTEXT, no login.
    Plain,
    /// SASL_PLAINTEXT with SCRAM-SHA-256.
    Scram,
    /// SASL_SSL with SCRAM-SHA-512 and the test CA.
    Tls,
}

/// One row of a G-K1 table.
#[derive(Clone, Copy)]
struct K1Row {
    label: &'static str,
    compression: &'static str,
    listener: K1Listener,
    /// Partitions of the Kafka topic.
    partitions: u32,
    /// Partitions of the TentaBus topic.
    tb_partitions: u32,
    /// `max_inflight_msgs` of the route: how many messages one pump pass moves.
    batch: u64,
    /// The row that gives the verdict.
    gate: bool,
    /// Also measure the raw ceiling of this row (the others print the bridge only).
    ceiling: bool,
}

const fn k1_row(label: &'static str) -> K1Row {
    K1Row {
        label,
        compression: "none",
        listener: K1Listener::Plain,
        partitions: 6,
        tb_partitions: 1,
        batch: 1000,
        gate: false,
        ceiling: false,
    }
}

fn k1_rows(out: bool) -> Vec<K1Row> {
    let gate = K1Row {
        gate: true,
        ceiling: true,
        ..k1_row("none")
    };
    let mut rows = vec![
        gate,
        K1Row {
            compression: "lz4",
            ceiling: true,
            ..k1_row("lz4")
        },
        K1Row {
            listener: K1Listener::Scram,
            ..k1_row("scram")
        },
        K1Row {
            listener: K1Listener::Tls,
            ..k1_row("tls")
        },
    ];
    if out {
        rows.push(K1Row {
            batch: 10_000,
            ..k1_row("batch10000")
        });
        rows.push(K1Row {
            tb_partitions: 6,
            ..k1_row("tb6")
        });
    } else {
        rows.push(K1Row {
            partitions: 64,
            ..k1_row("p64")
        });
        rows.push(K1Row {
            tb_partitions: 6,
            ..k1_row("tb6")
        });
    }
    rows
}

fn k1_wire(compression: &str) -> rskafka::client::partition::Compression {
    use rskafka::client::partition::Compression as Wire;
    match compression {
        "lz4" => Wire::Lz4,
        "gzip" => Wire::Gzip,
        "snappy" => Wire::Snappy,
        "zstd" => Wire::Zstd,
        _ => Wire::NoCompression,
    }
}

fn k1_only() -> Option<String> {
    std::env::var("TENTAFLOW_BRIDGE_K1_ONLY").ok()
}

/// A diagnostic run for a profiler: the bridge alone, no ceiling, no verdict.
fn k1_skip_ceiling() -> bool {
    std::env::var("TENTAFLOW_BRIDGE_K1_SKIP_CEILING").is_ok()
}

fn k1_key(seq: u64) -> Vec<u8> {
    format!("key-0-{seq}").into_bytes()
}

/// The bridge of a row: the listener, the compression and the batch size.
fn k1_bridge(k: &KafkaBrokers, name: &str, row: &K1Row) -> Result<BridgeDef, String> {
    let def = match row.listener {
        K1Listener::Plain => BridgeDef::kafka(name, k, &k.plain, "none"),
        K1Listener::Scram => {
            let addr = k
                .sasl
                .as_ref()
                .ok_or("no SASL listener (TENTAFLOW_BRIDGE_TEST_KAFKA_SASL_URL)")?;
            BridgeDef::kafka(name, k, addr, "scram_sha_256")
        }
        K1Listener::Tls => {
            let addr = k
                .sasl_ssl
                .as_ref()
                .ok_or("no SASL_SSL listener (TENTAFLOW_BRIDGE_TEST_KAFKA_SASL_SSL_URL)")?;
            if k.cert_dir.is_none() {
                return Err("TENTAFLOW_BRIDGE_TEST_CERT_DIR is not set".into());
            }
            BridgeDef::kafka(name, k, addr, "scram_sha_512")
                .tls(serde_json::json!({"mode": "server", "ca_pem": k.cert("ca.crt")}))
        }
    };
    Ok(def
        .endpoint("compression", serde_json::json!(row.compression))
        .endpoint("batch_bytes", serde_json::json!(K1_BATCH_BYTES))
        .limit("max_inflight_msgs", serde_json::json!(row.batch)))
}

fn k1_delete_topic(k: &KafkaBrokers, topic: &str) {
    let args = [
        "--delete".to_string(),
        "--topic".to_string(),
        topic.to_string(),
    ];
    k.tool("kafka-topics", &args, None);
}

/// Records written to a topic, summed over its partitions.
async fn k1_end_total(k: &KafkaBrokers, topic: &str, partitions: u32) -> Result<u64, String> {
    use rskafka::client::partition::{OffsetAt, UnknownTopicHandling};
    let client = k.client().await;
    let mut total = 0;
    for p in 0..partitions as i32 {
        let part = client
            .partition_client(topic, p, UnknownTopicHandling::Retry)
            .await
            .map_err(|e| e.to_string())?;
        total += part
            .get_offset(OffsetAt::Latest)
            .await
            .map_err(|e| e.to_string())? as u64;
    }
    Ok(total)
}

/// What a raw measurement took.
struct RawRun {
    rate: f64,
    seconds: f64,
}

impl RawRun {
    fn show(&self) -> String {
        format!("{:.0} msg/s in {:.2}s", self.rate, self.seconds)
    }
}

/// The records of `n` messages, by Kafka partition, in order. The key decides
/// the partition as it does in the bridge (murmur2), so the spread is the same.
fn k1_records_by_partition(n: u64, partitions: u32) -> Vec<Vec<rskafka::record::Record>> {
    use tentaflow_core::bus::bridge::kafka::murmur2::partition_for_key;
    let mut out: Vec<Vec<rskafka::record::Record>> = (0..partitions).map(|_| Vec::new()).collect();
    for seq in 0..n {
        let key = k1_key(seq);
        let p = partition_for_key(&key, partitions).expect("partitions") as usize;
        out[p].push(rskafka::record::Record {
            key: Some(Bytes::from(key)),
            value: Some(payload(0, seq, SIZE)),
            headers: Default::default(),
            timestamp: rskafka::chrono::Utc::now(),
        });
    }
    out
}

/// The raw producer: one `PartitionClient` per partition on one client (one
/// connection per broker), each partition its own task sending its requests
/// one after the other (one request in flight per partition, the partitions
/// independent), requests of at most `K1_BATCH_BYTES` of key and value.
async fn k1_raw_produce(
    k: &KafkaBrokers,
    topic: &str,
    partitions: u32,
    n: u64,
    compression: &str,
) -> Result<RawRun, String> {
    use rskafka::client::partition::UnknownTopicHandling;
    let client = k.client().await;
    let wire = k1_wire(compression);
    let mut tasks = Vec::new();
    for (p, records) in k1_records_by_partition(n, partitions)
        .into_iter()
        .enumerate()
    {
        let part = client
            .partition_client(topic, p as i32, UnknownTopicHandling::Retry)
            .await
            .map_err(|e| e.to_string())?;
        let mut requests: Vec<Vec<rskafka::record::Record>> = Vec::new();
        let mut bytes = 0;
        for record in records {
            let size = record.key.as_ref().map_or(0, Bytes::len)
                + record.value.as_ref().map_or(0, Bytes::len);
            if requests.is_empty() || bytes + size > K1_BATCH_BYTES {
                requests.push(Vec::new());
                bytes = 0;
            }
            bytes += size;
            requests.last_mut().expect("a request").push(record);
        }
        tasks.push((part, requests));
    }
    let started = Instant::now();
    let handles: Vec<_> = tasks
        .into_iter()
        .map(|(part, requests)| {
            tokio::spawn(async move {
                for request in requests {
                    part.produce(request, wire)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                Ok::<(), String>(())
            })
        })
        .collect();
    for handle in handles {
        handle.await.map_err(|e| e.to_string())??;
    }
    let seconds = started.elapsed().as_secs_f64().max(1e-6);
    Ok(RawRun {
        rate: n as f64 / seconds,
        seconds,
    })
}

/// The raw producer in the shape of the bridge's pump: batches of `batch`
/// messages in sequence, each batch cut by partition, the partitions of a
/// batch produced side by side and all of them awaited before the next batch
/// starts. Informative: it separates what the pump's shape costs (the barrier
/// and the small requests) from what the bridge's own code costs.
async fn k1_raw_lockstep(
    k: &KafkaBrokers,
    topic: &str,
    partitions: u32,
    n: u64,
    compression: &str,
    batch: u64,
) -> Result<RawRun, String> {
    use rskafka::client::partition::UnknownTopicHandling;
    use tentaflow_core::bus::bridge::kafka::murmur2::partition_for_key;
    let client = k.client().await;
    let wire = k1_wire(compression);
    let mut parts = Vec::new();
    for p in 0..partitions as i32 {
        parts.push(std::sync::Arc::new(
            client
                .partition_client(topic, p, UnknownTopicHandling::Retry)
                .await
                .map_err(|e| e.to_string())?,
        ));
    }
    let mut batches: Vec<Vec<(usize, Vec<rskafka::record::Record>)>> = Vec::new();
    let mut seq = 0;
    while seq < n {
        let end = (seq + batch).min(n);
        let mut by_partition: Vec<Vec<rskafka::record::Record>> =
            (0..partitions).map(|_| Vec::new()).collect();
        for seq in seq..end {
            let key = k1_key(seq);
            let p = partition_for_key(&key, partitions).expect("partitions") as usize;
            by_partition[p].push(rskafka::record::Record {
                key: Some(Bytes::from(key)),
                value: Some(payload(0, seq, SIZE)),
                headers: Default::default(),
                timestamp: rskafka::chrono::Utc::now(),
            });
        }
        batches.push(
            by_partition
                .into_iter()
                .enumerate()
                .filter(|(_, records)| !records.is_empty())
                .collect(),
        );
        seq = end;
    }
    let started = Instant::now();
    for groups in batches {
        let sends: Vec<_> = groups
            .into_iter()
            .map(|(p, records)| {
                let part = parts[p].clone();
                tokio::spawn(
                    async move { part.produce(records, wire).await.map_err(|e| e.to_string()) },
                )
            })
            .collect();
        for send in sends {
            send.await.map_err(|e| e.to_string())??;
        }
    }
    let seconds = started.elapsed().as_secs_f64().max(1e-6);
    Ok(RawRun {
        rate: n as f64 / seconds,
        seconds,
    })
}

/// The raw reader: every partition fetched at once by its own task with the
/// bridge's fetch size and wait, the records counted and dropped.
async fn k1_raw_fetch(
    k: &KafkaBrokers,
    topic: &str,
    partitions: u32,
    n: u64,
) -> Result<RawRun, String> {
    use rskafka::client::partition::{OffsetAt, UnknownTopicHandling};
    let client = k.client().await;
    let mut parts = Vec::new();
    for p in 0..partitions as i32 {
        let part = client
            .partition_client(topic, p, UnknownTopicHandling::Retry)
            .await
            .map_err(|e| e.to_string())?;
        let end = part
            .get_offset(OffsetAt::Latest)
            .await
            .map_err(|e| e.to_string())?;
        parts.push((part, end));
    }
    // The bridge asks min(fetch_max_bytes, budget / partitions) and 500 ms.
    let max_bytes = (1_048_576i32)
        .min(8 * 1024 * 1024 / partitions as i32)
        .max(65_536);
    let started = Instant::now();
    let handles: Vec<_> = parts
        .into_iter()
        .map(|(part, end)| {
            tokio::spawn(async move {
                let mut next = 0i64;
                let mut seen = 0u64;
                while next < end {
                    let (records, _) = part
                        .fetch_records(next, 1..max_bytes, 500)
                        .await
                        .map_err(|e| e.to_string())?;
                    for fetched in &records {
                        next = fetched.offset + 1;
                    }
                    seen += records.len() as u64;
                }
                Ok::<u64, String>(seen)
            })
        })
        .collect();
    let mut total = 0;
    for handle in handles {
        total += handle.await.map_err(|e| e.to_string())??;
    }
    if total != n {
        return Err(format!("the raw reader saw {total} of {n}"));
    }
    let seconds = started.elapsed().as_secs_f64().max(1e-6);
    Ok(RawRun {
        rate: n as f64 / seconds,
        seconds,
    })
}

/// The raw write into TentaBus: the same records as the pump hands over, in
/// runs of one stream (a Kafka partition, numbered by offset, with a producer
/// identity) of `K1_STREAM_CHUNK`, the streams taken in turn, through
/// `publish_each_quarantining` and nothing else.
async fn k1_raw_publish(rig: &Rig, topic: &str, partitions: u32, n: u64) -> Result<RawRun, String> {
    use tentaflow_core::bus::dlq::BridgeDlqOrigin;
    use tentaflow_core::bus::producer::ProducerIdentity;
    use tentaflow_core::bus::{RecordFate, RejectMode};
    let mut streams: Vec<std::vec::IntoIter<(u64, PublishRecord)>> = {
        let mut by_partition: Vec<Vec<(u64, PublishRecord)>> =
            (0..partitions).map(|_| Vec::new()).collect();
        for seq in 0..n {
            let key = k1_key(seq);
            let p = tentaflow_core::bus::bridge::kafka::murmur2::partition_for_key(&key, partitions)
                .expect("partitions") as usize;
            let offset = by_partition[p].len() as u64;
            by_partition[p].push((
                offset,
                PublishRecord {
                    key: Some(Bytes::from(key)),
                    headers: Vec::new(),
                    payload: payload(0, seq, SIZE),
                    timestamp_ms: now_ms(),
                    schema_id: 0,
                    seq: Some(offset),
                },
            ));
        }
        by_partition.into_iter().map(Vec::into_iter).collect()
    };
    let origin = BridgeDlqOrigin {
        bridge_id: "perf".into(),
        bridge: "perf".into(),
        route_id: "perf".into(),
        direction: "in",
        external: String::new(),
    };
    let mut calls = Vec::new();
    loop {
        let mut any = false;
        for (p, stream) in streams.iter_mut().enumerate() {
            let chunk: Vec<(u64, PublishRecord)> = stream.by_ref().take(K1_STREAM_CHUNK).collect();
            if chunk.is_empty() {
                continue;
            }
            any = true;
            let identity = ProducerIdentity {
                producer_id: format!("br:perf:{p}"),
                epoch: 1,
                base_seq: chunk[0].0,
            };
            calls.push((
                identity,
                chunk.into_iter().map(|(_, r)| r).collect::<Vec<_>>(),
            ));
        }
        if !any {
            break;
        }
    }
    let ctx = rig.admin();
    let started = Instant::now();
    for (identity, records) in calls {
        let count = records.len();
        let write = rig
            .svc
            .publish_each_quarantining(
                &ctx,
                topic,
                records,
                Some(identity),
                RejectMode::Quarantine,
                &origin,
            )
            .await;
        let refused = write
            .fates
            .iter()
            .find(|f| !matches!(f, RecordFate::Accepted));
        if write.fates.len() != count || refused.is_some() {
            return Err(format!("the raw write was refused: {refused:?}"));
        }
    }
    let seconds = started.elapsed().as_secs_f64().max(1e-6);
    Ok(RawRun {
        rate: n as f64 / seconds,
        seconds,
    })
}

/// RSS now and the peak so far, in MiB (Linux; zeros elsewhere).
fn rss_mib() -> (u64, u64) {
    (status_kib("VmRSS") / 1024, status_kib("VmHWM") / 1024)
}

/// Takes the org's publish metering off for a G-K1 rig: the default quota is a bucket of
/// 200 000 messages that refills at 200 000 a second, which a run of 400 000 messages
/// with a ceiling above 200 000 a second would measure instead of the code (the raw
/// `publish_each_quarantining` arm was refused with `QuotaExceeded` at N = 400 000).
/// Both arms of a pair run unmetered.
fn k1_unmetered(rig: &Rig) {
    rig.svc.quota().set_org_quota(
        &rig.org,
        tentaflow_core::bus::quota::QuotaConfig {
            produce_msgs_per_sec: 0,
            produce_bytes_per_sec: 0,
            ..Default::default()
        },
    );
}

/// G-K1 out: `n` preloaded messages of 1 KiB with uniform keys out through
/// one route to a topic of `row.partitions`.
async fn measure_k1_out(k: &KafkaBrokers, row: &K1Row, n: u64) -> Result<Run, String> {
    let rig = Rig::new();
    k1_unmetered(&rig);
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, ktopic) = (format!("kperf.{run}.out"), format!("tf-kperf-{run}-out"));
    rig.topic(&topic, row.tb_partitions);
    k.create_topic(&ktopic, row.partitions, &[]);
    let def = k1_bridge(k, &format!("kperf-{run}"), row)?;
    let bridge = rig.create_bridge(def.route(RouteDef::kafka_out(&topic, &ktopic)));
    rig.set_enabled(&bridge, true);
    let mut next = 0;
    while next < n {
        let end = (next + 50_000).min(n);
        for partition in 0..row.tb_partitions {
            // The keys are the same on every TentaBus partition: split the range.
            let span = end - next;
            let from = next + span * u64::from(partition) / u64::from(row.tb_partitions);
            let to = next + span * u64::from(partition + 1) / u64::from(row.tb_partitions);
            rig.publish_seq(&topic, partition, from..to, SIZE, &[], true);
        }
        next = end;
    }
    println!(
        "K1 WINDOW out {} begins (pid {})",
        row.label,
        std::process::id()
    );
    let sup = rig.supervisor();
    let heap = alloc_counting_begin();
    let result = timed(
        n,
        k.container.as_deref(),
        || route_msgs(&sup, &bridge, 0),
        Duration::from_secs(300),
    )
    .await;
    alloc_counting_report("G-K1 out", heap, n);
    let written = if result.is_ok() {
        Some(k1_end_total(k, &ktopic, row.partitions).await)
    } else {
        None
    };
    sup.close(Duration::from_secs(5)).await;
    k1_delete_topic(k, &ktopic);
    match written {
        Some(Ok(total)) if total != n => Err(format!("Kafka holds {total} of {n} records")),
        Some(Err(e)) => Err(e),
        _ => result,
    }
}

/// G-K1 in: `n` records of 1 KiB waiting in the topic, taken in from the start.
/// Returns the run and, for a row with a ceiling, the two raw readings of the
/// same records (the raw fetch of all partitions and the raw TentaBus write).
async fn measure_k1_in(
    k: &KafkaBrokers,
    row: &K1Row,
    n: u64,
) -> Result<
    (
        Run,
        Option<(Result<RawRun, String>, Result<RawRun, String>)>,
    ),
    String,
> {
    let rig = Rig::new();
    k1_unmetered(&rig);
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, ktopic) = (format!("kperf.{run}.in"), format!("tf-kperf-{run}-in"));
    rig.topic(&topic, row.tb_partitions);
    k.create_topic(&ktopic, row.partitions, &[]);
    // The backlog is there before the bridge starts, so the measured part is
    // the bridge taking in a backlog, not the feeder's speed.
    k1_raw_produce(k, &ktopic, row.partitions, n, row.compression).await?;
    let def = k1_bridge(k, &format!("kperfin-{run}"), row)?;
    let bridge = rig.create_bridge(def.route(
        RouteDef::kafka_in(&topic, &[&ktopic]).external("start", serde_json::json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    println!(
        "K1 WINDOW in {} begins (pid {})",
        row.label,
        std::process::id()
    );
    let sup = rig.supervisor();
    let heap = alloc_counting_begin();
    let result = timed(
        n,
        k.container.as_deref(),
        || rig.count(&topic),
        Duration::from_secs(300),
    )
    .await;
    alloc_counting_report("G-K1 in", heap, n);
    sup.close(Duration::from_secs(5)).await;
    let ceilings = if result.is_ok() && row.ceiling && !k1_skip_ceiling() {
        let fetch = k1_raw_fetch(k, &ktopic, row.partitions, n).await;
        let other = Rig::new();
        k1_unmetered(&other);
        other.topic(&topic, row.tb_partitions);
        let write = k1_raw_publish(&other, &topic, row.partitions, n).await;
        Some((fetch, write))
    } else {
        None
    };
    k1_delete_topic(k, &ktopic);
    result.map(|r| (r, ceilings))
}

/// The raw out ceiling of a row: a fresh topic of the same partitions.
async fn k1_out_ceiling(k: &KafkaBrokers, row: &K1Row, n: u64) -> Result<RawRun, String> {
    let ktopic = format!(
        "tf-kperf-{}-raw",
        &uuid::Uuid::new_v4().simple().to_string()[..10]
    );
    k.create_topic(&ktopic, row.partitions, &[]);
    let result = k1_raw_produce(k, &ktopic, row.partitions, n, row.compression).await;
    let written = k1_end_total(k, &ktopic, row.partitions).await;
    k1_delete_topic(k, &ktopic);
    let run = result?;
    match written {
        Ok(total) if total == n => Ok(run),
        Ok(total) => Err(format!("the raw producer left {total} of {n} records")),
        Err(e) => Err(e),
    }
}

/// The owner's thresholds (12.12) for the Kafka bridge as a share of the raw client on the same
/// host, both regression guards. Out: what the barrier per batch allows (one connection, six
/// produce requests in lockstep: the raw client in the pump's shape reaches about 0.4); the
/// idempotent producer that would lift it is a separate task. In: 0.50 against about 0.60 measured
/// (engine CPU and the allocator); more arenas and no engine record clone are separate tasks.
const K1_OUT_RATIO: f64 = 0.25;
const K1_IN_RATIO: f64 = 0.50;

async fn gate_k1(k: &KafkaBrokers, v: &mut Verdicts, n: u64, out: bool) {
    let repeat = env_u64("TENTAFLOW_BRIDGE_K1_REPEAT", 1).max(1);
    let (name, threshold) = if out {
        ("G-K1 out", ratio_gate("K1_OUT_RATIO", K1_OUT_RATIO))
    } else {
        ("G-K1 in", ratio_gate("K1_IN_RATIO", K1_IN_RATIO))
    };
    let only = k1_only();
    let mut gated = false;
    for row in k1_rows(out) {
        if only.as_deref().is_some_and(|o| o != row.label) {
            continue;
        }
        let runs = if row.gate { repeat } else { 1 };
        // (bridge, ceiling) of each run of the gate row.
        let mut pairs: Vec<(f64, f64)> = Vec::new();
        let mut finished = 0;
        for i in 1..=runs {
            if !wait_for_quiet_host().await {
                v.blocked(name, "the host's load stayed above the limit");
                gated = true;
                break;
            }
            let load = load_average();
            let clock = clock_mhz();
            let (rss_before, _) = rss_mib();
            let tag = format!(
                "{name} {} compression={} batch={} partitions={} tb_partitions={} n={n} run {i}/{runs} (load {load}, clock {clock})",
                row.label, row.compression, row.batch, row.partitions, row.tb_partitions
            );
            let ceiling: Result<f64, String>;
            let bridge_rate;
            if out {
                match measure_k1_out(k, &row, n).await {
                    Ok(r) => {
                        let (rss, peak) = rss_mib();
                        println!(
                            "RESULT {tag}: {} (RSS {rss_before} -> {rss} MiB, peak {peak} MiB)",
                            r.show()
                        );
                        bridge_rate = r.rate;
                        if r.seconds < 3.0 {
                            println!(
                                "NOTE {name} {} run {i}/{runs} lasted {:.2} s, under the 3 s of the protocol: raise TENTAFLOW_BRIDGE_PERF_N",
                                row.label, r.seconds
                            );
                        }
                    }
                    Err(e) => {
                        println!("RESULT {tag}: {e}");
                        if row.gate {
                            v.verdict(name, false, &format!("{}: {e}", row.label));
                            gated = true;
                        }
                        break;
                    }
                }
                if row.gate && !k1_skip_ceiling() {
                    let ktopic = format!(
                        "tf-kperf-{}-lock",
                        &uuid::Uuid::new_v4().simple().to_string()[..10]
                    );
                    k.create_topic(&ktopic, row.partitions, &[]);
                    match k1_raw_lockstep(k, &ktopic, row.partitions, n, row.compression, row.batch)
                        .await
                    {
                        Ok(c) => println!(
                            "RESULT {name} {} raw producer in the pump's shape (batches of {}, partitions side by side, a barrier per batch) n={n} run {i}/{runs}: {}",
                            row.label,
                            row.batch,
                            c.show()
                        ),
                        Err(e) => println!("RESULT {name} {} raw lockstep producer: {e}", row.label),
                    }
                    k1_delete_topic(k, &ktopic);
                }
                ceiling = if row.ceiling && !k1_skip_ceiling() {
                    match k1_out_ceiling(k, &row, n).await {
                        Ok(c) => {
                            println!(
                                "RESULT {name} {} raw rskafka producer ceiling n={n} run {i}/{runs}: bridge {bridge_rate:.0} msg/s, ceiling {:.0} msg/s, ratio {:.2}; {}",
                                row.label,
                                c.rate,
                                bridge_rate / c.rate.max(1.0),
                                c.show()
                            );
                            Ok(c.rate)
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    Err("not measured".into())
                };
            } else {
                match measure_k1_in(k, &row, n).await {
                    Ok((r, raw)) => {
                        let (rss, peak) = rss_mib();
                        println!(
                            "RESULT {tag}: {} (RSS {rss_before} -> {rss} MiB, peak {peak} MiB)",
                            r.show()
                        );
                        bridge_rate = r.rate;
                        if r.seconds < 3.0 {
                            println!(
                                "NOTE {name} {} run {i}/{runs} lasted {:.2} s, under the 3 s of the protocol: raise TENTAFLOW_BRIDGE_PERF_N",
                                row.label, r.seconds
                            );
                        }
                        ceiling = match raw {
                            Some((fetch, write)) => {
                                println!(
                                    "RESULT {name} {} raw ceilings n={n} run {i}/{runs}: fetch {}, publish_each_quarantining {}",
                                    row.label,
                                    fetch.as_ref().map_or_else(|e| e.clone(), RawRun::show),
                                    write.as_ref().map_or_else(|e| e.clone(), RawRun::show),
                                );
                                match (fetch, write) {
                                    (Ok(f), Ok(w)) => {
                                        let ceiling = f.rate.min(w.rate);
                                        println!(
                                            "RESULT {name} {} ceiling = min(fetch, publish): bridge {bridge_rate:.0} msg/s, ceiling {ceiling:.0} msg/s, ratio {:.2}",
                                            row.label,
                                            bridge_rate / ceiling.max(1.0)
                                        );
                                        Ok(ceiling)
                                    }
                                    (Err(e), _) | (_, Err(e)) => Err(e),
                                }
                            }
                            None => Err("not measured".into()),
                        };
                    }
                    Err(e) => {
                        println!("RESULT {tag}: {e}");
                        if row.gate {
                            v.verdict(name, false, &format!("{}: {e}", row.label));
                            gated = true;
                        }
                        break;
                    }
                }
            }
            println!(
                "RESULT {name} {} run {i}/{runs} end: load {}, clock {}, cpus {}",
                row.label,
                load_average(),
                clock_mhz(),
                allowed_cpu_list()
            );
            finished += 1;
            if row.gate {
                match ceiling {
                    Ok(c) => pairs.push((bridge_rate, c)),
                    // BLOCKED unless this is a diagnostic run without ceilings.
                    Err(e) if !k1_skip_ceiling() => {
                        v.blocked(name, &format!("the raw ceiling could not be measured: {e}"));
                        gated = true;
                        break;
                    }
                    Err(_) => {}
                }
            }
        }
        if row.gate && finished == runs && pairs.len() as u64 == runs {
            gated = true;
            v.ratio(
                name,
                &format!("{} compression, batch {}", row.compression, row.batch),
                &pairs,
                threshold,
            );
        }
    }
    if !gated && only.is_some() {
        println!("NOTE {name}: the selected row is not the gate row, no verdict");
    }
    if out && only.is_none() {
        k1_latency(k).await;
    }
}

/// End-to-end latency of an out route at a modest rate (an informative row of
/// G-K1): TentaBus publish to the moment a reader of the Kafka topic has the
/// record, p50 and p99.
async fn k1_latency(k: &KafkaBrokers) {
    use rskafka::client::partition::{OffsetAt, UnknownTopicHandling};
    let rig = Rig::new();
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let (topic, ktopic) = (format!("kperf.{run}.lat"), format!("tf-kperf-{run}-lat"));
    let row = k1_row("latency");
    rig.topic(&topic, 1);
    k.create_topic(&ktopic, row.partitions, &[]);
    let def = match k1_bridge(k, &format!("kperflat-{run}"), &row) {
        Ok(def) => def,
        Err(e) => return println!("RESULT G-K1 latency: {e}"),
    };
    let bridge = rig.create_bridge(def.route(RouteDef::kafka_out(&topic, &ktopic)));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    if wait_running(&sup, &bridge, 0, Duration::from_secs(60))
        .await
        .is_none()
    {
        return println!("RESULT G-K1 latency: the route never ran");
    }
    let client = k.client().await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let lags = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<u64>::new()));
    let epoch = Instant::now();
    let mut readers = Vec::new();
    for p in 0..row.partitions as i32 {
        let part = client
            .partition_client(&ktopic, p, UnknownTopicHandling::Retry)
            .await
            .expect("partition client");
        let (stop, lags) = (stop.clone(), lags.clone());
        readers.push(tokio::spawn(async move {
            let mut next = part.get_offset(OffsetAt::Latest).await.unwrap_or(0);
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok((records, _)) = part.fetch_records(next, 1..1_048_576, 20).await else {
                    continue;
                };
                let now = epoch.elapsed().as_micros() as u64;
                let mut lags = lags.lock();
                for fetched in records {
                    next = fetched.offset + 1;
                    let value = fetched.record.value.unwrap_or_default();
                    if let Some(sent) = value.get(..8).and_then(|b| b.try_into().ok()) {
                        lags.push(now.saturating_sub(u64::from_le_bytes(sent)));
                    }
                }
            }
        }));
    }
    // 1000 msg/s for 10 s, one record at a time.
    let rate = 1000u64;
    let total = rate * 10;
    let begun = Instant::now();
    for i in 0..total {
        let due = begun + Duration::from_micros(i * 1_000_000 / rate);
        tokio::time::sleep_until(tokio::time::Instant::from_std(due)).await;
        let mut body = vec![b'x'; SIZE];
        body[..8].copy_from_slice(&(epoch.elapsed().as_micros() as u64).to_le_bytes());
        let record = PublishRecord {
            key: Some(Bytes::from(k1_key(i))),
            headers: Vec::new(),
            payload: Bytes::from(body),
            timestamp_ms: now_ms(),
            schema_id: 0,
            seq: None,
        };
        let _ = sync(|| {
            rig.svc.publish(
                &rig.admin(),
                &topic,
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![record],
                },
            )
        });
    }
    wait_until(Duration::from_secs(10), || {
        lags.lock().len() as u64 >= total
    })
    .await;
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for reader in readers {
        let _ = reader.await;
    }
    let mut lags = lags.lock().clone();
    lags.sort_unstable();
    if lags.is_empty() {
        println!("RESULT G-K1 latency: nothing arrived");
    } else {
        let at =
            |q: f64| lags[((lags.len() as f64 * q) as usize).min(lags.len() - 1)] as f64 / 1000.0;
        println!(
            "RESULT G-K1 latency out {rate} msg/s, {} of {total} seen: p50 {:.1} ms, p99 {:.1} ms, max {:.1} ms (load {})",
            lags.len(),
            at(0.5),
            at(0.99),
            at(1.0),
            load_average()
        );
    }
    sup.close(Duration::from_secs(5)).await;
    k1_delete_topic(k, &ktopic);
}

/// Heap profile of the soak: build with `RUSTFLAGS="--cfg bridge_dhat"` and the
/// soak writes `TENTAFLOW_BRIDGE_DHAT_FILE` (default dhat-heap.json) when its
/// sampling loop ends, while the bridges are still running.
#[cfg(bridge_dhat)]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// Counts the heap calls of the process while `TENTAFLOW_BRIDGE_COUNT_ALLOCS`
/// is set, so a K1 row can print the allocations per message on any machine.
/// Only in a build made with `--cfg bridge_count_allocs` on this target (for
/// example `cargo rustc --profile release-fast --bench bus_bridge_perf -- --cfg
/// bridge_count_allocs`): the default bench keeps the system allocator, so a
/// gate run pays nothing for it. A `realloc` counts as one call of
/// each kind; the counters are read around the measured window.
#[cfg(all(bridge_count_allocs, not(bridge_dhat)))]
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    pub static ON: AtomicBool = AtomicBool::new(false);
    pub static MALLOCS: AtomicU64 = AtomicU64::new(0);
    pub static FREES: AtomicU64 = AtomicU64::new(0);
    pub static BYTES: AtomicU64 = AtomicU64::new(0);

    pub struct Counting;

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if ON.load(Relaxed) {
                MALLOCS.fetch_add(1, Relaxed);
                BYTES.fetch_add(layout.size() as u64, Relaxed);
            }
            System.alloc(layout)
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            if ON.load(Relaxed) {
                MALLOCS.fetch_add(1, Relaxed);
                BYTES.fetch_add(layout.size() as u64, Relaxed);
            }
            System.alloc_zeroed(layout)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if ON.load(Relaxed) {
                FREES.fetch_add(1, Relaxed);
            }
            System.dealloc(ptr, layout)
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if ON.load(Relaxed) {
                MALLOCS.fetch_add(1, Relaxed);
                FREES.fetch_add(1, Relaxed);
                BYTES.fetch_add(new_size as u64, Relaxed);
            }
            System.realloc(ptr, layout, new_size)
        }
    }

    /// (mallocs, frees, bytes) so far.
    pub fn read() -> (u64, u64, u64) {
        (
            MALLOCS.load(Relaxed),
            FREES.load(Relaxed),
            BYTES.load(Relaxed),
        )
    }
}

#[cfg(all(bridge_count_allocs, not(bridge_dhat)))]
#[global_allocator]
static COUNTING: counting::Counting = counting::Counting;

/// Starts counting heap calls when `TENTAFLOW_BRIDGE_COUNT_ALLOCS` is set.
#[cfg(all(bridge_count_allocs, not(bridge_dhat)))]
fn alloc_counting_begin() -> (u64, u64, u64) {
    if std::env::var("TENTAFLOW_BRIDGE_COUNT_ALLOCS").is_ok() {
        counting::ON.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    counting::read()
}

#[cfg(not(all(bridge_count_allocs, not(bridge_dhat))))]
fn alloc_counting_begin() -> (u64, u64, u64) {
    (0, 0, 0)
}

/// Prints the heap calls per message since `begin`, when counting is on.
#[cfg(all(bridge_count_allocs, not(bridge_dhat)))]
fn alloc_counting_report(what: &str, begin: (u64, u64, u64), n: u64) {
    if !counting::ON.swap(false, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let end = counting::read();
    let per = |a: u64, b: u64| (a - b) as f64 / n as f64;
    println!(
        "RESULT {what} heap calls per message (the whole process, route and feeder): malloc {:.1}, free {:.1}, {:.0} bytes",
        per(end.0, begin.0),
        per(end.1, begin.1),
        per(end.2, begin.2)
    );
}

#[cfg(not(all(bridge_count_allocs, not(bridge_dhat))))]
fn alloc_counting_report(_what: &str, _begin: (u64, u64, u64), _n: u64) {}

/// G-PG1 (informative): `n` records preloaded into `partitions` partitions of one
/// topic, all led by this node, written by one journal route into the
/// PostgreSQL of tests/bridges at the default batch of 500 rows; the rate is
/// taken by `timed` from the route's delivered count, and the table must then
/// hold exactly `n` rows.
async fn measure_journal_pg(n: u64, partitions: u32) -> Result<Run, String> {
    let rig = Rig::new();
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let topic = format!("perf.{run}.log");
    rig.topic(&topic, partitions);
    let schema = pg::unique_schema();
    let server = pg::server_addr();
    let bridge = rig.create_bridge(
        BridgeDef::message_log_pg(
            &format!("pgperf-{run}"),
            &format!("{}:{}", pg::host_name(), server.port()),
            &pg::database(),
            &schema,
            &pg::user(),
            &pg::password(),
            &pg::ca_pem(),
        )
        .route(RouteDef::journal_out(&topic)),
    );
    let per_partition = n / u64::from(partitions);
    for partition in 0..partitions {
        let mut next = 0;
        while next < per_partition {
            let end = (next + 50_000).min(per_partition);
            rig.publish_seq(&topic, partition, next..end, SIZE, &[], false);
            next = end;
        }
    }
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    let total = per_partition * u64::from(partitions);
    let result = timed(
        total,
        Some("tf-bridge-pg-server"),
        || route_msgs(&sup, &bridge, 0),
        Duration::from_secs(600),
    )
    .await;
    sup.close(Duration::from_secs(5)).await;
    let admin = pg::admin().await;
    let rows = pg::scalar(
        &admin,
        &format!("SELECT count(*) FROM \"{schema}\".\"message_log\""),
    )
    .await;
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
    let run = result?;
    if rows != total as i64 {
        return Err(format!("the journal holds {rows} rows of {total}"));
    }
    Ok(run)
}

async fn journal_pg(n: u64) {
    for partitions in [1u32, 4] {
        match measure_journal_pg(n, partitions).await {
            Ok(run) => println!(
                "G-PG1 informative - journal PostgreSQL, metadata, batch 500, {partitions} partition(s): {:.0} rows/s (target >= 5000 rows/s per leader: {}) - {}",
                run.rate,
                if run.rate >= 5000.0 { "met" } else { "missed" },
                run.show()
            ),
            Err(e) => println!(
                "G-PG1 informative - journal PostgreSQL, {partitions} partition(s): not measured: {e}"
            ),
        }
    }
}

fn main() {
    // The same arena cap as the server binary, so the soak measures what
    // production runs.
    tentaflow_core::malloc_arenas::cap_malloc_arenas();
    // The soak reads SQLite's count of its memory, which a build leaves out
    // (.cargo/config.toml).
    // SAFETY: no database was opened yet.
    unsafe {
        rusqlite::ffi::sqlite3_config(rusqlite::ffi::SQLITE_CONFIG_MEMSTATUS, 1);
    }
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
    let only = std::env::var("TENTAFLOW_BRIDGE_PERF_ONLY").unwrap_or_else(|_| "m1,m2,r,g0".into());
    let wants = |name: &str| only.split(',').any(|p| p.trim() == name);
    pin_to_requested_cpus();
    let kafka_parts = only
        .split(',')
        .any(|p| matches!(p.trim(), "k1out" | "k1in"));
    // A Kafka gate run is at least 3 s long on the rigs of the plan (K9c.9).
    let n = env_u64(
        "TENTAFLOW_BRIDGE_PERF_N",
        if kafka_parts { 800_000 } else { 200_000 },
    );
    // A run of AMQP parts needs only RabbitMQ and one of MQTT parts only Mosquitto.
    let mqtt = ["m1", "ceil", "m2", "r", "soak", "g0"]
        .iter()
        .any(|p| wants(p))
        .then(brokers);
    let amqp = ["a1out", "a1in", "a1ceil", "a1chan"]
        .iter()
        .any(|p| wants(p))
        .then(amqp_brokers);
    let kafka = ["k1out", "k1in"]
        .iter()
        .any(|p| wants(p))
        .then(kafka_brokers);
    if let Some(b) = &mqtt {
        println!(
            "bus_bridge_perf: broker {} (container {}), messages of {SIZE} bytes, n={n}",
            b.plain.hostport(),
            b.container.as_deref().unwrap_or("?")
        );
    }
    if let Some(a) = &amqp {
        println!(
            "bus_bridge_perf: RabbitMQ {} (container {}), messages of {SIZE} bytes, n={n}, pid {}",
            a.plain.hostport(),
            a.container.as_deref().unwrap_or("?"),
            std::process::id()
        );
    }
    if let Some(k) = &kafka {
        println!(
            "bus_bridge_perf: Kafka {} (container {}), messages of {SIZE} bytes, n={n}, pid {}, cpus {}, load {}, clock {}",
            k.plain.hostport(),
            k.container.as_deref().unwrap_or("?"),
            std::process::id(),
            allowed_cpu_list(),
            load_average(),
            clock_mhz()
        );
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .expect("runtime");
    let mut v = Verdicts::default();
    runtime.block_on(async {
        if let Some(b) = &mqtt {
            if wants("m1") {
                gate_m1(b, &mut v, n).await;
            }
            if wants("ceil") {
                ceiling(b, n * 2).await;
            }
            if wants("m2") {
                gate_m2(b, &mut v, n).await;
            }
            if wants("r") {
                gate_r(b, &mut v, n).await;
            }
            if wants("soak") {
                soak(b, &mut v).await;
            }
            if wants("g0") {
                g0(b, &mut v).await;
            }
        }
        if let Some(a) = &amqp {
            if wants("a1out") {
                gate_a1(a, &mut v, n, true).await;
            }
            if wants("a1in") {
                gate_a1(a, &mut v, n, false).await;
            }
            if wants("a1ceil") {
                a1_ceiling(a, n).await;
            }
            if wants("a1chan") {
                a1_channels(a, n).await;
            }
        }
        if wants("pg1") {
            println!(
                "bus_bridge_perf: PostgreSQL {} (container tf-bridge-pg-server), n={n}, pid {}, cpus {}, load {}",
                pg::server_addr(),
                std::process::id(),
                allowed_cpu_list(),
                load_average()
            );
            journal_pg(n).await;
        }
        if let Some(k) = &kafka {
            if wants("k1out") {
                gate_k1(k, &mut v, n, true).await;
            }
            if wants("k1in") {
                gate_k1(k, &mut v, n, false).await;
            }
        }
    });
    // Verdicts owed by the selected parts: G-M1 two (QoS 1 and QoS 0 rows, none
    // when one variant is picked for a profiler), G-M2, G-R and the soak one each,
    // G-0 one.
    let m1_filtered = std::env::var("TENTAFLOW_BRIDGE_M1_ONLY").is_ok();
    // G-A1: one verdict each for out and in, none when one variant is picked.
    let a1_filtered = std::env::var("TENTAFLOW_BRIDGE_A1_ONLY").is_ok();
    // G-K1: one verdict each for out and in, none when one row is picked or
    // the ceilings are skipped for a profiler.
    let k1_filtered = k1_only().is_some() || k1_skip_ceiling();
    let expected = [
        (wants("m1") && !m1_filtered, 2),
        (wants("m2"), 1),
        (wants("r"), 1),
        (wants("soak"), 1),
        (wants("g0"), 1),
        (wants("a1out") && !a1_filtered, 1),
        (wants("a1in") && !a1_filtered, 1),
        (wants("k1out") && !k1_filtered, 1),
        (wants("k1in") && !k1_filtered, 1),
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
