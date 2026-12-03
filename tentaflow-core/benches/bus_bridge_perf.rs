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
//   G-A1  AMQP, 1 KiB (section 17.10; the parts a1out, a1in and the raw ceiling a1ceil, below):
//         out with confirms >= 80 percent of the raw lapin 1 x 1 publisher measured in the
//         same run (see "Ratio gates"); in with prefetch 500 >= 30 000 msg/s
//
// Ratio gates (the owner's decision): G-M1 QoS 0 and G-A1 out are not an absolute number
// but a share of what the broker and the client library give with no bridge on the same
// host: after every bridge run the same process measures the raw publisher (rumqttc
// QoS 0 window 1000 for MQTT; lapin, one connection, one channel, confirms, window 1000
// for AMQP, because partition order means one channel) with the same message size and
// count. The verdict line prints the bridge rate, the ceiling, the ratio, the threshold
// (0.80) and PASS or FAIL, on the run with the median ratio; a ceiling that could not
// be measured makes the gate BLOCKED, never PASS. Every other gate keeps its absolute
// number. `TENTAFLOW_BRIDGE_M1_REPEAT` / `_A1_REPEAT` repeat the pair (default 1).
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
//   TENTAFLOW_BRIDGE_GATE_M1_QOS0_RATIO / _A1_OUT_RATIO   the ratio thresholds (default 0.80)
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
    let mut broker = String::new();
    let mut sampled = false;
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
            if !sampled && now.duration_since(t0) > Duration::from_secs(1) {
                sampled = true;
                let cpu = broker_cpu(container);
                broker = cpu;
            }
            if done >= n {
                let secs = now.duration_since(t0).as_secs_f64().max(1e-6);
                let k1 = kernel_counters();
                let b1 = broker_cgroup_usec(container);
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
        .and_then(|l| l.split_whitespace().next().map(str::to_string))
        .unwrap_or_else(|| "?".into())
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
    let only = std::env::var("TENTAFLOW_BRIDGE_PERF_ONLY").unwrap_or_else(|_| "m1,m2,r,g0".into());
    let wants = |name: &str| only.split(',').any(|p| p.trim() == name);
    let n = env_u64("TENTAFLOW_BRIDGE_PERF_N", 200_000);
    // A run of AMQP parts needs only RabbitMQ and one of MQTT parts only Mosquitto.
    let mqtt = ["m1", "ceil", "m2", "r", "soak", "g0"]
        .iter()
        .any(|p| wants(p))
        .then(brokers);
    let amqp = ["a1out", "a1in", "a1ceil", "a1chan"]
        .iter()
        .any(|p| wants(p))
        .then(amqp_brokers);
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
    });
    // Verdicts owed by the selected parts: G-M1 two (QoS 1 and QoS 0 rows, none
    // when one variant is picked for a profiler), G-M2, G-R and the soak one each,
    // G-0 one.
    let m1_filtered = std::env::var("TENTAFLOW_BRIDGE_M1_ONLY").is_ok();
    // G-A1: one verdict each for out and in, none when one variant is picked.
    let a1_filtered = std::env::var("TENTAFLOW_BRIDGE_A1_ONLY").is_ok();
    let expected = [
        (wants("m1") && !m1_filtered, 2),
        (wants("m2"), 1),
        (wants("r"), 1),
        (wants("soak"), 1),
        (wants("g0"), 1),
        (wants("a1out") && !a1_filtered, 1),
        (wants("a1in") && !a1_filtered, 1),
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
